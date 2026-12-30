mod keys;
mod period;
pub mod view;

use session_core::client::SessionApi;
use session_core::usage::{UsageQuery, UsageReport, UsageSettings};
use std::collections::HashMap;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::Arc;

type UsageResult = Result<UsageReport, String>;
type Api = Arc<dyn SessionApi>;
type Scope = Option<String>;
type Names = HashMap<String, String>;

#[derive(Default)]
pub struct Spend {
    pub query: UsageQuery,
    pub report: Option<UsageReport>,
    pub error: Option<String>,
    pub loading: bool,
    pub period: String,
    pub selected: usize,
    pub input: Option<String>,
    pub names: Names,
    pub detail: bool,
    pub dashboard: bool,
    pub reported: bool,
    session: Scope,
    workspace: Scope,
    zone: Option<i32>,
    api: Option<Api>,
    rx: Option<Receiver<UsageResult>>,
}

impl Spend {
    pub fn new(api: Option<Api>, session: Scope, workspace: Scope, names: Names) -> Self {
        let mut spend = Self {
            query: UsageQuery::default(),
            names,
            session,
            workspace,
            api,
            dashboard: true,
            ..Self::default()
        };
        spend.query.group_by = "session".into();
        spend.query.breakdowns = true;
        spend.query.limit = 25;
        spend.set_period("7d".into(), None);
        spend.refresh();
        spend
    }

    fn start(&mut self, run: impl FnOnce(Api, UsageQuery) -> UsageResult + Send + 'static) {
        self.loading = true;
        self.error = None;
        self.report = None;
        let Some(api) = self.api.clone() else {
            self.loading = false;
            self.error = Some("usage unavailable".into());
            return;
        };
        let query = self.query.clone();
        let (tx, rx) = mpsc::channel();
        self.rx = Some(rx);
        std::thread::spawn(move || {
            let _ = tx.send(run(api, query));
        });
    }

    pub fn refresh(&mut self) {
        self.start(|api, query| api.usage(query).map_err(|e| e.to_string()));
    }

    pub fn configure(&mut self, settings: UsageSettings) {
        self.start(move |api, query| {
            api.configure_usage(settings).map_err(|e| e.to_string())?;
            api.usage(query).map_err(|e| e.to_string())
        });
    }

