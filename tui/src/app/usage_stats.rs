//! Usage statistics integration on `App`: ask-once opt-in dialog (`UsageOffer`),
//! Settings toggle, allow-listed event recording, 60 s background flush via
//! `Exec::job`, and best-effort quit flush (2 s cap).

use std::collections::{BTreeMap, HashSet};
use std::time::Instant;

use chrono::Utc;
use session_core::model::SessionStatus;

use super::runtime::AppEvent;
use super::types::{AppMode, Focus};
use super::{app_version, App};
use crate::help::KeyAction;
use crate::usage::{
    derive_screen, execute_flush_batch, local_day_now, ActionVia, ActiveDayProps, AgentKindBucket,
    AppStartedProps, Feature, WidthClass,
};

impl App {
    /// Startup: schedule the ask-once offer if no consent decision is stored
    /// and the environment allows it. Never shows on the same startup as
    /// `PhoneOffer` (waits until `check_phone_access` finishes).
    pub(super) fn init_usage_stats(&mut self) {
        self.usage_offer_pending = self.usage.should_offer();
    }

    /// Show the pending usage offer once nothing else is open and phone access
    /// has been checked without offering `PhoneOffer` on this startup.
    pub fn offer_usage_stats(&mut self) -> bool {
        if !self.usage_offer_pending
            || self.phone_enabled.is_none()
            || self.phone_offer_pending
            || self.phone_offer_shown_this_run
            || self.creating_session
            || self.awaiting_focus()
            || !matches!(self.mode, AppMode::Normal)
            || self.focus != Focus::List
        {
            return false;
        }
        if !self.usage.should_offer() {
            self.usage_offer_pending = false;
            return false;
        }
        self.usage_offer_pending = false;
        self.mode = AppMode::UsageOffer;
        true
    }

    /// User accepted the ask-once usage offer (`y` / Enter).
    pub fn accept_usage_stats(&mut self) {
        self.mode = AppMode::Normal;
        if self.usage.env().suppressed() {
            let reason = self.usage.env().suppress_reason().unwrap_or("environment");
            self.set_status(format!("Usage statistics stay off while {reason} is set."));
            return;
        }
        match self.usage.enable(Utc::now()) {
            Ok(_) => {
                self.set_status(
                    "Anonymous usage statistics are on. `rakumux usage-stats off` turns them off.",
                );
                self.record_app_started_if_ready();
                self.record_active_day_now();
                self.sample_usage_screen(Instant::now());
            }
            Err(error) => {
                self.set_status(format!(
                    "Couldn't save usage statistics preference: {error}"
                ));
            }
        }
    }

    /// User declined the ask-once usage offer (`n` / Esc / `q`).
    pub fn decline_usage_stats(&mut self) {
        self.mode = AppMode::Normal;
        if let Err(error) = self.usage.disable() {
            self.set_status(format!(
                "Couldn't save usage statistics preference: {error}"
            ));
            return;
        }
        self.set_status("Usage statistics stay off. `rakumux usage-stats on` turns them on.");
    }

    /// Toggle usage statistics from Settings (`SettingsItem::UsageStats`).
    pub fn toggle_usage_stats(&mut self) {
        if let Some(reason) = self.usage.env().env_suppress_reason() {
            self.set_status(format!("Usage statistics are turned off by {reason}."));
            return;
        }
        if self.usage.state().is_granted() {
            match self.usage.disable() {
                Ok(()) => {
                    self.set_status("Usage statistics: off (install id and queued events cleared).")
                }
                Err(error) => {
                    self.set_status(format!(
                        "Couldn't save usage statistics preference: {error}"
                    ));
                }
            }
        } else {
            match self.usage.enable(Utc::now()) {
                Ok(_) => {
                    self.usage_offer_pending = false;
                    self.set_status("Usage statistics: on.");
                    self.record_app_started_if_ready();
                    self.record_active_day_now();
                }
                Err(error) => {
                    self.set_status(format!(
                        "Couldn't save usage statistics preference: {error}"
                    ));
                }
            }
        }
    }

