//! Opt-in anonymous product usage statistics for the Rakumux TUI.
//!
//! Privacy and consent guarantees:
//! - Strictly off until the user explicitly opts in (`AppMode::UsageOffer` `y`,
//!   Settings → Usage statistics, or `rakumux usage-stats on`).
//! - Suppressed (no offer, zero network traffic) when `DO_NOT_TRACK` is set and
//!   not `"0"`, `RAKUMUX_USAGE_STATS=0`, `CI` is set, or the TUI is not on a TTY.
//! - Turning usage statistics off deletes `install_id` and clears all queued
//!   events and pending CLI counts.
//! - Only allow-listed enum/integer/version properties are ever constructed.
//! - Only the TUI sends network traffic (PostHog `/batch/`); the CLI only updates
//!   local `cli_counts` when consent is already granted.

pub mod events;
pub mod screen;
pub mod sink;
pub mod state;

use std::collections::{BTreeMap, HashSet};
use std::ffi::OsString;
use std::io::IsTerminal;
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::{DateTime, Local, Utc};
use session_core::paths::Layout;

use crate::escape_time::Link;
use crate::help::KeyAction;
use crate::layout::SessionLayout;

#[cfg(test)]
pub use events::MAX_QUEUE_LEN;
pub use events::{
    ActionVia, ActiveDayProps, AgentKindBucket, AppStartedProps, Feature, Queue, UsageEvent,
    WidthClass, MAX_BATCH_EVENTS,
};
pub use screen::{derive_screen, Screen};
#[cfg(test)]
pub use sink::NoopUsageSink;
pub use sink::{PostHogUsageSink, UsageSink, FLUSH_TIMEOUT, QUIT_FLUSH_TIMEOUT};
pub use state::{Consent, UsageState, UsageStore};

/// Periodic background flush cadence.
pub const FLUSH_INTERVAL: Duration = Duration::from_secs(60);
/// Minimum dwell time before emitting a `screen_viewed` event.
pub const SCREEN_DEBOUNCE: Duration = Duration::from_secs(1);

/// Environment signals affecting usage statistics suppression and metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsageEnv {
    /// `DO_NOT_TRACK` is set, non-empty, and not `"0"`.
    pub do_not_track: bool,
    /// `RAKUMUX_USAGE_STATS` is `"0"` (or `"false"` / `"off"` / `"no"`).
    pub env_disabled: bool,
    /// `CI` is set and non-empty.
    pub ci: bool,
    /// Both stdin and stdout are attached to a terminal.
    pub is_tty: bool,
    /// Running inside an SSH session (`SSH_CONNECTION`, `SSH_CLIENT`, or `SSH_TTY`).
    pub over_ssh: bool,
}

impl UsageEnv {
    pub fn from_env() -> Self {
        let is_tty = std::io::stdin().is_terminal() && std::io::stdout().is_terminal();
        Self::from_lookup(|name| std::env::var_os(name), is_tty)
    }

    pub fn from_lookup(var: impl Fn(&str) -> Option<OsString>, is_tty: bool) -> Self {
        let str_var = |name: &str| {
            var(name)
                .and_then(|v| v.into_string().ok())
                .map(|s| s.trim().to_string())
        };
        let do_not_track = str_var("DO_NOT_TRACK").is_some_and(|v| !v.is_empty() && v != "0");
        let env_disabled = str_var("RAKUMUX_USAGE_STATS").is_some_and(|v| {
            matches!(
                v.to_ascii_lowercase().as_str(),
                "0" | "false" | "off" | "no"
            )
        });
        let ci = var("CI").is_some_and(|v| !v.is_empty());
        let over_ssh = Link::from_env(&var) == Link::Remote;
        Self {
            do_not_track,
            env_disabled,
            ci,
            is_tty,
            over_ssh,
        }
    }

    /// Suppressed by an environment variable (`DO_NOT_TRACK`, `RAKUMUX_USAGE_STATS=0`, `CI`).
    pub fn env_suppressed(&self) -> bool {
        self.do_not_track || self.env_disabled || self.ci
    }