    pub fn poll(&mut self) -> bool {
        let Some(rx) = self.rx.as_ref() else {
            return false;
        };
        let result = match rx.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return false,
            Err(TryRecvError::Disconnected) if !self.loading => return false,
            Err(TryRecvError::Disconnected) => Err("usage disconnected".into()),
        };
        self.loading = false;
        match result {
            Ok(report) => {
                self.report = Some(report);
                self.error = None;
                true
            }
            Err(error) => {
                self.report = None;
                self.error = Some(error);
                true
            }
        }
    }

    pub fn set_period(&mut self, period: String, zone: Option<i32>) -> bool {
        match period::bounds(&period, chrono::Utc::now(), zone) {
            Ok((from_ms, to_ms, offset_minutes)) => {
                self.period = period;
                self.zone = zone;
                self.query.from_ms = from_ms;
                self.query.to_ms = to_ms;
                self.query.offset_minutes = offset_minutes;
                true
            }
            Err(error) => {
                self.error = Some(error);
                false
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use session_core::usage::{UsageEvent, UsageGroup};

    fn press(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn report(groups: &[&str], events: usize) -> UsageReport {
        UsageReport {
            groups: groups
                .iter()
                .map(|key| UsageGroup {
                    key: (*key).to_owned(),
                    ..UsageGroup::default()
                })
                .collect(),
            events: (0..events)
                .map(|index| UsageEvent {
                    id: format!("event-{index}"),
                    ..UsageEvent::default()
                })
                .collect(),
            ..UsageReport::default()
        }
    }

    #[test]
    fn initial_query_is_unscoped_seven_day_grouped_by_session() {
        let spend = Spend::new(
            None,
            Some("session-a".into()),
            Some("workspace-a".into()),
            Names::new(),
        );
        assert_eq!(spend.query.group_by, "session");
        assert_eq!(spend.period, "7d");
        assert_eq!(spend.query.limit, 25);
        assert!(spend.query.breakdowns);
        assert!(spend.dashboard);
        assert!(!spend.reported);
        assert!(!spend.detail);
        assert!(spend.query.from_ms < spend.query.to_ms);
        assert!(spend.query.session_id.is_none());
        assert!(spend.query.workspace_id.is_none());
        assert_eq!(spend.session.as_deref(), Some("session-a"));
        assert_eq!(spend.workspace.as_deref(), Some("workspace-a"));
    }

    #[test]
    fn drilling_keeps_originals_and_scope_keys_apply_them_exclusively() {
        let mut spend = Spend::new(
            None,
            Some("session-a".into()),
            Some("workspace-a".into()),
            Names::new(),
        );

        spend.report = Some(report(&["session-b"], 0));
        spend.query.group_by = "session".into();
        spend.selected = 0;
        assert!(!spend.key(press(KeyCode::Enter)));
        assert_eq!(spend.query.session_id.as_deref(), Some("session-b"));
        assert_eq!(spend.session.as_deref(), Some("session-a"));
        assert_eq!(spend.query.group_by, "run");

        spend.report = Some(report(&["workspace-b"], 0));
        spend.query.group_by = "workspace".into();
        spend.selected = 0;
        assert!(!spend.key(press(KeyCode::Enter)));
        assert_eq!(spend.query.workspace_id.as_deref(), Some("workspace-b"));
        assert_eq!(spend.workspace.as_deref(), Some("workspace-a"));

        spend.query.group_by = "provider".into();
        spend.query.workspace_id = Some("workspace-b".into());
        assert!(!spend.key(press(KeyCode::Char('s'))));
        assert_eq!(spend.query.session_id.as_deref(), Some("session-a"));
        assert_eq!(spend.query.workspace_id, None);
        assert_eq!(spend.session.as_deref(), Some("session-a"));
        assert_eq!(spend.workspace.as_deref(), Some("workspace-a"));

        spend.query.group_by = "model".into();
        spend.query.session_id = Some("session-b".into());
        assert!(!spend.key(press(KeyCode::Char('w'))));
        assert_eq!(spend.query.workspace_id.as_deref(), Some("workspace-a"));
        assert_eq!(spend.query.session_id, None);
        assert_eq!(spend.session.as_deref(), Some("session-a"));
        assert_eq!(spend.workspace.as_deref(), Some("workspace-a"));
    }

    #[test]
    fn all_key_clears_every_filter_and_restores_period() {
        let mut spend = Spend::new(
            None,
            Some("session-a".into()),
            Some("workspace-a".into()),
            Names::new(),
        );
        let custom = "2026-01-01..2026-01-07".to_string();
        assert!(spend.set_period(custom.clone(), None));
        let (from, to) = (spend.query.from_ms, spend.query.to_ms);

        spend.query.session_id = Some("session-b".into());
        spend.query.workspace_id = Some("workspace-b".into());
        spend.query.machine = Some("machine".into());
        spend.query.harness = Some("harness".into());
        spend.query.provider = Some("provider".into());
        spend.query.model = Some("model".into());
        spend.query.effort = Some("high".into());
        spend.query.status = Some("success".into());
        spend.query.run_id = Some("run-a".into());
        spend.query.delegated = Some(true);
        spend.query.group_by = "run".into();
        spend.query.from_ms = from.saturating_sub(86_400_000);
        spend.query.to_ms = to.saturating_add(86_400_000);
        spend.detail = true;
        spend.query.offset = 25;
        spend.selected = 4;

        assert!(!spend.key(press(KeyCode::Char('a'))));
        assert_eq!(spend.period, custom);
        assert_eq!((spend.query.from_ms, spend.query.to_ms), (from, to));
        assert_eq!(spend.query.group_by, "run");
        assert!(spend.query.session_id.is_none());
        assert!(spend.query.workspace_id.is_none());
        assert!(spend.query.machine.is_none());
        assert!(spend.query.harness.is_none());
        assert!(spend.query.provider.is_none());
        assert!(spend.query.model.is_none());
        assert!(spend.query.effort.is_none());
        assert!(spend.query.status.is_none());
        assert!(spend.query.run_id.is_none());
        assert!(spend.query.delegated.is_none());
        assert_eq!(spend.query.offset, 0);
        assert_eq!(spend.selected, 0);
        assert!(!spend.detail);
        assert_eq!(spend.session.as_deref(), Some("session-a"));
        assert_eq!(spend.workspace.as_deref(), Some("workspace-a"));
    }

    #[test]
    fn escape_clears_filters_then_closes_on_second_press() {
        let mut spend = Spend::new(
            None,
            Some("session-a".into()),
            Some("workspace-a".into()),
            Names::new(),
        );
        assert!(spend.set_period("2026-01-01..2026-01-07".into(), None));
        let bounds = (spend.query.from_ms, spend.query.to_ms);
        spend.query.run_id = Some("run-a".into());
        spend.detail = true;

        assert!(!spend.key(press(KeyCode::Esc)));
        assert!(spend.query.run_id.is_none());
        assert!(!spend.detail);
        assert_eq!((spend.query.from_ms, spend.query.to_ms), bounds);
        assert_eq!(spend.session.as_deref(), Some("session-a"));
        assert_eq!(spend.workspace.as_deref(), Some("workspace-a"));

        assert!(spend.key(press(KeyCode::Esc)));
    }

    #[test]
    fn detail_selection_uses_event_count() {
        let mut spend = Spend::new(None, None, None, Names::new());
        spend.detail = true;
        spend.report = Some(report(&["one", "two"], 3));
        spend.selected = 0;

        for _ in 0..4 {
            spend.key(press(KeyCode::Down));
        }
        assert_eq!(spend.selected, 2);
        spend.key(press(KeyCode::Up));
        assert_eq!(spend.selected, 1);

        spend.detail = false;
        spend.selected = 0;
        for _ in 0..4 {
            spend.key(press(KeyCode::Down));
        }
        assert_eq!(spend.selected, 1);
    }

    #[test]
    fn erase_and_retention_settings_match_storage_constraints() {
        assert_eq!(
            super::keys::privacy_settings("ERASE"),
            Ok(UsageSettings {
                enabled: false,
                retention_days: 1,
            })
        );
        assert_eq!(
            super::keys::privacy_settings("30"),
            Ok(UsageSettings {
                enabled: true,
                retention_days: 30,
            })
        );
        assert!(super::keys::privacy_settings("0").is_err());
        assert!(super::keys::privacy_settings("366").is_err());

        let mut spend = Spend::new(None, None, None, Names::new());
        spend.key(press(KeyCode::Char('p')));
        for character in "ERASE".chars() {
            spend.key(press(KeyCode::Char(character)));
        }
        assert!(!spend.key(press(KeyCode::Enter)));
        assert!(spend.input.is_none());
        assert_eq!(spend.error.as_deref(), Some("usage unavailable"));
    }

    #[test]
    fn dashboard_and_metric_keys_toggle_without_losing_scope() {
        let mut spend = Spend::new(
            None,
            Some("session-a".into()),
            Some("workspace-a".into()),
            Names::new(),
        );
        assert!(spend.set_period("2026-01-01..2026-01-07".into(), Some(60)));
        let bounds = (
            spend.query.from_ms,
            spend.query.to_ms,
            spend.query.offset_minutes,
        );
        spend.query.session_id = Some("session-b".into());
        spend.query.workspace_id = Some("workspace-b".into());
        spend.query.provider = Some("provider-a".into());
        spend.query.group_by = "provider".into();
        spend.query.offset = 25;
        spend.detail = true;
        spend.selected = 2;

        assert!(!spend.key(press(KeyCode::Char('d'))));
        assert!(!spend.dashboard);
        assert!(spend.detail);
        assert!(!spend.reported);
        let after = (
            spend.query.from_ms,
            spend.query.to_ms,
            spend.query.offset_minutes,
        );
        assert_eq!(after, bounds);
        assert_eq!(spend.period, "2026-01-01..2026-01-07");
        assert_eq!(spend.query.group_by, "provider");
        assert_eq!(spend.query.session_id.as_deref(), Some("session-b"));
        assert_eq!(spend.query.workspace_id.as_deref(), Some("workspace-b"));
        assert_eq!(spend.query.provider.as_deref(), Some("provider-a"));
        assert_eq!(spend.query.offset, 25);
        assert_eq!(spend.selected, 2);
        assert_eq!(spend.session.as_deref(), Some("session-a"));
        assert_eq!(spend.workspace.as_deref(), Some("workspace-a"));

        assert!(!spend.key(press(KeyCode::Char('m'))));
        assert!(!spend.reported);
        assert!(spend.detail);

        assert!(!spend.key(press(KeyCode::Char('d'))));
        assert!(spend.dashboard);
        assert!(spend.detail);
        assert_eq!(spend.query.session_id.as_deref(), Some("session-b"));
        assert_eq!(spend.query.group_by, "provider");

        assert!(!spend.key(press(KeyCode::Char('m'))));
        assert!(spend.reported);
        assert_eq!(spend.query.offset, 25);
        assert!(!spend.key(press(KeyCode::Char('m'))));
        assert!(!spend.reported);
    }

    #[test]
    fn dashboard_supports_period_keys_custom_ranges_and_timezone() {
        let mut spend = Spend::new(None, None, None, Names::new());
        assert!(spend.dashboard);

        assert!(!spend.key(press(KeyCode::Char('1'))));
        assert_eq!(spend.period, "today");
        assert!(spend.dashboard);
        assert!(!spend.key(press(KeyCode::Char('2'))));
        assert_eq!(spend.period, "7d");
        assert!(!spend.key(press(KeyCode::Char('3'))));
        assert_eq!(spend.period, "month");
        assert!(spend.dashboard);

        assert!(!spend.key(press(KeyCode::Char('/'))));
        for character in "2026-01-01..2026-01-07".chars() {
            assert!(!spend.key(press(KeyCode::Char(character))));
        }
        assert!(!spend.key(press(KeyCode::Enter)));
        assert_eq!(spend.period, "2026-01-01..2026-01-07");
        assert!(spend.dashboard);
        assert!(spend.query.from_ms < spend.query.to_ms);

        assert!(!spend.key(press(KeyCode::Char('z'))));
        for character in "-120".chars() {
            assert!(!spend.key(press(KeyCode::Char(character))));
        }
        assert!(!spend.key(press(KeyCode::Enter)));
        assert_eq!(spend.zone, Some(-120));
        assert_eq!(spend.query.offset_minutes, -120);
        assert_eq!(spend.period, "2026-01-01..2026-01-07");
        assert!(spend.query.from_ms < spend.query.to_ms);
        assert!(spend.dashboard);
    }

    #[test]
    fn grouping_scrolling_and_drill_still_work_on_dashboard() {
        let mut spend = Spend::new(None, None, None, Names::new());
        assert_eq!(spend.query.group_by, "session");

        assert!(spend.dashboard);
        assert!(!spend.key(press(KeyCode::Right)));
        assert!(!spend.dashboard);
        assert_eq!(spend.query.group_by, "provider");

        spend.dashboard = true;
        assert!(!spend.key(press(KeyCode::Left)));
        assert!(!spend.dashboard);
        assert_eq!(spend.query.group_by, "session");

        spend.report = Some(report(&["one", "two"], 3));
        spend.selected = 0;
        spend.dashboard = true;
        assert!(!spend.key(press(KeyCode::Down)));
        assert!(!spend.dashboard);
        assert_eq!(spend.selected, 1);

        spend.dashboard = true;
        assert!(!spend.key(press(KeyCode::Up)));
        assert!(!spend.dashboard);
        assert_eq!(spend.selected, 0);

        spend.dashboard = true;
        assert!(!spend.key(press(KeyCode::Enter)));
        assert!(!spend.dashboard);
        assert_eq!(spend.query.session_id.as_deref(), Some("one"));
        assert_eq!(spend.query.group_by, "run");
        assert!(!spend.detail);
        assert!(!spend.dashboard);
    }

    #[test]
    fn paging_switches_from_dashboard_to_details() {
        let mut spend = Spend::new(None, None, None, Names::new());
        let mut first = report(&["one"], 0);
        first.more = true;
        spend.report = Some(first);
        spend.query.offset = 0;

        assert!(!spend.key(press(KeyCode::Char(']'))));
        assert!(!spend.dashboard);
        assert_eq!(spend.query.offset, 25);

        spend.dashboard = true;
        spend.report = Some(report(&["one"], 0));
        spend.query.offset = 25;
        assert!(!spend.key(press(KeyCode::Char('['))));
        assert!(!spend.dashboard);
        assert_eq!(spend.query.offset, 0);

        spend.dashboard = true;
        spend.report = None;
        assert!(!spend.key(press(KeyCode::Char('['))));
        assert!(!spend.dashboard);
        assert_eq!(spend.query.offset, 0);
    }

    #[test]
    fn dashboard_shortcuts_ignore_input_mode() {
        let mut spend = Spend::new(None, None, None, Names::new());
        assert!(!spend.key(press(KeyCode::Char('z'))));
        assert_eq!(spend.input.as_deref(), Some("z"));
        assert!(!spend.key(press(KeyCode::Char('d'))));
        assert!(!spend.key(press(KeyCode::Char('m'))));
        assert!(!spend.key(press(KeyCode::Char(']'))));
        assert_eq!(spend.input.as_deref(), Some("zdm]"));
        assert!(spend.dashboard);
        assert!(!spend.reported);
        assert_eq!(spend.query.offset, 0);

        assert!(!spend.key(press(KeyCode::Esc)));
        assert!(spend.input.is_none());
        assert!(spend.dashboard);
        assert!(!spend.reported);
    }
}
