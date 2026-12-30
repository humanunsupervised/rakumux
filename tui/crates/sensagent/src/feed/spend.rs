use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::Serialize;
use session_core::ids::SessionId;
use session_core::usage::{UsageEvent, UsageQuery, UsageReport};
use session_core::workspace::Workspace;

use crate::auth::CredentialRevision;

const MAX_EVENTS: usize = 100;
const MAX_UPLOAD_BYTES: usize = 409_600;
const PAGE_INTERVAL: Duration = Duration::from_secs(2);
const LIVE_INTERVAL: Duration = Duration::from_secs(60);
const RETRY_INTERVAL: Duration = Duration::from_secs(60);
const PARTIAL_FULL_REPEAT_INTERVAL: Duration = Duration::from_secs(2 * 60);
const FULL_REPEAT_INTERVAL: Duration = Duration::from_secs(6 * 60 * 60);
const FULL_WINDOW_MS: i64 = 365 * 24 * 60 * 60 * 1000;
const LIVE_WINDOW_MS: i64 = 5 * 60 * 1000;

#[derive(Serialize)]
struct SpendUpload {
    version: u32,
    machine: String,
    enabled: bool,
    retention_days: u32,
    partial: bool,
    updated_ms: i64,
    events: Vec<UsageEvent>,
    workspace_ids: Vec<String>,
}

pub(crate) enum SpendWork {
    Read(UsageQuery),
    Upload(super::FeedRequest),
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Mode {
    #[default]
    Full,
    Live,
    Disabled,
}

enum Outcome {
    Page {
        mode: Mode,
        more: bool,
        advance: u32,
        report_partial: bool,
        upload_partial: bool,
    },
    Disabled,
}

struct InFlightRead {
    generation: u64,
    revision: CredentialRevision,
    mode: Mode,
}

struct PendingUpload {
    generation: u64,
    revision: CredentialRevision,
    request: super::FeedRequest,
    outcome: Outcome,
}

struct InFlightUpload {
    generation: u64,
    revision: CredentialRevision,
    outcome: Outcome,
}

#[derive(Default)]
pub(crate) struct SpendSync {
    revision: Option<CredentialRevision>,
    generation: u64,
    workspaces: Vec<String>,
    mode: Mode,
    offset: u32,
    next_at: Duration,
    full_repeat_at: Option<Duration>,
    traversal_report_partial: bool,
    traversal_upload_partial: bool,
    read_in_flight: Option<InFlightRead>,
    pending: Option<PendingUpload>,
    upload_in_flight: Option<InFlightUpload>,
}

impl SpendSync {
    pub fn set_workspaces(&mut self, list: &[Workspace]) {
        self.workspaces.clear();
        self.workspaces.extend(
            list.iter()
                .take(MAX_EVENTS)
                .map(|workspace| workspace.id.as_str().to_owned()),
        );
    }

    pub fn next(
        &mut self,
        revision: Option<CredentialRevision>,
        now: Duration,
    ) -> Option<SpendWork> {
        if self.revision.as_ref() != revision.as_ref() {
            self.revision = revision;
            self.generation = self.generation.wrapping_add(1);
            self.mode = Mode::Full;
            self.offset = 0;
            self.next_at = Duration::ZERO;
            self.full_repeat_at = None;
            self.pending = None;
            self.traversal_report_partial = false;
            self.traversal_upload_partial = false;
        }
        let Some(revision) = self.revision.clone() else {
            return None;
        };
        if self.read_in_flight.is_some() || self.upload_in_flight.is_some() {
            return None;
        }
        if let Some(pending) = self.pending.take() {
            if pending.generation != self.generation || pending.revision != revision {
                return None;
            }
            self.upload_in_flight = Some(InFlightUpload {
                generation: pending.generation,
                revision: pending.revision,
                outcome: pending.outcome,
            });
            return Some(SpendWork::Upload(pending.request));
        }
        if self.mode == Mode::Live && self.offset == 0 {
            if let Some(due) = self.full_repeat_at {
                if now >= due {
                    self.mode = Mode::Full;
                    self.offset = 0;
                    self.full_repeat_at = None;
                    self.next_at = now;
                }
            }
        }
        if now < self.next_at {
            return None;
        }
        if self.offset == 0 {
            self.traversal_report_partial = false;
            self.traversal_upload_partial = false;
        }
        let to_ms = unix_ms();
        let window_ms = match self.mode {
            Mode::Full => FULL_WINDOW_MS,
            Mode::Live | Mode::Disabled => LIVE_WINDOW_MS,
        };
        let query = UsageQuery {
            from_ms: to_ms.saturating_sub(window_ms),
            to_ms,
            group_by: "harness".to_owned(),
            offset: self.offset,
            limit: MAX_EVENTS as u32,
            ..UsageQuery::default()
        };
        self.read_in_flight = Some(InFlightRead {
            generation: self.generation,
            revision,
            mode: self.mode,
        });
        Some(SpendWork::Read(query))
    }