    /// Suppressed for TUI offer and network transport (env vars or non-TTY).
    pub fn suppressed(&self) -> bool {
        self.env_suppressed() || !self.is_tty
    }

    /// Human-readable reason for suppression, if any (environment overrides first).
    pub fn suppress_reason(&self) -> Option<&'static str> {
        if self.do_not_track {
            Some("DO_NOT_TRACK")
        } else if self.env_disabled {
            Some("RAKUMUX_USAGE_STATS=0")
        } else if self.ci {
            Some("CI")
        } else if !self.is_tty {
            Some("non-TTY")
        } else {
            None
        }
    }

    /// Environment-only suppression reason (for CLI status/show where pipes are normal).
    pub fn env_suppress_reason(&self) -> Option<&'static str> {
        if self.do_not_track {
            Some("DO_NOT_TRACK")
        } else if self.env_disabled {
            Some("RAKUMUX_USAGE_STATS=0")
        } else if self.ci {
            Some("CI")
        } else {
            None
        }
    }

    /// Non-TTY default for existing TUI unit tests so the opt-in dialog does not
    /// open unexpectedly in unrelated tests.
    #[cfg(test)]
    pub fn disabled_for_tests() -> Self {
        Self {
            do_not_track: false,
            env_disabled: false,
            ci: false,
            is_tty: false,
            over_ssh: false,
        }
    }

    /// Interactive TTY environment with no suppressions, for usage-stats tests.
    #[cfg(test)]
    pub fn interactive_for_tests() -> Self {
        Self {
            do_not_track: false,
            env_disabled: false,
            ci: false,
            is_tty: true,
            over_ssh: false,
        }
    }
}

/// Current local calendar day (`YYYY-MM-DD`).
pub fn local_day_now() -> String {
    Local::now().format("%Y-%m-%d").to_string()
}

/// Record one CLI subcommand invocation locally if consent is granted and not
/// suppressed by environment. Makes zero network calls and ignores I/O errors.
pub fn record_cli_command(layout: &Layout, command: &'static str) {
    let env = UsageEnv::from_env();
    if env.env_suppressed() {
        return;
    }
    let store = UsageStore::for_layout(layout);
    let _ = store.record_cli_command(&local_day_now(), command);
}

/// Payload prepared for a background flush job.
pub struct FlushBatch {
    pub sink: Arc<dyn UsageSink>,
    pub store: Option<UsageStore>,
    pub install_id: String,
    pub events: Vec<UsageEvent>,
}

/// Stateful usage tracker owned by `App`.
pub struct UsageTracker {
    store: Option<UsageStore>,
    sink: Arc<dyn UsageSink>,
    env: UsageEnv,
    state: UsageState,
    queue: Queue,
    app_started_recorded: bool,
    first_run_for_session: bool,
    last_active_day: Option<String>,
    features_today: HashSet<(String, Feature)>,
    last_emitted_screen: Option<Screen>,
    pending_screen: Option<(Screen, SessionLayout, Instant)>,
    last_flush: Instant,
    flushing: bool,
}

impl UsageTracker {
    pub fn new(paths: Option<&Layout>, sink: Arc<dyn UsageSink>, env: UsageEnv) -> Self {
        let store = paths.map(UsageStore::for_layout);
        let state = store
            .as_ref()
            .and_then(|store| store.load().ok())
            .unwrap_or_default();
        let mut queue = Queue::default();
        if state.is_granted() && !env.suppressed() {
            queue.extend(state.queued_events.iter().cloned());
        }
        Self {
            store,
            sink,
            env,
            state,
            queue,
            app_started_recorded: false,
            first_run_for_session: false,
            last_active_day: None,
            features_today: HashSet::new(),
            last_emitted_screen: None,
            pending_screen: None,
            last_flush: Instant::now(),
            flushing: false,
        }
    }

    pub fn env(&self) -> &UsageEnv {
        &self.env
    }

    pub fn state(&self) -> &UsageState {
        &self.state
    }

    /// Whether the user has opted in and the environment allows collection.
    pub fn is_active(&self) -> bool {
        !self.env.suppressed() && self.state.is_granted()
    }