    /// Record `app_started` once per TUI run (called on daemon connect and when
    /// consent is granted).
    pub(super) fn record_app_started_if_ready(&mut self) {
        if !self.usage.is_active() {
            return;
        }
        let install_method = self
            .update_install_method
            .unwrap_or_else(|| self.updater.method());
        let first_run = self.usage.state().first_run_at.is_none();
        let props = AppStartedProps {
            version: app_version().to_string(),
            daemon_version: self.server_version.clone(),
            os: std::env::consts::OS,
            arch: std::env::consts::ARCH,
            install_method,
            over_ssh: self.usage.env().over_ssh,
            width_class: WidthClass::from_cols(self.area.width),
            first_run,
        };
        self.usage.record_app_started(props, Utc::now());
    }

    /// Record `active_day` once per local day using live session and folder counts
    /// already held by the TUI.
    pub(super) fn record_active_day_now(&mut self) {
        if !self.usage.is_active() {
            return;
        }
        let mut live_sessions: u32 = 0;
        let mut sessions_by_agent: BTreeMap<AgentKindBucket, u32> = BTreeMap::new();
        let mut live_scopes = HashSet::new();
        for session in self.list.every_session() {
            if session.status == SessionStatus::Live {
                live_sessions = live_sessions.saturating_add(1);
                let bucket = AgentKindBucket::from_session(session);
                *sessions_by_agent.entry(bucket).or_insert(0) += 1;
                live_scopes.insert(session.scope.clone());
            }
        }
        let folders = self.folders.known.len().max(live_scopes.len()) as u32;
        self.usage.record_active_day(
            ActiveDayProps {
                live_sessions,
                folders,
                sessions_by_agent,
            },
            &local_day_now(),
            Utc::now(),
        );
    }

    /// Record a named `KeyAction` invocation.
    pub(crate) fn record_action(&mut self, action: KeyAction, via: ActionVia) {
        self.usage.record_action(action, via, Utc::now());
    }

    /// Record first use of a product feature for the current local day.
    pub(crate) fn record_feature(&mut self, feature: Feature) {
        self.usage
            .record_feature(feature, &local_day_now(), Utc::now());
    }

    /// Sample the derived screen after every terminal event and `AppEvent`.
    pub(super) fn sample_usage_screen(&mut self, now: Instant) {
        let screen = derive_screen(self);
        let layout = self.session_layout();
        self.usage.sample_screen(screen, layout, now, Utc::now());
    }

    /// Tick timers: debounced `screen_viewed`, ask-once offer readiness, and
    /// periodic 60 s background flush via `Exec::job`.
    pub(super) fn usage_timers(&mut self, now: Instant) -> bool {
        let offered = self.offer_usage_stats();
        self.usage.flush_debounced_screen(now, Utc::now());
        if self.usage.flush_due(now) {
            self.flush_usage_async(now);
        }
        offered
    }

    /// Flush queued usage events off the UI thread through `Exec::job`.
    pub(crate) fn flush_usage_async(&mut self, now: Instant) {
        let Some(batch) = self.usage.begin_flush(now, Utc::now()) else {
            return;
        };
        self.exec.job(move || {
            execute_flush_batch(batch);
            AppEvent::UsageFlushed
        });
    }

    pub(super) fn on_usage_flushed(&mut self) {
        self.usage.finish_flush();
    }

    /// Best-effort synchronous flush on TUI exit (2 s cap).
    pub fn flush_usage_on_quit(&mut self) {
        self.usage.flush_on_quit(Instant::now(), Utc::now());
    }

    /// Whether anonymous usage statistics are currently enabled (persisted consent).
    pub fn usage_stats_enabled(&self) -> bool {
        self.usage.state().is_granted()
    }