    pub fn read(
        &mut self,
        report: Option<UsageReport>,
        machine: &str,
        listed: impl Fn(&SessionId) -> bool,
        now: Duration,
    ) {
        let Some(in_flight) = self.read_in_flight.take() else {
            return;
        };
        if self.generation != in_flight.generation
            || self.revision.as_ref() != Some(&in_flight.revision)
        {
            return;
        }
        let Some(report) = report else {
            self.next_at = now + RETRY_INTERVAL;
            return;
        };

        if !report.enabled {
            let request = build_upload(&report, machine, &self.workspaces, &listed, true);
            self.pending = Some(PendingUpload {
                generation: in_flight.generation,
                revision: in_flight.revision,
                request,
                outcome: Outcome::Disabled,
            });
            return;
        }

        if in_flight.mode == Mode::Disabled {
            self.mode = Mode::Full;
            self.offset = 0;
            self.full_repeat_at = None;
            self.next_at = now;
            self.traversal_report_partial = false;
            self.traversal_upload_partial = false;
            return;
        }

        let advance = if report.more {
            (report.events.len() as u32).max(1)
        } else {
            0
        };
        let carried_partial = self.traversal_upload_partial;
        let (request, upload_partial) = build_upload_with_partial(
            &report,
            machine,
            &self.workspaces,
            &listed,
            false,
            carried_partial,
        );
        let report_partial = self.traversal_report_partial || report.partial;
        self.pending = Some(PendingUpload {
            generation: in_flight.generation,
            revision: in_flight.revision,
            request,
            outcome: Outcome::Page {
                mode: in_flight.mode,
                more: report.more,
                advance,
                report_partial,
                upload_partial,
            },
        });
    }

    pub fn done(&mut self, ok: bool, now: Duration) {
        let Some(in_flight) = self.upload_in_flight.take() else {
            return;
        };
        if self.generation != in_flight.generation
            || self.revision.as_ref() != Some(&in_flight.revision)
        {
            return;
        }
        if !ok {
            self.next_at = now + RETRY_INTERVAL;
            return;
        }
        self.apply_outcome(in_flight.outcome, now);
    }

    fn apply_outcome(&mut self, outcome: Outcome, now: Duration) {
        match outcome {
            Outcome::Disabled => {
                self.mode = Mode::Disabled;
                self.offset = 0;
                self.full_repeat_at = None;
                self.next_at = now + LIVE_INTERVAL;
                self.traversal_report_partial = false;
                self.traversal_upload_partial = false;
            }
            Outcome::Page {
                mode,
                more,
                advance,
                report_partial,
                upload_partial,
            } => {
                self.traversal_report_partial = report_partial;
                self.traversal_upload_partial = upload_partial;
                if more {
                    self.mode = mode;
                    self.offset = self.offset.saturating_add(advance);
                    self.next_at = now + PAGE_INTERVAL;
                } else {
                    self.offset = 0;
                    self.traversal_report_partial = false;
                    self.traversal_upload_partial = false;
                    match mode {
                        Mode::Full => {
                            self.mode = Mode::Live;
                            let repeat = if report_partial {
                                PARTIAL_FULL_REPEAT_INTERVAL
                            } else {
                                FULL_REPEAT_INTERVAL
                            };
                            self.full_repeat_at = Some(now + repeat);
                            self.next_at = now + LIVE_INTERVAL;
                        }
                        Mode::Live => {
                            self.mode = Mode::Live;
                            self.next_at = now + LIVE_INTERVAL;
                        }
                        Mode::Disabled => {
                            self.mode = Mode::Full;
                            self.full_repeat_at = None;
                            self.next_at = now;
                        }
                    }
                }
            }
        }
    }
}

fn unix_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or(0)
}