    /// Whether the ask-once opt-in dialog should be offered on this startup.
    pub fn should_offer(&self) -> bool {
        !self.env.suppressed() && self.state.consent.is_none()
    }

    #[cfg(test)]
    pub fn queued_events(&self) -> Vec<UsageEvent> {
        self.queue.snapshot()
    }

    /// Turn usage statistics on, creating an `install_id` if absent and saving
    /// `usage-stats.json` atomically with mode `0600`.
    pub fn enable(&mut self, now: DateTime<Utc>) -> anyhow::Result<bool> {
        let now_str = now.to_rfc3339();
        let (state, first_run) = match &self.store {
            Some(store) => store.grant_consent(&now_str)?,
            None => {
                let mut state = self.state.clone();
                state.consent = Some(Consent::Granted);
                if state.install_id.is_none() {
                    state.install_id = Some(session_core::remote::generate_token()?);
                }
                let first_run = state.first_run_at.is_none();
                if first_run {
                    state.first_run_at = Some(now_str);
                }
                (state, first_run)
            }
        };
        self.state = state;
        self.first_run_for_session = first_run;
        Ok(first_run)
    }

    /// Turn usage statistics off: deletes `install_id`, clears all queued events
    /// and CLI counts in memory and on disk.
    pub fn disable(&mut self) -> anyhow::Result<()> {
        let state = match &self.store {
            Some(store) => store.decline_consent()?,
            None => UsageState {
                consent: Some(Consent::Declined),
                install_id: None,
                first_run_at: self.state.first_run_at.clone(),
                cli_counts: BTreeMap::new(),
                queued_events: Vec::new(),
            },
        };
        self.state = state;
        self.queue.clear();
        self.pending_screen = None;
        self.last_emitted_screen = None;
        Ok(())
    }

    /// Drain pending `cli_counts` from `usage-stats.json` into `cli_daily` events.
    pub fn absorb_cli_counts(&mut self, now: DateTime<Utc>) {
        if !self.is_active() {
            return;
        }
        let Some(store) = &self.store else {
            return;
        };
        let Ok(counts_by_day) = store.drain_cli_counts() else {
            return;
        };
        for (day, counts) in counts_by_day {
            if let Some(event) = UsageEvent::cli_daily(day, &counts, now) {
                self.queue.push(event);
            }
        }
        self.state.cli_counts.clear();
    }

    /// Record `app_started` at most once per TUI run.
    pub fn record_app_started(&mut self, mut props: AppStartedProps, now: DateTime<Utc>) {
        if !self.is_active() || self.app_started_recorded {
            return;
        }
        if self.first_run_for_session {
            props.first_run = true;
        }
        self.app_started_recorded = true;
        self.queue.push(UsageEvent::app_started(props, now));
    }

    /// Record `active_day` at most once per local calendar day.
    pub fn record_active_day(
        &mut self,
        props: ActiveDayProps,
        local_day: &str,
        now: DateTime<Utc>,
    ) {
        if !self.is_active() {
            return;
        }
        if self.last_active_day.as_deref() == Some(local_day) {
            return;
        }
        self.last_active_day = Some(local_day.to_string());
        self.queue.push(UsageEvent::active_day(props, now));
    }

    /// Record `action_used`.
    pub fn record_action(&mut self, action: KeyAction, via: ActionVia, now: DateTime<Utc>) {
        if !self.is_active() {
            return;
        }
        self.queue.push(UsageEvent::action_used(action, via, now));
    }

    /// Record `feature_used` once per local calendar day per feature.
    pub fn record_feature(&mut self, feature: Feature, local_day: &str, now: DateTime<Utc>) {
        if !self.is_active() {
            return;
        }
        // Keep only the current day's dedup entries so memory stays tiny over multi-day runs.
        if self
            .features_today
            .iter()
            .next()
            .is_some_and(|(day, _)| day != local_day)
        {
            self.features_today.retain(|(day, _)| day == local_day);
        }
        if self.features_today.insert((local_day.to_string(), feature)) {
            self.queue.push(UsageEvent::feature_used(feature, now));
        }
    }