    /// Reason environment variables suppress usage statistics, if any.
    pub fn usage_env_suppress_reason(&self) -> Option<&'static str> {
        self.usage.env().env_suppress_reason()
    }

    #[cfg(test)]
    pub fn usage_queued_events(&self) -> Vec<crate::usage::UsageEvent> {
        self.usage.queued_events()
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};
    use std::thread;
    use std::time::{Duration, Instant};

    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use session_core::model::{AgentInfo, SessionView};
    use session_core::paths::Layout;

    use crate::app::grouping::Grouping;
    use crate::app::testing::{options, scope, start, view, FakeApi, FakePhone, Harness};
    use crate::app::types::{AppMode, AuthMenu, Focus, SettingsItem};
    use crate::app::App;
    use crate::help::KeyAction;
    use crate::layout::SessionLayout;
    use crate::usage::{
        derive_screen, Consent, PostHogUsageSink, Screen, UsageEnv, UsageSink, UsageStore,
        SCREEN_DEBOUNCE,
    };

    fn render_screen(h: &mut Harness, width: u16, height: u16) -> String {
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, height)).unwrap();
        terminal.draw(|f| crate::ui::draw(f, &mut h.app)).unwrap();
        terminal
            .backend()
            .buffer()
            .content()
            .chunks(usize::from(width))
            .map(|row| row.iter().map(|c| c.symbol()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn interactive_harness(
        sessions: Vec<SessionView>,
        env: UsageEnv,
        phone_offer: bool,
        sink: Arc<dyn UsageSink>,
    ) -> Harness {
        let fake = FakeApi::new(sessions);
        let dir = tempfile::tempdir().unwrap();
        let mut opts = options(&fake, scope(), &dir);
        opts.usage_env = env;
        opts.usage_sink = sink;
        opts.phone = Arc::new(FakePhone {
            offer: phone_offer,
            ..Default::default()
        });
        start(opts, fake, dir)
    }

    #[test]
    fn all_key_actions_have_unique_snake_case_ids_and_round_trip() {
        let mut seen = HashSet::new();
        for action in KeyAction::ALL {
            let id = action.id();
            assert!(!id.is_empty());
            assert!(
                id.bytes().all(|b| b.is_ascii_lowercase() || b == b'_'),
                "invalid KeyAction id: {id}"
            );
            assert!(seen.insert(id), "duplicate KeyAction id: {id}");
            assert_eq!(KeyAction::from_id(id), Some(action));
        }
    }

    #[tokio::test]
    async fn usage_offer_shows_once_accepts_and_persists_state() {
        let mut h = interactive_harness(
            vec![view("S1", "secret-session-name", 10)],
            UsageEnv::interactive_for_tests(),
            false,
            Arc::new(crate::usage::NoopUsageSink),
        );
        assert!(matches!(h.app.mode, AppMode::UsageOffer));
        let screen = render_screen(&mut h, 120, 36);
        assert!(
            screen.contains("Share anonymous usage statistics to help improve Rakumux?"),
            "{screen}"
        );
        assert!(screen.contains("Never sent:"), "{screen}");

        // Accept with 'y'.
        h.press(KeyCode::Char('y')).await;
        assert!(matches!(h.app.mode, AppMode::Normal));
        assert!(h.app.usage_stats_enabled());

        let layout = Layout::with_home(h.home.path().to_path_buf());
        let state = UsageStore::for_layout(&layout).load().unwrap();
        assert_eq!(state.consent, Some(Consent::Granted));
        assert!(state.install_id.is_some());
        assert!(state.first_run_at.is_some());

        // Queued events include app_started (first_run=true) and active_day, never session names.
        let queued = h.app.usage_queued_events();
        assert!(queued.iter().any(|e| e.event == "app_started"));
        assert!(queued.iter().any(|e| e.event == "active_day"));
        let serialized = serde_json::to_string(&queued).unwrap();
        assert!(!serialized.contains("secret-session-name"), "{serialized}");
        assert!(!serialized.contains("/repo"), "{serialized}");
    }

    #[tokio::test]
    async fn usage_offer_decline_persists_and_never_reopens() {
        let mut h = interactive_harness(
            vec![view("S1", "s1", 10)],
            UsageEnv::interactive_for_tests(),
            false,
            Arc::new(crate::usage::NoopUsageSink),
        );
        assert!(matches!(h.app.mode, AppMode::UsageOffer));
        h.press(KeyCode::Char('n')).await;
        assert!(matches!(h.app.mode, AppMode::Normal));
        assert!(!h.app.usage_stats_enabled());
        assert!(h.app.usage_queued_events().is_empty());

        let layout = Layout::with_home(h.home.path().to_path_buf());
        let state = UsageStore::for_layout(&layout).load().unwrap();
        assert_eq!(state.consent, Some(Consent::Declined));
        assert!(state.install_id.is_none());

        // Never shows again on tick.
        assert!(!h.app.on_tick(Instant::now()));
        assert!(matches!(h.app.mode, AppMode::Normal));
    }

    #[tokio::test]
    async fn usage_offer_never_shows_on_same_startup_as_phone_offer() {
        let mut h = interactive_harness(
            vec![view("S1", "s1", 10)],
            UsageEnv::interactive_for_tests(),
            true,
            Arc::new(crate::usage::NoopUsageSink),
        );
        assert!(matches!(h.app.mode, AppMode::PhoneOffer));
        // Decline PhoneOffer; UsageOffer must NOT appear on this startup.
        h.press(KeyCode::Char('n')).await;
        assert!(matches!(h.app.mode, AppMode::Normal));
        h.app.on_tick(Instant::now());
        assert!(matches!(h.app.mode, AppMode::Normal));
    }

    #[tokio::test]
    async fn usage_offer_waits_for_welcome_tour_and_session_mode() {
        let fake = FakeApi::new(vec![view("A", "a", 20)]);
        let dir = tempfile::tempdir().unwrap();
        let mut opts = options(&fake, scope(), &dir);
        opts.usage_env = UsageEnv::interactive_for_tests();
        let mut app = App::new(opts);
        app.resize(160, 48);
        app.open_welcome();
        app.start();
        app.process_pending();
        let mut h = Harness {
            app,
            fake,
            home: dir,
        };
        assert!(matches!(h.app.mode, AppMode::Welcome(_)));
        h.press(KeyCode::Esc).await;
        h.press(KeyCode::Enter).await;
        assert_eq!(h.app.focus, Focus::Session);
        assert!(!h.app.on_tick(Instant::now()));
        assert!(matches!(h.app.mode, AppMode::Normal));
        h.rakumux().await;
        assert!(h.app.on_tick(Instant::now()));
        assert!(matches!(h.app.mode, AppMode::UsageOffer));
    }

    #[tokio::test]
    async fn usage_offer_suppressed_by_dnt_and_env() {
        let mut dnt = UsageEnv::interactive_for_tests();
        dnt.do_not_track = true;
        let h_dnt = interactive_harness(vec![], dnt, false, Arc::new(crate::usage::NoopUsageSink));
        assert!(matches!(h_dnt.app.mode, AppMode::Normal));

        let mut env_off = UsageEnv::interactive_for_tests();
        env_off.env_disabled = true;
        let h_off = interactive_harness(
            vec![],
            env_off,
            false,
            Arc::new(crate::usage::NoopUsageSink),
        );
        assert!(matches!(h_off.app.mode, AppMode::Normal));
    }

    #[tokio::test]
    async fn settings_row_toggles_usage_stats_and_wipes_queue_when_turned_off() {
        let mut h = interactive_harness(
            vec![view("S1", "s1", 10)],
            UsageEnv::interactive_for_tests(),
            false,
            Arc::new(crate::usage::NoopUsageSink),
        );
        // Decline initial offer so we test toggling from Settings.
        h.press(KeyCode::Char('n')).await;
        assert!(!h.app.usage_stats_enabled());

        // Open Settings and select UsageStats row.
        h.press(KeyCode::Char(',')).await;
        let row = h.app.modal_context(false).general[SettingsItem::UsageStats.index()].clone();
        assert_eq!(row.label, "Usage statistics");
        assert_eq!(row.value, "On [Off]");
        assert!(!row.disabled);

        if let AppMode::Modal { state, .. } = &mut h.app.mode {
            state.selected = SettingsItem::UsageStats.index();
        }
        h.press(KeyCode::Enter).await;
        assert!(h.app.usage_stats_enabled());
        assert!(!h.app.usage_queued_events().is_empty());

        let row_on = h.app.modal_context(false).general[SettingsItem::UsageStats.index()].clone();
        assert_eq!(row_on.value, "[On] Off");

        // Toggle back Off -> wipes install_id and queue.
        h.press(KeyCode::Enter).await;
        assert!(!h.app.usage_stats_enabled());
        assert!(h.app.usage_queued_events().is_empty());
        let layout = Layout::with_home(h.home.path().to_path_buf());
        let state = UsageStore::for_layout(&layout).load().unwrap();
        assert_eq!(state.consent, Some(Consent::Declined));
        assert!(state.install_id.is_none());
    }

    #[tokio::test]
    async fn screen_derivation_and_debounce_and_agent_buckets_work() {
        let mut s_claude = view("C1", "my-secret-claude-task", 20);
        s_claude.agent = Some(AgentInfo {
            kind: "claude-code".into(),
            ..Default::default()
        });
        let mut s_custom = view("X1", "custom-proc", 15);
        s_custom.terminal.as_mut().unwrap().foreground_process = Some("my_private_tool".into());
        let s_shell = view("B1", "bash-shell", 10);

        let mut h = interactive_harness(
            vec![s_claude, s_custom, s_shell],
            UsageEnv::interactive_for_tests(),
            false,
            Arc::new(crate::usage::NoopUsageSink),
        );
        assert_eq!(derive_screen(&h.app), Some(Screen::UsageOffer));
        h.press(KeyCode::Char('y')).await;
        assert_eq!(derive_screen(&h.app), Some(Screen::ListStatus));

        // Check active_day agent buckets never include custom binary name.
        let active_day = h
            .app
            .usage_queued_events()
            .into_iter()
            .find(|e| e.event == "active_day")
            .expect("active_day recorded");
        assert_eq!(active_day.properties["live_sessions"], 3);
        assert_eq!(active_day.properties["sessions_by_agent"]["claude"], 1);
        assert_eq!(active_day.properties["sessions_by_agent"]["other"], 1);
        assert_eq!(active_day.properties["sessions_by_agent"]["shell"], 1);
        assert!(!serde_json::to_string(&active_day)
            .unwrap()
            .contains("my_private_tool"));

        // Verify screen derivation across modes & layouts.
        h.app.show_tab(Grouping::Workspace);
        assert_eq!(derive_screen(&h.app), Some(Screen::ListWorkspaces));
        h.app.show_tab(Grouping::App);
        assert_eq!(derive_screen(&h.app), Some(Screen::ListAgent));
        h.app.set_layout(SessionLayout::Tabs);
        assert_eq!(derive_screen(&h.app), Some(Screen::Tabs));
        h.app.set_layout(SessionLayout::Sidebar);

        h.press(KeyCode::Char(',')).await;
        assert_eq!(derive_screen(&h.app), Some(Screen::Settings));
        h.press(KeyCode::Esc).await;
        h.press(KeyCode::Char('?')).await;
        assert_eq!(derive_screen(&h.app), Some(Screen::HelpOverview));
        h.press(KeyCode::Esc).await;

        // Disabled Auth mode maps to None.
        h.app.mode = AppMode::Auth(AuthMenu {
            items: vec![],
            selected: 0,
        });
        assert_eq!(derive_screen(&h.app), None);
        h.app.mode = AppMode::Normal;

        // Debounce: sampling a new screen does not emit immediately, emits after 1 s.
        let t0 = Instant::now();
        h.app.show_tab(Grouping::Workspace);
        h.app.sample_usage_screen(t0);
        let before = h
            .app
            .usage_queued_events()
            .into_iter()
            .filter(|e| e.event == "screen_viewed" && e.properties["screen"] == "list_workspaces")
            .count();
        assert_eq!(before, 0);
        h.app
            .on_tick(t0 + SCREEN_DEBOUNCE + Duration::from_millis(50));
        let after = h
            .app
            .usage_queued_events()
            .into_iter()
            .filter(|e| e.event == "screen_viewed" && e.properties["screen"] == "list_workspaces")
            .count();
        assert_eq!(after, 1);
    }

    #[tokio::test]
    async fn app_end_to_end_flushes_posthog_batch_to_real_loopback_server_on_quit() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let captured = Arc::new(Mutex::new(Vec::<String>::new()));
        let captured_bg = Arc::clone(&captured);

        let server = thread::spawn(move || {
            listener.set_nonblocking(true).unwrap();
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
                        let mut header_end = None;
                        let mut content_len = 0usize;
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
                                            for line in String::from_utf8_lossy(&buf[..pos]).lines()
                                            {
                                                if let Some((k, v)) = line.split_once(':') {
                                                    if k.eq_ignore_ascii_case("content-length") {
                                                        content_len = v.trim().parse().unwrap_or(0);
                                                    }
                                                }
                                            }
                                        }
                                    }
                                    if let Some(end) = header_end {
                                        if buf.len() >= end + content_len {
                                            break;
                                        }
                                    }
                                }
                                Err(_) => break,
                            }
                        }
                        let end = header_end.unwrap_or(buf.len());
                        captured_bg
                            .lock()
                            .unwrap()
                            .push(String::from_utf8_lossy(&buf[end..]).to_string());
                        let _ = stream.write_all(
                            b"HTTP/1.1 200 OK\r\nContent-Length: 12\r\nConnection: close\r\n\r\n{\"status\":1}",
                        );
                        break;
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(10));
                    }
                    Err(_) => break,
                }
            }
        });

        let sink: Arc<dyn UsageSink> = Arc::new(PostHogUsageSink::for_loopback_test(
            format!("http://{addr}"),
            "phc_e2e_key".into(),
        ));
        let mut h = interactive_harness(
            vec![view("S1", "private-project-name", 10)],
            UsageEnv::interactive_for_tests(),
            false,
            sink,
        );
        // Accept usage offer and trigger real key action (`v` -> Tabs layout).
        h.press(KeyCode::Char('y')).await;
        h.app
            .handle_terminal_event(crossterm::event::Event::Key(KeyEvent::new(
                KeyCode::Char('v'),
                KeyModifiers::NONE,
            )))
            .await;
        h.app.process_pending();

        // Flush on quit (runs inside tokio::test runtime without panicking!).
        h.app.flush_usage_on_quit();
        server.join().unwrap();

        let bodies = captured.lock().unwrap();
        assert_eq!(bodies.len(), 1, "expected 1 PostHog /batch/ POST");
        let payload: serde_json::Value = serde_json::from_str(&bodies[0]).unwrap();
        assert_eq!(payload["api_key"], "phc_e2e_key");
        let batch = payload["batch"].as_array().unwrap();
        assert!(batch.iter().any(|e| e["event"] == "app_started"));
        assert!(batch.iter().any(|e| e["event"] == "active_day"));
        assert!(batch.iter().any(|e| {
            e["event"] == "action_used"
                && e["properties"]["action"] == "cycle_layout"
                && e["properties"]["via"] == "key"
        }));
        assert!(batch
            .iter()
            .any(|e| { e["event"] == "feature_used" && e["properties"]["feature"] == "tabs" }));
        assert!(!bodies[0].contains("private-project-name"));
        assert!(!bodies[0].contains("/repo"));
    }
}