fn build_upload(
    report: &UsageReport,
    machine: &str,
    workspace_ids: &[String],
    listed: &impl Fn(&SessionId) -> bool,
    erase: bool,
) -> super::FeedRequest {
    build_upload_with_partial(report, machine, workspace_ids, listed, erase, false).0
}

fn build_upload_with_partial(
    report: &UsageReport,
    machine: &str,
    workspace_ids: &[String],
    listed: &impl Fn(&SessionId) -> bool,
    erase: bool,
    carried_partial: bool,
) -> (super::FeedRequest, bool) {
    let mut partial = carried_partial || report.partial || (!erase && report.more);
    let mut events = Vec::new();
    if !erase {
        for event in report.events.iter() {
            let Some(id) = event.session_id.as_deref() else {
                partial = true;
                continue;
            };
            if !listed(&SessionId::from_string(id)) {
                partial = true;
                continue;
            }
            if events.len() >= MAX_EVENTS {
                partial = true;
                continue;
            }
            events.push(event.clone());
        }
    }
    let mut payload = SpendUpload {
        version: 1,
        machine: machine.to_owned(),
        enabled: report.enabled,
        retention_days: report.retention_days,
        partial,
        updated_ms: report.updated_ms,
        events,
        workspace_ids: workspace_ids.to_vec(),
    };
    loop {
        let body = serde_json::to_vec(&payload).unwrap_or_default();
        if body.len() <= MAX_UPLOAD_BYTES {
            return (super::FeedRequest::Spend { body }, payload.partial);
        }
        if payload.events.pop().is_some() {
            payload.partial = true;
            continue;
        }
        if payload.workspace_ids.pop().is_some() {
            payload.partial = true;
            continue;
        }
        return (super::FeedRequest::Spend { body }, payload.partial);
    }
}

#[cfg(test)]
mod tests {
    use serde_json::Value;

    use super::*;

    fn event(id: &str, session_id: Option<&str>, machine: &str) -> UsageEvent {
        UsageEvent {
            id: id.to_owned(),
            session_id: session_id.map(str::to_owned),
            machine: machine.to_owned(),
            ..UsageEvent::default()
        }
    }

    fn upload_json(
        report: &UsageReport,
        machine: &str,
        listed: impl Fn(&SessionId) -> bool,
    ) -> Value {
        let request = build_upload(report, machine, &[], &listed, false);
        let body = match request {
            super::super::FeedRequest::Spend { body } => body,
            _ => panic!("expected spend upload"),
        };
        serde_json::from_slice(&body).unwrap()
    }

    #[test]
    fn envelope_machine_does_not_replace_event_machine() {
        let report = UsageReport {
            enabled: true,
            updated_ms: 42,
            events: vec![event("e1", Some("s1"), "01ARZ3NDEKTSV4RRFFQ69G5FAV")],
            ..UsageReport::default()
        };

        let json = upload_json(&report, "display-host", |_| true);

        assert_eq!(json["machine"], "display-host");
        assert_eq!(json["events"][0]["machine"], "01ARZ3NDEKTSV4RRFFQ69G5FAV");
        assert_eq!(json["partial"], false);
    }

    #[test]
    fn omits_private_and_unassigned_events_and_marks_partial() {
        let report = UsageReport {
            enabled: true,
            events: vec![
                event("public", Some("s-public"), "machine"),
                event("private", Some("s-private"), "machine"),
                event("unassigned", None, "machine"),
            ],
            ..UsageReport::default()
        };

        let json = upload_json(&report, "display-host", |session| {
            session.as_str() == "s-public"
        });

        assert_eq!(json["events"].as_array().unwrap().len(), 1);
        assert_eq!(json["events"][0]["id"], "public");
        assert_eq!(json["partial"], true);
    }