    /// Sample the current screen for debounced `screen_viewed` emission.
    pub fn sample_screen(
        &mut self,
        screen: Option<Screen>,
        layout: SessionLayout,
        now_mono: Instant,
        now_utc: DateTime<Utc>,
    ) {
        if !self.is_active() {
            self.pending_screen = None;
            return;
        }
        let Some(screen) = screen else {
            self.pending_screen = None;
            return;
        };
        if self.last_emitted_screen == Some(screen) {
            self.pending_screen = None;
            return;
        }
        match self.pending_screen {
            Some((pending, _, since)) if pending == screen => {
                if now_mono.duration_since(since) >= SCREEN_DEBOUNCE {
                    self.pending_screen = None;
                    self.last_emitted_screen = Some(screen);
                    self.queue
                        .push(UsageEvent::screen_viewed(screen, layout, now_utc));
                }
            }
            _ => {
                self.pending_screen = Some((screen, layout, now_mono));
            }
        }
    }

    /// Check debounce timer on tick without changing the sampled screen.
    pub fn flush_debounced_screen(&mut self, now_mono: Instant, now_utc: DateTime<Utc>) {
        if !self.is_active() {
            self.pending_screen = None;
            return;
        }
        if let Some((screen, layout, since)) = self.pending_screen {
            if now_mono.duration_since(since) >= SCREEN_DEBOUNCE {
                self.pending_screen = None;
                if self.last_emitted_screen != Some(screen) {
                    self.last_emitted_screen = Some(screen);
                    self.queue
                        .push(UsageEvent::screen_viewed(screen, layout, now_utc));
                }
            }
        }
    }

    /// Whether a periodic 60 s flush is due.
    pub fn flush_due(&self, now_mono: Instant) -> bool {
        !self.flushing
            && self.is_active()
            && now_mono.duration_since(self.last_flush) >= FLUSH_INTERVAL
    }

    /// Prepare a batch for background flushing (periodic 60 s flush).
    /// Also drains any newly recorded `cli_counts` from disk and respects
    /// external opt-outs (`rakumux usage-stats off`).
    pub fn begin_flush(&mut self, now_mono: Instant, now_utc: DateTime<Utc>) -> Option<FlushBatch> {
        self.last_flush = now_mono;
        if self.flushing || !self.is_active() {
            return None;
        }
        // Re-check disk consent in case the user ran `rakumux usage-stats off` externally.
        if let Some(store) = &self.store {
            if let Ok(disk) = store.load() {
                if !disk.is_granted() {
                    self.state = disk;
                    self.queue.clear();
                    return None;
                }
            }
        }
        self.absorb_cli_counts(now_utc);
        if self.queue.is_empty() {
            return None;
        }
        if !self.sink.is_enabled() {
            // No API key configured: persist bounded queue for `rakumux usage-stats show`
            // and make zero network calls.
            if let Some(store) = &self.store {
                let _ = store.store_queued_events(self.queue.snapshot());
            }
            return None;
        }
        let install_id = self.state.install_id.clone()?;
        let events = self.queue.drain_batch(MAX_BATCH_EVENTS, now_utc);
        if events.is_empty() {
            return None;
        }
        if let Some(store) = &self.store {
            let _ = store.drain_queued_events();
        }
        self.flushing = true;
        Some(FlushBatch {
            sink: Arc::clone(&self.sink),
            store: self.store.clone(),
            install_id,
            events,
        })
    }

    /// Mark an in-flight background flush complete.
    pub fn finish_flush(&mut self) {
        self.flushing = false;
    }

    /// Best-effort synchronous flush on TUI quit with a 2 s wall-clock cap.
    pub fn flush_on_quit(&mut self, now_mono: Instant, now_utc: DateTime<Utc>) {
        self.flush_debounced_screen(now_mono, now_utc);
        if !self.is_active() {
            return;
        }
        if let Some(store) = &self.store {
            if let Ok(disk) = store.load() {
                if !disk.is_granted() {
                    self.state = disk;
                    self.queue.clear();
                    return;
                }
            }
        }
        self.absorb_cli_counts(now_utc);
        if self.queue.is_empty() {
            return;
        }
        if !self.sink.is_enabled() {
            if let Some(store) = &self.store {
                let _ = store.store_queued_events(self.queue.snapshot());
            }
            return;
        }
        let Some(install_id) = self.state.install_id.clone() else {
            return;
        };
        let events = self.queue.drain_batch(MAX_BATCH_EVENTS, now_utc);
        if events.is_empty() {
            return;
        }
        if let Some(store) = &self.store {
            let _ = store.drain_queued_events();
        }
        let _ = self
            .sink
            .send_batch(&install_id, &events, QUIT_FLUSH_TIMEOUT);
    }
}

/// Execute a prepared [`FlushBatch`] off the UI thread (silent drop on failure).
pub fn execute_flush_batch(batch: FlushBatch) {
    // Re-check disk consent right before network I/O.
    if let Some(store) = &batch.store {
        if let Ok(disk) = store.load() {
            if !disk.is_granted() {
                return;
            }
        }
    }
    let _ = batch
        .sink
        .send_batch(&batch.install_id, &batch.events, FLUSH_TIMEOUT);
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::thread;

    use super::*;

    #[test]
    fn env_suppression_rules_respect_dnt_env_ci_and_tty() {
        let lookup = |pairs: &[(&str, &str)]| {
            let map: BTreeMap<String, OsString> = pairs
                .iter()
                .map(|(k, v)| (k.to_string(), OsString::from(v)))
                .collect();
            move |name: &str| map.get(name).cloned()
        };

        // Clean TTY: not suppressed
        let clean = UsageEnv::from_lookup(lookup(&[]), true);
        assert!(!clean.suppressed());
        assert!(!clean.env_suppressed());
        assert!(!clean.over_ssh);

        // DO_NOT_TRACK=1 suppresses; DO_NOT_TRACK=0 and empty do not
        assert!(UsageEnv::from_lookup(lookup(&[("DO_NOT_TRACK", "1")]), true).suppressed());
        assert!(UsageEnv::from_lookup(lookup(&[("DO_NOT_TRACK", "true")]), true).suppressed());
        assert!(!UsageEnv::from_lookup(lookup(&[("DO_NOT_TRACK", "0")]), true).suppressed());
        assert!(!UsageEnv::from_lookup(lookup(&[("DO_NOT_TRACK", "")]), true).suppressed());

        // RAKUMUX_USAGE_STATS=0 suppresses
        assert!(UsageEnv::from_lookup(lookup(&[("RAKUMUX_USAGE_STATS", "0")]), true).suppressed());
        assert!(!UsageEnv::from_lookup(lookup(&[("RAKUMUX_USAGE_STATS", "1")]), true).suppressed());

        // CI set suppresses
        assert!(UsageEnv::from_lookup(lookup(&[("CI", "true")]), true).suppressed());
        assert!(UsageEnv::from_lookup(lookup(&[("CI", "1")]), true).suppressed());
        assert!(!UsageEnv::from_lookup(lookup(&[("CI", "")]), true).suppressed());

        // Non-TTY suppresses TUI offer/transport, not env_suppressed
        let non_tty = UsageEnv::from_lookup(lookup(&[]), false);
        assert!(non_tty.suppressed());
        assert!(!non_tty.env_suppressed());

        // SSH detection
        assert!(UsageEnv::from_lookup(lookup(&[("SSH_CONNECTION", "1 2 3 4")]), true).over_ssh);
    }

    #[test]
    fn state_persists_with_0600_permissions_and_decline_wipes_install_id_and_queue() {
        let dir = tempfile::tempdir().unwrap();
        let layout = Layout::with_home(dir.path().to_path_buf());
        let store = UsageStore::for_layout(&layout);

        // Before consent: default state, no file created by CLI count attempt.
        assert_eq!(store.load().unwrap(), UsageState::default());
        assert!(!store.record_cli_command("2026-12-02", "ls").unwrap());
        assert!(!store.path().exists());

        // Grant consent: creates 0600 file with 26-char base32 install_id and first_run_at.
        let (granted, first_run) = store.grant_consent("2026-12-02T10:00:00Z").unwrap();
        assert!(first_run);
        assert_eq!(granted.consent, Some(Consent::Granted));
        let install_id = granted.install_id.clone().expect("install_id created");
        assert_eq!(install_id.len(), 26);
        assert!(install_id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || (b'2'..=b'7').contains(&b)));
        assert_eq!(
            granted.first_run_at.as_deref(),
            Some("2026-12-02T10:00:00Z")
        );

        let mode = std::fs::metadata(store.path())
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600, "usage-stats.json must be mode 0600");

        // Record CLI commands and queued events while granted.
        assert!(store.record_cli_command("2026-12-02", "ls").unwrap());
        assert!(store.record_cli_command("2026-12-02", "ls").unwrap());
        assert!(store.record_cli_command("2026-12-02", "new").unwrap());
        store
            .store_queued_events(vec![UsageEvent::feature_used(Feature::Rtop, Utc::now())])
            .unwrap();

        let loaded = store.load().unwrap();
        assert_eq!(loaded.cli_counts["2026-12-02"]["ls"], 2);
        assert_eq!(loaded.cli_counts["2026-12-02"]["new"], 1);
        assert_eq!(loaded.queued_events.len(), 1);

        // Re-granting keeps existing install_id and first_run = false.
        let (regranted, second_run) = store.grant_consent("2026-12-03T10:00:00Z").unwrap();
        assert!(!second_run);
        assert_eq!(regranted.install_id.as_deref(), Some(install_id.as_str()));

        // Declining deletes install_id, clears queued events and cli_counts.
        let declined = store.decline_consent().unwrap();
        assert_eq!(declined.consent, Some(Consent::Declined));
        assert!(declined.install_id.is_none());
        assert!(declined.cli_counts.is_empty());
        assert!(declined.queued_events.is_empty());

        let reloaded = store.load().unwrap();
        assert_eq!(reloaded.consent, Some(Consent::Declined));
        assert!(reloaded.install_id.is_none());
        assert!(reloaded.cli_counts.is_empty());
        assert!(reloaded.queued_events.is_empty());
        // CLI recording does nothing once declined.
        assert!(!store.record_cli_command("2026-12-02", "ls").unwrap());
    }

    #[test]
    fn queue_is_bounded_to_500_dropping_oldest_and_prunes_stale_events() {
        let mut queue = Queue::default();
        let now = Utc::now();
        for i in 0..(MAX_QUEUE_LEN + 25) {
            let mut event = UsageEvent::feature_used(Feature::Tabs, now);
            event.properties.insert("seq".into(), serde_json::json!(i));
            queue.push(event);
        }
        assert_eq!(queue.len(), MAX_QUEUE_LEN);
        let first = &queue.snapshot()[0];
        assert_eq!(first.properties["seq"], serde_json::json!(25));

        // Events older than 7 days are pruned before draining.
        let mut stale_queue = Queue::default();
        let old = now - chrono::Duration::days(8);
        stale_queue.push(UsageEvent::feature_used(Feature::Tabs, old));
        stale_queue.push(UsageEvent::feature_used(Feature::Rtop, now));
        let batch = stale_queue.drain_batch(10, now);
        assert_eq!(batch.len(), 1);
        assert_eq!(batch[0].properties["feature"], serde_json::json!("rtop"));
    }

    #[test]
    fn production_sink_rejects_non_https_and_missing_key_safely() {
        let no_key = PostHogUsageSink::new("https://us.i.posthog.com".into(), None);
        assert!(!no_key.is_enabled());
        assert!(no_key.send_batch(
            "abc",
            &[UsageEvent::feature_used(Feature::Tabs, Utc::now())],
            FLUSH_TIMEOUT
        ));

        let insecure = PostHogUsageSink::new("http://example.com".into(), Some("phc_test".into()));
        assert!(
            !insecure.is_enabled(),
            "production constructor must reject plain HTTP"
        );
    }

    struct LoopbackPostHog {
        host: String,
        count: Arc<AtomicUsize>,
        received: Arc<Mutex<Vec<(String, String)>>>,
        handle: thread::JoinHandle<()>,
    }

    /// Spawn a real loopback HTTP server on `127.0.0.1:0` that captures incoming
    /// POST requests and responds `200 OK`.
    fn spawn_loopback_posthog() -> LoopbackPostHog {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let addr = listener.local_addr().unwrap();
        let count = Arc::new(AtomicUsize::new(0));
        let received = Arc::new(Mutex::new(Vec::new()));
        let count_bg = Arc::clone(&count);
        let received_bg = Arc::clone(&received);

        let handle = thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(3);
            while Instant::now() < deadline {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        // The listener polls, but the request body may arrive after the headers.
                        stream.set_nonblocking(false).unwrap();
                        stream
                            .set_read_timeout(Some(Duration::from_secs(2)))
                            .unwrap();
                        let mut buf = Vec::new();
                        let mut chunk = [0u8; 4096];
                        let mut content_length: Option<usize> = None;
                        let mut header_end: Option<usize> = None;
                        loop {
                            match stream.read(&mut chunk) {
                                Ok(0) => break,
                                Ok(n) => {
                                    buf.extend_from_slice(&chunk[..n]);
                                    if header_end.is_none() {
                                        if let Some(pos) =
                                            buf.windows(4).position(|w| w == b"\r\n\r\n")
                                        {
                                            header_end = Some(pos + 4);
                                            let headers = String::from_utf8_lossy(&buf[..pos]);
                                            for line in headers.lines() {
                                                if let Some((k, v)) = line.split_once(':') {
                                                    if k.eq_ignore_ascii_case("content-length") {
                                                        content_length =
                                                            v.trim().parse::<usize>().ok();
                                                    }
                                                }
                                            }
                                        }
                                    }
                                    if let Some(end) = header_end {
                                        let need = content_length.unwrap_or(0);
                                        if buf.len() >= end + need {
                                            break;
                                        }
                                    }
                                }
                                Err(_) => break,
                            }
                        }
                        let end = header_end.unwrap_or(buf.len());
                        let header_str = String::from_utf8_lossy(&buf[..end]).to_string();
                        let request_line = header_str.lines().next().unwrap_or("").to_string();
                        let body = String::from_utf8_lossy(&buf[end..]).to_string();
                        count_bg.fetch_add(1, Ordering::SeqCst);
                        received_bg.lock().unwrap().push((request_line, body));
                        let _ = stream.write_all(
                            b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 13\r\nConnection: close\r\n\r\n{\"status\": 1}",
                        );
                        let _ = stream.flush();
                        // Stop once we received the expected batch in the consented test
                        if count_bg.load(Ordering::SeqCst) >= 1 {
                            break;
                        }
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(10));
                    }
                    Err(_) => break,
                }
            }
        });

        LoopbackPostHog {
            host: format!("http://{addr}"),
            count,
            received,
            handle,
        }
    }

    #[test]
    fn real_posthog_sink_posts_valid_batch_json_over_loopback_when_consented() {
        let server = spawn_loopback_posthog();
        let dir = tempfile::tempdir().unwrap();
        let layout = Layout::with_home(dir.path().to_path_buf());
        let sink: Arc<dyn UsageSink> = Arc::new(PostHogUsageSink::for_loopback_test(
            server.host,
            "phc_test_key_123".into(),
        ));

        let mut tracker = UsageTracker::new(Some(&layout), sink, UsageEnv::interactive_for_tests());
        let now = Utc::now();
        tracker.enable(now).unwrap();
        let install_id = tracker.state().install_id.clone().unwrap();

        // Record a CLI command via store to also exercise cli_daily flushing.
        UsageStore::for_layout(&layout)
            .record_cli_command("2026-12-02", "ls")
            .unwrap();

        tracker.record_app_started(
            AppStartedProps {
                version: "0.1.99".into(),
                daemon_version: Some("0.1.99".into()),
                os: std::env::consts::OS,
                arch: std::env::consts::ARCH,
                install_method: crate::updater::InstallMethod::Binary,
                over_ssh: false,
                width_class: WidthClass::Wide,
                first_run: true,
            },
            now,
        );
        tracker.record_action(KeyAction::NewSession, ActionVia::Key, now);
        tracker.record_feature(Feature::TerminalPanel, "2026-12-02", now);
        // Duplicate feature on same day is deduplicated.
        tracker.record_feature(Feature::TerminalPanel, "2026-12-02", now);

        tracker.flush_on_quit(Instant::now(), now);
        server.handle.join().unwrap();

        assert_eq!(server.count.load(Ordering::SeqCst), 1);
        let requests = server.received.lock().unwrap();
        assert_eq!(requests.len(), 1);
        assert!(
            requests[0].0.starts_with("POST /batch/ HTTP/1.1"),
            "unexpected request line: {}",
            requests[0].0
        );

        let payload: serde_json::Value = serde_json::from_str(&requests[0].1).unwrap();
        assert_eq!(payload["api_key"], "phc_test_key_123");
        let batch = payload["batch"].as_array().unwrap();
        // app_started, action_used, feature_used (deduped), cli_daily
        assert_eq!(batch.len(), 4, "payload: {payload}");
        for item in batch {
            assert_eq!(item["distinct_id"], install_id);
            assert!(DateTime::parse_from_rfc3339(item["timestamp"].as_str().unwrap()).is_ok());
            assert_eq!(item["properties"]["product"], "rakumux");
            assert_eq!(item["properties"]["surface"], "tui");
        }
        assert_eq!(batch[0]["event"], "app_started");
        assert_eq!(batch[0]["properties"]["first_run"], true);
        assert_eq!(batch[0]["properties"]["width_class"], "wide");
        assert_eq!(batch[1]["event"], "action_used");
        assert_eq!(batch[1]["properties"]["action"], "new_session");
        assert_eq!(batch[1]["properties"]["via"], "key");
        assert_eq!(batch[2]["event"], "feature_used");
        assert_eq!(batch[2]["properties"]["feature"], "terminal_panel");
        assert_eq!(batch[3]["event"], "cli_daily");
        assert_eq!(batch[3]["properties"]["counts"]["ls"], 1);
    }

    #[test]
    fn real_posthog_sink_sends_zero_http_requests_without_consent_or_with_dnt() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let addr = listener.local_addr().unwrap();
        let host = format!("http://{addr}");

        // Case 1: No consent yet -> zero requests.
        let dir1 = tempfile::tempdir().unwrap();
        let layout1 = Layout::with_home(dir1.path().to_path_buf());
        let sink1: Arc<dyn UsageSink> = Arc::new(PostHogUsageSink::for_loopback_test(
            host.clone(),
            "phc_test_key".into(),
        ));
        let mut unconsented =
            UsageTracker::new(Some(&layout1), sink1, UsageEnv::interactive_for_tests());
        let now = Utc::now();
        unconsented.record_action(KeyAction::Quit, ActionVia::Key, now);
        unconsented.flush_on_quit(Instant::now(), now);

        // Case 2: Consented on disk, but DO_NOT_TRACK=1 -> zero requests.
        let dir2 = tempfile::tempdir().unwrap();
        let layout2 = Layout::with_home(dir2.path().to_path_buf());
        UsageStore::for_layout(&layout2)
            .grant_consent(&now.to_rfc3339())
            .unwrap();
        let sink2: Arc<dyn UsageSink> = Arc::new(PostHogUsageSink::for_loopback_test(
            host,
            "phc_test_key".into(),
        ));
        let mut dnt_env = UsageEnv::interactive_for_tests();
        dnt_env.do_not_track = true;
        let mut dnt_tracker = UsageTracker::new(Some(&layout2), sink2, dnt_env);
        dnt_tracker.record_action(KeyAction::Quit, ActionVia::Key, now);
        dnt_tracker.flush_on_quit(Instant::now(), now);

        // Verify the loopback listener received zero connections.
        assert!(
            matches!(listener.accept(), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock),
            "expected zero HTTP requests when unconsented or DO_NOT_TRACK=1"
        );
    }
}