    #[test]
    fn marks_partial_when_event_cap_truncates() {
        let events = (0..MAX_EVENTS + 2)
            .map(|index| {
                let session = format!("s-{index}");
                event(&format!("e-{index}"), Some(&session), "machine")
            })
            .collect();
        let report = UsageReport {
            enabled: true,
            events,
            ..UsageReport::default()
        };

        let json = upload_json(&report, "display-host", |_| true);

        assert_eq!(json["events"].as_array().unwrap().len(), MAX_EVENTS);
        assert_eq!(json["partial"], true);
    }

    #[test]
    fn marks_partial_when_upload_size_truncates_events() {
        let mut large = event("large", Some("s-public"), "machine");
        large.model = Some("x".repeat(MAX_UPLOAD_BYTES));
        let report = UsageReport {
            enabled: true,
            events: vec![large],
            ..UsageReport::default()
        };

        let json = upload_json(&report, "display-host", |_| true);

        assert_eq!(json["events"].as_array().unwrap().len(), 0);
        assert_eq!(json["partial"], true);
    }

    #[test]
    fn marks_partial_when_report_more_or_earlier_pages_omitted_events() {
        let report = UsageReport {
            enabled: true,
            more: true,
            ..UsageReport::default()
        };
        let json = upload_json(&report, "display-host", |_| true);
        assert_eq!(json["partial"], true);

        let report = UsageReport {
            enabled: true,
            events: vec![event("e1", Some("s1"), "machine")],
            ..UsageReport::default()
        };
        let (_, partial) = build_upload_with_partial(
            &report,
            "display-host",
            &[],
            &|_: &SessionId| true,
            false,
            true,
        );
        assert!(partial);
    }

    #[test]
    fn partial_full_traversal_retries_in_two_minutes_and_complete_restores_six_hours() {
        let now = Duration::from_secs(10);
        let mut sync = SpendSync::default();
        sync.apply_outcome(
            Outcome::Page {
                mode: Mode::Full,
                more: false,
                advance: 0,
                report_partial: true,
                upload_partial: true,
            },
            now,
        );
        assert!(sync.mode == Mode::Live);
        assert_eq!(
            sync.full_repeat_at,
            Some(now + PARTIAL_FULL_REPEAT_INTERVAL)
        );

        sync.apply_outcome(
            Outcome::Page {
                mode: Mode::Full,
                more: false,
                advance: 0,
                report_partial: false,
                upload_partial: false,
            },
            now + PARTIAL_FULL_REPEAT_INTERVAL,
        );
        assert!(sync.mode == Mode::Live);
        assert_eq!(
            sync.full_repeat_at,
            Some(now + PARTIAL_FULL_REPEAT_INTERVAL + FULL_REPEAT_INTERVAL)
        );
    }

    #[test]
    fn traversal_partial_state_is_kept_between_pages_and_cleared_after_completion() {
        let mut sync = SpendSync::default();
        let now = Duration::from_secs(5);
        sync.apply_outcome(
            Outcome::Page {
                mode: Mode::Full,
                more: true,
                advance: 3,
                report_partial: true,
                upload_partial: true,
            },
            now,
        );
        assert!(sync.traversal_report_partial);
        assert!(sync.traversal_upload_partial);
        assert_eq!(sync.offset, 3);
        assert_eq!(sync.next_at, now + PAGE_INTERVAL);
        assert!(sync.full_repeat_at.is_none());

        sync.apply_outcome(
            Outcome::Page {
                mode: Mode::Full,
                more: false,
                advance: 0,
                report_partial: true,
                upload_partial: true,
            },
            now + PAGE_INTERVAL,
        );
        assert!(!sync.traversal_report_partial);
        assert!(!sync.traversal_upload_partial);
        assert_eq!(sync.offset, 0);
        assert!(sync.mode == Mode::Live);
        assert_eq!(
            sync.full_repeat_at,
            Some(now + PAGE_INTERVAL + PARTIAL_FULL_REPEAT_INTERVAL)
        );
    }
}
