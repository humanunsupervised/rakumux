//! App-level tests against the in-memory `FakeApi` with the inline
//! executor: startup, live list, key routing, focus, dialogs, layouts.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use crossterm::event::{KeyCode, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use session_core::api::{ApiError, ErrorCode, Role, SessionEvent, StreamCommand, StreamEvent};
use session_core::client::{AttachEvent, AttachOutgoing, SessionApi};
use session_core::ids::SessionId;
use session_core::model::{Lifecycle, ScopeRoot, SessionStatus};

use super::testing::{
    aged, folder, harness, harness_with_folders, on_branch, options, scope, start, view, view_in,
    FakeApi, Harness,
};
use super::types::{
    AppMode, AppResult, ConfirmAction, DaemonRestartDialog, Focus, NewFolder, PickerRow,
    PickerStage, SettingsItem,
};
use super::*;
use crate::help::{KeyAction, ModalState, ModalTab};
use crate::layout::SessionLayout;

fn id(s: &str) -> SessionId {
    SessionId::from_string(s)
}

// ---------------------------------------------------------------- startup

#[tokio::test]
async fn unread_completion_is_not_acknowledged_by_selection_or_passive_previews() {
    for layout in SessionLayout::ALL {
        let mut session = view("A", "agent", 10);
        session.lifecycle = Lifecycle::Done;
        let mut h = harness_with_folders(vec![session.clone(), view("B", "other", 1)], &[], layout);
        h.event(
            "A",
            SessionEvent::Updated {
                session: session.clone(),
            },
        );
        h.press(KeyCode::Down).await;
        h.press(KeyCode::Up).await;
        assert!(
            !h.fake.calls().iter().any(|call| call.starts_with("touch ")),
            "{layout:?}"
        );
        h.app.list.select(Selection::Session(id("A")));
        h.app.show_selected();
        h.app.process_pending();
        h.press(KeyCode::Enter).await;
        assert!(
            h.fake.calls().contains(&"touch A".to_string()),
            "{layout:?}"
        );
    }
}

#[tokio::test]
async fn unread_completion_is_acknowledged_only_in_the_foreground_open_conversation() {
    let mut h = harness(vec![view("A", "agent", 10)]);
    h.press(KeyCode::Enter).await;
    let touches = |h: &Harness| {
        h.fake
            .calls()
            .iter()
            .filter(|call| *call == "touch A")
            .count()
    };
    let before = touches(&h);
    h.app.handle_terminal_event(Event::FocusLost).await;
    let mut session = view("A", "agent", 10);
    session.lifecycle = Lifecycle::Done;
    h.event(
        "A",
        SessionEvent::Updated {
            session: session.clone(),
        },
    );
    assert_eq!(
        touches(&h),
        before,
        "a background controller has not read the reply"
    );
    h.app.handle_terminal_event(Event::FocusGained).await;
    h.app.process_pending();
    assert_eq!(touches(&h), before + 1);
    session.lifecycle = Lifecycle::Working;
    h.event(
        "A",
        SessionEvent::Updated {
            session: session.clone(),
        },
    );
    let before = touches(&h);
    session.lifecycle = Lifecycle::Done;
    h.event("A", SessionEvent::Updated { session });
    assert_eq!(
        touches(&h),
        before + 1,
        "the user is already watching this reply"
    );
}

#[tokio::test]
async fn quiet_working_agents_keep_the_ui_animating_until_they_need_input() {
    let mut session = view("A", "agent", 1);
    session.lifecycle = Lifecycle::Working;
    let mut harness = harness(vec![session.clone()]);
    assert!(harness.app.is_animating());
    session.lifecycle = Lifecycle::Blocked;
    harness.event("A", SessionEvent::Updated { session });
    assert!(!harness.app.is_animating());
}

#[tokio::test]
async fn startup_selects_the_most_recent_session_and_observes_it() {
    let h = harness(vec![view("A", "older", 10), view("B", "newer", 30)]);
    assert!(h.app.connection.is_connected());
    assert_eq!(h.selected().as_deref(), Some("B"));
    // The launch folder is registered, then every folder is watched and
    // listed.
    let calls = h.fake.calls();
    assert_eq!(
        calls[..4],
        [
            "add_project /repo",
            "projects",
            "subscribe all",
            "list_all dead=true"
        ],
        "{calls:?}"
    );
    let (_, request) = h.last_attach();
    assert_eq!(request.id, id("B"));
    assert_eq!(request.role, Role::Observer);
    assert_eq!((request.cols, request.rows), h.app.terminal_size());
    assert_eq!(h.app.detail.view, DetailView::Live(id("B")));
    assert_eq!(h.app.focus, Focus::List);
}

#[tokio::test]
async fn empty_scope_shows_the_new_session_row() {
    let h = harness(vec![]);
    assert_eq!(h.app.list.selection(), &session_list::Selection::NewSession);
    assert_eq!(h.app.detail.view, DetailView::Empty);
    assert_eq!(h.fake.attach_count(), 0);
}

#[tokio::test]
async fn failed_connect_shows_the_error_and_ctrl_r_retries() {
    let fake = FakeApi::new(vec![view("A", "a", 1)]);
    let dir = tempfile::tempdir().unwrap();
    let mut options = options(&fake, scope(), &dir);
    let attempts = Arc::new(AtomicUsize::new(0));
    let api: Arc<dyn SessionApi> = fake.clone();
    let counter = attempts.clone();
    options.connector = Arc::new(move || {
        if counter.fetch_add(1, Ordering::SeqCst) == 0 {
            Err(ApiError::new(ErrorCode::DaemonUnavailable, "no daemon"))
        } else {
            Ok(api.clone())
        }
    });
    let mut h = start(options, fake, dir);
    assert!(matches!(h.app.connection, Connection::Failed(_)));
    assert!(matches!(h.app.mode, AppMode::Normal));
    h.ctrl('r').await;
    assert!(h.app.connection.is_connected());
    assert_eq!(attempts.load(Ordering::SeqCst), 2);
    assert_eq!(h.selected().as_deref(), Some("A"));
}

#[tokio::test]
async fn protocol_mismatch_asks_before_restarting_the_daemon() {
    let fake = FakeApi::new(vec![]);
    let dir = tempfile::tempdir().unwrap();
    let mut options = options(&fake, scope(), &dir);
    let attempts = Arc::new(AtomicUsize::new(0));
    let api: Arc<dyn SessionApi> = fake.clone();
    let counter = attempts.clone();
    options.connector = Arc::new(move || {
        if counter.fetch_add(1, Ordering::SeqCst) == 0 {
            Err(ApiError::new(
                ErrorCode::ProtocolMismatch,
                "daemon speaks v0",
            ))
        } else {
            Ok(api.clone())
        }
    });
    let mut h = start(options, fake, dir);
    assert!(matches!(h.app.mode, AppMode::DaemonRestart(_)));
    // Declining keeps the error state.
    h.press(KeyCode::Esc).await;
    assert!(matches!(h.app.mode, AppMode::Normal));
    assert!(matches!(h.app.connection, Connection::Failed(_)));
    // Retrying offers the restart again; consenting stops the (absent)
    // daemon and reconnects.
    h.app.connection = Connection::Failed(ApiError::new(ErrorCode::ProtocolMismatch, "v0"));
    h.app.mode = AppMode::DaemonRestart(DaemonRestartDialog {
        daemon_version: None,
        in_place: false,
        detail: String::new(),
        missing: Vec::new(),
        restarting: false,
        error: None,
        requested: false,
    });
    h.press(KeyCode::Char('y')).await;
    assert!(matches!(h.app.mode, AppMode::Normal));
    assert!(h.app.connection.is_connected());
    assert_eq!(attempts.load(Ordering::SeqCst), 2);
    assert!(h
        .app
        .status()
        .unwrap()
        .starts_with("Restarted the Rakumux server"));
}

// ---------------------------------------------------------------- live list

#[tokio::test]
async fn events_from_other_clients_keep_the_list_live() {
    let mut h = harness(vec![view("A", "a", 10), view("B", "b", 20)]).on_workspaces_tab();
    h.event(
        "C",
        SessionEvent::Created {
            session: view("C", "from-cli", 5),
        },
    );
    assert!(h.app.list.get(&id("C")).is_some());
    let renamed = view("A", "renamed-elsewhere", 10);
    h.event("A", SessionEvent::Updated { session: renamed });
    assert_eq!(h.app.list.get(&id("A")).unwrap().name, "renamed-elsewhere");

    // The selected session (B) is deleted elsewhere: the next one is shown.
    let attaches = h.fake.attach_count();
    h.event("B", SessionEvent::Removed);
    assert!(h.app.list.get(&id("B")).is_none());
    assert_eq!(h.selected().as_deref(), Some("A"));
    assert_eq!(h.fake.attach_count(), attaches + 1);
    assert_eq!(h.app.detail.view, DetailView::Live(id("A")));
}

#[tokio::test]
async fn lost_subscription_reconnects_and_resyncs() {
    let mut h = harness(vec![view("A", "a", 10)]);
    h.fake.clear_calls();
    h.fake.drop_subscribers();
    h.app.process_pending();
    assert!(matches!(h.app.connection, Connection::Failed(_)));
    let later = std::time::Instant::now() + std::time::Duration::from_secs(30);
    h.app.on_tick(later);
    h.app.process_pending();
    assert!(h.app.connection.is_connected());
    assert!(h.fake.calls().contains(&"list_all dead=true".to_string()));
}

#[tokio::test]
async fn reconnecting_keeps_a_focused_session_in_control() {
    let mut h = harness(vec![view("A", "a", 10)]);
    h.press(KeyCode::Enter).await;
    let before = h.fake.attach_count();
    h.fake.drop_subscribers();
    h.app.process_pending();
    let later = std::time::Instant::now() + std::time::Duration::from_secs(30);
    h.app.on_tick(later);
    h.app.process_pending();
    assert_eq!(h.fake.attach_count(), before + 1);
    assert_eq!(h.last_attach().1.role, Role::Controller);
    assert_eq!(h.app.focus, Focus::Session);
}

#[tokio::test]
async fn a_restart_goes_back_into_the_session_being_typed_in() {
    let mut h = harness(vec![view("A", "a", 10), view("B", "b", 20)]);
    h.press(KeyCode::Enter).await;
    assert_eq!(h.app.focus, Focus::Session);
    let shown = h.app.detail.session_id().cloned().unwrap();
    // The server restarts: the attach stream ends, then the subscription.
    let (index, _) = h.last_attach();
    h.attach_event(index, AttachEvent::Closed(None));
    assert_eq!(h.app.focus, Focus::List);
    h.fake.drop_subscribers();
    h.app.process_pending();
    let soon = std::time::Instant::now() + std::time::Duration::from_secs(1);
    h.app.on_tick(soon);
    h.app.process_pending();
    assert!(h.app.connection.is_connected());
    assert_eq!(h.last_attach().1.role, Role::Controller);
    assert_eq!(h.last_attach().1.id, shown);
    assert_eq!(h.app.focus, Focus::Session);
}

#[tokio::test]
async fn an_older_server_that_restarts_in_place_is_restarted_with_enter() {
    let fake = FakeApi::without_all(vec![view("A", "a", 10)]);
    fake.state.lock().unwrap().restarts_in_place = true;
    let dir = tempfile::tempdir().unwrap();
    let options = options(&fake, scope(), &dir);
    let mut h = start(options, fake, dir);
    match &h.app.mode {
        AppMode::DaemonRestart(dialog) => assert!(dialog.in_place),
        mode => panic!("no restart offer: {mode:?}"),
    }
    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 30)).unwrap();
    terminal.draw(|f| crate::ui::draw(f, &mut h.app)).unwrap();
    let text: String = terminal
        .backend()
        .buffer()
        .content()
        .iter()
        .map(|cell| cell.symbol())
        .collect();
    assert!(text.contains("keep running"), "{text}");
    h.press(KeyCode::Enter).await;
    h.app.process_pending();
    assert!(
        h.fake
            .calls()
            .iter()
            .any(|c| c.starts_with("restart_daemon")),
        "{:?}",
        h.fake.calls()
    );
    assert!(matches!(h.app.mode, AppMode::Normal));
    assert!(h.app.connection.is_connected());
    assert_eq!(
        h.app.status(),
        Some("Restarted the Rakumux server and its services; your sessions kept running.")
    );
}

#[tokio::test]
async fn a_server_without_the_prompt_guard_is_offered_a_restart_in_place() {
    // Updated with `U`: the server still runs the older build, which would
    // type a reply into a prompt an agent at work opens as it goes in.
    let fake = FakeApi::new(vec![view("A", "a", 10)]);
    {
        let mut state = fake.state.lock().unwrap();
        state.restarts_in_place = true;
        state.lacks = vec![session_core::api::CAPABILITY_SUBMIT_BLOCKED];
    }
    let dir = tempfile::tempdir().unwrap();
    let options = options(&fake, scope(), &dir);
    let mut h = start(options, fake, dir);
    match &h.app.mode {
        AppMode::DaemonRestart(dialog) => {
            assert_eq!(dialog.missing, ["replies while an agent works"]);
            assert!(dialog.in_place && !dialog.requested);
        }
        mode => panic!("no restart offer: {mode:?}"),
    }
    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 30)).unwrap();
    terminal.draw(|f| crate::ui::draw(f, &mut h.app)).unwrap();
    let text: String = terminal
        .backend()
        .buffer()
        .content()
        .iter()
        .map(|cell| cell.symbol())
        .collect();
    assert!(text.contains("replies while an agent works"), "{text}");
    assert!(text.contains("keep running"), "{text}");
    h.press(KeyCode::Enter).await;
    h.app.process_pending();
    assert!(
        h.fake
            .calls()
            .iter()
            .any(|c| c.starts_with("restart_daemon")),
        "{:?}",
        h.fake.calls()
    );
    assert_eq!(
        h.app.status(),
        Some("Restarted the Rakumux server and its services; your sessions kept running.")
    );
}

#[tokio::test]
async fn s_and_settings_restart_the_server_in_place_after_asking() {
    let fake = FakeApi::new(vec![view("A", "a", 10)]);
    fake.state.lock().unwrap().restarts_in_place = true;
    let dir = tempfile::tempdir().unwrap();
    let mut options = options(&fake, scope(), &dir);
    let account = Arc::new(testing::FakeAccount::signed_in());
    let phone = Arc::new(testing::FakePhone::default());
    options.account = account.clone();
    options.phone = phone.clone();
    let mut h = start(options, fake, dir);
    assert!(matches!(h.app.mode, AppMode::Normal));
    // `S` asks first; `n` (or `q`, which doesn't quit here) keeps it.
    h.press(KeyCode::Char('S')).await;
    match &h.app.mode {
        AppMode::DaemonRestart(dialog) => assert!(dialog.requested && dialog.in_place),
        mode => panic!("no restart dialog: {mode:?}"),
    }
    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 30)).unwrap();
    terminal.draw(|f| crate::ui::draw(f, &mut h.app)).unwrap();
    let text: String = terminal
        .backend()
        .buffer()
        .content()
        .iter()
        .map(|cell| cell.symbol())
        .collect();
    assert!(text.contains("Restart the Rakumux server"), "{text}");
    assert!(text.contains("keep running"), "{text}");
    assert!(!text.contains("[q] Quit"), "{text}");
    h.press(KeyCode::Char('n')).await;
    assert!(matches!(h.app.mode, AppMode::Normal));
    h.press(KeyCode::Char('S')).await;
    assert_eq!(h.press(KeyCode::Char('q')).await, AppResult::Continue);
    assert!(matches!(h.app.mode, AppMode::Normal));
    assert!(!h
        .fake
        .calls()
        .iter()
        .any(|c| c.starts_with("restart_daemon")));
    assert!(!account.calls().contains(&"restart"));
    // Enter restarts it in place, then the account service and the local API on this build;
    // the sessions keep running.
    h.press(KeyCode::Char('S')).await;
    h.press(KeyCode::Enter).await;
    h.app.process_pending();
    assert!(
        account.calls().contains(&"restart"),
        "{:?}",
        account.calls()
    );
    assert!(
        phone.calls().contains(&"restart_api"),
        "{:?}",
        phone.calls()
    );
    assert!(
        h.fake
            .calls()
            .iter()
            .any(|c| c.starts_with("restart_daemon")),
        "{:?}",
        h.fake.calls()
    );
    assert!(h.app.connection.is_connected());
    assert_eq!(
        h.app.status(),
        Some("Restarted the Rakumux server and its services; your sessions kept running.")
    );
    // Settings has both restarts, the server's with its version.
    h.app.server_version = Some("0.1.8-dev".into());
    let rows = h.app.modal_context(false).general;
    let row = |label: &str| rows.iter().find(|r| r.label == label).cloned().unwrap();
    assert_eq!(row("Restart UI").value, "R");
    assert_eq!(
        row("Restart server").value,
        format!("0.1.8-dev → {} · S", app_version())
    );
    h.app.mode = settings_on_actions(false);
    let AppMode::Modal { state, .. } = &mut h.app.mode else {
        unreachable!();
    };
    state.selected = SettingsItem::RestartServer.index();
    h.press(KeyCode::Enter).await;
    assert!(matches!(&h.app.mode, AppMode::DaemonRestart(d) if d.requested));
}

#[tokio::test]
async fn a_server_that_cant_restart_in_place_needs_y_to_restart() {
    let mut h = harness(vec![view("A", "a", 10)]);
    h.press(KeyCode::Char('S')).await;
    assert!(matches!(&h.app.mode, AppMode::DaemonRestart(d) if !d.in_place));
    // Enter alone never ends the running sessions.
    h.press(KeyCode::Enter).await;
    assert!(matches!(h.app.mode, AppMode::DaemonRestart(_)));
    h.press(KeyCode::Esc).await;
    assert!(matches!(h.app.mode, AppMode::Normal));
    assert_eq!(h.app.status(), Some("The server keeps running as it is."));
}

#[test]
fn a_panicking_client_ends_in_a_visible_error() {
    let fake = FakeApi::new(vec![]);
    let dir = tempfile::tempdir().unwrap();
    let mut options = options(&fake, scope(), &dir);
    options.connector = Arc::new(|| panic!("client bug"));
    let h = start(options, fake, dir);
    match &h.app.connection {
        Connection::Failed(error) => assert_eq!(error.code, ErrorCode::Internal),
        _ => panic!("expected a failed connection"),
    }
}

// ---------------------------------------------------------------- focus and keys

#[tokio::test]
async fn an_observer_does_not_fit_back_after_another_window_resizes() {
    let mut h = harness(vec![view("A", "a", 10)]);
    let (index, _) = h.last_attach();
    h.fake.outgoing(index);
    // Another window fitted the uncontrolled session to its own pane.
    h.attach_event(
        index,
        AttachEvent::Event(StreamEvent::Resized {
            cols: 71,
            rows: 27,
            checkpoint: base64::Engine::encode(&base64::engine::general_purpose::STANDARD, b"x"),
            offset: 0,
        }),
    );
    // Session updates used to make this window fit it back, and the two
    // windows resized it back and forth.
    h.event(
        "A",
        SessionEvent::Updated {
            session: view("A", "a", 20),
        },
    );
    assert_eq!(h.fake.outgoing(index), vec![]);
    // Our own pane changing still fits it.
    h.app.resize(150, 45);
    let (cols, rows) = h.app.terminal_size();
    assert_eq!(
        h.fake.outgoing(index),
        vec![AttachOutgoing::Command(StreamCommand::Fit { cols, rows })]
    );
}

#[tokio::test]
async fn the_window_being_used_takes_the_session_size_back() {
    use crossterm::event::{Event, MouseEvent, MouseEventKind};
    let mut h = harness(vec![view("A", "a", 10)]);
    let (index, _) = h.last_attach();
    h.fake.outgoing(index);
    // The phone fitted the session to itself.
    h.attach_event(
        index,
        AttachEvent::Event(StreamEvent::Resized {
            cols: 45,
            rows: 38,
            checkpoint: base64::Engine::encode(&base64::engine::general_purpose::STANDARD, b"x"),
            offset: 0,
        }),
    );
    // A mouse merely passing over this window doesn't take it back…
    let moved = Event::Mouse(MouseEvent {
        kind: MouseEventKind::Moved,
        column: 1,
        row: 1,
        modifiers: KeyModifiers::NONE,
    });
    h.app.handle_terminal_event(moved).await;
    assert_eq!(h.fake.outgoing(index), vec![]);
    // …but the window coming to the front does, once.
    let (cols, rows) = h.app.terminal_size();
    h.app.handle_terminal_event(Event::FocusGained).await;
    assert_eq!(
        h.fake.outgoing(index),
        vec![AttachOutgoing::Command(StreamCommand::Fit { cols, rows })]
    );
    h.app.handle_terminal_event(Event::FocusGained).await;
    assert_eq!(h.fake.outgoing(index), vec![]);
}

#[tokio::test]
async fn keys_with_a_stray_ctrl_or_alt_act_as_the_plain_key_in_rakumux_mode() {
    let mut h = harness(vec![view("A", "a", 10), view("B", "b", 20)]);
    let selected = h.selected();
    // Ctrl-↓ (a phone key bar's ctrl, a held modifier): moves like ↓.
    h.key(KeyEvent::new(KeyCode::Down, KeyModifiers::CONTROL))
        .await;
    assert_ne!(h.selected(), selected);
    let moved = h.selected();
    h.key(KeyEvent::new(KeyCode::Up, KeyModifiers::CONTROL))
        .await;
    assert_eq!(h.selected(), selected);
    h.key(KeyEvent::new(
        KeyCode::Down,
        KeyModifiers::CONTROL | KeyModifiers::SHIFT,
    ))
    .await;
    assert_eq!(h.selected(), moved);
    // Shortcuts keep their meaning: Ctrl-c quits, Alt-↑ cycles.
    assert!(matches!(
        h.key(KeyEvent::new(KeyCode::Char('q'), KeyModifiers::ALT))
            .await,
        AppResult::Exit
    ));
    assert!(matches!(
        h.key(KeyEvent::new(KeyCode::Char('q'), KeyModifiers::CONTROL))
            .await,
        AppResult::Exit
    ));
    assert!(matches!(
        h.key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL))
            .await,
        AppResult::Exit
    ));
}

#[tokio::test]
async fn enter_promotes_and_the_rakumux_key_demotes() {
    let mut h = harness(vec![view("A", "a", 10)]);
    let (index, _) = h.last_attach();
    let (cols, rows) = h.app.terminal_size();
    // Observing a session nobody controls fits it to this pane.
    assert_eq!(
        h.fake.outgoing(index),
        vec![AttachOutgoing::Command(StreamCommand::Fit { cols, rows })]
    );
    h.press(KeyCode::Enter).await;
    assert_eq!(h.app.focus, Focus::Session);
    assert_eq!(
        h.fake.outgoing(index),
        vec![AttachOutgoing::Command(StreamCommand::Promote {
            cols,
            rows
        })]
    );
    assert!(h.fake.calls().contains(&"touch A".to_string()));

    // Plain keys, even Rakumux mode keys, go to the session.
    h.press(KeyCode::Char('l')).await;
    h.press(KeyCode::Char('q')).await;
    h.press(KeyCode::Enter).await;
    assert_eq!(
        h.fake.outgoing(index),
        vec![
            AttachOutgoing::Input(b"l".to_vec()),
            AttachOutgoing::Input(b"q".to_vec()),
            AttachOutgoing::Input(b"\r".to_vec()),
        ]
    );
    assert_eq!(h.app.focus, Focus::Session);

    h.rakumux().await;
    assert_eq!(h.app.focus, Focus::List);
    assert_eq!(
        h.fake.outgoing(index),
        vec![AttachOutgoing::Command(StreamCommand::Demote)]
    );
}

#[tokio::test]
async fn esc_and_the_rakumux_key_go_back_to_the_session_you_came_from() {
    let mut h = harness(vec![aged("A", "a", 1, 30), aged("B", "b", 2, 20)]);
    let (index, _) = h.last_attach();
    h.press(KeyCode::Enter).await;
    assert_eq!(h.app.focus, Focus::Session);
    h.fake.outgoing(index);
    // Inside the session Tab and Esc belong to the program.
    h.press(KeyCode::Tab).await;
    h.press(KeyCode::Esc).await;
    assert_eq!(
        h.fake.outgoing(index),
        vec![
            AttachOutgoing::Input(b"\t".to_vec()),
            AttachOutgoing::Input(b"\x1b".to_vec())
        ]
    );
    // Rakumux mode, look at B, then Esc: back in A, not B.
    h.rakumux().await;
    assert_eq!(h.app.focus, Focus::List);
    assert_eq!(h.app.came_from, Some(id("A")));
    h.press(KeyCode::Char('j')).await;
    assert_eq!(h.selected().as_deref(), Some("B"));
    h.press(KeyCode::Esc).await;
    assert_eq!(h.app.focus, Focus::Session);
    assert_eq!(h.selected().as_deref(), Some("A"));
    assert_eq!(h.app.came_from, None);
    // The Rakumux key goes back too, even with a filter typed.
    // A filter hiding it is cleared on the way.
    h.rakumux().await;
    h.press(KeyCode::Char('/')).await;
    h.type_text("b").await;
    h.press(KeyCode::Enter).await;
    h.rakumux().await;
    assert_eq!(h.app.focus, Focus::Session);
    assert_eq!(h.selected().as_deref(), Some("A"));
    assert!(h.app.list.filter.is_empty());
    // Esc cancels first: a filter is cleared, then Esc goes back.
    h.rakumux().await;
    h.press(KeyCode::Char('/')).await;
    h.type_text("b").await;
    h.press(KeyCode::Enter).await;
    h.press(KeyCode::Esc).await;
    assert_eq!(h.app.focus, Focus::List);
    assert!(h.app.list.filter.is_empty());
    // ... and a pending `g`.
    h.press(KeyCode::Char('g')).await;
    assert_eq!(h.app.pending_key, Some('g'));
    h.press(KeyCode::Esc).await;
    assert_eq!(h.app.pending_key, None);
    assert_eq!(h.app.focus, Focus::List);
    h.press(KeyCode::Esc).await;
    assert_eq!(h.app.focus, Focus::Session);
    // Started in Rakumux mode, Esc goes into the session in view.
    let mut fresh = harness(vec![view("A", "a", 30)]);
    fresh.press(KeyCode::Esc).await;
    assert_eq!(fresh.app.focus, Focus::Session);
}

#[tokio::test]
async fn tab_numbers_and_enter_go_into_sessions() {
    let mut h = harness(vec![
        aged("A", "a", 1, 30),
        aged("B", "b", 2, 20),
        aged("C", "c", 3, 10),
    ]);
    h.press(KeyCode::Tab).await;
    assert!(h.app.status().unwrap().contains("No other session"));
    h.press(KeyCode::Char('i')).await;
    assert_eq!(h.app.focus, Focus::Session);
    assert_eq!(h.last_attach().1.id, id("A"));
    // 3 goes straight into the third session.
    h.prefix('3').await;
    assert_eq!(h.app.focus, Focus::Session);
    assert_eq!(h.last_attach().1.id, id("C"));
    assert_eq!(h.last_attach().1.role, Role::Controller);
    // Tab: the session before that.
    h.prefix_tab().await;
    assert_eq!(h.app.focus, Focus::Session);
    assert_eq!(h.selected().as_deref(), Some("A"));
    h.prefix_tab().await;
    assert_eq!(h.selected().as_deref(), Some("C"));
}

#[tokio::test]
async fn rakumux_mode_shows_the_mode_the_selected_session_help_and_settings_in_the_footer() {
    let mut h = harness(vec![view("A", "a", 30)]);
    h.press(KeyCode::Enter).await;
    h.rakumux().await;
    h.app
        .on_tick(std::time::Instant::now() + std::time::Duration::from_secs(5));
    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(120, 40)).unwrap();
    terminal.draw(|f| crate::ui::draw(f, &mut h.app)).unwrap();
    let buffer = terminal.backend().buffer();
    let footer: String = (0..120)
        .map(|x| buffer.get(x, 39).symbol().to_string())
        .collect();
    assert!(footer.starts_with(" session: ● a "), "A: {footer:?}");
    // The mode, then the buttons.
    assert!(footer.contains(" All "), "{footer:?}");
    assert!(
        crate::components::footer::without_version(&footer)
            .ends_with(" ? Help   , Settings   a ✓ Signed in   Upgrade plan   GitHub  "),
        "{footer:?}"
    );
    let screen: String = buffer.content().iter().map(|c| c.symbol()).collect();
    for hint in ["go in", "Esc back", "last session"] {
        assert!(!screen.contains(hint), "{hint}");
    }
}

#[tokio::test]
async fn option_arrows_in_sessions_is_a_general_setting() {
    let mut h = harness(vec![view("A", "a", 30)]);
    let row = SettingsItem::CycleInSessions.index();
    assert_eq!(h.app.modal_context(false).general[row].value, "On [Off]");
    h.press(KeyCode::Char(',')).await;
    for _ in 0..row {
        h.press(KeyCode::Down).await;
    }
    h.press(KeyCode::Enter).await;
    assert!(h.app.settings.sessions.cycle_keys_in_session);
    assert_eq!(h.app.modal_context(false).general[row].value, "[On] Off");
    let saved = Settings::load_from(&h.home.path().join("config.json")).unwrap();
    assert!(saved.sessions.cycle_keys_in_session);
}

#[tokio::test]
async fn help_is_searched_with_slash_and_esc_goes_back_to_it() {
    let mut h = harness(vec![view("A", "a", 30)]);
    h.press(KeyCode::Char('?')).await;
    h.press(KeyCode::Char('/')).await;
    h.type_text("after q").await;
    let AppMode::Modal { state, .. } = &h.app.mode else {
        panic!("Help closed");
    };
    assert_eq!(state.query, "after q");
    h.press(KeyCode::Esc).await;
    assert_eq!(settings_tab(&h), Some(ModalTab::Overview));
    h.press(KeyCode::Char('q')).await;
    assert!(matches!(h.app.mode, AppMode::Normal));
}

#[tokio::test]
async fn tips_in_the_footer_turn_off_in_settings_and_are_saved_only_off() {
    let mut h = harness(vec![view("A", "a", 30)]);
    h.app.settings.sessions.tips = true;
    let row = SettingsItem::Tips.index();
    let general = &h.app.modal_context(false).general[row];
    assert_eq!(general.label, "Tips in the footer");
    assert_eq!(general.value, "[On] Off");
    assert!(h.app.tip(0).is_some());
    h.press(KeyCode::Char(',')).await;
    for _ in 0..row {
        h.press(KeyCode::Down).await;
    }
    h.press(KeyCode::Enter).await;
    assert!(!h.app.settings.sessions.tips);
    assert_eq!(h.app.tip(0), None);
    assert_eq!(h.app.modal_context(false).general[row].value, "On [Off]");
    let path = h.home.path().join("config.json");
    assert!(!Settings::load_from(&path).unwrap().sessions.tips);
    assert!(std::fs::read_to_string(&path)
        .unwrap()
        .contains("\"tips\": false"));
    // Turned on again, the key leaves the file.
    h.press(KeyCode::Enter).await;
    assert!(h.app.settings.sessions.tips);
    assert!(!std::fs::read_to_string(&path).unwrap().contains("tips"));
    assert!(Settings::load_from(&path).unwrap().sessions.tips);
}

#[tokio::test]
async fn vim_keys_move_and_gg_goes_to_the_top() {
    let mut h = harness(vec![
        aged("A", "a", 1, 30),
        aged("B", "b", 2, 20),
        aged("C", "c", 3, 10),
    ])
    .on_workspaces_tab();
    h.press(KeyCode::Char('G')).await;
    assert_eq!(h.app.list.selection(), &session_list::Selection::NewSession);
    h.press(KeyCode::Char('g')).await;
    h.press(KeyCode::Char('g')).await;
    assert_eq!(h.app.list.selection(), &session_list::Selection::Folders);
    // Half a page is more than these three sessions.
    h.ctrl('d').await;
    assert_eq!(h.app.list.selection(), &session_list::Selection::NewSession);
    h.ctrl('u').await;
    assert_eq!(h.app.list.selection(), &session_list::Selection::Folders);
    // Past the folder's header and its status's row to the second session.
    h.press(KeyCode::Char('j')).await;
    h.press(KeyCode::Char('j')).await;
    h.press(KeyCode::Char('j')).await;
    h.press(KeyCode::Char('j')).await;
    assert_eq!(h.selected().as_deref(), Some("B"));
    // One g waits for the second; another key drops it.
    h.press(KeyCode::Char('g')).await;
    assert!(matches!(h.app.mode, AppMode::Normal));
    h.press(KeyCode::Char('k')).await;
    assert_eq!(h.app.pending_key, None);
    assert_eq!(h.selected().as_deref(), Some("A"));
}

#[tokio::test]
async fn dragging_the_divider_resizes_the_list_and_saves_the_width() {
    let mut h = harness(vec![view("A", "a", 10)]);
    h.app.resize(160, 48);
    let divider = h.app.screen().divider.unwrap();
    let mouse = |kind, column| MouseEvent {
        kind,
        column,
        row: divider.y + 3,
        modifiers: KeyModifiers::NONE,
    };
    h.app.handle_mouse(mouse(MouseEventKind::Moved, divider.x));
    assert!(h.app.divider.hover);
    h.app
        .handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), divider.x));
    h.app
        .handle_mouse(mouse(MouseEventKind::Drag(MouseButton::Left), 70));
    assert_eq!(h.app.screen().list.unwrap().width, 70);
    assert_eq!(h.app.screen().divider.unwrap().x, 70);
    h.app
        .handle_mouse(mouse(MouseEventKind::Up(MouseButton::Left), 70));
    assert!(!h.app.divider.dragging);
    let saved = std::fs::read_to_string(h.home.path().join("config.json")).unwrap();
    let saved: serde_json::Value = serde_json::from_str(&saved).unwrap();
    assert_eq!(saved["sessions"]["sidebar_width"], 70);
    // A drag far past the edge leaves the detail its minimum.
    h.app
        .handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 70));
    h.app
        .handle_mouse(mouse(MouseEventKind::Drag(MouseButton::Left), 159));
    assert_eq!(
        h.app.screen().detail.unwrap().width,
        crate::layout::DETAIL_MIN_COLS
    );
}

#[tokio::test]
async fn b_hides_the_list_beside_the_session_which_takes_its_columns() {
    let mut h = harness(vec![aged("A", "a", 1, 30), aged("B", "b", 2, 20)]);
    let (index, _) = h.last_attach();
    h.fake.outgoing(index);
    let beside = h.app.terminal_size();
    let list = h.app.screen().list.unwrap().width;
    h.press(KeyCode::Char('b')).await;
    assert!(h.app.list_hidden());
    let screen = h.app.screen();
    assert_eq!((screen.list, screen.divider), (None, None));
    assert!(screen.rail.is_some());
    // The session gets the list's columns, less the rail's, and the one on
    // screen takes them (observed here, so a Fit).
    let (cols, rows) = h.app.terminal_size();
    assert_eq!(
        (cols, rows),
        (beside.0 + list + 1 - crate::layout::RAIL_COLS, beside.1)
    );
    assert_eq!(
        h.fake.outgoing(index),
        vec![AttachOutgoing::Command(StreamCommand::Fit { cols, rows })]
    );
    // The keys still move through the sessions, and the detail follows at
    // the new size; going in takes control at it.
    h.press(KeyCode::Down).await;
    assert_eq!(h.selected().as_deref(), Some("B"));
    let (b_index, request) = h.last_attach();
    assert_eq!((request.id.as_str(), request.cols), ("B", cols));
    h.press(KeyCode::Enter).await;
    assert_eq!(h.app.focus, Focus::Session);
    assert!(h.app.list_hidden(), "kept in session mode");
    h.fake.outgoing(b_index);
    // From a session the rail brings the list back, and the controller
    // resizes the terminal to the narrower pane; the mode stays.
    draw(&mut h);
    let rail = h.app.screen().rail.unwrap();
    h.app.handle_mouse(mouse(
        MouseEventKind::Down(MouseButton::Left),
        rail.x,
        rail.bottom() - 1,
    ));
    assert!(!h.app.list_hidden());
    assert_eq!(h.app.focus, Focus::Session);
    assert_eq!(h.app.terminal_size(), beside);
    assert_eq!(
        h.fake.outgoing(b_index),
        vec![AttachOutgoing::Command(StreamCommand::Resize {
            cols: beside.0,
            rows: beside.1
        })]
    );
    // The list's own button hides it again; the divider still drags once
    // it's back.
    draw(&mut h);
    let (button, _) = *h
        .app
        .hits
        .iter()
        .find(|(_, hit)| *hit == Hit::HideList)
        .unwrap();
    h.app.handle_mouse(mouse(
        MouseEventKind::Down(MouseButton::Left),
        button.x + 1,
        button.y,
    ));
    assert!(h.app.list_hidden());
    h.rakumux().await;
    h.press(KeyCode::Char('b')).await;
    let divider = h.app.screen().divider.unwrap();
    h.app.handle_mouse(mouse(
        MouseEventKind::Down(MouseButton::Left),
        divider.x,
        divider.y + 3,
    ));
    h.app.handle_mouse(mouse(
        MouseEventKind::Drag(MouseButton::Left),
        70,
        divider.y + 3,
    ));
    assert_eq!(h.app.screen().list.unwrap().width, 70);
    // Nothing of it is saved: hidden is this window's.
    h.press(KeyCode::Char('b')).await;
    let saved = std::fs::read_to_string(h.home.path().join("config.json")).unwrap_or_default();
    assert!(!saved.contains("hidden"), "{saved}");
}

#[tokio::test]
async fn the_list_hides_only_beside_the_session() {
    for (layout, width, height) in [
        (SessionLayout::Sidebar, 90, 40),
        (SessionLayout::Sidebar, 45, 40),
        (SessionLayout::Tabs, 160, 48),
    ] {
        let mut h = harness(vec![view("A", "a", 10)]);
        h.app.set_layout(layout);
        h.app.resize(width, height);
        let screen = h.app.screen();
        h.press(KeyCode::Char('b')).await;
        assert!(!h.app.list_hidden(), "{layout:?} {width}x{height}");
        assert_eq!(h.app.screen(), screen, "{layout:?} {width}x{height}");
        assert!(h.app.status().unwrap().contains("Master detail"));
        let backend = ratatui::backend::TestBackend::new(width, height);
        let mut terminal = ratatui::Terminal::new(backend).unwrap();
        terminal.draw(|f| crate::ui::draw(f, &mut h.app)).unwrap();
        assert!(
            !h.app.hits.iter().any(|(_, hit)| *hit == Hit::HideList),
            "{layout:?} {width}x{height}"
        );
    }
    // Hidden on a wide window, the list shows as usual when the window
    // narrows (stacked, a phone), and hides again when it widens.
    let mut h = harness(vec![view("A", "a", 10)]);
    h.press(KeyCode::Char('b')).await;
    for width in [90, 45] {
        h.app.resize(width, 40);
        assert!(h.app.screen().list.is_some(), "{width}");
        assert!(h.app.screen().rail.is_none(), "{width}");
    }
    h.app.resize(160, 48);
    assert!(h.app.screen().rail.is_some());
}

#[tokio::test]
async fn hiding_the_list_runs_from_settings_and_keeps_the_mode() {
    let mut h = harness(vec![view("A", "a", 10)]);
    h.press(KeyCode::Enter).await;
    assert_eq!(h.app.focus, Focus::Session);
    super::handlers::settings::run_action(&mut h.app, KeyAction::HideList);
    assert!(h.app.list_hidden());
    assert_eq!(h.app.focus, Focus::Session);
}

#[tokio::test]
async fn dragging_the_stacked_divider_resizes_the_list_and_saves_its_height() {
    let mut h = harness(vec![view("A", "a", 10)]);
    // A narrow window: the list above the session.
    h.app.resize(90, 40);
    let screen = h.app.screen();
    assert!(screen.stacked);
    let divider = screen.divider.unwrap();
    assert_eq!((divider.y, divider.height, divider.width), (15, 1, 90));
    let size = h.app.terminal_size();
    let mouse = |kind, row| MouseEvent {
        kind,
        column: 20,
        row,
        modifiers: KeyModifiers::NONE,
    };
    h.app.handle_mouse(mouse(MouseEventKind::Moved, divider.y));
    assert!(h.app.divider.hover);
    h.app
        .handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), divider.y));
    h.app
        .handle_mouse(mouse(MouseEventKind::Drag(MouseButton::Left), 25));
    let screen = h.app.screen();
    assert_eq!(screen.list.unwrap().height, 25);
    assert_eq!(screen.divider.unwrap().y, 25);
    assert_eq!(screen.detail.unwrap().y, 26);
    // The session-mode pane, and so the terminal's size, stays.
    assert_eq!(h.app.terminal_size(), size);
    h.app
        .handle_mouse(mouse(MouseEventKind::Up(MouseButton::Left), 25));
    assert!(!h.app.divider.dragging);
    let saved = std::fs::read_to_string(h.home.path().join("config.json")).unwrap();
    let saved: serde_json::Value = serde_json::from_str(&saved).unwrap();
    assert_eq!(saved["sessions"]["stacked_list_percent"], 64);
    assert!(saved["sessions"].get("sidebar_width").is_none(), "{saved}");
    // Past either end, both panes keep their minimum.
    for (row, list, preview) in [(38, 34, 4), (1, 10, 28)] {
        let divider = h.app.screen().divider.unwrap().y;
        h.app
            .handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), divider));
        h.app
            .handle_mouse(mouse(MouseEventKind::Drag(MouseButton::Left), row));
        h.app
            .handle_mouse(mouse(MouseEventKind::Up(MouseButton::Left), row));
        let screen = h.app.screen();
        assert_eq!(screen.list.unwrap().height, list, "row {row}");
        assert_eq!(screen.detail.unwrap().height, preview, "row {row}");
    }
    // The setting comes back on the next start.
    let saved = Settings::load_from(&h.home.path().join("config.json")).unwrap();
    // Dragged past the top: the share of the smallest list.
    assert_eq!(saved.sessions.stacked_list_percent, Some(26));
    // Wide screens ignore it.
    h.app.resize(160, 48);
    assert_eq!(h.app.screen().list.unwrap().height, 47);
}

#[tokio::test]
async fn from_a_session_the_rakumux_key_then_one_key_does_everything() {
    let mut h = harness(vec![view("A", "a", 10)]);
    let (index, _) = h.last_attach();
    h.press(KeyCode::Enter).await;
    h.fake.outgoing(index);

    // Ctrl-b, the old prefix, is the program's now.
    h.ctrl('b').await;
    assert_eq!(
        h.fake.outgoing(index),
        vec![AttachOutgoing::Input(vec![0x02])]
    );
    // Kitty-protocol terminals report Ctrl-\ as itself.
    h.ctrl('\\').await;
    assert_eq!(h.app.focus, Focus::List);
    h.press(KeyCode::Esc).await;
    assert_eq!(h.app.focus, Focus::Session);
    h.fake.outgoing(index);

    // `\` sends the Rakumux key itself and goes back in.
    h.prefix('\\').await;
    assert_eq!(h.app.focus, Focus::Session);
    assert!(h
        .fake
        .outgoing(index)
        .contains(&AttachOutgoing::Input(vec![0x1c])));

    // z: work in the session full screen; the Rakumux key brings the
    // list back.
    h.prefix('z').await;
    assert!(h.app.zoomed);
    assert_eq!(h.app.focus, Focus::Session);
    assert_eq!(h.app.terminal_size(), (160, 47));
    h.rakumux().await;
    assert!(!h.app.zoomed);
    assert_eq!(h.app.focus, Focus::List);
    h.press(KeyCode::Esc).await;

    // Help and Settings.
    h.prefix('?').await;
    assert_eq!(settings_tab(&h), Some(ModalTab::Overview));
    h.press(KeyCode::Esc).await;
    assert!(matches!(h.app.mode, AppMode::Normal));
    assert_eq!(h.app.focus, Focus::List);
    h.press(KeyCode::Char(',')).await;
    assert_eq!(settings_tab(&h), Some(ModalTab::Settings));
    h.press(KeyCode::Esc).await;
    assert!(matches!(h.app.mode, AppMode::Normal));
    h.press(KeyCode::Esc).await;
    assert_eq!(h.app.focus, Focus::Session);

    // Rename still uses a dialog.
    h.prefix('r').await;
    assert!(matches!(h.app.mode, AppMode::Renaming(_)));
    h.press(KeyCode::Esc).await;
    // Close asks first, then kills.
    h.press(KeyCode::Char('x')).await;
    match &h.app.mode {
        AppMode::Confirm(dialog) => assert_eq!(
            dialog.action,
            ConfirmAction::CloseSession {
                id: id("A"),
                name: "a".into()
            }
        ),
        _ => panic!("expected a confirmation"),
    }
    h.press(KeyCode::Char('y')).await;
    assert!(h.fake.calls().contains(&"kill A tree=false".to_string()));
    // Nothing but the literal key reached the program.
    assert!(h
        .fake
        .outgoing(index)
        .iter()
        .all(|m| !matches!(m, AttachOutgoing::Input(_))));
}

#[tokio::test]
async fn cycle_keys_move_in_rakumux_mode_and_only_on_request_in_sessions() {
    let mut h = harness(vec![
        aged("A", "a", 1, 30),
        aged("B", "b", 2, 20),
        aged("C", "c", 3, 10),
    ]);
    assert_eq!(h.selected().as_deref(), Some("A"));
    h.alt(KeyCode::Down).await;
    assert_eq!(h.selected().as_deref(), Some("B"));
    assert_eq!(h.last_attach().1.role, Role::Observer);
    h.alt(KeyCode::Up).await;
    h.alt(KeyCode::Up).await;
    assert_eq!(h.selected().as_deref(), Some("C"), "wraps around");
    h.alt(KeyCode::Down).await;
    assert_eq!(h.selected().as_deref(), Some("A"));

    // In a session they go to the program by default (OpenCode, Pi and
    // Claude Code use them).
    h.press(KeyCode::Enter).await;
    let (a_index, _) = h.last_attach();
    h.fake.outgoing(a_index);
    h.alt(KeyCode::Down).await;
    assert_eq!(h.selected().as_deref(), Some("A"));
    assert_eq!(
        h.fake.outgoing(a_index),
        vec![AttachOutgoing::Input(b"\x1b[1;3B".to_vec())]
    );

    // Turned on, they switch sessions from inside one, and never reach the
    // program.
    h.app.settings.sessions.cycle_keys_in_session = true;
    h.alt(KeyCode::Down).await;
    assert!(h
        .fake
        .outgoing(a_index)
        .iter()
        .all(|m| !matches!(m, AttachOutgoing::Input(_))));
    let (_, request) = h.last_attach();
    assert_eq!((request.id.as_str(), request.role), ("B", Role::Controller));
    assert_eq!(h.app.focus, Focus::Session);
    // Going in touches B, which moves nothing: the next step goes on to C,
    // and the order is the same back in Rakumux mode.
    h.event(
        "B",
        SessionEvent::Updated {
            session: aged("B", "b", 2, 99),
        },
    );
    h.alt(KeyCode::Down).await;
    assert_eq!(h.last_attach().1.id, id("C"));
    h.rakumux().await;
    assert_eq!(visible_ids(&h), ["A", "B", "C"]);
}

#[tokio::test]
async fn cycle_keys_can_be_turned_off() {
    let fake = FakeApi::new(vec![view("A", "a", 30), view("B", "b", 20)]);
    let dir = tempfile::tempdir().unwrap();
    let mut options = options(&fake, scope(), &dir);
    options.settings.sessions.cycle_keys.previous.clear();
    options.settings.sessions.cycle_keys.next.clear();
    let mut h = start(options, fake, dir);
    assert!(h.app.cycle_keys.is_none());
    assert_eq!(h.app.modal_context(false).cycle_keys, "");
    // Inside a session the key now reaches the program.
    h.press(KeyCode::Enter).await;
    let (index, _) = h.last_attach();
    h.fake.outgoing(index);
    h.alt(KeyCode::Down).await;
    assert_eq!(h.selected().as_deref(), Some("A"));
    assert_eq!(
        h.fake.outgoing(index),
        vec![AttachOutgoing::Input(b"\x1b[1;3B".to_vec())]
    );
}

#[tokio::test]
async fn nesting_guard_never_attaches_the_session_we_run_in() {
    let fake = FakeApi::new(vec![aged("A", "self", 1, 30), aged("B", "other", 2, 20)]);
    let dir = tempfile::tempdir().unwrap();
    let mut options = options(&fake, scope(), &dir);
    options.self_session = Some(id("A"));
    let mut h = start(options, fake, dir);
    assert_eq!(h.selected().as_deref(), Some("A"));
    assert_eq!(h.app.detail.view, DetailView::SelfSession(id("A")));
    assert_eq!(h.fake.attach_count(), 0);
    h.press(KeyCode::Enter).await;
    assert_eq!(h.app.focus, Focus::List);
    assert_eq!(h.fake.attach_count(), 0);
    assert!(h.app.status().unwrap().contains("runs in"));
    // Cycling from inside another session skips into Rakumux mode, not
    // into the guarded session.
    h.app.settings.sessions.cycle_keys_in_session = true;
    h.press(KeyCode::Down).await;
    h.press(KeyCode::Enter).await;
    assert_eq!(h.app.focus, Focus::Session);
    h.alt(KeyCode::Down).await;
    assert_eq!(h.selected().as_deref(), Some("A"));
    assert_eq!(h.app.focus, Focus::List);
    assert!(h.fake.calls().iter().all(|c| !c.starts_with("attach A")));
}

#[tokio::test]
async fn another_client_taking_control_returns_focus_to_the_list() {
    let mut h = harness(vec![view("A", "a", 10)]);
    let (index, _) = h.last_attach();
    h.press(KeyCode::Enter).await;
    h.attach_event(
        index,
        AttachEvent::Event(StreamEvent::RoleChanged {
            role: Role::Observer,
        }),
    );
    assert_eq!(h.app.focus, Focus::List);
    assert!(h.app.status().unwrap().contains("took control"));
    assert_eq!(
        h.app.detail.attachment.as_ref().unwrap().role,
        Role::Observer
    );
}

#[tokio::test]
async fn going_straight_back_in_isnt_mistaken_for_another_client() {
    let mut h = harness(vec![view("A", "a", 10)]);
    let (index, _) = h.last_attach();
    // Promote, Demote, Promote before the daemon's answers arrive.
    h.press(KeyCode::Enter).await;
    h.rakumux().await;
    h.press(KeyCode::Esc).await;
    assert_eq!(h.app.focus, Focus::Session);
    for role in [Role::Controller, Role::Observer, Role::Controller] {
        h.attach_event(index, AttachEvent::Event(StreamEvent::RoleChanged { role }));
    }
    assert_eq!(h.app.focus, Focus::Session);
    assert!(h.app.status().is_none(), "{:?}", h.app.status());
    assert_eq!(
        h.app.detail.attachment.as_ref().unwrap().role,
        Role::Controller
    );
    // A change nobody here asked for is still another client's.
    h.attach_event(
        index,
        AttachEvent::Event(StreamEvent::RoleChanged {
            role: Role::Observer,
        }),
    );
    assert_eq!(h.app.focus, Focus::List);
    assert!(h.app.status().unwrap().contains("took control"));
}

#[tokio::test]
async fn output_is_fed_in_order_and_gaps_reattach() {
    let mut h = harness(vec![view("A", "a", 10)]);
    let (index, _) = h.last_attach();
    // The fake's checkpoint ends at offset 100.
    h.attach_event(
        index,
        AttachEvent::Output {
            offset: 100,
            bytes: b" more".to_vec(),
        },
    );
    h.attach_event(
        index,
        AttachEvent::Output {
            offset: 98,
            bytes: b"re".to_vec(),
        },
    );
    let attachment = h.app.detail.attachment.as_ref().unwrap();
    assert_eq!(attachment.offset, 105);
    let attaches = h.fake.attach_count();
    h.attach_event(
        index,
        AttachEvent::Output {
            offset: 200,
            bytes: b"x".to_vec(),
        },
    );
    assert_eq!(h.fake.attach_count(), attaches + 1, "a gap re-attaches");
}

/// The style of the first cell of `text` on the screen drawn at 120×40.
fn cell_of(h: &mut Harness, text: &str) -> ratatui::buffer::Cell {
    cell_within(h, text, 120)
}

/// The style of the first cell of `text` within the first `columns`
/// columns of the screen drawn at 120×40 (e.g. only the session list).
fn cell_within(h: &mut Harness, text: &str, columns: u16) -> ratatui::buffer::Cell {
    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(120, 40)).unwrap();
    terminal.draw(|f| crate::ui::draw(f, &mut h.app)).unwrap();
    let buffer = terminal.backend().buffer().clone();
    for y in 0..40 {
        let row: String = (0..columns)
            .map(|x| buffer.get(x, y).symbol().to_string())
            .collect();
        if let Some(x) = row.find(text) {
            let x = row[..x].chars().count() as u16;
            return buffer.get(x, y).clone();
        }
    }
    panic!("{text:?} isn't on the screen");
}

#[tokio::test]
async fn the_session_list_is_never_faded() {
    // Switching input focus never changes the session list's styling.
    let mut h = harness(vec![view("A", "zebra", 10)]);
    let width = h.app.screen().list.unwrap().width;
    let rakumux = cell_within(&mut h, "zebra", width);
    h.press(KeyCode::Enter).await;
    assert_eq!(h.app.focus, Focus::Session);
    assert_eq!(cell_within(&mut h, "zebra", width), rakumux);
}

#[tokio::test]
async fn live_previews_recede_in_rakumux_mode_and_more_under_dialogs() {
    use ratatui::style::{Color, Modifier};

    for layout in [SessionLayout::Sidebar, SessionLayout::Tabs] {
        let mut h = harness(vec![view("A", "a", 10), view("B", "b", 20)]);
        h.app.set_layout(layout);
        let output = b"\r\n\x1b[1;38;2;200;120;80;48;2;40;50;60mpreview-color\x1b[0m";
        let (index, _) = h.last_attach();
        h.attach_event(
            index,
            AttachEvent::Output {
                offset: 100,
                bytes: output.to_vec(),
            },
        );
        let p = crate::theme::palette();
        // Browsing visibly fades the preview without losing boldness or colours.
        assert_eq!(h.app.focus, Focus::List);
        let preview = cell_of(&mut h, "preview-color");
        match p.faded(
            Color::Rgb(200, 120, 80),
            crate::components::utils::PREVIEW_FADE,
        ) {
            Some(fg) => {
                assert_eq!(preview.fg, fg);
                assert!(!preview.modifier.contains(Modifier::DIM));
            }
            None => assert!(preview.modifier.contains(Modifier::DIM)),
        }
        assert_eq!(
            preview.bg,
            p.faded(
                Color::Rgb(40, 50, 60),
                crate::components::utils::PREVIEW_FADE
            )
            .unwrap_or(Color::Rgb(40, 50, 60))
        );
        assert!(preview.modifier.contains(Modifier::BOLD));
        // Enter restores the program's exact colours; leaving fades only once.
        h.press(KeyCode::Enter).await;
        assert_eq!(h.app.focus, Focus::Session);
        let active = cell_of(&mut h, "preview-color");
        assert_eq!(active.fg, Color::Rgb(200, 120, 80));
        assert_eq!(active.bg, Color::Rgb(40, 50, 60));
        assert!(active.modifier.contains(Modifier::BOLD));
        assert!(!active.modifier.contains(Modifier::DIM));
        h.rakumux().await;
        assert_eq!(cell_of(&mut h, "preview-color"), preview);
        // Dialogs still fade the terminal behind them.
        h.press(KeyCode::Char('?')).await;
        let obscured = cell_of(&mut h, "preview-color");
        match p.faded(active.fg, crate::components::utils::FADE_TEXT) {
            Some(faded) => {
                assert_eq!(obscured.fg, faded);
                assert_ne!(obscured.fg, preview.fg);
            }
            None => assert!(obscured.modifier.contains(Modifier::DIM)),
        }
        h.press(KeyCode::Esc).await;
        assert_eq!(cell_of(&mut h, "preview-color"), preview);
        // Selecting another session applies the same fade to its output.
        assert_eq!(h.selected().as_deref(), Some("B"));
        h.press(KeyCode::Up).await;
        assert_eq!(h.selected().as_deref(), Some("A"));
        let (index, _) = h.last_attach();
        h.attach_event(
            index,
            AttachEvent::Output {
                offset: 100,
                bytes: output.to_vec(),
            },
        );
        assert_eq!(cell_of(&mut h, "preview-color"), preview);
    }
}

#[tokio::test]
async fn the_folder_filter_and_new_session_keep_the_session_in_view() {
    let mut h = harness(vec![view("A", "a", 10), view("B", "b", 20)]);
    let shown = h.app.detail.view.session_id().cloned();
    assert!(shown.is_some());
    let attaches = h.fake.attach_count();
    // + New session at the bottom, then the folder filter at the top.
    h.press(KeyCode::Char('G')).await;
    assert_eq!(h.app.list.selection(), &session_list::Selection::NewSession);
    assert_eq!(h.app.detail.view.session_id(), shown.as_ref());
    h.press(KeyCode::Char('g')).await;
    h.press(KeyCode::Char('g')).await;
    assert_eq!(h.app.list.selection(), &session_list::Selection::Folders);
    // The pane went A → (last session) → … but never empty, and moving
    // between rows that aren't sessions doesn't attach again.
    assert!(h.app.detail.view.session_id().is_some());
    let before = h.fake.attach_count();
    h.press(KeyCode::Char('G')).await;
    h.press(KeyCode::Char('g')).await;
    h.press(KeyCode::Char('g')).await;
    assert_eq!(h.fake.attach_count(), before);
    assert!(h.fake.attach_count() >= attaches);
}

// ---------------------------------------------------------------- exited and dead

#[tokio::test]
async fn esc_with_no_session_to_go_back_to_goes_into_the_one_in_view() {
    // A fresh start (or a reloaded UI) is in Rakumux mode without a session
    // it came from: Esc still leaves Rakumux mode, into the session shown.
    let mut h = harness(vec![view("A", "a", 20), view("B", "b", 10)]);
    assert_eq!(h.app.focus, Focus::List);
    assert!(h.app.came_from.is_none());
    let shown = h.app.detail.session_id().cloned().unwrap();
    h.press(KeyCode::Esc).await;
    assert_eq!(h.app.focus, Focus::Session);
    assert_eq!(h.app.detail.session_id(), Some(&shown));
    // With no running session in view it says so instead.
    h.rakumux().await;
    h.app.came_from = None;
    h.app.list.select(session_list::Selection::NewSession);
    h.app.reconcile_detail();
    h.app.detail.view = DetailView::Empty;
    h.press(KeyCode::Esc).await;
    assert_eq!(h.app.focus, Focus::List);
    assert!(h.app.status().unwrap().contains("No session to go back to"));
}

#[tokio::test]
async fn exiting_the_session_you_work_in_deletes_it() {
    let mut h = harness(vec![view("A", "a", 20), view("B", "b", 10)]);
    h.press(KeyCode::Enter).await;
    assert_eq!(h.app.focus, Focus::Session);
    let (index, request) = h.last_attach();
    assert_eq!(request.id.as_str(), "A");
    assert_eq!(
        h.app.detail.attachment.as_ref().unwrap().role,
        Role::Controller
    );
    h.attach_event(
        index,
        AttachEvent::Event(StreamEvent::Exited { code: Some(0) }),
    );
    assert!(h.fake.calls().iter().any(|c| c == "delete A"));
    assert!(h.app.list.get(&id("A")).is_none(), "gone from the list");
    assert_eq!(h.app.focus, Focus::List);
    assert_eq!(h.selected().as_deref(), Some("B"));
    assert_ne!(h.app.detail.session_id(), Some(&id("A")));
    assert_eq!(h.app.status(), Some("Deleted a"));
}

#[tokio::test]
async fn a_session_ending_in_the_background_stays_and_enter_restarts() {
    let mut h = harness(vec![view("A", "a", 10)]);
    // Previewed in Rakumux mode, not worked in.
    let (index, _) = h.last_attach();
    h.attach_event(
        index,
        AttachEvent::Event(StreamEvent::Exited { code: Some(3) }),
    );
    assert!(!h.fake.calls().iter().any(|c| c.starts_with("delete")));
    assert_eq!(h.app.focus, Focus::List);
    assert_eq!(
        h.app.detail.view,
        DetailView::Saved {
            id: id("A"),
            status: SessionStatus::Exited,
            exit_code: Some(3)
        }
    );
    assert!(h.app.detail.terminal.is_some(), "final screen kept");
    h.press(KeyCode::Enter).await;
    assert!(h
        .fake
        .calls()
        .iter()
        .any(|c| c.starts_with("revive A resume=false")));
    let (_, request) = h.last_attach();
    assert_eq!((request.id.as_str(), request.role), ("A", Role::Controller));
    assert_eq!(h.app.focus, Focus::Session);
}

#[tokio::test]
async fn dead_session_shows_saved_output_and_enter_revives() {
    let mut dead = view("D", "dead-one", 10);
    dead.status = SessionStatus::Dead;
    dead.terminal = None;
    let fake = FakeApi::new(vec![dead]);
    fake.set_read("D", "line one\nline two");
    let dir = tempfile::tempdir().unwrap();
    let options = options(&fake, scope(), &dir);
    let mut h = start(options, fake, dir);
    assert!(h
        .fake
        .calls()
        .iter()
        .any(|c| c.starts_with("read D Recent")));
    assert!(matches!(
        h.app.detail.view,
        DetailView::Saved {
            status: SessionStatus::Dead,
            ..
        }
    ));
    assert_eq!(h.fake.attach_count(), 0);
    h.press(KeyCode::Enter).await;
    assert!(h
        .fake
        .calls()
        .iter()
        .any(|c| c.starts_with("revive D resume=true")));
    assert_eq!(h.app.focus, Focus::Session);
    assert_eq!(h.app.detail.view, DetailView::Live(id("D")));
}

// ---------------------------------------------------------------- dialogs

#[tokio::test]
async fn new_session_creates_immediately_and_focuses_the_shell_without_a_dialog() {
    let mut h = harness(vec![view("A", "a", 10)]);

    h.press(KeyCode::Char('n')).await;
    assert!(matches!(h.app.mode, AppMode::Normal));

    // The folder and the login shell: no command, no startup input.
    let creates = h.fake.creates();
    assert_eq!(creates.len(), 1);
    let create = &creates[0];
    assert_eq!(create.scope, Some(scope()));
    assert_eq!(create.name, None);
    assert_eq!(create.cwd.as_deref(), Some(scope().path()));
    assert_eq!(create.argv, None);
    assert!(create.startup_cmds.is_empty());
    assert_eq!((create.cols, create.rows), h.app.terminal_size());

    let new_id = h.app.list.selected_id().cloned().unwrap();
    assert_eq!(new_id.as_str(), "N1");
    assert!(h.app.list.get(&new_id).unwrap().auto_named);
    let (_, request) = h.last_attach();
    assert_eq!(
        (request.id.clone(), request.role),
        (new_id, Role::Controller)
    );
    assert_eq!(h.app.focus, Focus::Session);
}

#[tokio::test]
async fn enter_on_new_session_generates_a_name_and_goes_straight_into_session_mode() {
    let mut h = harness(vec![]);
    h.press(KeyCode::Enter).await;
    assert!(matches!(h.app.mode, AppMode::Normal));
    let create = h.fake.creates().pop().unwrap();
    assert_eq!(create.name, None);
    assert_eq!(create.cwd.as_deref(), Some(scope().path()));
    let new_id = h.app.list.selected_id().cloned().unwrap();
    assert!(h.app.list.get(&new_id).unwrap().auto_named);

    assert_eq!(h.app.focus, Focus::Session);
    // Names remain editable after creation with the existing rename action.
    h.rakumux().await;
    h.press(KeyCode::Char('r')).await;
    assert!(matches!(h.app.mode, AppMode::Renaming(_)));
    assert_eq!(h.fake.creates().len(), 1);
}

#[tokio::test]
async fn pending_session_creation_cannot_duplicate_creates_or_send_input_to_the_previous_session() {
    let mut h = harness(vec![view("A", "a", 1)]);
    h.press(KeyCode::Enter).await;
    let (index, _) = h.last_attach();
    h.fake.outgoing(index);
    h.fake.clear_calls();
    h.app.creating_session = true;
    h.app.phone_offer_pending = true;
    h.app.focus = Focus::List;
    assert!(
        !h.app.offer_phone_access(),
        "onboarding must not interrupt immediate session creation"
    );
    h.app.focus = Focus::Session;
    for key in ['n', 'x', 'q'] {
        assert_eq!(h.press(KeyCode::Char(key)).await, AppResult::Continue);
    }
    h.app.handle_paste("must not reach the old shell");
    assert!(h.fake.creates().is_empty());
    assert!(h.fake.outgoing(index).is_empty());
    assert!(h.app.input_is_private());
    h.app.creating_session = false;
}

#[tokio::test]
async fn create_errors_are_shown_without_a_modal_and_allow_retry() {
    let dir = tempfile::tempdir().unwrap();
    let scope = ScopeRoot::resolve(dir.path()).unwrap();
    let fake = FakeApi::new(vec![]);
    fake.fail_next(
        "create",
        ApiError::new(ErrorCode::InvalidArgument, "name taken"),
    );
    let home = tempfile::tempdir().unwrap();
    let options = options(&fake, scope, &home);
    let mut h = start(options, fake, home);
    h.press(KeyCode::Enter).await; // "+ New session" row
    assert!(matches!(h.app.mode, AppMode::Normal));
    assert!(h.app.status().unwrap().contains("name taken"));
    assert!(!h.app.creating_session);
    h.press(KeyCode::Char('n')).await;
    assert_eq!(h.app.focus, Focus::Session);
}

#[tokio::test]
async fn rename_dialog_renames_and_reports_errors() {
    let mut h = harness(vec![view("A", "old", 10)]);
    h.press(KeyCode::Char('r')).await;
    match &h.app.mode {
        AppMode::Renaming(dialog) => assert_eq!(dialog.input.value(), "old"),
        _ => panic!("no rename dialog"),
    }
    h.fake.fail_next(
        "rename",
        ApiError::new(ErrorCode::InvalidArgument, "name taken"),
    );
    h.ctrl('u').await;
    h.type_text("api work").await;
    h.press(KeyCode::Enter).await;
    match &h.app.mode {
        AppMode::Renaming(dialog) => {
            assert!(dialog
                .error_message
                .as_deref()
                .unwrap()
                .contains("name taken"))
        }
        _ => panic!("dialog closed on error"),
    }
    h.press(KeyCode::Enter).await;
    assert!(matches!(h.app.mode, AppMode::Normal));
    assert!(h.fake.calls().contains(&"rename A api work".to_string()));
    assert_eq!(h.app.list.get(&id("A")).unwrap().name, "api work");
}

#[tokio::test]
async fn d_and_dd_delete_only_after_confirmation_in_both_layouts() {
    for layout in [SessionLayout::Sidebar, SessionLayout::Tabs] {
        for keys in ["d", "dd"] {
            for confirm in [KeyCode::Enter, KeyCode::Char('y')] {
                let mut h = harness(vec![view("A", "a", 20), view("B", "b", 10)]);
                h.app.settings.sessions.layout = layout;
                for cancel in [KeyCode::Char('n'), KeyCode::Esc] {
                    h.type_text(keys).await;
                    assert!(matches!(
                        &h.app.mode,
                        AppMode::Confirm(dialog)
                            if matches!(&dialog.action, ConfirmAction::DeleteSession { id: target, .. } if *target == id("A"))
                    ));
                    assert_eq!(h.app.pending_key, None);
                    assert!(!h.fake.calls().iter().any(|c| c.starts_with("delete")));
                    h.press(cancel).await;
                    assert!(matches!(h.app.mode, AppMode::Normal));
                }
                h.type_text(keys).await;
                h.press(confirm).await;
                assert_eq!(
                    h.fake.calls().iter().filter(|c| *c == "delete A").count(),
                    1
                );
                assert!(h.app.list.get(&id("A")).is_none());
                assert_eq!(h.selected().as_deref(), Some("B"));
                assert_eq!(h.app.detail.view, DetailView::Live(id("B")));
            }
        }
    }
}

#[tokio::test]
async fn d_types_in_filters_and_sessions_without_opening_delete_confirmation() {
    let mut h = harness(vec![view("A", "dialog", 10)]);
    h.press(KeyCode::Char('/')).await;
    h.press(KeyCode::Char('d')).await;
    assert!(matches!(h.app.mode, AppMode::Normal));
    assert_eq!(h.app.list.filter.value(), "d");
    h.press(KeyCode::Esc).await;
    h.press(KeyCode::Enter).await;
    assert_eq!(h.app.focus, Focus::Session);
    let (index, _) = h.last_attach();
    h.fake.outgoing(index);
    h.type_text("dd").await;
    assert!(matches!(h.app.mode, AppMode::Normal));
    assert_eq!(
        h.fake.outgoing(index),
        vec![
            AttachOutgoing::Input(b"d".to_vec()),
            AttachOutgoing::Input(b"d".to_vec()),
        ]
    );
    assert!(!h.fake.calls().iter().any(|c| c.starts_with("delete")));
}

/// The open modal's tab (Settings or Help), or `None` when none is open.
/// Settings with its first action selected, below the settings.
fn settings_on_actions(in_session: bool) -> AppMode {
    let rows = SettingsItem::ALL.len();
    AppMode::Modal {
        state: ModalState::new(ModalTab::Settings, vec![String::new(); rows]).with_selected(rows),
        in_session,
    }
}

fn settings_tab(h: &Harness) -> Option<ModalTab> {
    match &h.app.mode {
        AppMode::Modal { state, .. } => Some(state.tab),
        _ => None,
    }
}

#[tokio::test]
async fn help_opens_closes_and_lets_cycle_keys_through() {
    let mut h = harness(vec![view("A", "a", 20), view("B", "b", 10)]);
    h.press(KeyCode::Char('?')).await;
    assert!(matches!(
        h.app.mode,
        AppMode::Modal {
            in_session: false,
            ..
        }
    ));
    assert_eq!(settings_tab(&h), Some(ModalTab::Overview));
    h.press(KeyCode::Tab).await;
    assert_eq!(settings_tab(&h), Some(ModalTab::Sessions));
    h.alt(KeyCode::Down).await;
    assert_eq!(h.selected().as_deref(), Some("B"));
    assert!(matches!(h.app.mode, AppMode::Modal { .. }));
    h.press(KeyCode::Char('q')).await;
    assert!(matches!(h.app.mode, AppMode::Normal));
    // q in the list quits.
    assert_eq!(h.press(KeyCode::Char('q')).await, AppResult::Exit);
}

#[tokio::test]
async fn settings_and_help_open_from_the_list_with_their_keys() {
    let mut h = harness(vec![view("A", "a", 20)]);
    h.press(KeyCode::Char('o')).await;
    assert_eq!(settings_tab(&h), Some(ModalTab::Settings));
    // Typing searches it; Esc clears that, then closes it.
    h.press(KeyCode::Char('o')).await;
    h.press(KeyCode::Esc).await;
    assert_eq!(settings_tab(&h), Some(ModalTab::Settings));
    h.press(KeyCode::Esc).await;
    assert!(matches!(h.app.mode, AppMode::Normal));
    h.press(KeyCode::Char('?')).await;
    assert_eq!(settings_tab(&h), Some(ModalTab::Overview));
    h.press(KeyCode::Char('5')).await;
    assert_eq!(settings_tab(&h), Some(ModalTab::License));
    h.press(KeyCode::Char('?')).await;
    assert!(matches!(h.app.mode, AppMode::Normal));
    // `,` opens Settings too; the Rakumux key closes a modal.
    h.press(KeyCode::Char(',')).await;
    assert_eq!(settings_tab(&h), Some(ModalTab::Settings));
    // One page: number keys and Tab have nothing to switch to.
    for key in [KeyCode::Char('2'), KeyCode::Tab] {
        h.press(key).await;
        assert_eq!(settings_tab(&h), Some(ModalTab::Settings));
    }
    h.rakumux().await;
    assert!(matches!(h.app.mode, AppMode::Normal));
    assert_eq!(h.app.focus, Focus::List);
}

#[tokio::test]
async fn settings_runs_the_selected_action() {
    let mut h = harness(vec![view("A", "a", 20), view("B", "b", 10)]);
    let open_keys = |h: &mut Harness| {
        h.app.mode = settings_on_actions(h.app.focus == Focus::Session);
    };
    let row = |action: crate::help::KeyAction| {
        crate::help::KeyAction::ALL
            .iter()
            .position(|a| *a == action)
            .unwrap()
    };
    // New session.
    open_keys(&mut h);
    for _ in 0..row(crate::help::KeyAction::NewSession) {
        h.press(KeyCode::Down).await;
    }
    h.press(KeyCode::Enter).await;
    assert!(matches!(h.app.mode, AppMode::Normal));
    assert_eq!(h.app.focus, Focus::Session);
    h.rakumux().await;
    // Next session, from Rakumux mode.
    open_keys(&mut h);
    for _ in 0..row(crate::help::KeyAction::NextSession) {
        h.press(KeyCode::Down).await;
    }
    h.press(KeyCode::Enter).await;
    assert!(matches!(h.app.mode, AppMode::Normal));
    assert_eq!(h.selected().as_deref(), Some("B"));
    // Help opens Help; Quit quits.
    open_keys(&mut h);
    for _ in 0..row(crate::help::KeyAction::Help) {
        h.press(KeyCode::Down).await;
    }
    h.press(KeyCode::Enter).await;
    assert_eq!(settings_tab(&h), Some(ModalTab::Overview));
    h.press(KeyCode::Esc).await;
    open_keys(&mut h);
    h.press(KeyCode::End).await;
    assert_eq!(h.press(KeyCode::Enter).await, AppResult::Exit);
    // From a session: "Rakumux mode" leaves it, "Back to the session"
    // returns.
    h.press(KeyCode::Enter).await;
    assert_eq!(h.app.focus, Focus::Session);
    open_keys(&mut h);
    h.press(KeyCode::Enter).await;
    assert_eq!(h.app.focus, Focus::List);
    open_keys(&mut h);
    for _ in 0..row(crate::help::KeyAction::BackToSession) {
        h.press(KeyCode::Down).await;
    }
    h.press(KeyCode::Enter).await;
    assert_eq!(h.app.focus, Focus::Session);
}

#[tokio::test]
async fn shift_r_asks_before_restarting_only_the_ui() {
    for confirm in [KeyCode::Enter, KeyCode::Char('y')] {
        let mut h = harness(vec![view("A", "a", 20)]);
        let (index, _) = h.last_attach();
        h.fake.outgoing(index);
        h.fake.clear_calls();
        // Repeating the shortcut must not confirm the restart.
        h.type_text("RR").await;
        assert!(!h.app.restart_requested);
        let AppMode::Confirm(dialog) = &h.app.mode else {
            panic!("no restart warning")
        };
        assert_eq!(dialog.action, ConfirmAction::RestartUi);
        assert_eq!(dialog.title, "Restart Rakumux?");
        assert!(dialog
            .message
            .contains("all running sessions will keep running"));
        h.press(confirm).await;
        assert!(h.app.restart_requested);
        assert!(h.fake.calls().is_empty());
        assert!(h.fake.outgoing(index).is_empty());
        assert_eq!(
            h.app.list.get(&id("A")).unwrap().status,
            SessionStatus::Live
        );
    }
}

#[tokio::test]
async fn restart_confirmation_can_be_cancelled_without_affecting_sessions() {
    for cancel in [KeyCode::Esc, KeyCode::Char('n'), KeyCode::Char('q')] {
        let mut h = harness(vec![view("A", "a", 20)]);
        h.fake.clear_calls();
        h.press(KeyCode::Char('R')).await;
        h.press(cancel).await;
        assert!(matches!(h.app.mode, AppMode::Normal));
        assert!(!h.app.restart_requested);
        assert!(h.fake.calls().is_empty());
    }
}

#[tokio::test]
async fn a_ui_restart_does_not_require_a_daemon_connection() {
    let mut h = harness(vec![]);
    h.app.connection = Connection::Connecting;
    h.press(KeyCode::Char('R')).await;
    assert!(!h.app.restart_requested);
    h.press(KeyCode::Enter).await;
    assert!(h.app.restart_requested);
}

#[tokio::test]
async fn shift_r_still_types_in_a_session_and_in_the_list_filter() {
    let mut h = harness(vec![view("A", "a", 20)]);
    h.press(KeyCode::Enter).await;
    let (index, _) = h.last_attach();
    h.fake.outgoing(index);
    h.press(KeyCode::Char('R')).await;
    assert!(!h.app.restart_requested);
    assert_eq!(
        h.fake.outgoing(index),
        vec![AttachOutgoing::Input(b"R".to_vec())]
    );
    h.rakumux().await;
    h.press(KeyCode::Char('/')).await;
    h.press(KeyCode::Char('R')).await;
    assert!(!h.app.restart_requested);
    assert_eq!(h.app.list.filter.value(), "R");
}

#[tokio::test]
async fn shift_u_updates_after_confirmation_and_reloads_to_restart_the_server_too() {
    let mut h = harness(vec![view("A", "a", 20)]);
    let updater = Arc::new(testing::FakeUpdater::default());
    *updater.latest.lock().unwrap() = Some("99.1.0".into());
    *updater.launcher.lock().unwrap() = Some("/updated/rakumux.sh".into());
    h.app.updater = updater.clone();
    let calls_before = h.fake.calls();
    h.key(crossterm::event::KeyEvent::new(
        KeyCode::Char('U'),
        KeyModifiers::SHIFT,
    ))
    .await;
    assert!(
        matches!(&h.app.mode, AppMode::Upgrade(dialog) if dialog.update_available && !dialog.installing)
    );
    assert_eq!(*updater.calls.lock().unwrap(), ["check"]);
    assert!(
        !h.app.restart_requested,
        "a version check is not install authorization"
    );
    h.press(KeyCode::Enter).await;
    assert_eq!(*updater.calls.lock().unwrap(), ["check", "install 99.1.0"]);
    assert!(h.app.restart_requested);
    // The reloaded UI restarts the server and its services (`--after-update`).
    assert!(h.app.restart_after_update);
    assert_eq!(
        h.app.restart_launcher.as_deref(),
        Some(std::path::Path::new("/updated/rakumux.sh"))
    );
    assert_eq!(
        h.fake.calls(),
        calls_before,
        "the old UI never stops or restarts the daemon, nor touches sessions"
    );
}

/// Reloaded for an installed update (`--after-update`), the UI restarts a
/// server of another version in place, then its services: one restart for
/// both, sessions running on.
#[tokio::test]
async fn after_an_update_the_reloaded_ui_restarts_the_server_and_its_services() {
    let fake = FakeApi::new(vec![view("A", "a", 10)]);
    fake.state.lock().unwrap().restarts_in_place = true;
    let dir = tempfile::tempdir().unwrap();
    let mut options = options(&fake, scope(), &dir);
    let account = Arc::new(testing::FakeAccount::signed_in());
    let phone = Arc::new(testing::FakePhone::default());
    options.account = account.clone();
    options.phone = phone.clone();
    let mut app = App::new(options);
    app.resize(160, 48);
    app.server_after_update = true;
    app.start();
    app.process_pending();
    let mut h = Harness {
        app,
        fake,
        home: dir,
    };
    let restarts = |h: &Harness| {
        h.fake
            .calls()
            .iter()
            .filter(|c| c.starts_with("restart_daemon"))
            .count()
    };
    assert_eq!(restarts(&h), 1, "{:?}", h.fake.calls());
    assert!(
        account.calls().contains(&"restart"),
        "{:?}",
        account.calls()
    );
    assert!(
        phone.calls().contains(&"restart_api"),
        "{:?}",
        phone.calls()
    );
    assert!(h.app.connection.is_connected());
    assert!(matches!(h.app.mode, AppMode::Normal));
    assert_eq!(
        h.app.status(),
        Some("Restarted the Rakumux server and its services; your sessions kept running.")
    );
    // Once: reconnecting later restarts nothing.
    h.app.refresh();
    h.app.process_pending();
    assert_eq!(restarts(&h), 1);
}

#[tokio::test]
async fn with_automatic_updates_off_cancel_errors_and_cached_availability_never_install() {
    let mut h = harness(vec![view("A", "a", 20)]);
    h.app.settings.sessions.auto_update = false;
    let updater = Arc::new(testing::FakeUpdater::default());
    *updater.latest.lock().unwrap() = Some("99.1.0".into());
    h.app.updater = updater.clone();
    h.press(KeyCode::Char('U')).await;
    h.press(KeyCode::Esc).await;
    h.app.load_update_state();
    h.app.on_tick(std::time::Instant::now());
    h.app.process_pending();
    assert_eq!(*updater.calls.lock().unwrap(), ["check"]);
    assert!(!h.app.restart_requested);
    *updater.install_error.lock().unwrap() =
        Some("SHA-256 checksum mismatch; update was not installed".into());
    h.press(KeyCode::Char('U')).await;
    h.press(KeyCode::Enter).await;
    assert!(
        matches!(&h.app.mode, AppMode::Upgrade(dialog) if dialog.error_message.as_deref().is_some_and(|text| text.contains("checksum mismatch")))
    );
    assert!(!h.app.restart_requested);
    h.press(KeyCode::Esc).await;
    *updater.check_error.lock().unwrap() = Some("Source build: rebuild with ./build.sh".into());
    h.press(KeyCode::Char('U')).await;
    assert!(
        matches!(&h.app.mode, AppMode::Upgrade(dialog) if !dialog.update_available && dialog.error_message.as_ref().unwrap().contains("Source build"))
    );
    assert!(!h.app.restart_requested);
}

#[tokio::test]
async fn shift_u_on_a_source_build_says_a_release_is_out_and_installs_nothing() {
    let mut h = harness(vec![view("A", "a", 20)]);
    let updater = Arc::new(testing::FakeUpdater::default());
    *updater.latest.lock().unwrap() = Some("99.1.0".into());
    *updater.method.lock().unwrap() = Some(crate::updater::InstallMethod::Source);
    h.app.updater = updater.clone();
    h.press(KeyCode::Char('U')).await;
    let AppMode::Upgrade(dialog) = &h.app.mode else {
        panic!("no update dialog");
    };
    assert!(!dialog.update_available);
    assert!(dialog
        .info_message
        .as_deref()
        .is_some_and(|info| info.contains("99.1.0") && info.contains("./build.sh")));
    h.press(KeyCode::Enter).await;
    assert_eq!(updater.calls(), ["check"]);
    assert!(!h.app.restart_requested);
    assert_eq!(h.app.pending_update_version, None);
}

#[tokio::test]
async fn stale_update_jobs_are_ignored_and_uppercase_u_still_types_in_sessions() {
    let mut h = harness(vec![view("A", "a", 20)]);
    h.press(KeyCode::Char('U')).await;
    let generation = h.app.update_generation;
    h.press(KeyCode::Esc).await;
    h.app.handle_event(AppEvent::Upgrade {
        generation,
        message: types::UpgradeMessage::InstallSuccess { launcher: None },
    });
    assert!(!h.app.restart_requested);
    h.press(KeyCode::Enter).await;
    let (index, _) = h.last_attach();
    h.fake.outgoing(index);
    h.press(KeyCode::Char('U')).await;
    assert_eq!(
        h.fake.outgoing(index),
        vec![AttachOutgoing::Input(b"U".to_vec())]
    );
    assert!(matches!(h.app.mode, AppMode::Normal));
    h.rakumux().await;
    h.press(KeyCode::Char('/')).await;
    h.press(KeyCode::Char('U')).await;
    assert_eq!(h.app.list.filter.value(), "U");
    assert!(matches!(h.app.mode, AppMode::Normal));
}

#[tokio::test]
async fn settings_has_an_update_action() {
    let mut h = harness(vec![view("A", "a", 20)]);
    h.press(KeyCode::Char('o')).await;
    for _ in 0..SettingsItem::Update.index() {
        h.press(KeyCode::Down).await;
    }
    h.press(KeyCode::Enter).await;
    assert!(
        matches!(&h.app.mode, AppMode::Upgrade(dialog) if !dialog.checking && !dialog.update_available)
    );
}

#[tokio::test]
async fn installation_cannot_be_cancelled_or_started_twice_by_more_keys() {
    let mut h = harness(vec![view("A", "a", 20)]);
    let updater = Arc::new(testing::FakeUpdater::default());
    h.app.updater = updater.clone();
    h.press(KeyCode::Char('U')).await;
    if let AppMode::Upgrade(dialog) = &mut h.app.mode {
        dialog.installing = true;
    }
    for code in [
        KeyCode::Esc,
        KeyCode::Char('q'),
        KeyCode::Char('U'),
        KeyCode::Enter,
    ] {
        assert_eq!(h.press(code).await, AppResult::Continue);
        assert!(matches!(&h.app.mode, AppMode::Upgrade(dialog) if dialog.installing));
    }
    assert_eq!(*updater.calls.lock().unwrap(), ["check"]);
    assert!(!h.app.restart_requested);
}

#[tokio::test]
async fn settings_shows_and_hides_the_feed_from_either_focus() {
    for focus_session in [false, true] {
        let mut h = harness(vec![view("A", "a", 20)]);
        if focus_session {
            h.press(KeyCode::Enter).await;
        }
        let run_feed = |h: &mut Harness| {
            h.app.mode = settings_on_actions(h.app.focus == Focus::Session);
            let AppMode::Modal { state, .. } = &mut h.app.mode else {
                unreachable!();
            };
            state.select_action(KeyAction::Feed);
        };
        run_feed(&mut h);
        h.press(KeyCode::Enter).await;
        assert!(matches!(h.app.mode, AppMode::Normal));
        assert_eq!(h.app.focus, Focus::List);
        assert!(h.app.feed_shown());
        assert!(h.app.feed_has_keys());
        run_feed(&mut h);
        h.press(KeyCode::Enter).await;
        assert!(!h.app.drawer_open());
    }
}

#[tokio::test]
async fn settings_can_restart_only_the_ui_from_either_focus() {
    for focus_session in [false, true] {
        let mut h = harness(vec![view("A", "a", 20)]);
        if focus_session {
            h.press(KeyCode::Enter).await;
        }
        h.app.mode = settings_on_actions(focus_session);
        let AppMode::Modal { state, .. } = &mut h.app.mode else {
            unreachable!();
        };
        state.select_action(KeyAction::Restart);
        h.fake.clear_calls();
        h.press(KeyCode::Enter).await;
        assert!(
            matches!(&h.app.mode, AppMode::Confirm(dialog) if dialog.action == ConfirmAction::RestartUi)
        );
        assert!(!h.app.restart_requested);
        h.press(KeyCode::Enter).await;
        assert!(h.app.restart_requested);
        assert!(h.fake.calls().is_empty());
        assert_eq!(
            h.app.list.get(&id("A")).unwrap().status,
            SessionStatus::Live
        );
    }
}

#[tokio::test]
async fn filter_narrows_the_list() {
    let mut h = harness(vec![view("A", "api", 20), view("B", "docs", 10)]);
    h.press(KeyCode::Char('/')).await;
    h.type_text("doc").await;
    assert_eq!(h.app.list.visible().len(), 1);
    assert_eq!(h.selected().as_deref(), Some("B"));
    h.press(KeyCode::Enter).await;
    assert!(!h.app.list.filter_editing);
    assert_eq!(h.app.list.filter.value(), "doc");
    h.press(KeyCode::Esc).await;
    assert_eq!(h.app.list.visible().len(), 2);
}

#[tokio::test]
async fn settings_switch_layout_live_without_saving_it() {
    let mut h = harness(vec![view("A", "a", 20), view("B", "b", 10)]);
    h.press(KeyCode::Char('o')).await;
    assert_eq!(settings_tab(&h), Some(ModalTab::Settings));
    for _ in 0..SettingsItem::Layout.index() {
        h.press(KeyCode::Down).await;
    }
    h.press(KeyCode::Enter).await;
    assert_eq!(settings_tab(&h), Some(ModalTab::Settings));
    assert_eq!(h.app.session_layout(), SessionLayout::Tabs);
    // Tabs keep creation order: B (created at 10) is tab 1.
    assert_eq!(h.app.list.visible()[0].id, id("B"));
    // Not saved: the next start opens Master detail.
    let saved = Settings::load_from(&h.home.path().join("config.json")).unwrap();
    assert_eq!(saved.sessions.layout, SessionLayout::Sidebar);
    h.press(KeyCode::Esc).await;
    // Number keys go into that tab's session.
    h.press(KeyCode::Char('1')).await;
    assert_eq!(h.selected().as_deref(), Some("B"));
    assert_eq!(h.app.focus, Focus::Session);
    h.prefix('2').await;
    assert_eq!(h.selected().as_deref(), Some("A"));
}

#[tokio::test]
async fn auto_named_sessions_are_named_when_they_settle() {
    let dir = tempfile::tempdir().unwrap();
    let scope = ScopeRoot::resolve(dir.path()).unwrap();
    let fake = FakeApi::new(vec![view_in(&scope, "A", "user-named", 10)]);
    fake.set_read("N1", "$ cargo test\nok");
    let home = tempfile::tempdir().unwrap();
    let mut options = options(&fake, scope.clone(), &home);
    // Signed out: no AI session titles from the account.
    options.account = Arc::new(testing::FakeAccount::default());
    let mut h = start(options, fake, home);
    h.press(KeyCode::Char('n')).await;
    h.press(KeyCode::Enter).await;
    assert!(h.app.list.get(&id("N1")).unwrap().auto_named);

    // Working: nothing yet.
    h.fake.emit_in(
        &scope,
        "N1",
        SessionEvent::Lifecycle {
            lifecycle: Lifecycle::Working,
        },
    );
    h.app.process_pending();
    assert!(!h.fake.calls().iter().any(|c| c.starts_with("rename")));
    // Idle: named once.
    h.fake.emit_in(
        &scope,
        "N1",
        SessionEvent::Lifecycle {
            lifecycle: Lifecycle::Idle,
        },
    );
    h.app.process_pending();
    assert!(h.fake.calls().contains(&"rename N1 fixed_name".to_string()));
    assert_eq!(h.app.list.get(&id("N1")).unwrap().name, "fixed_name");
    h.fake.clear_calls();
    h.fake.emit_in(
        &scope,
        "N1",
        SessionEvent::Lifecycle {
            lifecycle: Lifecycle::Done,
        },
    );
    h.app.process_pending();
    assert!(!h.fake.calls().iter().any(|c| c.starts_with("rename")));

    // Sessions the user named are never touched.
    h.fake.emit_in(
        &scope,
        "A",
        SessionEvent::Lifecycle {
            lifecycle: Lifecycle::Idle,
        },
    );
    h.app.process_pending();
    assert!(!h.fake.calls().iter().any(|c| c.starts_with("rename A")));
}

#[tokio::test]
async fn ai_naming_waits_while_the_accounts_ai_session_titles_are_on() {
    let dir = tempfile::tempdir().unwrap();
    let scope = ScopeRoot::resolve(dir.path()).unwrap();
    let fake = FakeApi::new(vec![view_in(&scope, "A", "user-named", 10)]);
    fake.set_read("N1", "$ cargo test\nok");
    let home = tempfile::tempdir().unwrap();
    // Signed in with AI session titles on (the harness's account).
    let options = options(&fake, scope.clone(), &home);
    let mut h = start(options, fake, home);
    assert!(h.app.titles_on());
    h.press(KeyCode::Char('n')).await;
    h.press(KeyCode::Enter).await;
    let settle = |h: &mut Harness| {
        for lifecycle in [Lifecycle::Working, Lifecycle::Idle] {
            h.fake
                .emit_in(&scope, "N1", SessionEvent::Lifecycle { lifecycle });
            h.app.process_pending();
        }
    };
    settle(&mut h);
    assert!(!h.fake.calls().iter().any(|c| c.starts_with("rename")));
    assert_eq!(h.app.list.get(&id("N1")).unwrap().name, "auto-1");

    // Off for the account (a rakumux.com from before they were always on),
    // the next settle names it here.
    h.app.on_account_checked(Ok(Some(crate::account::Account {
        titles: Some(false),
        ..testing::FakeAccount::person()
    })));
    h.app.process_pending();
    settle(&mut h);
    assert!(h.fake.calls().contains(&"rename N1 fixed_name".to_string()));
}

#[test]
fn naming_input_reads_history_and_the_visible_screen() {
    let dir = tempfile::tempdir().unwrap();
    let layout = Layout::with_home(dir.path().to_path_buf());
    let session = id("S1");
    let history = layout.history_file(&session);
    std::fs::create_dir_all(history.parent().unwrap()).unwrap();
    std::fs::write(&history, "1\tcargo build\n2\tcargo test\n").unwrap();
    let fake = FakeApi::new(vec![view("S1", "s", 1)]);
    fake.set_read("S1", "test result: ok");
    let input = auto_name::gather_input(fake.as_ref(), Some(&history), &session);
    assert_eq!(input.history, ["cargo build", "cargo test"]);
    assert_eq!(input.screen, "test result: ok");
    assert!(fake
        .calls()
        .iter()
        .any(|c| c.starts_with("read S1 Visible")));
    // A missing history file is no history.
    let input = auto_name::gather_input(fake.as_ref(), Some(&dir.path().join("nope")), &session);
    assert!(input.history.is_empty());
}

// ---------------------------------------------------------------- mouse and paste

#[tokio::test]
async fn clicking_new_session_creates_once_and_enters_the_shell_without_a_keyboard_action() {
    for layout in SessionLayout::ALL {
        for (width, height) in [(40, 20), (80, 24), (90, 24), (160, 48)] {
            // Tabs has no New session item (`n` makes one).
            if layout == SessionLayout::Tabs {
                continue;
            }
            for existing in [false, true] {
                let mut h = harness(if existing {
                    vec![view("A", "agent", 10)]
                } else {
                    vec![]
                });
                h.app.resize(width, height);
                h.app.set_layout(layout);
                // It may be below a short list's fold.
                h.app.list.select(Selection::NewSession);
                h.app.process_pending();
                let mut terminal =
                    ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, height))
                        .unwrap();
                terminal
                    .draw(|frame| crate::ui::draw(frame, &mut h.app))
                    .unwrap();
                let new_row = h.app.list.row_count() - 1;
                let area = h.app.hits.iter().find_map(|(area, hit)| {
                    (*hit == Hit::ListRow(new_row)).then_some(*area)
                }).unwrap_or_else(|| panic!("New session hit target missing: {layout:?} {width}x{height} existing={existing}"));
                for index in 0..h.fake.attach_count() {
                    h.fake.outgoing(index);
                }
                h.app.handle_mouse(mouse(
                    MouseEventKind::Down(MouseButton::Left),
                    area.x + 3,
                    area.y + 1,
                ));
                assert!(h.app.creating_session);
                // Repeated presses while the create result is pending cannot
                // create duplicates or route input to the previous session.
                h.app.handle_mouse(mouse(
                    MouseEventKind::Down(MouseButton::Left),
                    area.x + 3,
                    area.y + 1,
                ));
                h.app.handle_mouse(mouse(
                    MouseEventKind::Up(MouseButton::Left),
                    area.x + 3,
                    area.y + 1,
                ));
                h.app.process_pending();
                h.app.handle_mouse(mouse(
                    MouseEventKind::Up(MouseButton::Left),
                    area.x + 3,
                    area.y + 1,
                ));
                h.app.process_pending();

                assert_eq!(
                    h.fake.creates().len(),
                    1,
                    "{layout:?} {width}x{height} existing={existing}"
                );
                assert_eq!(h.selected().as_deref(), Some("N1"));
                assert_eq!(h.app.focus, Focus::Session);
                assert!(matches!(h.app.mode, AppMode::Normal));
                assert!(h.app.drag.is_none());
                let (index, request) = h.last_attach();
                assert_eq!(request.id, id("N1"));
                assert_eq!(request.role, Role::Controller);
                h.fake.outgoing(index);
                h.press(KeyCode::Char('x')).await;
                assert_eq!(
                    h.fake.outgoing(index),
                    vec![AttachOutgoing::Input(b"x".to_vec())]
                );
                for previous in 0..index {
                    assert!(h
                        .fake
                        .outgoing(previous)
                        .iter()
                        .all(|event| !matches!(event, AttachOutgoing::Input(_))));
                }
            }
        }
    }
}

#[tokio::test]
async fn clicking_a_row_selects_it_and_paste_goes_to_the_focused_session() {
    let mut h = harness(vec![aged("A", "a", 1, 20), aged("B", "b", 2, 10)]).on_workspaces_tab();
    let backend = ratatui::backend::TestBackend::new(160, 48);
    let mut terminal = ratatui::Terminal::new(backend).unwrap();
    terminal.draw(|f| crate::ui::draw(f, &mut h.app)).unwrap();
    let (row_area, _) = *h
        .app
        .hits
        .iter()
        // B: under the tabs, the repository's bar, its status's row and A.
        .find(|(_, hit)| *hit == Hit::ListRow(4))
        .unwrap();
    h.app.handle_mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: row_area.x + 2,
        row: row_area.y,
        modifiers: KeyModifiers::NONE,
    });
    h.app.process_pending();
    assert_eq!(h.selected().as_deref(), Some("B"));

    h.press(KeyCode::Enter).await;
    let (index, _) = h.last_attach();
    h.fake.outgoing(index);
    h.app.handle_paste("echo hi");
    assert_eq!(
        h.fake.outgoing(index),
        vec![AttachOutgoing::Input(b"echo hi".to_vec())]
    );

    // A click on the list from inside B switches to Rakumux mode like
    // the Rakumux key: Esc goes back into B.
    terminal.draw(|f| crate::ui::draw(f, &mut h.app)).unwrap();
    let row_of = |h: &Harness, id: &str| {
        let row = h
            .app
            .list
            .rows()
            .iter()
            .position(|r| matches!(r, ListRow::Session(s) if s.id.as_str() == id))
            .unwrap();
        h.app
            .hits
            .iter()
            .find(|(_, hit)| *hit == Hit::ListRow(row))
            .map(|(area, _)| *area)
            .unwrap()
    };
    let a = row_of(&h, "A");
    h.app.handle_mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: a.x + 2,
        row: a.y,
        modifiers: KeyModifiers::NONE,
    });
    h.app.process_pending();
    assert_eq!(h.app.focus, Focus::List);
    assert_eq!(h.selected().as_deref(), Some("A"));
    assert_eq!(h.app.came_from, Some(id("B")));
    h.press(KeyCode::Esc).await;
    assert_eq!(h.app.focus, Focus::Session);
    assert_eq!(h.selected().as_deref(), Some("B"));
}

// ---------------------------------------------------------------- order

/// Draw at the harness's 160×48, as the event loop does after each input,
/// so the click targets are current.
fn draw(h: &mut Harness) -> ratatui::buffer::Buffer {
    let backend = ratatui::backend::TestBackend::new(160, 48);
    let mut terminal = ratatui::Terminal::new(backend).unwrap();
    terminal.draw(|f| crate::ui::draw(f, &mut h.app)).unwrap();
    terminal.backend().buffer().clone()
}

/// The list row of session `id`, from the last draw.
fn list_row(h: &Harness, id: &str) -> ratatui::layout::Rect {
    let row = h
        .app
        .list
        .rows()
        .iter()
        .position(|r| matches!(r, ListRow::Session(s) if s.id.as_str() == id))
        .unwrap();
    h.app
        .hits
        .iter()
        .find(|(_, hit)| *hit == Hit::ListRow(row))
        .map(|(area, _)| *area)
        .unwrap()
}

/// The left button pressed, dragged or released at `column`, `row`.
fn mouse(kind: MouseEventKind, column: u16, row: u16) -> MouseEvent {
    MouseEvent {
        kind,
        column,
        row,
        modifiers: KeyModifiers::NONE,
    }
}

/// Press the left button at `(column, row)`, drag through `path` (drawing
/// after each step) and release at its end.
fn drag(h: &mut Harness, (column, row): (u16, u16), path: &[(u16, u16)]) {
    h.app
        .handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), column, row));
    h.app.process_pending();
    draw(h);
    let mut end = (column, row);
    for &(column, row) in path {
        h.app
            .handle_mouse(mouse(MouseEventKind::Drag(MouseButton::Left), column, row));
        draw(h);
        end = (column, row);
    }
    h.app
        .handle_mouse(mouse(MouseEventKind::Up(MouseButton::Left), end.0, end.1));
}

/// `sessions.session_order` in the saved config.json.
fn saved_order(h: &Harness) -> serde_json::Value {
    let saved = std::fs::read_to_string(h.home.path().join("config.json")).unwrap();
    let saved: serde_json::Value = serde_json::from_str(&saved).unwrap();
    saved["sessions"]["session_order"].clone()
}

/// The Workspaces tab's section of workspace `name`.
fn workspace_section(name: Option<&str>) -> grouping::Section {
    grouping::Section::Workspace(match name {
        Some(name) => grouping::WorkspaceKey::named(name),
        None => grouping::WorkspaceKey::UNASSIGNED,
    })
}

/// The order saved for the Workspaces, Agent and Status tabs' sections.
fn saved_section_order(h: &Harness) -> serde_json::Value {
    let saved = std::fs::read_to_string(h.home.path().join("config.json")).unwrap();
    let saved: serde_json::Value = serde_json::from_str(&saved).unwrap();
    saved["sessions"]["section_order"].clone()
}

async fn shift(h: &mut Harness, c: char) {
    h.key(crossterm::event::KeyEvent::new(
        KeyCode::Char(c),
        KeyModifiers::SHIFT,
    ))
    .await;
}

#[tokio::test]
async fn dragging_a_session_moves_it_live_and_saves_the_order_on_release() {
    let mut h = harness(vec![
        view("A", "alpha", 10),
        view("B", "bravo", 20),
        view("C", "charlie", 30),
    ])
    .on_workspaces_tab();
    draw(&mut h);
    let (a, b, c) = (list_row(&h, "A"), list_row(&h, "B"), list_row(&h, "C"));
    let x = a.x + 4;
    h.app
        .handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), x, a.y + 1));
    assert_eq!(h.selected().as_deref(), Some("A"));
    // Not dragged yet: no drag bar (the pointer's row shows its pin in
    // the gutter beside it).
    let buffer = draw(&mut h);
    assert_ne!(buffer.get(a.x + 1, a.y + 1).symbol(), "▎");
    assert_eq!(buffer.get(a.x + 2, a.y + 1).symbol(), "☆");
    // Over B: A takes its place, marked as dragged (left of its gutter, a
    // column in under its status's row), still selected.
    h.app
        .handle_mouse(mouse(MouseEventKind::Drag(MouseButton::Left), x, b.y + 1));
    assert_eq!(visible_ids(&h), ["B", "A", "C"]);
    assert_eq!(h.selected().as_deref(), Some("A"));
    let buffer = draw(&mut h);
    let mark = buffer.get(b.x + 1, b.y + 1);
    assert_eq!(mark.symbol(), "▎");
    assert_eq!(mark.fg, crate::theme::palette().accent_primary);
    assert_eq!(buffer.get(b.x + 1, b.y + 2).symbol(), "▎");
    assert_eq!(buffer.get(b.x + 2, b.y + 1).symbol(), " ");
    // Nothing is saved while it's held.
    assert!(!h.home.path().join("config.json").exists());
    // Over C, then back up past the top: clamped to the first place.
    h.app
        .handle_mouse(mouse(MouseEventKind::Drag(MouseButton::Left), x, c.y + 2));
    assert_eq!(visible_ids(&h), ["B", "C", "A"]);
    draw(&mut h);
    h.app
        .handle_mouse(mouse(MouseEventKind::Drag(MouseButton::Left), x, 0));
    assert_eq!(visible_ids(&h), ["A", "B", "C"]);
    draw(&mut h);
    // Down past the bottom: the last place. Released: saved, mark gone.
    h.app
        .handle_mouse(mouse(MouseEventKind::Drag(MouseButton::Left), x, 46));
    h.app
        .handle_mouse(mouse(MouseEventKind::Up(MouseButton::Left), x, 46));
    assert_eq!(visible_ids(&h), ["B", "C", "A"]);
    assert_eq!(
        saved_section_order(&h),
        serde_json::json!({"workspace:": ["B", "C", "A"]})
    );
    assert_eq!(h.app.drag, None);
    let buffer = draw(&mut h);
    let a = list_row(&h, "A");
    assert_eq!(buffer.get(a.x + 1, a.y + 1).symbol(), " ");
    // Activity doesn't undo it.
    h.event(
        "B",
        SessionEvent::Updated {
            session: view("B", "bravo", 99),
        },
    );
    assert_eq!(visible_ids(&h), ["B", "C", "A"]);
}

#[tokio::test]
async fn a_click_without_moving_still_selects_and_goes_in() {
    let mut h = harness(vec![view("A", "a", 10), view("B", "b", 20)]);
    draw(&mut h);
    let a = list_row(&h, "A");
    // Pressed and released on the same row (jitter within it included).
    drag(&mut h, (a.x + 4, a.y + 1), &[(a.x + 6, a.y + 2)]);
    assert_eq!(h.selected().as_deref(), Some("A"));
    assert_eq!(h.app.focus, Focus::List);
    assert_eq!(visible_ids(&h), ["A", "B"]);
    assert!(!h.home.path().join("config.json").exists());
    // A click on the session works in it.
    let pane = h.app.screen().terminal.unwrap();
    drag(&mut h, (pane.x + 2, pane.y + 2), &[]);
    h.app.process_pending();
    assert_eq!(h.app.focus, Focus::Session);
    assert_eq!(h.last_attach().1.id, id("A"));
    // The divider still drags.
    let divider = h.app.screen().divider.unwrap();
    drag(&mut h, (divider.x, divider.y + 3), &[(70, divider.y + 3)]);
    assert_eq!(h.app.screen().list.unwrap().width, 70);
    assert_eq!(visible_ids(&h), ["A", "B"]);
}

#[tokio::test]
async fn a_drag_over_a_session_copies_its_text_and_a_click_goes_in() {
    use base64::Engine;
    let copied = |text: &str| {
        let data = base64::engine::general_purpose::STANDARD.encode(text);
        format!("\x1b]52;c;{data}\x07")
    };
    let mut h = harness(vec![view("A", "a", 10)]);
    let (index, _) = h.last_attach();
    // The fake's checkpoint ends at offset 100.
    let screen = b"\x1b[H\x1b[2Jcopy me\r\nand me";
    h.attach_event(
        index,
        AttachEvent::Output {
            offset: 100,
            bytes: screen.to_vec(),
        },
    );
    draw(&mut h);
    let pane = h.app.screen().terminal.unwrap();
    h.app.take_terminal_output();
    // In Rakumux mode, over the preview and out across the list: the
    // selection stays in the pane, and nothing goes in.
    drag(
        &mut h,
        (pane.x, pane.y),
        &[(0, pane.y + 1), (pane.x + 2, pane.y + 1)],
    );
    assert_eq!(
        String::from_utf8(h.app.take_terminal_output()).unwrap(),
        copied("copy me\nand")
    );
    assert_eq!(h.app.status(), Some("Copied 11 characters"));
    assert_eq!(h.app.focus, Focus::List);
    // A click goes in.
    drag(&mut h, (pane.x + 2, pane.y + 2), &[]);
    h.app.process_pending();
    assert_eq!(h.app.focus, Focus::Session);
    // In the session, a program that doesn't take the mouse: selected.
    h.fake.outgoing(index);
    drag(&mut h, (pane.x + 5, pane.y), &[(pane.x + 3, pane.y + 1)]);
    assert_eq!(
        String::from_utf8(h.app.take_terminal_output()).unwrap(),
        copied("me\nand")
    );
    let typed = |out: Vec<AttachOutgoing>| {
        out.into_iter()
            .any(|message| matches!(message, AttachOutgoing::Input(_)))
    };
    assert!(!typed(h.fake.outgoing(index)));
    // One that does gets the drag.
    h.attach_event(
        index,
        AttachEvent::Output {
            offset: 100 + screen.len() as u64,
            bytes: b"\x1b[?1002h\x1b[?1006h".to_vec(),
        },
    );
    drag(&mut h, (pane.x + 5, pane.y), &[(pane.x + 3, pane.y + 1)]);
    assert!(h.app.take_terminal_output().is_empty());
    assert!(typed(h.fake.outgoing(index)));
}

/// Session A gone into (this window its controller), its program tracking
/// the mouse (SGR, button motion, as Claude Code's fullscreen mode does).
fn in_a_program_that_takes_the_mouse() -> (Harness, usize, Rect) {
    let mut h = harness(vec![view("A", "a", 10)]);
    let (index, _) = h.last_attach();
    h.attach_event(
        index,
        AttachEvent::Output {
            offset: 100,
            bytes: b"\x1b[?1002h\x1b[?1006h".to_vec(),
        },
    );
    draw(&mut h);
    let pane = h.app.screen().terminal.unwrap();
    drag(&mut h, (pane.x + 2, pane.y + 2), &[]);
    h.app.process_pending();
    assert_eq!(h.app.focus, Focus::Session);
    draw(&mut h);
    let pane = h.app.screen().terminal.unwrap();
    h.fake.outgoing(index);
    (h, index, pane)
}

fn typed(out: Vec<AttachOutgoing>) -> Vec<String> {
    out.into_iter()
        .filter_map(|message| match message {
            AttachOutgoing::Input(bytes) => Some(String::from_utf8(bytes).unwrap()),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn a_program_that_takes_the_mouse_gets_a_drag_let_go_past_its_pane() {
    let (mut h, index, pane) = in_a_program_that_takes_the_mouse();
    // Out over the list on the left, let go there: the drag and the
    // release still reach the program, at the pane's first column, so it
    // ends its selection (Claude Code copies it then).
    drag(
        &mut h,
        (pane.x + 5, pane.y + 1),
        &[(pane.x + 1, pane.y + 2), (0, pane.y + 3)],
    );
    assert_eq!(
        typed(h.fake.outgoing(index)),
        [
            "\x1b[<0;6;2M",
            "\x1b[<32;2;3M",
            "\x1b[<32;1;4M",
            "\x1b[<0;1;4m"
        ]
    );
    assert_eq!(h.app.focus, Focus::Session);
    assert_eq!(h.app.drag, None);
    assert!(!h.app.divider.dragging);
    // Down over the footer: at the last row shown (the terminal's, 24,
    // above the pane's bottom here).
    let footer = h.app.screen().footer.unwrap();
    drag(&mut h, (pane.x + 3, pane.y + 1), &[(pane.x + 4, footer.y)]);
    let last = pane.height.min(24);
    assert_eq!(
        typed(h.fake.outgoing(index)),
        [
            "\x1b[<0;4;2M".to_string(),
            format!("\x1b[<32;5;{last}M"),
            format!("\x1b[<0;5;{last}m")
        ]
    );
    // Moving without a button, after the release, goes where it is.
    h.app
        .handle_mouse(mouse(MouseEventKind::Moved, 0, pane.y + 1));
    assert!(typed(h.fake.outgoing(index)).is_empty());
}

#[tokio::test]
async fn a_paste_reaches_the_session_bracketed_whole_and_never_from_rakumux_mode() {
    let (mut h, index, _) = in_a_program_that_takes_the_mouse();
    h.attach_event(
        index,
        AttachEvent::Output {
            offset: 100 + b"\x1b[?1002h\x1b[?1006h".len() as u64,
            bytes: b"\x1b[?2004h".to_vec(),
        },
    );
    let text = format!("one\r\ntwo\n{}", "x".repeat(200_000));
    h.app
        .handle_terminal_event(crossterm::event::Event::Paste(text))
        .await;
    assert_eq!(
        typed(h.fake.outgoing(index)),
        [format!(
            "\x1b[200~one\rtwo\r{}\x1b[201~",
            "x".repeat(200_000)
        )]
    );
    h.rakumux().await;
    h.fake.outgoing(index);
    h.app
        .handle_terminal_event(crossterm::event::Event::Paste("ls\n".into()))
        .await;
    assert!(typed(h.fake.outgoing(index)).is_empty());
}

#[tokio::test]
async fn a_programs_clipboard_write_reaches_this_terminal_only_while_it_has_the_keys() {
    let clipboard = || {
        AttachEvent::Event(StreamEvent::Clipboard {
            selection: "c".into(),
            data: "aGk=".into(),
        })
    };
    let mut h = harness(vec![view("A", "a", 10)]);
    let (index, _) = h.last_attach();
    // Previewed in Rakumux mode (an observer): not this window's to copy.
    h.attach_event(index, clipboard());
    assert!(h.app.take_terminal_output().is_empty());
    // Gone into: written out as the program wrote it.
    let (mut h, index, _) = in_a_program_that_takes_the_mouse();
    h.attach_event(index, clipboard());
    assert_eq!(h.app.take_terminal_output(), b"\x1b]52;c;aGk=\x07");
    h.attach_event(
        index,
        AttachEvent::Event(StreamEvent::Clipboard {
            selection: "p".into(),
            data: "cA==".into(),
        }),
    );
    assert_eq!(h.app.take_terminal_output(), b"\x1b]52;p;cA==\x07");
    // In tmux: raw for `set-clipboard on`, and through its passthrough.
    h.app.clipboard_mux = crate::clipboard::Mux::Tmux;
    h.attach_event(index, clipboard());
    assert_eq!(
        h.app.take_terminal_output(),
        b"\x1b]52;c;aGk=\x07\x1bPtmux;\x1b\x1b]52;c;aGk=\x07\x1b\\"
    );
}

#[tokio::test]
async fn a_drag_stays_in_its_folder_group() {
    let mut h = folders_harness();
    assert_eq!(visible_ids(&h), ["R1", "R2", "A1", "W1"]);
    draw(&mut h);
    let (r1, a1) = (list_row(&h, "R1"), list_row(&h, "A1"));
    let x = r1.x + 4;
    // Down into /api: R1 stops at the bottom of /repo.
    drag(
        &mut h,
        (x, r1.y + 1),
        &[(x, a1.y + 1), (x, a1.y + 2), (x, 46)],
    );
    assert_eq!(visible_ids(&h), ["R2", "R1", "A1", "W1"]);
    assert_eq!(saved_order(&h), serde_json::json!({"/repo": ["R2", "R1"]}));
    // A1 dragged up over /repo stays the first (and only) of /api.
    draw(&mut h);
    let (r2, a1) = (list_row(&h, "R2"), list_row(&h, "A1"));
    drag(&mut h, (x, a1.y + 1), &[(x, r2.y + 1), (x, 0)]);
    assert_eq!(visible_ids(&h), ["R2", "R1", "A1", "W1"]);
}

/// Started in the Tabs layout under Status, where every start opens.
fn tabs_harness(sessions: Vec<session_core::model::SessionView>) -> Harness {
    let fake = FakeApi::new(sessions);
    let dir = tempfile::tempdir().unwrap();
    let mut options = options(&fake, scope(), &dir);
    options.settings.sessions.layout = SessionLayout::Tabs;
    start(options, fake, dir)
}

/// A session created at `created` in `lifecycle`, last read at `read`.
fn agent_at(
    id: &str,
    name: &str,
    lifecycle: Lifecycle,
    created: i64,
    read: i64,
) -> session_core::model::SessionView {
    let mut session = aged(id, name, created, read);
    session.lifecycle = lifecycle;
    session
}

/// What the daemon says after this window went into `id`: read now, an
/// unread reply among it.
fn read_now(h: &mut Harness, session_id: &str, at: i64) {
    let mut session = h.app.list.get(&id(session_id)).unwrap().clone();
    session.last_active_at = at;
    if session.lifecycle == Lifecycle::Done {
        session.lifecycle = Lifecycle::Idle;
    }
    h.event(session_id, SessionEvent::Updated { session });
}

fn tab_ids(h: &Harness) -> Vec<String> {
    h.app
        .list
        .tab_order()
        .iter()
        .map(|s| s.id.to_string())
        .collect()
}

/// The names on the tab bar, left to right, from a draw.
fn tab_names(h: &mut Harness, names: &[&str]) -> Vec<String> {
    let buffer = draw(h);
    let bar: String = (0..buffer.area.width)
        .map(|x| buffer.get(x, 0).symbol().to_string())
        .collect();
    let mut found: Vec<(usize, String)> = names
        .iter()
        .filter_map(|name| {
            bar.find(&format!(" {name} "))
                .map(|at| (at, name.to_string()))
        })
        .collect();
    found.sort();
    found.into_iter().map(|(_, name)| name).collect()
}

#[tokio::test]
async fn cycling_the_tabs_reaches_every_one_while_reading_them_moves_none() {
    // Under Status (where every start opens) the list goes unread, working,
    // then ready by when each was last read. Going into a tab reads it
    // (touch), which moved it to the top of ready, so the tabs were rebuilt
    // in another order at every step: cycling went alpha, bravo, alpha,
    // bravo… and never reached charlie or delta.
    let mut h = tabs_harness(vec![
        agent_at("A", "alpha", Lifecycle::Idle, 1, 30),
        agent_at("B", "bravo", Lifecycle::Idle, 2, 20),
        agent_at("C", "charlie", Lifecycle::Idle, 3, 10),
        agent_at("D", "delta", Lifecycle::Done, 4, 40),
        agent_at("E", "echo", Lifecycle::Working, 5, 50),
    ]);
    assert_eq!(
        h.app.list.grouping(),
        crate::app::grouping::Grouping::Status
    );
    assert_eq!(visible_ids(&h), ["D", "E", "A", "B", "C"]);
    assert_eq!(h.selected().as_deref(), Some("E"));
    // The tabs: the Folders tab's order (created first, first), whatever
    // each is doing.
    let names = ["alpha", "bravo", "charlie", "delta", "echo"];
    assert_eq!(tab_ids(&h), ["A", "B", "C", "D", "E"]);
    assert_eq!(tab_names(&mut h, &names), names);
    let mut visited = Vec::new();
    for at in 100..105 {
        h.alt(KeyCode::Down).await;
        let id = h.selected().unwrap();
        h.press(KeyCode::Enter).await;
        assert_eq!(h.app.focus, Focus::Session, "{id}");
        read_now(&mut h, &id, at);
        visited.push(id);
        h.rakumux().await;
        assert_eq!(tab_ids(&h), ["A", "B", "C", "D", "E"], "after {visited:?}");
        assert_eq!(tab_names(&mut h, &names), names);
    }
    assert_eq!(visited, ["A", "B", "C", "D", "E"]);
    // The list itself still lists ready by when each was last read.
    assert_eq!(visible_ids(&h), ["E", "D", "C", "B", "A"]);
    // The numbers on the tabs are what 1-9 go into.
    h.press(KeyCode::Char('3')).await;
    assert_eq!(h.selected().as_deref(), Some("C"));
    assert_eq!(h.app.focus, Focus::Session);
}

#[tokio::test]
async fn tabs_move_and_number_in_their_own_order_under_status() {
    let mut h = tabs_harness(vec![
        agent_at("A", "alpha", Lifecycle::Idle, 1, 30),
        agent_at("B", "bravo", Lifecycle::Working, 2, 20),
        agent_at("C", "charlie", Lifecycle::Done, 3, 10),
    ]);
    assert_eq!(visible_ids(&h), ["C", "B", "A"]);
    assert_eq!(tab_ids(&h), ["A", "B", "C"]);
    // ↓/↑ step along the tabs, not the list's statuses.
    h.app.list.select(Selection::Session(id("A")));
    h.press(KeyCode::Down).await;
    assert_eq!(h.selected().as_deref(), Some("B"));
    // K moves the tab one place left, even though ready can't be
    // reordered in the list; the order is the folder's, saved.
    h.app.list.select(Selection::Session(id("C")));
    shift(&mut h, 'K').await;
    assert_eq!(tab_ids(&h), ["A", "C", "B"]);
    assert_eq!(
        saved_order(&h),
        serde_json::json!({"/repo": ["A", "C", "B"]})
    );
    // A click on the second tab is the second tab's session.
    draw(&mut h);
    let second = h
        .app
        .tab_hits
        .iter()
        .find(|(i, _)| *i == 1)
        .map(|(_, area)| *area)
        .unwrap();
    h.app.handle_mouse(mouse(
        MouseEventKind::Down(MouseButton::Left),
        second.x + 1,
        second.y,
    ));
    h.app.handle_mouse(mouse(
        MouseEventKind::Up(MouseButton::Left),
        second.x + 1,
        second.y,
    ));
    h.app.process_pending();
    assert_eq!(h.selected().as_deref(), Some("C"));
}

#[tokio::test]
async fn a_phones_session_tabs_cycle_in_their_order() {
    let mut h = harness(vec![
        agent_at("A", "alpha", Lifecycle::Idle, 1, 30),
        agent_at("B", "bravo", Lifecycle::Idle, 2, 20),
        agent_at("C", "charlie", Lifecycle::Idle, 3, 10),
    ]);
    h.app.resize(45, 40);
    h.app.settings.sessions.cycle_keys_in_session = true;
    // The list (Rakumux mode) is Status's; a session's tab row isn't.
    assert_eq!(h.app.shown_as(), ShownAs::List);
    h.app.list.select(Selection::Session(id("A")));
    h.press(KeyCode::Enter).await;
    assert_eq!(h.app.shown_as(), ShownAs::Tabs);
    let mut visited = vec![h.selected().unwrap()];
    for at in 100..103 {
        read_now(&mut h, visited.last().unwrap(), at);
        h.alt(KeyCode::Down).await;
        visited.push(h.selected().unwrap());
    }
    assert_eq!(visited, ["A", "B", "C", "A"]);
}

#[tokio::test]
async fn dragging_a_tab_reorders_the_tabs() {
    let mut h = harness_with_folders(
        vec![
            view("A", "alpha", 10),
            view("B", "bravo", 20),
            view("C", "charlie", 30),
        ],
        &[],
        SessionLayout::Tabs,
    );
    draw(&mut h);
    let tab = |h: &Harness, index: usize| {
        h.app
            .tab_hits
            .iter()
            .find(|(i, _)| *i == index)
            .map(|(_, area)| *area)
            .unwrap()
    };
    let (first, third) = (tab(&h, 0), tab(&h, 2));
    let y = first.y;
    // alpha onto charlie, through bravo: it ends last.
    let path: Vec<(u16, u16)> = (first.x + 1..third.x + 2).map(|x| (x, y)).collect();
    drag(&mut h, (first.x + 1, y), &path);
    assert_eq!(visible_ids(&h), ["B", "C", "A"]);
    assert_eq!(h.selected().as_deref(), Some("A"));
    assert_eq!(
        saved_order(&h),
        serde_json::json!({"/repo": ["B", "C", "A"]})
    );
    // Left of every tab (over the folder filter): the first place.
    draw(&mut h);
    let last = tab(&h, 2);
    drag(&mut h, (last.x + 1, y), &[(last.x, y), (1, y)]);
    assert_eq!(visible_ids(&h), ["A", "B", "C"]);
}

#[tokio::test]
async fn shift_j_and_k_move_the_selected_session_and_the_order_survives_a_restart() {
    let mut h = harness(vec![
        view("A", "a", 10),
        view("B", "b", 20),
        view("C", "c", 30),
    ])
    .on_workspaces_tab();
    // The newest is last and selected (most recently used).
    assert_eq!(h.selected().as_deref(), Some("C"));
    shift(&mut h, 'K').await;
    assert_eq!(visible_ids(&h), ["A", "C", "B"]);
    assert_eq!(
        saved_section_order(&h),
        serde_json::json!({"workspace:": ["A", "C", "B"]})
    );
    shift(&mut h, 'K').await;
    shift(&mut h, 'K').await;
    assert_eq!(visible_ids(&h), ["C", "A", "B"], "stops at the top");
    shift(&mut h, 'J').await;
    assert_eq!(visible_ids(&h), ["A", "C", "B"]);
    assert_eq!(h.selected().as_deref(), Some("C"));
    // A pinned session moves in its folder like any other.
    h.press(KeyCode::Char('k')).await;
    h.press(KeyCode::Char('p')).await;
    assert_eq!(visible_ids(&h), ["A", "C", "B"]);
    shift(&mut h, 'J').await;
    assert_eq!(visible_ids(&h), ["C", "A", "B"]);
    shift(&mut h, 'K').await;
    assert_eq!(visible_ids(&h), ["A", "C", "B"]);
    assert_eq!(h.selected().as_deref(), Some("A"));
    // On the folder filter there's nothing to move.
    h.press(KeyCode::Home).await;
    shift(&mut h, 'J').await;
    assert_eq!(h.app.status(), Some("Select a session to move."));
    // Inside a session J is the program's (past the repository's bar and
    // its status's row).
    h.press(KeyCode::Char('j')).await;
    h.press(KeyCode::Char('j')).await;
    h.press(KeyCode::Char('j')).await;
    h.press(KeyCode::Enter).await;
    let (index, _) = h.last_attach();
    h.fake.outgoing(index);
    shift(&mut h, 'J').await;
    assert_eq!(
        h.fake.outgoing(index),
        vec![AttachOutgoing::Input(b"J".to_vec())]
    );
    assert_eq!(visible_ids(&h), ["A", "C", "B"]);

    // The next start reads it back; a session made since goes last.
    let Harness { fake, home, .. } = h;
    fake.state.lock().unwrap().sessions.push(view("D", "d", 1));
    let mut options = options(&fake, scope(), &home);
    options.settings = Settings::load_from(&home.path().join("config.json")).unwrap();
    let h = start(options, fake, home).on_workspaces_tab();
    assert_eq!(visible_ids(&h), ["A", "C", "B", "D"]);
}

#[tokio::test]
async fn j_and_k_leave_the_done_section_in_the_order_it_was_read() {
    let read = |id: &str, at: i64| {
        let mut session = view(id, &id.to_lowercase(), at);
        session.lifecycle = Lifecycle::Idle;
        session
    };
    let mut h = harness(vec![read("A", 10), read("B", 20)]);
    assert_eq!(h.selected().as_deref(), Some("B"));
    assert_eq!(visible_ids(&h), ["B", "A"]);
    shift(&mut h, 'J').await;
    assert_eq!(visible_ids(&h), ["B", "A"]);
    assert_eq!(
        h.app.status(),
        Some("Done lists sessions by when you last read them.")
    );
    assert!(!h.home.path().join("config.json").exists(), "nothing saved");
}

#[tokio::test]
async fn done_periods_have_headers_with_counts_and_enter_opens_the_status_modal_on_done() {
    use grouping::{Grouping, ReadPeriod, Section, StatusGroup};
    let now = crate::components::format::now_secs();
    let read = |id: &str, at: i64| {
        let mut session = view(id, &id.to_lowercase(), at);
        session.lifecycle = Lifecycle::Idle;
        session
    };
    let mut h = harness(vec![read("A", now - 30), read("B", now - 3 * 86_400)]);
    let screen = screen_rows(&mut h, 160, 48).join("\n");
    // A filled bar, no rule; its count ends three columns from its right.
    assert!(screen.contains(" ◷ last hour  "), "{screen}");
    assert!(screen.contains("  1 session    │"), "{screen}");
    assert!(screen.contains(" ◷ older  "), "{screen}");
    assert!(!screen.contains("last hour ─"), "{screen}");
    h.app
        .list
        .select(session_list::Selection::ReadPeriodHeader(ReadPeriod::Older));
    h.press(KeyCode::Enter).await;
    assert_eq!(section_picker(&h).grouping, Grouping::Status);
    assert_eq!(
        section_picker(&h).current_row(),
        Some(&types::SectionRow::Section(Section::Status(
            StatusGroup::Ready
        )))
    );
}

#[tokio::test]
async fn the_keys_tab_lists_and_runs_the_move_actions() {
    let mut h = harness(vec![view("A", "a", 10), view("B", "b", 20)]).on_workspaces_tab();
    let row = |action: crate::help::KeyAction| {
        crate::help::KeyAction::ALL
            .iter()
            .position(|a| *a == action)
            .unwrap()
    };
    let up = row(crate::help::KeyAction::MoveUp);
    assert_eq!(row(crate::help::KeyAction::MoveDown) + 1, up);
    assert_eq!(
        crate::help::KeyAction::MoveUp.section(),
        "Sessions and folders"
    );
    // From a session too: it moves in Rakumux mode.
    h.press(KeyCode::Enter).await;
    h.app.mode = settings_on_actions(true);
    for _ in 0..up {
        h.press(KeyCode::Down).await;
    }
    h.press(KeyCode::Enter).await;
    assert!(matches!(h.app.mode, AppMode::Normal));
    assert_eq!(h.app.focus, Focus::List);
    assert_eq!(visible_ids(&h), ["B", "A"]);
    assert_eq!(
        saved_section_order(&h),
        serde_json::json!({"workspace:": ["B", "A"]})
    );
}

// ---------------------------------------------------------------- folders

/// `/repo` (launch) with two sessions, `/web` with one, `/api` with one;
/// `/empty` is known but has none.
fn folders_harness() -> Harness {
    harness_with_folders(
        vec![
            view("R1", "repo-old", 10),
            view("R2", "repo-new", 20),
            view_in(&folder("/web"), "W1", "web-one", 50),
            view_in(&folder("/api"), "A1", "api-one", 40),
        ],
        &[("/web", on_branch("main")), ("/empty", None)],
        SessionLayout::Sidebar,
    )
}

fn picker(h: &Harness) -> &types::FolderPicker {
    match &h.app.mode {
        AppMode::Folders(picker) => picker,
        _ => panic!("the Folders modal is closed"),
    }
}

/// The modal's rows: `all`, folder paths, `+ path` for a folder to add,
/// `+new path` for one to create, `> value` for a folder completing the
/// typed path.
fn picker_rows(h: &Harness) -> Vec<String> {
    picker(h)
        .rows
        .iter()
        .map(|row| match row {
            PickerRow::All => "all".to_string(),
            PickerRow::Folder(p) => p.path().display().to_string(),
            PickerRow::Add(NewFolder::Existing(p)) => format!("+ {}", p.display()),
            PickerRow::Add(NewFolder::Create(p)) => format!("+new {}", p.display()),
            PickerRow::Suggestion(folder) => format!("> {}", folder.value),
        })
        .collect()
}

/// Put the modal's cursor on the row for `path`.
fn cursor_to(h: &mut Harness, path: &str) {
    let row = picker(h)
        .rows
        .iter()
        .position(|r| matches!(r, PickerRow::Folder(p) if p == &folder(path)))
        .unwrap_or_else(|| panic!("no {path} row"));
    if let AppMode::Folders(picker) = &mut h.app.mode {
        picker.cursor = row;
    }
}

fn visible_ids(h: &Harness) -> Vec<String> {
    h.app
        .list
        .visible()
        .iter()
        .map(|s| s.id.to_string())
        .collect()
}

/// Calls that list sessions or open a subscription.
fn list_calls(h: &Harness) -> Vec<String> {
    h.fake
        .calls()
        .into_iter()
        .filter(|c| c.starts_with("list") || c.starts_with("subscribe"))
        .collect()
}

#[tokio::test]
async fn every_folder_is_listed_and_watched_from_the_start() {
    let mut h = folders_harness();
    let calls = h.fake.calls();
    assert_eq!(
        calls[..4],
        [
            "add_project /repo",
            "projects",
            "subscribe all",
            "list_all dead=true"
        ],
        "{calls:?}"
    );
    assert!(!calls.iter().any(|c| c.starts_with("list_in")), "{calls:?}");
    // All folders, under headers: the launch folder first, then by name.
    assert!(h.app.list.folder_filter().is_empty());
    assert_eq!(h.app.folder_label(), "Folders");
    assert!(h.app.list.is_grouped());
    assert_eq!(
        h.app.list.groups(),
        [scope(), folder("/api"), folder("/web")]
    );
    assert_eq!(visible_ids(&h), ["R1", "R2", "A1", "W1"]);
    // A session another client starts in a folder never seen before (a new
    // worktree) appears live, and the TUI asks about the folder.
    let fresh = folder("/repo-wt");
    h.fake.clear_calls();
    h.fake.emit_in(
        &fresh,
        "N1",
        SessionEvent::Created {
            session: view_in(&fresh, "N1", "worktree", 60),
        },
    );
    h.app.process_pending();
    assert!(h.app.list.get(&id("N1")).is_some());
    assert_eq!(
        h.app.list.groups(),
        [scope(), folder("/api"), folder("/repo-wt"), folder("/web")]
    );
    assert!(h.fake.calls().contains(&"projects".to_string()));
    assert!(list_calls(&h).is_empty(), "no resubscribe");
}

#[tokio::test]
async fn an_older_daemon_without_sessions_all_lists_its_folders_by_name() {
    let fake = FakeApi::without_all(vec![
        view("R1", "repo-old", 10),
        view_in(&folder("/web"), "W1", "web-one", 50),
    ]);
    fake.add_known_folder(&folder("/empty"), None);
    let dir = tempfile::tempdir().unwrap();
    let options = options(&fake, scope(), &dir);
    let mut h = start(options, fake, dir);
    let calls = h.fake.calls();
    assert!(
        calls.contains(&"subscribe /repo,/web,/empty".to_string()),
        "{calls:?}"
    );
    assert!(
        calls.contains(&"list_in /repo,/web,/empty dead=true".to_string()),
        "{calls:?}"
    );
    assert!(!calls.iter().any(|c| c.contains("all")), "{calls:?}");
    assert_eq!(h.app.folders.support, folders::FolderSupport::Known);
    assert_eq!(visible_ids(&h), ["R1", "W1"]);
    // The restart notice says what's missing.
    match &h.app.mode {
        AppMode::DaemonRestart(dialog) => assert_eq!(
            dialog.missing,
            [
                "new folders live",
                "the terminal panel",
                "the branch an agent works on",
                "each agent's latest output",
                "AI titles from agents' chats",
                "Catchup",
                "whole chats in Catchup",
                "where each session has worked",
                "rtop",
                "the session history",
                "replies while an agent works"
            ]
        ),
        mode => panic!("no restart offer: {mode:?}"),
    }
    h.press(KeyCode::Char('n')).await;
    assert!(matches!(h.app.mode, AppMode::Normal));
    // Filtering is local here too.
    h.fake.clear_calls();
    h.app.show_folders(vec![folder("/web")]);
    assert_eq!(visible_ids(&h), ["W1"]);
    assert!(list_calls(&h).is_empty());
    // A folder it isn't watching yet (added since) is listed and watched
    // on demand.
    h.fake.add_known_folder(&folder("/new"), None);
    h.app.show_folders(vec![folder("/new")]);
    assert_eq!(
        list_calls(&h),
        [
            "subscribe /repo,/web,/empty,/new",
            "list_in /repo,/web,/empty,/new dead=true"
        ]
    );
}

#[tokio::test]
async fn cycling_and_movement_run_across_folder_groups() {
    let mut h = folders_harness();
    // The most recent session overall is selected first: web-one.
    assert_eq!(h.selected().as_deref(), Some("W1"));
    h.alt(KeyCode::Down).await;
    assert_eq!(
        h.selected().as_deref(),
        Some("R1"),
        "wraps to the first group"
    );
    h.alt(KeyCode::Up).await;
    assert_eq!(h.selected().as_deref(), Some("W1"));
    // Arrow keys stop on the folders' headers; the tabs are first and
    // "+ New session" last.
    h.press(KeyCode::Home).await;
    assert_eq!(h.app.list.selection(), &session_list::Selection::Folders);
    h.press(KeyCode::Down).await;
    assert_eq!(
        h.app.list.selection(),
        &session_list::Selection::FolderHeader(folder("/repo"))
    );
    h.press(KeyCode::Down).await;
    assert_eq!(h.selected().as_deref(), Some("R1"));
    h.press(KeyCode::End).await;
    assert_eq!(h.app.list.selection(), &session_list::Selection::NewSession);
    h.press(KeyCode::Up).await;
    h.press(KeyCode::Up).await;
    assert_eq!(
        h.app.list.selection(),
        &session_list::Selection::FolderHeader(folder("/web"))
    );
    // `{` and `}` jump between folders.
    h.press(KeyCode::Char('{')).await;
    assert_eq!(h.selected().as_deref(), Some("A1"));
    h.press(KeyCode::Char('{')).await;
    assert_eq!(h.selected().as_deref(), Some("R1"));
    h.press(KeyCode::Char('}')).await;
    assert_eq!(h.selected().as_deref(), Some("A1"));
}

#[tokio::test]
async fn enter_on_the_folder_filter_opens_the_modal_and_enter_shows_one_folder() {
    let mut h = folders_harness();
    let shown = h.app.detail.view.session_id().cloned();
    assert_eq!(shown, Some(id("W1")));
    // The folder filter keeps the session in view; Enter opens the modal.
    h.press(KeyCode::Home).await;
    assert_eq!(h.app.list.selection(), &session_list::Selection::Folders);
    assert_eq!(h.app.detail.view.session_id(), shown.as_ref());
    h.press(KeyCode::Enter).await;
    // All folders (ticked: there's no filter), then every folder with
    // sessions; /empty has none, so it isn't listed.
    assert_eq!(picker_rows(&h), ["all", "/repo", "/api", "/web"]);
    assert!(picker(&h).is_ticked(&PickerRow::All));
    assert_eq!(picker(&h).cursor, 0);
    assert!(h.fake.calls().iter().filter(|c| *c == "projects").count() >= 2);
    // Typing filters by name, path or branch.
    h.type_text("we").await;
    assert_eq!(picker_rows(&h), ["/web"]);
    h.ctrl('u').await;
    h.type_text("main").await;
    assert_eq!(picker_rows(&h), ["/web"]);
    h.ctrl('u').await;
    h.type_text("all").await;
    assert_eq!(picker_rows(&h), ["all"]);
    h.ctrl('u').await;
    h.type_text("zzz").await;
    assert!(picker_rows(&h).is_empty());
    h.press(KeyCode::Enter).await;
    assert!(picker(&h).error.as_deref().unwrap().contains("No folder"));
    h.ctrl('u').await;
    assert_eq!(picker_rows(&h).len(), 4);
    // Enter shows the folder under the cursor alone, without listing or
    // subscribing again.
    h.press(KeyCode::Down).await;
    h.press(KeyCode::Down).await;
    h.fake.clear_calls();
    h.press(KeyCode::Enter).await;
    assert!(matches!(h.app.mode, AppMode::Normal));
    assert_eq!(h.app.list.folder_filter(), [folder("/api")]);
    assert_eq!(h.app.folder_label(), "api");
    assert!(list_calls(&h).is_empty(), "{:?}", h.fake.calls());
    assert_eq!(visible_ids(&h), ["A1"]);
    // One folder, under its header.
    assert!(h.app.list.is_grouped());
    // The cursor leaves the folder filter for the folder's session.
    assert_eq!(h.selected().as_deref(), Some("A1"));
    assert_eq!(h.app.detail.view.session_id(), Some(&id("A1")));
    assert_eq!(h.app.status(), Some("Showing api"));
    // Enter on All folders shows every folder again.
    h.press(KeyCode::Char('P')).await;
    assert_eq!(picker(&h).cursor, 2, "on the filter's folder");
    h.press(KeyCode::Up).await;
    h.press(KeyCode::Up).await;
    h.press(KeyCode::Enter).await;
    assert!(h.app.list.folder_filter().is_empty());
    assert_eq!(visible_ids(&h), ["R1", "R2", "A1", "W1"]);
    assert_eq!(h.app.status(), Some("Showing all folders"));
    assert!(list_calls(&h).is_empty());
}

#[tokio::test]
async fn the_modal_ticks_folders_and_enter_shows_them() {
    let mut h = folders_harness();
    h.press(KeyCode::Char('P')).await;
    // All folders is ticked while nothing else is; Tab there changes
    // nothing.
    h.press(KeyCode::Tab).await;
    assert!(picker(&h).checked.is_empty());
    assert!(!picker(&h).ticks_changed);
    // Tick /repo (Tab) and /api (Space), then untick /repo.
    h.press(KeyCode::Down).await;
    h.press(KeyCode::Tab).await;
    h.press(KeyCode::Down).await;
    h.press(KeyCode::Char(' ')).await;
    assert_eq!(picker(&h).checked, [scope(), folder("/api")]);
    assert!(!picker(&h).is_ticked(&PickerRow::All));
    h.press(KeyCode::Up).await;
    h.press(KeyCode::Tab).await;
    assert_eq!(picker(&h).checked, [folder("/api")]);
    assert!(picker(&h).ticks_changed);
    // Nothing changes until Enter. Enter on a folder that isn't ticked
    // shows it with the ticked ones.
    assert!(h.app.list.folder_filter().is_empty());
    cursor_to(&mut h, "/web");
    h.fake.clear_calls();
    h.press(KeyCode::Enter).await;
    assert!(matches!(h.app.mode, AppMode::Normal));
    assert_eq!(h.app.list.folder_filter(), [folder("/api"), folder("/web")]);
    assert_eq!(h.app.folder_label(), "2 folders");
    assert!(list_calls(&h).is_empty());
    assert_eq!(visible_ids(&h), ["A1", "W1"]);
    assert!(h.app.list.is_grouped());
    assert_eq!(h.selected().as_deref(), Some("W1"));
    assert_eq!(h.app.status(), Some("Showing 2 folders"));

    // Opened again, it's ticked like the filter; Space on All folders
    // clears the ticks, and Enter shows every folder.
    h.press(KeyCode::Char('P')).await;
    assert_eq!(picker(&h).checked, [folder("/api"), folder("/web")]);
    assert_eq!(picker(&h).cursor, 2, "on the filter's first folder");
    if let AppMode::Folders(picker) = &mut h.app.mode {
        picker.cursor = 0;
    }
    h.press(KeyCode::Char(' ')).await;
    assert!(picker(&h).checked.is_empty());
    h.press(KeyCode::Enter).await;
    assert!(h.app.list.folder_filter().is_empty());

    // The filter isn't saved: the next start shows All folders.
    h.app.show_folders(vec![folder("/web")]);
    let fake = h.fake.clone();
    let mut options = options(&fake, scope(), &h.home);
    options.settings = Settings::load_from(&h.home.path().join("config.json")).unwrap();
    let mut app = App::new(options);
    app.start();
    app.process_pending();
    assert!(app.list.folder_filter().is_empty());
    assert_eq!(app.folder_label(), "Folders");
}

#[tokio::test]
async fn an_old_config_with_selected_projects_starts_on_all_folders_and_drops_it() {
    let fake = FakeApi::new(vec![
        view("R1", "repo-old", 10),
        view_in(&folder("/web"), "W1", "web-one", 50),
    ]);
    let home = tempfile::tempdir().unwrap();
    let config = home.path().join("config.json");
    std::fs::write(
        &config,
        r#"{"sessions":{"selected_projects":["/web"],"layout":"sidebar"}}"#,
    )
    .unwrap();
    let mut options = options(&fake, scope(), &home);
    options.settings = Settings::load_from(&config).unwrap();
    let h = start(options, fake, home);
    assert!(h.app.list.folder_filter().is_empty());
    assert_eq!(visible_ids(&h), ["R1", "W1"]);
    // The next save leaves it out.
    h.app.save_settings().unwrap();
    let raw: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&config).unwrap()).unwrap();
    assert!(raw["sessions"].get("selected_projects").is_none(), "{raw}");
}

#[tokio::test]
async fn esc_closes_the_modal_without_changes() {
    let mut h = folders_harness();
    h.press(KeyCode::Char('P')).await;
    h.press(KeyCode::Down).await;
    h.press(KeyCode::Tab).await;
    // Letters are typed, not commands.
    h.type_text("Pq").await;
    assert!(matches!(h.app.mode, AppMode::Folders(_)));
    assert_eq!(picker(&h).query.value(), "Pq");
    h.fake.clear_calls();
    h.press(KeyCode::Esc).await;
    assert!(matches!(h.app.mode, AppMode::Normal));
    assert!(h.app.list.folder_filter().is_empty());
    assert_eq!(h.app.status(), None);
    // Enter on All folders, already shown, changes nothing either.
    h.press(KeyCode::Char('P')).await;
    h.press(KeyCode::Enter).await;
    assert!(matches!(h.app.mode, AppMode::Normal));
    assert!(h.app.list.folder_filter().is_empty());
    assert_eq!(h.app.status(), None);
    assert!(list_calls(&h).is_empty());
}

#[tokio::test]
async fn typing_a_folder_adds_or_creates_it_and_shows_it() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("other")).unwrap();
    std::fs::write(dir.path().join("file"), "x").unwrap();
    let launch = ScopeRoot::resolve(dir.path()).unwrap();
    let fake = FakeApi::new(vec![
        view_in(&launch, "L1", "here", 10),
        view_in(&folder("/busy"), "B1", "busy", 5),
    ]);
    let home = tempfile::tempdir().unwrap();
    let options = options(&fake, launch.clone(), &home);
    let mut h = start(options, fake, home);
    let other = ScopeRoot::from_canonical(launch.path().join("other"));
    let fresh = launch.path().join("fresh");

    h.press(KeyCode::Char('P')).await;
    // Not a folder: no row to add, and Enter says why.
    h.type_text("./file").await;
    assert!(picker_rows(&h).is_empty());
    assert!(picker(&h)
        .folder_note
        .as_deref()
        .unwrap()
        .contains("not a folder"));
    h.press(KeyCode::Enter).await;
    assert!(picker(&h)
        .error
        .as_deref()
        .unwrap()
        .contains("not a folder"));
    // A folder relative to the launch folder, completed with Tab: the
    // typed name doesn't exist, so the folder it completes to is chosen.
    h.ctrl('u').await;
    h.type_text("./oth").await;
    assert_eq!(
        picker_rows(&h),
        [
            format!("+new {}", launch.path().join("oth").display()),
            "> ./other/".into()
        ]
    );
    assert_eq!(picker(&h).cursor, 1);
    h.press(KeyCode::Tab).await;
    assert_eq!(picker(&h).query.value(), "./other/");
    assert_eq!(picker_rows(&h), [format!("+ {}", other.path().display())]);
    // Enter adds it and shows it alone: an empty folder to start in.
    h.fake.clear_calls();
    h.press(KeyCode::Enter).await;
    assert!(h
        .fake
        .calls()
        .contains(&format!("add_project {}", other.path().display())));
    assert!(list_calls(&h).is_empty());
    assert!(matches!(h.app.mode, AppMode::Normal));
    assert_eq!(h.app.list.folder_filter(), std::slice::from_ref(&other));
    assert!(h.app.list.visible().is_empty());
    assert_eq!(h.app.detail.view, DetailView::Empty);
    h.press(KeyCode::Char('n')).await;
    assert_eq!(created_folder(&h), other);
    h.rakumux().await;

    // A folder that doesn't exist is created after `y`, added and shown.
    h.press(KeyCode::Char('P')).await;
    h.type_text("./fresh").await;
    assert_eq!(picker_rows(&h), [format!("+new {}", fresh.display())]);
    h.press(KeyCode::Enter).await;
    assert_eq!(picker(&h).stage, PickerStage::Creating(fresh.clone()));
    h.press(KeyCode::Enter).await;
    h.press(KeyCode::Esc).await;
    assert_eq!(picker(&h).stage, PickerStage::Browse);
    assert!(!fresh.exists());
    h.press(KeyCode::Enter).await;
    h.press(KeyCode::Char('y')).await;
    assert!(fresh.is_dir());
    assert!(h
        .fake
        .calls()
        .contains(&format!("add_project {}", fresh.display())));
    assert_eq!(
        h.app.list.folder_filter(),
        [ScopeRoot::from_canonical(fresh.clone())]
    );
    // Typed again, it's known: listed, not offered.
    h.press(KeyCode::Char('P')).await;
    h.type_text("./fresh").await;
    assert_eq!(picker_rows(&h), [fresh.display().to_string()]);
    // Forgetting a folder is for the command line now.
    h.ctrl('x').await;
    assert!(matches!(h.app.mode, AppMode::Folders(_)));
    assert!(!h.fake.calls().iter().any(|c| c.starts_with("remove")));
}

#[tokio::test]
async fn typing_a_path_offers_the_folders_that_complete_it() {
    // The launch folder holds code/{alpha, beta, .hidden, web} and a file;
    // the daemon knows code/web already.
    let dir = tempfile::tempdir().unwrap();
    for name in ["code/alpha", "code/beta", "code/.hidden", "code/web"] {
        std::fs::create_dir_all(dir.path().join(name)).unwrap();
    }
    std::fs::write(dir.path().join("code/afile"), "x").unwrap();
    let launch = ScopeRoot::resolve(dir.path()).unwrap();
    let code = launch.path().join("code");
    let alpha = ScopeRoot::from_canonical(code.join("alpha"));
    let web = ScopeRoot::from_canonical(code.join("web"));
    let fake = FakeApi::new(vec![view_in(&launch, "L1", "here", 10)]);
    fake.add_known_folder(&web, None);
    let home = tempfile::tempdir().unwrap();
    let options = options(&fake, launch.clone(), &home);
    let mut h = start(options, fake, home);

    h.press(KeyCode::Char('P')).await;
    h.type_text("./code/").await;
    // The typed folder, then the folders in it (no files, no dot-folders);
    // web is listed once, as a folder.
    assert_eq!(
        picker_rows(&h),
        [
            format!("+ {}", code.display()),
            "> ./code/alpha/".into(),
            "> ./code/beta/".into(),
            "> ./code/web/".into(),
        ]
    );
    assert_eq!(picker(&h).cursor, 0);
    // The folders share no more of their names: Tab chooses the first,
    // and puts the chosen one in.
    h.press(KeyCode::Tab).await;
    assert_eq!(picker(&h).query.value(), "./code/");
    assert_eq!(picker(&h).cursor, 1);
    h.press(KeyCode::Down).await;
    h.press(KeyCode::Tab).await;
    assert_eq!(picker(&h).query.value(), "./code/beta/");
    assert_eq!(
        picker_rows(&h),
        [format!("+ {}", code.join("beta").display())]
    );
    // Dot-folders once the name starts with a dot.
    h.ctrl('u').await;
    h.type_text("./code/.").await;
    assert_eq!(picker_rows(&h)[1], "> ./code/.hidden/");

    // A name that doesn't exist yet: the folder it completes to is chosen.
    h.ctrl('u').await;
    h.type_text("./code/al").await;
    assert_eq!(
        picker_rows(&h),
        [
            format!("+new {}", code.join("al").display()),
            "> ./code/alpha/".into()
        ]
    );
    assert_eq!(picker(&h).cursor, 1);
    // Tab on "+ Create folder" completes the typed name; → at the end of
    // the query does too. Space types in a path.
    h.press(KeyCode::Up).await;
    h.press(KeyCode::Tab).await;
    assert_eq!(picker(&h).query.value(), "./code/alpha/");
    h.ctrl('u').await;
    h.type_text("./code/b").await;
    h.press(KeyCode::Right).await;
    assert_eq!(picker(&h).query.value(), "./code/beta/");
    h.press(KeyCode::Char(' ')).await;
    assert_eq!(picker(&h).query.value(), "./code/beta/ ");
    // A path without a leading `.` or `/` starts at the launch folder.
    h.ctrl('u').await;
    h.type_text("code/al").await;
    assert_eq!(picker_rows(&h)[1..], ["> code/alpha/".to_string()]);

    // Enter on a chosen folder adds it and shows it.
    h.ctrl('u').await;
    h.type_text("./code/al").await;
    h.press(KeyCode::Enter).await;
    assert!(h
        .fake
        .calls()
        .contains(&format!("add_project {}", alpha.path().display())));
    assert!(matches!(h.app.mode, AppMode::Normal));
    assert_eq!(h.app.list.folder_filter(), std::slice::from_ref(&alpha));

    // A folder the daemon knows already is shown, not added.
    h.press(KeyCode::Char('P')).await;
    h.type_text("./code/w").await;
    assert_eq!(picker_rows(&h)[1..], ["> ./code/web/".to_string()]);
    h.fake.clear_calls();
    h.press(KeyCode::Enter).await;
    assert!(!h
        .fake
        .calls()
        .contains(&format!("add_project {}", web.path().display())));
    assert!(matches!(h.app.mode, AppMode::Normal));
    assert_eq!(h.app.list.folder_filter(), std::slice::from_ref(&web));

    // A click on a folder puts it in the query.
    h.press(KeyCode::Char('P')).await;
    h.type_text("./code/").await;
    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(160, 48)).unwrap();
    terminal.draw(|f| crate::ui::draw(f, &mut h.app)).unwrap();
    let area = h
        .app
        .hits
        .iter()
        .find(|(_, hit)| *hit == Hit::FolderRow(2))
        .map(|(area, _)| *area)
        .unwrap();
    h.app.handle_mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: area.x + 1,
        row: area.y,
        modifiers: KeyModifiers::NONE,
    });
    assert_eq!(picker(&h).query.value(), "./code/beta/");
    // Esc closes, as ever.
    h.press(KeyCode::Esc).await;
    assert!(matches!(h.app.mode, AppMode::Normal));
}

#[tokio::test]
async fn p_pins_and_unpins_and_pinned_sessions_keep_their_place() {
    let mut h = harness(vec![
        view("A", "newest", 30),
        view("B", "middle", 20),
        view("C", "oldest", 10),
    ]);
    // The newest session sits last, just above "+ New session".
    assert_eq!(visible_ids(&h), ["C", "B", "A"]);
    h.press(KeyCode::End).await;
    h.press(KeyCode::Up).await;
    assert_eq!(h.selected().as_deref(), Some("A"));
    h.press(KeyCode::Char('p')).await;
    assert!(h.fake.calls().contains(&"pin A true".to_string()));
    assert!(h.app.list.get(&id("A")).unwrap().pinned);
    assert_eq!(visible_ids(&h), ["C", "B", "A"]);
    assert_eq!(h.selected().as_deref(), Some("A"));
    assert_eq!(h.app.status(), Some("Pinned newest"));
    h.press(KeyCode::Char('p')).await;
    assert!(h.fake.calls().contains(&"pin A false".to_string()));
    assert_eq!(visible_ids(&h), ["C", "B", "A"]);
    // A pin made elsewhere arrives as an update.
    let mut pinned = view("B", "middle", 20);
    pinned.pinned = true;
    h.event("B", SessionEvent::Updated { session: pinned });
    assert_eq!(visible_ids(&h), ["C", "B", "A"]);
    // The drawer's Pinned tab lists it alone.
    let pinned: Vec<_> = h.app.list.pinned().iter().map(|s| s.id.clone()).collect();
    assert_eq!(pinned, [id("B")]);
    // "+ New session" selected: nothing to pin.
    h.press(KeyCode::End).await;
    h.fake.clear_calls();
    h.press(KeyCode::Char('p')).await;
    assert!(h.fake.calls().is_empty());
}

#[tokio::test]
async fn an_older_daemon_falls_back_to_the_launch_folder() {
    let fake = FakeApi::without_folders(vec![
        view("A", "a", 10),
        view_in(&folder("/web"), "W1", "w", 20),
    ]);
    let dir = tempfile::tempdir().unwrap();
    let options = options(&fake, scope(), &dir);
    let mut h = start(options, fake, dir);
    let calls = h.fake.calls();
    assert!(calls.contains(&"subscribe /repo".to_string()), "{calls:?}");
    assert!(calls.contains(&"list dead=true".to_string()), "{calls:?}");
    assert!(!calls.iter().any(|c| c.starts_with("list_")), "{calls:?}");
    assert_eq!(h.app.folders.support, folders::FolderSupport::LaunchOnly);
    assert!(h.app.list.folder_filter().is_empty());
    assert_eq!(visible_ids(&h), ["A"]);
    assert_eq!(h.selected().as_deref(), Some("A"));
    // The older daemon is explained, with an offer to restart it that a
    // stray Enter doesn't take.
    match &h.app.mode {
        AppMode::DaemonRestart(dialog) => assert_eq!(
            dialog.missing,
            [
                "git branches and worktrees",
                "folders",
                "pins",
                "new folders live",
                "the terminal panel",
                "the branch an agent works on",
                "each agent's latest output",
                "AI titles from agents' chats",
                "Catchup",
                "whole chats in Catchup",
                "where each session has worked",
                "rtop",
                "the session history",
                "replies while an agent works"
            ]
        ),
        mode => panic!("no restart offer: {mode:?}"),
    }
    h.press(KeyCode::Enter).await;
    assert!(matches!(h.app.mode, AppMode::DaemonRestart(_)));
    h.press(KeyCode::Char('n')).await;
    assert!(matches!(h.app.mode, AppMode::Normal));
    assert!(h.app.status().unwrap().contains("Kept the older server"));
    // Asking for folders or a pin explains, and nothing else happens.
    h.press(KeyCode::Char('P')).await;
    assert!(matches!(h.app.mode, AppMode::Normal));
    assert!(h.app.status().unwrap().contains("doesn't support folders"));
    h.press(KeyCode::Char('p')).await;
    assert!(h.app.status().unwrap().contains("doesn't support pinning"));
    assert!(!h.app.list.get(&id("A")).unwrap().pinned);
    assert!(!h.home.path().join("config.json").exists());
    // A refresh against an upgraded daemon shows every folder.
    {
        let mut state = h.fake.state.lock().unwrap();
        state.folders_unsupported = false;
        state.all_unsupported = false;
    }
    h.ctrl('r').await;
    assert_eq!(h.app.folders.support, folders::FolderSupport::All);
    assert_eq!(visible_ids(&h), ["A", "W1"]);
}

/// The folder used by the last immediate creation request.
fn created_folder(h: &Harness) -> ScopeRoot {
    h.fake.creates().last().unwrap().scope.clone().unwrap()
}

#[tokio::test]
async fn new_sessions_go_in_the_current_folder() {
    let mut h = folders_harness();
    let (web, api) = (folder("/web"), folder("/api"));
    // 1. The selected session's folder: web-one is the most recent.
    assert_eq!(h.selected().as_deref(), Some("W1"));
    h.press(KeyCode::Char('n')).await;
    assert_eq!(created_folder(&h), web);
    let create = h.fake.creates().pop().unwrap();
    assert_eq!(create.scope, Some(web.clone()));
    assert_eq!(create.cwd.as_deref(), Some(web.path()));
    assert_eq!(create.argv, None);
    assert!(create.startup_cmds.is_empty());
    let new_id = h.app.list.selected_id().cloned().unwrap();
    assert_eq!(h.app.list.get(&new_id).unwrap().scope, web);
    assert_eq!(h.app.focus, Focus::Session);
    h.rakumux().await;

    // A session of the launch folder: that folder.
    h.press(KeyCode::Home).await;
    h.press(KeyCode::Down).await;
    h.press(KeyCode::Down).await;
    assert_eq!(h.selected().as_deref(), Some("R1"));
    h.press(KeyCode::Char('n')).await;
    assert_eq!(created_folder(&h), scope());
    h.rakumux().await;
    // 2. On a folder's header, that folder: `n` or Enter.
    h.app
        .list
        .select(session_list::Selection::FolderHeader(api.clone()));
    h.press(KeyCode::Char('n')).await;
    assert_eq!(created_folder(&h), api);
    h.rakumux().await;
    h.app
        .list
        .select(session_list::Selection::FolderHeader(api.clone()));
    h.press(KeyCode::Enter).await;
    assert_eq!(created_folder(&h), api);
    h.rakumux().await;
    // 4. Neutral rows retain the last selected section, not the launch folder.
    h.press(KeyCode::Home).await;
    h.press(KeyCode::Char('n')).await;
    assert_eq!(created_folder(&h), api);
    h.rakumux().await;
    h.press(KeyCode::End).await;
    assert_eq!(h.app.list.selection(), &session_list::Selection::NewSession);
    h.press(KeyCode::Enter).await;
    assert_eq!(created_folder(&h), api);
    h.rakumux().await;

    // 3. The filter's only folder.
    h.app.show_folders(vec![web.clone()]);
    h.press(KeyCode::End).await;
    h.press(KeyCode::Char('n')).await;
    assert_eq!(created_folder(&h), web);
    h.rakumux().await;
    // Several folders shown: keep the current section, not the hidden launch folder.
    h.app.show_folders(vec![api.clone(), web.clone()]);
    h.press(KeyCode::End).await;
    h.press(KeyCode::Char('n')).await;
    assert_eq!(created_folder(&h), web);
    let new_id = h.app.list.selected_id().cloned().unwrap();
    assert_eq!(h.app.list.get(&new_id).unwrap().scope, web);
    assert_eq!(h.app.list.folder_filter(), [api, web]);
    assert!(h.app.list.position(ShownAs::List, &new_id).is_some());
}

#[tokio::test]
async fn new_session_folder_follows_keyboard_navigation_in_both_layouts() {
    for layout in [SessionLayout::Sidebar, SessionLayout::Tabs] {
        // Starting on web, cycle through repo's sessions, api, and back to web.
        for (index, expected) in [scope(), scope(), folder("/api"), folder("/web")]
            .into_iter()
            .enumerate()
        {
            let mut h = folders_harness();
            h.app.set_layout(layout);
            for _ in 0..=index {
                h.alt(KeyCode::Down).await;
            }
            assert_eq!(h.app.current_folder(), expected);
            h.press(KeyCode::Char('n')).await;
            assert_eq!(created_folder(&h), expected);
            assert_eq!(h.app.focus, Focus::Session);
        }
        let mut h = folders_harness();
        h.app.set_layout(layout);
        if layout == SessionLayout::Sidebar {
            h.press(KeyCode::Down).await;
            assert_eq!(h.app.list.selection(), &Selection::NewSession);
            h.press(KeyCode::Enter).await;
        } else {
            h.press(KeyCode::Char('n')).await;
        }
        let create = h.fake.creates().pop().unwrap();
        assert_eq!(create.scope, Some(folder("/web")));
        assert_eq!(create.cwd.as_deref(), Some(folder("/web").path()));
    }
}

#[tokio::test]
async fn clicking_new_session_keeps_the_clicked_sections_folder() {
    let mut h = folders_harness();
    draw(&mut h);
    let area = list_row(&h, "A1");
    for kind in [
        MouseEventKind::Down(MouseButton::Left),
        MouseEventKind::Up(MouseButton::Left),
    ] {
        h.app.handle_mouse(mouse(kind, area.x + 3, area.y + 1));
        h.app.process_pending();
    }
    assert_eq!(h.app.current_folder(), folder("/api"));
    // The sidebar is clickable while an existing session has input focus.
    h.press(KeyCode::Enter).await;
    assert_eq!(h.app.focus, Focus::Session);
    draw(&mut h);
    let row = h.app.list.row_count() - 1;
    let area = h
        .app
        .hits
        .iter()
        .find(|(_, hit)| *hit == Hit::ListRow(row))
        .map(|(area, _)| *area)
        .unwrap();
    h.app.handle_mouse(mouse(
        MouseEventKind::Down(MouseButton::Left),
        area.x + 3,
        area.y + 1,
    ));
    h.app.process_pending();
    assert_eq!(h.fake.creates().len(), 1);
    assert_eq!(h.selected().as_deref(), Some("N1"));
    assert_eq!(h.app.focus, Focus::Session);
    assert_eq!(created_folder(&h), folder("/api"));
    let create = h.fake.creates().pop().unwrap();
    assert_eq!(create.scope, Some(folder("/api")));
    assert_eq!(create.cwd.as_deref(), Some(folder("/api").path()));
}

#[tokio::test]
async fn a_folder_without_sessions_picked_alone_takes_new_sessions() {
    let mut h = folders_harness();
    let empty = folder("/empty");
    // Its repository has no sessions yet, so no bar: only + New session.
    h.app.show_folders(vec![empty.clone()]);
    assert!(h.app.list.visible().is_empty());
    h.press(KeyCode::End).await;
    h.press(KeyCode::Enter).await;
    assert_eq!(created_folder(&h), empty);
    let create = h.fake.creates().pop().unwrap();
    assert_eq!(create.scope, Some(empty.clone()));
    assert_eq!(create.cwd.as_deref(), Some(empty.path()));
}

#[tokio::test]
async fn the_session_pane_keeps_only_a_session_the_filter_shows_in_view() {
    let mut h = folders_harness();
    // Work in web-one, then back to Rakumux mode on the folder filter.
    h.press(KeyCode::Enter).await;
    assert_eq!(h.app.detail.view, DetailView::Live(id("W1")));
    h.rakumux().await;
    assert_eq!(h.app.came_from, Some(id("W1")));
    h.press(KeyCode::Home).await;
    assert_eq!(h.app.detail.view.session_id(), Some(&id("W1")));
    // Showing /api: the pane moves to a session it shows.
    h.app.show_folders(vec![folder("/api")]);
    assert_eq!(h.app.detail.view.session_id(), Some(&id("A1")));
    h.press(KeyCode::Home).await;
    assert_eq!(h.app.detail.view.session_id(), Some(&id("A1")));
    // A folder without sessions: nothing in view.
    h.app.show_folders(vec![folder("/empty")]);
    assert_eq!(h.app.detail.view, DetailView::Empty);
    // Esc goes back to web-one, and shows its folder again.
    h.press(KeyCode::Esc).await;
    assert_eq!(h.app.focus, Focus::Session);
    assert_eq!(h.selected().as_deref(), Some("W1"));
    assert_eq!(
        h.app.list.folder_filter(),
        [folder("/empty"), folder("/web")]
    );
}

#[tokio::test]
async fn clicks_open_the_modal_pick_rows_and_close_it() {
    let mut h = folders_harness();
    let backend = ratatui::backend::TestBackend::new(160, 48);
    let mut terminal = ratatui::Terminal::new(backend).unwrap();
    terminal.draw(|f| crate::ui::draw(f, &mut h.app)).unwrap();
    let click = |area: ratatui::layout::Rect| MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: area.x + 1,
        row: area.y,
        modifiers: KeyModifiers::NONE,
    };
    let target = |h: &Harness, wanted: Hit| {
        h.app
            .hits
            .iter()
            .find(|(_, hit)| *hit == wanted)
            .map(|(area, _)| *area)
            .unwrap()
    };
    h.app.handle_mouse(click(target(&h, Hit::FolderSelector)));
    h.app.process_pending();
    assert!(matches!(h.app.mode, AppMode::Folders(_)));
    terminal.draw(|f| crate::ui::draw(f, &mut h.app)).unwrap();
    // Outside the modal: closed, nothing applied.
    h.app
        .handle_mouse(click(ratatui::layout::Rect::new(1, 46, 1, 1)));
    assert!(matches!(h.app.mode, AppMode::Normal));
    assert!(h.app.list.folder_filter().is_empty());
    terminal.draw(|f| crate::ui::draw(f, &mut h.app)).unwrap();
    // A click on a folder shows it alone (rows: All, /repo, /api, /web).
    h.app.handle_mouse(click(target(&h, Hit::FolderSelector)));
    h.app.process_pending();
    terminal.draw(|f| crate::ui::draw(f, &mut h.app)).unwrap();
    h.app.handle_mouse(click(target(&h, Hit::FolderRow(2))));
    h.app.process_pending();
    assert!(matches!(h.app.mode, AppMode::Normal));
    assert_eq!(h.app.list.folder_filter(), [folder("/api")]);
    // A click on All folders clears the filter.
    terminal.draw(|f| crate::ui::draw(f, &mut h.app)).unwrap();
    h.app.handle_mouse(click(target(&h, Hit::FolderSelector)));
    h.app.process_pending();
    terminal.draw(|f| crate::ui::draw(f, &mut h.app)).unwrap();
    h.app.handle_mouse(click(target(&h, Hit::FolderRow(0))));
    h.app.process_pending();
    assert!(h.app.list.folder_filter().is_empty());
}

// ---------------------------------------------------------------- list tabs

/// `/repo` (launch): Claude Code working and waiting for you, and a shell;
/// `/web`: Codex with an unread reply, the most recent.
fn agents_harness() -> Harness {
    let agent = |id: &str, kind: &str, lifecycle: Lifecycle, at: i64| {
        let mut session = view(id, &id.to_lowercase(), at);
        session.agent = Some(session_core::model::AgentInfo {
            kind: kind.into(),
            ..Default::default()
        });
        session.lifecycle = lifecycle;
        session
    };
    let mut codex = agent("W1", "codex", Lifecycle::Done, 40);
    codex.scope = folder("/web");
    codex.cwd = "/web".into();
    harness_with_folders(
        vec![
            agent("R1", "claude", Lifecycle::Working, 10),
            agent("R2", "claude", Lifecycle::Blocked, 20),
            view("R3", "r3", 30),
            codex,
        ],
        &[("/web", on_branch("main"))],
        SessionLayout::Sidebar,
    )
}

fn section_picker(h: &Harness) -> &types::SectionPicker {
    match &h.app.mode {
        AppMode::Sections(picker) => picker,
        _ => panic!("the App or Status modal is closed"),
    }
}

/// The App or Status modal's rows: `all` or a name, after `[x]` when
/// ticked, and `>` before the one under the cursor.
fn section_rows(h: &Harness) -> Vec<String> {
    let picker = section_picker(h);
    picker
        .rows
        .iter()
        .enumerate()
        .map(|(index, row)| {
            let name = match row {
                types::SectionRow::All => "all",
                types::SectionRow::Section(section) => section.label(),
            };
            let tick = if picker.is_ticked(row) { "[x]" } else { "[ ]" };
            let cursor = if index == picker.cursor { ">" } else { " " };
            format!("{cursor}{tick} {name}")
        })
        .collect()
}

fn app_section(name: &str) -> grouping::Section {
    grouping::Section::App(grouping::AppKey::new(name))
}

/// A section's bar collapses its sessions under it with a click (a tap) or
/// Space, and opens them again the same way; selecting one of its sessions
/// elsewhere (its tab, the feed) opens it, and a text filter shows every
/// section open.
#[tokio::test]
async fn a_click_or_space_on_a_sections_bar_collapses_it() {
    use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
    use grouping::Grouping;
    let mut h = agents_harness();
    h.app.show_tab(Grouping::App);
    h.app
        .list
        .select(session_list::Selection::Session(id("R1")));
    let claude = app_section("claude");
    let shown = |h: &Harness, wanted: &str| {
        h.app
            .list
            .rows()
            .iter()
            .any(|row| matches!(row, ListRow::Session(s) if s.id.as_str() == wanted))
    };
    let bar_row = |h: &Harness| {
        h.app
            .list
            .rows()
            .iter()
            .position(
                |row| matches!(row, ListRow::SectionHeader(s) if **s == app_section("claude")),
            )
            .expect("claude's bar")
    };
    assert!(shown(&h, "R1") && shown(&h, "R2"));
    // A click on the bar: collapsed, the selection on the bar; codex's
    // sessions still shown.
    screen_rows(&mut h, 160, 48);
    let row = bar_row(&h);
    let (area, _) = *h
        .app
        .hits
        .iter()
        .find(|(_, hit)| *hit == Hit::ListRow(row))
        .expect("the bar's target");
    for kind in [
        MouseEventKind::Down(MouseButton::Left),
        MouseEventKind::Up(MouseButton::Left),
    ] {
        h.app.handle_mouse(MouseEvent {
            kind,
            column: area.x + 4,
            row: area.y + area.height - 1,
            modifiers: KeyModifiers::NONE,
        });
    }
    assert!(h.app.list.is_collapsed(&claude));
    assert!(!shown(&h, "R1") && !shown(&h, "R2"));
    assert!(shown(&h, "W1"));
    assert_eq!(
        h.app.list.selection(),
        &session_list::Selection::SectionHeader(claude.clone())
    );
    let screen = screen_rows(&mut h, 160, 48).join("\n");
    assert!(screen.contains("2/2 live ▸"), "{screen}");
    assert!(!screen.contains("release-notes"), "{screen}");
    // Space on the selected bar opens it again, and closes it.
    h.press(KeyCode::Char(' ')).await;
    assert!(!h.app.list.is_collapsed(&claude));
    assert!(shown(&h, "R1"));
    h.press(KeyCode::Char(' ')).await;
    assert!(h.app.list.is_collapsed(&claude));
    // A text filter shows every section open.
    h.app.list.filter.set("r");
    assert!(shown(&h, "R1"));
    h.app.list.filter.set("");
    assert!(!shown(&h, "R1"));
    // Selecting one of its sessions elsewhere opens it.
    h.app
        .list
        .select(session_list::Selection::Session(id("R2")));
    assert!(!h.app.list.is_collapsed(&claude));
    assert!(shown(&h, "R2"));
}

#[tokio::test]
async fn every_start_opens_the_status_tab_on_the_most_recent_session() {
    use grouping::Grouping;
    let mut h = harness(vec![view("A", "a", 10), view("B", "b", 20)]);
    assert_eq!(h.app.list.grouping(), Grouping::Status);
    assert_eq!(h.selected().as_deref(), Some("B"));
    // The tab isn't saved: after another was picked, the next start (a
    // restart or a UI reload) is under Status again.
    h.app.show_tab(Grouping::App);
    shift(&mut h, 'K').await;
    let Harness { fake, home, .. } = h;
    let mut options = options(&fake, scope(), &home);
    options.settings = Settings::load_from(&home.path().join("config.json")).unwrap();
    let h = start(options, fake, home);
    assert_eq!(h.app.list.grouping(), Grouping::Status);
    assert_eq!(h.selected().as_deref(), Some("B"));
}

#[tokio::test]
async fn arrows_on_the_top_row_switch_tabs_and_enter_opens_the_active_ones_modal() {
    use grouping::Grouping;
    let mut h = agents_harness();
    h.app.show_tab(Grouping::Workspace);
    assert_eq!(h.app.list.grouping(), Grouping::Workspace);
    h.press(KeyCode::Home).await;
    assert_eq!(h.app.list.selection(), &session_list::Selection::Folders);
    // → and l go along the tabs (Workspaces, Status, Agent, Pinned) and stop
    // at the last; the top row stays selected; ← and h come back.
    h.press(KeyCode::Right).await;
    assert_eq!(h.app.list.grouping(), Grouping::Status);
    assert_eq!(h.app.list.selection(), &session_list::Selection::Folders);
    assert!(h.app.list.is_grouped());
    h.press(KeyCode::Char('l')).await;
    assert_eq!(h.app.list.grouping(), Grouping::App);
    assert_eq!(h.app.list.selection(), &session_list::Selection::Folders);
    h.press(KeyCode::Right).await;
    assert_eq!(h.app.list.grouping(), Grouping::Pinned);
    // Pinned comes last; there they stop (the feed is no tab).
    h.press(KeyCode::Right).await;
    assert_eq!(h.app.list.grouping(), Grouping::Pinned);
    assert!(!h.app.drawer_open());
    h.press(KeyCode::Left).await;
    h.press(KeyCode::Left).await;
    h.press(KeyCode::Char('h')).await;
    assert_eq!(h.app.list.grouping(), Grouping::Workspace);
    // Workspaces comes first; there they stop.
    h.press(KeyCode::Left).await;
    assert_eq!(h.app.list.grouping(), Grouping::Workspace);
    h.press(KeyCode::Right).await;
    h.press(KeyCode::Right).await;
    assert_eq!(h.app.list.grouping(), Grouping::App);
    // Enter: the active tab's modal; Esc leaves everything as it was.
    h.press(KeyCode::Enter).await;
    assert_eq!(section_picker(&h).grouping, Grouping::App);
    assert_eq!(
        section_rows(&h),
        [">[x] all", " [ ] claude", " [ ] codex", " [ ] shell"]
    );
    h.press(KeyCode::Esc).await;
    assert!(matches!(h.app.mode, AppMode::Normal));
    assert_eq!(h.app.list.grouping(), Grouping::App);
    assert!(h.app.list.section_filter(Grouping::App).is_empty());
    // The Workspaces tab's modal is the Workspaces section picker.
    h.press(KeyCode::Char('h')).await;
    h.press(KeyCode::Char('h')).await;
    assert_eq!(h.app.list.grouping(), Grouping::Workspace);
    h.press(KeyCode::Enter).await;
    assert_eq!(section_picker(&h).grouping, Grouping::Workspace);
    h.press(KeyCode::Esc).await;
    // Off the top row ← and → switch tabs too, the session staying
    // selected; Enter (or `l`) goes in.
    h.press(KeyCode::Down).await;
    h.press(KeyCode::Down).await;
    h.press(KeyCode::Down).await;
    let selected = h.app.list.selected_id().cloned().expect("a session");
    h.press(KeyCode::Right).await;
    assert_eq!(h.app.list.grouping(), Grouping::Status);
    h.press(KeyCode::Left).await;
    assert_eq!(h.app.list.grouping(), Grouping::Workspace);
    assert_eq!(h.app.focus, Focus::List);
    assert_eq!(h.app.list.selected_id(), Some(&selected));
    h.press(KeyCode::Enter).await;
    assert_eq!(h.app.focus, Focus::Session);
}

#[tokio::test]
async fn the_app_modal_ticks_several_enter_shows_them_and_esc_changes_nothing() {
    use grouping::Grouping;
    let mut h = agents_harness();
    h.app.show_tab(Grouping::App);
    h.app.list.select(session_list::Selection::Folders);
    h.press(KeyCode::Enter).await;
    // Tab and Space tick; Esc forgets them.
    h.press(KeyCode::Down).await;
    h.press(KeyCode::Tab).await;
    h.press(KeyCode::Down).await;
    h.press(KeyCode::Char(' ')).await;
    assert_eq!(
        section_rows(&h),
        [" [ ] all", " [x] claude", ">[x] codex", " [ ] shell"]
    );
    h.press(KeyCode::Esc).await;
    assert!(h.app.list.section_filter(Grouping::App).is_empty());
    // Inside claude, by status: R2 waits for you, R1 is working.
    assert_eq!(visible_ids(&h), ["R2", "R1", "W1", "R3"]);
    // Enter after ticking: the ticked ones and the one under the cursor.
    h.press(KeyCode::Enter).await;
    h.press(KeyCode::Down).await;
    h.press(KeyCode::Char(' ')).await;
    h.press(KeyCode::Down).await;
    h.press(KeyCode::Enter).await;
    assert!(matches!(h.app.mode, AppMode::Normal));
    assert_eq!(
        h.app.list.section_filter(Grouping::App),
        [app_section("claude"), app_section("codex")]
    );
    assert_eq!(visible_ids(&h), ["R2", "R1", "W1"]);
    assert_eq!(h.app.tab_label(Grouping::App), "2 agents");
    assert_eq!(h.app.status(), Some("Showing 2 agents"));
    // Opened again: ticked like the filter, the cursor on its first app.
    h.app.list.select(session_list::Selection::Folders);
    h.press(KeyCode::Enter).await;
    assert_eq!(
        section_rows(&h),
        [" [ ] all", ">[x] claude", " [x] codex", " [ ] shell"]
    );
    // Enter on an app without ticking: it alone.
    h.press(KeyCode::Down).await;
    h.press(KeyCode::Enter).await;
    assert_eq!(
        h.app.list.section_filter(Grouping::App),
        [app_section("codex")]
    );
    assert_eq!(h.app.tab_label(Grouping::App), "codex");
    assert_eq!(visible_ids(&h), ["W1"]);
    // All apps clears it.
    h.app.list.select(session_list::Selection::Folders);
    h.press(KeyCode::Enter).await;
    h.press(KeyCode::PageUp).await;
    assert_eq!(section_rows(&h)[0], ">[ ] all");
    h.press(KeyCode::Enter).await;
    assert!(h.app.list.section_filter(Grouping::App).is_empty());
    assert_eq!(h.app.tab_label(Grouping::App), "Agent");
}

#[tokio::test]
async fn typing_narrows_the_status_modal_and_space_types_once_something_is_typed() {
    use grouping::{Grouping, Section, StatusGroup};
    let mut h = agents_harness();
    h.app.show_tab(Grouping::Status);
    h.app.list.select(session_list::Selection::Folders);
    h.press(KeyCode::Enter).await;
    assert_eq!(section_picker(&h).grouping, Grouping::Status);
    // Every status but unknown, sessions or not.
    assert_eq!(section_rows(&h).len(), 9);
    h.type_text("wait").await;
    assert_eq!(
        section_rows(&h),
        [">[ ] waiting for you", " [ ] waiting for response"]
    );
    // Something is typed: Space goes in the query.
    h.type_text("ing f").await;
    assert_eq!(section_picker(&h).query.value(), "waiting f");
    assert_eq!(section_rows(&h).len(), 2);
    h.type_text("or y").await;
    assert_eq!(section_rows(&h), [">[ ] waiting for you"]);
    h.app.handle_paste("ou");
    assert_eq!(section_rows(&h), [">[ ] waiting for you"]);
    h.press(KeyCode::Enter).await;
    assert_eq!(
        h.app.list.section_filter(Grouping::Status),
        [Section::Status(StatusGroup::WaitingForYou)]
    );
    assert_eq!(visible_ids(&h), ["R2"]);
    assert_eq!(h.app.tab_label(Grouping::Status), "waiting for you");
    // Nothing matches: Enter does nothing.
    h.app.list.select(session_list::Selection::Folders);
    h.press(KeyCode::Enter).await;
    h.type_text("zzz").await;
    assert!(section_rows(&h).is_empty());
    h.press(KeyCode::Enter).await;
    assert!(matches!(h.app.mode, AppMode::Sections(_)));
}

#[tokio::test]
async fn clicks_switch_tabs_open_the_active_ones_modal_and_pick_its_rows() {
    use grouping::Grouping;
    let mut h = agents_harness();
    let click = |h: &mut Harness, wanted: Hit| {
        draw(h);
        let area = h
            .app
            .hits
            .iter()
            .find(|(_, hit)| *hit == wanted)
            .map(|(area, _)| *area)
            .unwrap_or_else(|| panic!("no {wanted:?}"));
        let row = area.y + area.height / 2;
        h.app.handle_mouse(mouse(
            MouseEventKind::Down(MouseButton::Left),
            area.x + 1,
            row,
        ));
        h.app.process_pending();
    };
    // From a session, a click on another tab: Rakumux mode, that tab.
    h.press(KeyCode::Enter).await;
    assert_eq!(h.app.focus, Focus::Session);
    click(&mut h, Hit::ListTab(Grouping::App));
    assert_eq!(h.app.focus, Focus::List);
    assert_eq!(h.app.list.grouping(), Grouping::App);
    assert_eq!(h.app.list.selection(), &session_list::Selection::Folders);
    assert!(matches!(h.app.mode, AppMode::Normal));
    // On the active tab: its modal; a row picks it (All, claude, codex).
    click(&mut h, Hit::ListTab(Grouping::App));
    assert_eq!(section_picker(&h).grouping, Grouping::App);
    click(&mut h, Hit::SectionRow(2));
    assert!(matches!(h.app.mode, AppMode::Normal));
    assert_eq!(
        h.app.list.section_filter(Grouping::App),
        [app_section("codex")]
    );
    // Another modal, closed by a click outside it: nothing changes.
    click(&mut h, Hit::ListTab(Grouping::Status));
    click(&mut h, Hit::ListTab(Grouping::Status));
    assert_eq!(section_picker(&h).grouping, Grouping::Status);
    h.app
        .handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 1, 46));
    assert!(matches!(h.app.mode, AppMode::Normal));
    assert!(h.app.list.section_filter(Grouping::Status).is_empty());
    // The band beside the tabs opens the active tab's modal too.
    click(&mut h, Hit::FolderSelector);
    assert_eq!(section_picker(&h).grouping, Grouping::Status);
    h.press(KeyCode::Esc).await;
    // The Workspaces tab, clicked twice: the Workspaces section modal.
    click(&mut h, Hit::ListTab(Grouping::Workspace));
    assert_eq!(h.app.list.grouping(), Grouping::Workspace);
    click(&mut h, Hit::ListTab(Grouping::Workspace));
    assert_eq!(section_picker(&h).grouping, Grouping::Workspace);
}

#[tokio::test]
async fn the_folders_modal_from_another_tab_shows_folders_under_the_folders_view() {
    use grouping::Grouping;
    let mut h = agents_harness();
    h.app
        .show_sections(Grouping::App, vec![app_section("claude")]);
    assert_eq!(visible_ids(&h), ["R2", "R1"]);
    // `P` still opens the Folders modal; a folder picked there makes the
    // Folders view active, narrowed to that folder's sessions.
    h.press(KeyCode::Char('P')).await;
    cursor_to(&mut h, "/web");
    h.press(KeyCode::Enter).await;
    assert_eq!(h.app.list.grouping(), Grouping::Folder);
    assert_eq!(h.app.list.folder_filter(), [folder("/web")]);
    assert_eq!(visible_ids(&h), ["W1"]);
    assert_eq!(h.app.tab_label(Grouping::App), "Agent");
    // The app filter waited for its tab.
    h.app.show_tab(Grouping::App);
    assert_eq!(visible_ids(&h), ["R2", "R1"]);
    assert_eq!(h.app.tab_label(Grouping::App), "claude");
    assert_eq!(h.app.tab_label(Grouping::Workspace), "Workspaces");
}

#[tokio::test]
async fn the_workspaces_tab_groups_and_filters_sessions_by_workspace() {
    use grouping::Grouping;
    use session_core::ids::WorkspaceId;
    use session_core::workspace::Workspace;
    let launch = Workspace {
        id: WorkspaceId::from_string("W1"),
        name: "Launch".into(),
        created_at: 1,
    };
    let ops = Workspace {
        id: WorkspaceId::from_string("W2"),
        name: "Ops".into(),
        created_at: 2,
    };
    let mut a = view("A", "landing", 30);
    a.workspace = Some(launch.id.clone());
    let mut b = view("B", "deploy", 20);
    b.workspace = Some(ops.id.clone());
    let c = view("C", "scratch", 10);
    let fake = FakeApi::new(vec![a, b, c]);
    {
        let mut state = fake.state.lock().unwrap();
        state.workspaces = vec![launch, ops];
        state.keeps_workspaces = true;
    }
    let dir = tempfile::tempdir().unwrap();
    let mut h = start(options(&fake, scope(), &dir), fake, dir).on_workspaces_tab();
    assert_eq!(h.app.list.grouping(), Grouping::Workspace);
    assert_eq!(visible_ids(&h), ["A", "B", "C"]);
    let headers: Vec<String> = h
        .app
        .list
        .rows()
        .into_iter()
        .filter_map(|row| match row {
            ListRow::SectionHeader(section) => Some(section.label().to_string()),
            _ => None,
        })
        .collect();
    assert_eq!(headers, ["Launch", "Ops", "No workspace"]);
    // Enter on the top row opens the Workspaces modal to filter by workspace.
    h.press(KeyCode::Home).await;
    h.press(KeyCode::Enter).await;
    assert_eq!(section_picker(&h).grouping, Grouping::Workspace);
    assert_eq!(
        section_rows(&h),
        [">[x] all", " [ ] Launch", " [ ] Ops", " [ ] No workspace"]
    );
    h.press(KeyCode::Down).await;
    h.press(KeyCode::Enter).await;
    assert_eq!(
        h.app.list.section_filter(Grouping::Workspace),
        [workspace_section(Some("Launch"))]
    );
    assert_eq!(h.app.tab_label(Grouping::Workspace), "Launch");
    assert_eq!(visible_ids(&h), ["A"]);
}

#[tokio::test]
async fn a_session_that_leaves_the_filter_stays_while_it_is_selected() {
    use grouping::{Grouping, Section, StatusGroup};
    let mut h = agents_harness();
    h.app.show_sections(
        Grouping::Status,
        vec![Section::Status(StatusGroup::WaitingForYou)],
    );
    assert_eq!(h.selected().as_deref(), Some("R2"));
    // Working in it: answering the question doesn't take it away.
    h.press(KeyCode::Enter).await;
    assert_eq!(h.app.focus, Focus::Session);
    h.event(
        "R2",
        SessionEvent::Lifecycle {
            lifecycle: Lifecycle::Working,
        },
    );
    assert_eq!(h.selected().as_deref(), Some("R2"));
    assert_eq!(h.app.focus, Focus::Session);
    assert_eq!(h.app.detail.session_id(), Some(&id("R2")));
    // Once something else is selected it goes.
    h.rakumux().await;
    h.press(KeyCode::Home).await;
    assert!(visible_ids(&h).is_empty());
    // A new session (a shell) the filter doesn't show is shown while
    // selected, in the current folder.
    h.press(KeyCode::Char('n')).await;
    let new_id = h.app.list.selected_id().cloned().unwrap();
    assert_eq!(created_folder(&h), scope());
    assert_eq!(visible_ids(&h), [new_id.to_string()]);
}

/// The welcome tour's card and box, or `None` when it isn't open.
fn welcome(h: &Harness) -> Option<(usize, bool)> {
    match h.app.mode {
        AppMode::Welcome(state) => Some((state.card, state.dont_show)),
        _ => None,
    }
}

#[tokio::test]
async fn the_welcome_tour_opens_from_help_and_can_stop_showing_on_startup() {
    let mut h = harness(vec![view("A", "a", 20)]);
    assert!(!h.app.settings.sessions.welcome_seen);
    // `t` in Help opens it from the first card.
    h.press(KeyCode::Char('?')).await;
    h.press(KeyCode::Char('t')).await;
    assert_eq!(welcome(&h), Some((0, false)));
    h.press(KeyCode::Right).await;
    h.press(KeyCode::Enter).await;
    h.press(KeyCode::Left).await;
    assert_eq!(welcome(&h), Some((1, false)));
    // Space ticks the box on any card, and Esc there keeps it: you can opt
    // out without reading to the end.
    h.press(KeyCode::Char(' ')).await;
    assert_eq!(welcome(&h), Some((1, true)));
    h.press(KeyCode::Char(' ')).await;
    assert_eq!(welcome(&h), Some((1, false)));
    for _ in 0..10 {
        h.press(KeyCode::Right).await;
    }
    let last = crate::components::welcome::CARDS - 1;
    assert_eq!(welcome(&h), Some((last, false)));
    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(120, 40)).unwrap();
    terminal.draw(|f| crate::ui::draw(f, &mut h.app)).unwrap();
    let screen: String = terminal
        .backend()
        .buffer()
        .content()
        .iter()
        .map(|c| c.symbol())
        .collect();
    assert!(
        screen.contains("[ ] Don't show this on startup"),
        "{screen}"
    );
    h.press(KeyCode::Char(' ')).await;
    assert_eq!(welcome(&h), Some((last, true)));
    // Enter on the last card finishes and saves the box.
    h.press(KeyCode::Enter).await;
    assert!(matches!(h.app.mode, AppMode::Normal));
    assert!(h.app.settings.sessions.welcome_seen);
    let saved = Settings::load_from(&h.home.path().join("config.json")).unwrap();
    assert!(saved.sessions.welcome_seen);

    // Opened again, the box starts ticked; Esc without changing it keeps it.
    h.app.open_welcome();
    assert_eq!(welcome(&h), Some((0, true)));
    h.press(KeyCode::Esc).await;
    assert!(h.app.settings.sessions.welcome_seen);
    // Unticking it shows the tour on startup again.
    h.app.open_welcome();
    for _ in 0..10 {
        h.press(KeyCode::Char('l')).await;
    }
    h.press(KeyCode::Char('d')).await;
    h.press(KeyCode::Esc).await;
    let saved = Settings::load_from(&h.home.path().join("config.json")).unwrap();
    assert!(!saved.sessions.welcome_seen);
}

/// Every card of the welcome tour, in order, drawn at 80×24: which known
/// title it shows and whether it fits (the opt-out box and the keys row
/// shown, nothing cut off).
async fn welcome_cards_at_80x24(h: &mut Harness) -> Vec<(String, bool)> {
    welcome_cards_at(h, 80, 24).await
}

/// [`welcome_cards_at_80x24`] at `width`×`height`. A card fits when both
/// borders show, its last words, the opt-out box and the keys.
async fn welcome_cards_at(h: &mut Harness, width: u16, height: u16) -> Vec<(String, bool)> {
    // The last word of each card's text.
    const ENDS: [&str; crate::components::welcome::CARDS] =
        ["minute.", "again.", "mode.", "one.", "key.", "again."];
    h.app.open_welcome();
    let mut cards = Vec::new();
    for last_word in ENDS {
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, height)).unwrap();
        terminal.draw(|f| crate::ui::draw(f, &mut h.app)).unwrap();
        let rows: Vec<String> = terminal
            .backend()
            .buffer()
            .content()
            .chunks(usize::from(width))
            .map(|row| row.iter().map(|c| c.symbol()).collect())
            .collect();
        let title = rows
            .iter()
            .find_map(|row| {
                [
                    "Welcome to Rakumux",
                    "Folders and sessions",
                    "Two modes",
                    "Moving around",
                    "The main shortcuts",
                    "Help is always there",
                ]
                .into_iter()
                .find(|t| row.contains(t))
            })
            .unwrap_or_default()
            .to_string();
        // The popup grows to the tallest card (tighter when that doesn't
        // fit); both its borders show unless it's cut off.
        let top = rows.iter().any(|row| row.contains("╭ Rakumux tour"));
        let bottom = rows.iter().any(|row| row.contains("╰──"));
        let end = rows.iter().any(|row| row.contains(last_word));
        let keys = rows.iter().any(|row| row.contains("Esc close"));
        let opt_out = rows.iter().any(|row| row.contains("[ ] Don't show"));
        let footer = rows.last().is_some_and(|row| row.contains(" All "));
        let palette = crate::theme::palette();
        assert!((0..width).all(
            |column| terminal.backend().buffer().get(column, height - 1).bg
                == palette.accent_orange
        ));
        cards.push((title, keys && opt_out && top && bottom && end && footer));
        h.press(KeyCode::Right).await;
    }
    cards
}

#[tokio::test]
async fn the_welcome_tour_fits_a_phone() {
    let mut h = harness(vec![view("A", "a", 20)]);
    for (width, height) in [(45, 40), (40, 20), (40, 19)] {
        let cards = welcome_cards_at(&mut h, width, height).await;
        assert_eq!(cards.len(), crate::components::welcome::CARDS);
        assert!(
            cards.iter().all(|(title, fits)| !title.is_empty() && *fits),
            "{width}x{height}: {cards:?}"
        );
        h.press(KeyCode::Esc).await;
    }
}

#[tokio::test]
async fn the_welcome_tour_explains_folders_and_sessions_before_the_modes() {
    let mut h = harness(vec![view("A", "a", 20)]);
    let cards = welcome_cards_at_80x24(&mut h).await;
    let titles: Vec<&str> = cards.iter().map(|(t, _)| t.as_str()).collect();
    assert_eq!(
        titles,
        [
            "Welcome to Rakumux",
            "Folders and sessions",
            "Two modes",
            "Moving around",
            "The main shortcuts",
            "Help is always there",
        ]
    );
    assert!(cards.iter().all(|(_, keys)| *keys), "{cards:?}");
}

#[tokio::test]
async fn the_welcome_tour_can_be_turned_off_from_its_first_card() {
    let mut h = harness(vec![view("A", "a", 20)]);
    h.app.open_welcome();
    h.press(KeyCode::Char(' ')).await;
    assert_eq!(welcome(&h), Some((0, true)));
    h.press(KeyCode::Esc).await;
    assert!(matches!(h.app.mode, AppMode::Normal));
    let saved = Settings::load_from(&h.home.path().join("config.json")).unwrap();
    assert!(saved.sessions.welcome_seen);
}

#[tokio::test]
async fn closing_the_welcome_tour_early_shows_it_again_next_start() {
    let mut h = harness(vec![view("A", "a", 20)]);
    h.app.open_welcome();
    h.press(KeyCode::Esc).await;
    assert!(matches!(h.app.mode, AppMode::Normal));
    assert!(!h.app.settings.sessions.welcome_seen);
}

#[tokio::test]
async fn settings_lists_and_runs_the_welcome_tour() {
    let mut h = harness(vec![view("A", "a", 20)]);
    let row = crate::help::KeyAction::ALL
        .iter()
        .position(|a| *a == crate::help::KeyAction::Tour)
        .unwrap();
    assert_eq!(crate::help::KeyAction::Tour.section(), "Help and app");
    h.press(KeyCode::Char(',')).await;
    assert_eq!(settings_tab(&h), Some(ModalTab::Settings));
    // The actions follow the settings.
    for _ in 0..SettingsItem::ALL.len() + row {
        h.press(KeyCode::Down).await;
    }
    h.press(KeyCode::Enter).await;
    assert_eq!(welcome(&h), Some((0, false)));
}

// ---------------------------------------------------------------- phone access

/// Started with a [`FakePhone`](super::testing::FakePhone) that offers phone
/// access (Tailscale here, never set up) unless `offer` is false.
fn phone_harness(offer: bool, seen: bool) -> (Harness, Arc<super::testing::FakePhone>) {
    let fake = FakeApi::new(vec![view("A", "a", 20)]);
    let dir = tempfile::tempdir().unwrap();
    let phone = Arc::new(super::testing::FakePhone {
        offer,
        ..Default::default()
    });
    let mut options = options(&fake, scope(), &dir);
    options.phone = phone.clone();
    options.settings.sessions.phone_offer_seen = seen;
    (start(options, fake, dir), phone)
}

fn pairing_state(h: &Harness) -> Option<super::types::PairingState> {
    match &h.app.mode {
        AppMode::Pairing(dialog) => Some(dialog.state.clone()),
        _ => None,
    }
}

/// The screen drawn at `width`×`height`, one string per row.
fn screen_rows(h: &mut Harness, width: u16, height: u16) -> Vec<String> {
    let mut terminal =
        ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, height)).unwrap();
    terminal.draw(|f| crate::ui::draw(f, &mut h.app)).unwrap();
    terminal
        .backend()
        .buffer()
        .content()
        .chunks(usize::from(width))
        .map(|row| row.iter().map(|c| c.symbol()).collect())
        .collect()
}

#[tokio::test]
async fn phone_access_is_offered_once_and_pairs_with_a_qr_code() {
    let (mut h, phone) = phone_harness(true, false);
    assert!(matches!(h.app.mode, AppMode::PhoneOffer));
    assert_eq!(h.app.phone_enabled, Some(false));
    // Recorded as offered as it opens: it never comes back.
    let saved = Settings::load_from(&h.home.path().join("config.json")).unwrap();
    assert!(saved.sessions.phone_offer_seen);
    let rows = screen_rows(&mut h, 160, 48).join("\n");
    assert!(rows.contains("Use Rakumux from your phone?"), "{rows}");
    assert!(rows.contains("Turn on and pair"), "{rows}");

    h.press(KeyCode::Char('y')).await;
    assert_eq!(phone.calls(), vec!["worth_offering", "enable"]);
    assert_eq!(h.app.phone_enabled, Some(true));
    assert_eq!(
        pairing_state(&h),
        Some(super::types::PairingState::Ready(
            super::testing::FakePhone::pairing()
        ))
    );
    let rows = screen_rows(&mut h, 160, 48);
    let text = rows.join("\n");
    assert!(text.contains("Pair your phone"), "{text}");
    assert!(text.contains("http://box.tail1234.ts.net:7337"), "{text}");
    assert!(text.contains("abcdefghijklmnopqrstuvwx27"), "{text}");
    // The QR code of the link: its rows of `▀`, whole.
    let link = super::testing::FakePhone::pairing().link().unwrap();
    let code = crate::qr::Qr::encode(&link).unwrap();
    let code_rows: Vec<&String> = rows.iter().filter(|r| r.contains("▀▀▀▀▀▀▀▀▀▀")).collect();
    assert_eq!(code_rows.len(), usize::from(code.height()), "{text}");
    assert!(code_rows
        .iter()
        .all(|r| r.chars().filter(|c| *c == '▀').count() == usize::from(code.width())));

    h.press(KeyCode::Esc).await;
    assert!(matches!(h.app.mode, AppMode::Normal));
}

#[tokio::test]
async fn the_phone_offer_waits_for_the_welcome_tour_and_session_mode() {
    let fake = FakeApi::new(vec![view("A", "a", 20)]);
    let dir = tempfile::tempdir().unwrap();
    let phone = Arc::new(super::testing::FakePhone {
        offer: true,
        ..Default::default()
    });
    let mut options = options(&fake, scope(), &dir);
    options.phone = phone.clone();
    let mut app = App::new(options);
    app.resize(160, 48);
    app.open_welcome();
    app.start();
    app.process_pending();
    let mut h = super::testing::Harness {
        app,
        fake,
        home: dir,
    };
    assert!(matches!(h.app.mode, AppMode::Welcome(_)));
    h.press(KeyCode::Esc).await;
    // In a session: keys go to the program, so no dialog takes them.
    h.press(KeyCode::Enter).await;
    assert_eq!(h.app.focus, Focus::Session);
    assert!(!h.app.on_tick(std::time::Instant::now()));
    assert!(matches!(h.app.mode, AppMode::Normal));
    h.rakumux().await;
    assert!(h.app.on_tick(std::time::Instant::now()));
    assert!(matches!(h.app.mode, AppMode::PhoneOffer));
    // Declined: off, said where to turn it on, never offered again.
    h.press(KeyCode::Char('n')).await;
    assert!(matches!(h.app.mode, AppMode::Normal));
    assert!(phone.calls().iter().all(|c| *c != "enable"));
    assert!(h.app.settings.sessions.phone_offer_seen);
    assert!(!h.app.on_tick(std::time::Instant::now()));
}

#[tokio::test]
async fn phone_access_is_not_offered_twice_or_without_tailscale() {
    let (h, phone) = phone_harness(true, true);
    assert!(matches!(h.app.mode, AppMode::Normal));
    assert!(phone.calls().is_empty(), "not even checked once offered");
    let (h, phone) = phone_harness(false, false);
    assert!(matches!(h.app.mode, AppMode::Normal));
    assert_eq!(phone.calls(), vec!["worth_offering"]);
    assert!(!h.app.settings.sessions.phone_offer_seen);
}

#[tokio::test]
async fn the_pairing_dialog_shows_the_code_and_turns_phone_access_off() {
    let (mut h, phone) = phone_harness(false, false);
    // Settings has no phone row: `rakumux remote` and the offer cover it.
    let rows = h.app.modal_context(false).general;
    assert!(!rows.iter().any(|row| row.label.contains("Phone")));
    h.app.turn_phone_access_on();
    h.app.process_pending();
    assert!(matches!(
        pairing_state(&h),
        Some(super::types::PairingState::Ready(_))
    ));
    assert_eq!(h.app.phone_enabled, Some(true));
    h.press(KeyCode::Char('x')).await;
    assert_eq!(phone.calls().last(), Some(&"disable"));
    assert_eq!(h.app.phone_enabled, Some(false));
    assert!(matches!(h.app.mode, AppMode::Normal));
}

#[tokio::test]
async fn phone_access_errors_stay_in_the_dialog() {
    let (mut h, phone) = phone_harness(false, false);
    *phone.fail_enable.lock().unwrap() = Some("rakumux-api not found".into());
    h.app.turn_phone_access_on();
    h.app.process_pending();
    assert_eq!(
        pairing_state(&h),
        Some(super::types::PairingState::Failed(
            "rakumux-api not found".into()
        ))
    );
    let text = screen_rows(&mut h, 120, 40).join("\n");
    assert!(text.contains("✕ rakumux-api not found"), "{text}");
    assert_eq!(h.app.phone_enabled, Some(false));
    h.press(KeyCode::Esc).await;
    assert!(matches!(h.app.mode, AppMode::Normal));
}

#[tokio::test]
async fn a_small_window_shows_the_link_instead_of_the_code() {
    let (mut h, _phone) = phone_harness(true, false);
    h.press(KeyCode::Enter).await;
    let text = screen_rows(&mut h, 70, 24).join("\n");
    assert!(!text.contains('▀'), "{text}");
    assert!(text.contains("shows a QR code to scan"), "{text}");
    assert!(text.contains("rakumux://connect?url="), "{text}");
    assert!(text.contains("abcdefghijklmnopqrstuvwx27"), "{text}");
}

// ---------------------------------------------------------------- account

fn account_harness(account: testing::FakeAccount) -> (Harness, Arc<testing::FakeAccount>) {
    let fake = FakeApi::new(vec![view("A", "a", 20), view("B", "b", 10)]);
    let dir = tempfile::tempdir().unwrap();
    let account = Arc::new(account);
    let mut options = options(&fake, scope(), &dir);
    options.account = account.clone();
    (start(options, fake, dir), account)
}

fn account_state(h: &Harness) -> Option<super::types::AccountDialogState> {
    match &h.app.mode {
        AppMode::Account(dialog) => Some(dialog.state.clone()),
        _ => None,
    }
}

/// A tick far enough ahead for every account timer.
fn account_tick(h: &mut Harness) {
    h.app
        .on_tick(std::time::Instant::now() + std::time::Duration::from_secs(120));
    h.app.process_pending();
}

#[tokio::test]
async fn signing_in_from_settings_shows_a_code_then_never_a_description_under_sessions() {
    let (mut h, account) = account_harness(testing::FakeAccount::default());
    assert_eq!(h.app.account, super::types::AccountStatus::SignedOut);
    assert_eq!(account.calls(), ["account"]);
    // Signed out: no statuses are asked for.
    account_tick(&mut h);
    assert!(!account.calls().contains(&"statuses"));

    h.press(KeyCode::Char('o')).await;
    for _ in 0..SettingsItem::Account.index() {
        h.press(KeyCode::Down).await;
    }
    h.press(KeyCode::Enter).await;
    assert_eq!(
        account_state(&h),
        Some(super::types::AccountDialogState::SignedOut)
    );
    h.press(KeyCode::Enter).await;
    assert!(matches!(
        account_state(&h),
        Some(super::types::AccountDialogState::Waiting(_))
    ));
    let rows = screen_rows(&mut h, 160, 48).join("\n");
    assert!(rows.contains("WDJB-MJHT"), "{rows}");
    assert!(
        rows.contains("https://site.example/connect?code=WDJB-MJHT"),
        "{rows}"
    );
    assert!(rows.contains("▀▀▀▀▀▀▀▀▀▀"), "{rows}");

    // Not approved yet: still waiting.
    account_tick(&mut h);
    assert!(matches!(
        account_state(&h),
        Some(super::types::AccountDialogState::Waiting(_))
    ));
    account.approve();
    account_tick(&mut h);
    assert_eq!(
        account_state(&h),
        Some(super::types::AccountDialogState::SignedIn(
            testing::FakeAccount::person()
        ))
    );
    assert_eq!(
        h.app.account,
        super::types::AccountStatus::SignedIn(testing::FakeAccount::person())
    );
    let rows = screen_rows(&mut h, 160, 48).join("\n");
    assert!(rows.contains("Signed in as person@example.com."), "{rows}");
    h.press(KeyCode::Esc).await;
    assert!(matches!(h.app.mode, AppMode::Normal));

    // The service's description isn't shown: the session's name is its title.
    account.descriptions.lock().unwrap().insert(
        SessionId::from_string("A"),
        "Fixing the flaky login test".into(),
    );
    account_tick(&mut h);
    assert!(account.calls().contains(&"statuses"));
    let rows = screen_rows(&mut h, 160, 48).join("\n");
    assert!(!rows.contains("Fixing the flaky login test"), "{rows}");
}

#[tokio::test]
async fn closing_the_dialog_abandons_the_sign_in() {
    let (mut h, account) = account_harness(testing::FakeAccount::default());
    h.app.open_account_dialog();
    h.press(KeyCode::Enter).await;
    h.press(KeyCode::Esc).await;
    assert!(matches!(h.app.mode, AppMode::Normal));
    assert!(account.calls().contains(&"cancel_sign_in"));
    account.approve();
    account_tick(&mut h);
    assert!(!account.calls().contains(&"sign_in_status"));
}

#[tokio::test]
async fn signing_out_stops_the_titles() {
    let (mut h, account) = account_harness(testing::FakeAccount::signed_in());
    account
        .refreshing
        .lock()
        .unwrap()
        .insert(SessionId::from_string("A"));
    account_tick(&mut h);
    assert!(h.app.title_refreshing(&SessionId::from_string("A")));
    h.app.open_account_dialog();
    h.press(KeyCode::Char('o')).await;
    assert!(account.calls().contains(&"sign_out"));
    assert_eq!(h.app.account, super::types::AccountStatus::SignedOut);
    assert_eq!(
        account_state(&h),
        Some(super::types::AccountDialogState::SignedOut)
    );
    assert!(!h.app.title_refreshing(&SessionId::from_string("A")));
    assert!(!h.app.titles_on());
    assert_eq!(h.app.status(), Some("Signed out."));
}

#[tokio::test]
async fn signing_out_says_when_clerk_couldnt_revoke_the_sign_in() {
    let fake = testing::FakeAccount::signed_in();
    *fake.revocation.lock().unwrap() = Some(crate::account::RevocationView::Failed);
    let (mut h, account) = account_harness(fake);
    h.app.open_account_dialog();
    h.press(KeyCode::Char('o')).await;
    assert!(account.calls().contains(&"sign_out"));
    // Signed out here all the same.
    assert_eq!(h.app.account, super::types::AccountStatus::SignedOut);
    assert_eq!(
        h.app.status(),
        Some("Signed out here, but Clerk couldn't revoke the sign-in.")
    );
}

fn mouse_at(h: &mut Harness, kind: crossterm::event::MouseEventKind, (column, row): (u16, u16)) {
    h.app.handle_mouse(crossterm::event::MouseEvent {
        kind,
        column,
        row,
        modifiers: KeyModifiers::NONE,
    });
    h.app.process_pending();
}

/// Where `wanted` was drawn: its area's first column, last row.
fn hit_at(h: &Harness, wanted: Hit) -> Option<(u16, u16)> {
    h.app
        .hits
        .iter()
        .find(|(_, hit)| *hit == wanted)
        .map(|(area, _)| (area.x, area.y + area.height - 1))
}

fn row_of(h: &Harness, name: &str) -> usize {
    h.app
        .list
        .rows()
        .iter()
        .position(|row| matches!(row, ListRow::Session(s) if s.name == name))
        .unwrap()
}

/// Signed in with AI session titles on, the service read once.
async fn titled() -> (Harness, Arc<testing::FakeAccount>) {
    let (mut h, account) = account_harness(testing::FakeAccount::signed_in());
    account_tick(&mut h);
    (h, account)
}

/// The list's part of a screen line: left of the divider when the detail is
/// beside it.
fn list_part(line: &str) -> &str {
    line.split('│').next().unwrap()
}

#[tokio::test]
async fn hovering_a_session_shows_a_refresh_after_its_name_that_a_click_sends() {
    use crossterm::event::{MouseButton, MouseEventKind};
    let (mut h, account) = titled().await;
    let selected = h.app.list.selection().clone();
    for width in [160, 80] {
        // The pointer away from the list.
        mouse_at(&mut h, MouseEventKind::Moved, (0, 0));
        let away = screen_rows(&mut h, width, 48);
        let (a, b) = (row_of(&h, "a"), row_of(&h, "b"));
        let height = |h: &Harness, row| {
            h.app
                .hits
                .iter()
                .find(|(_, hit)| *hit == Hit::ListRow(row))
                .map(|(area, _)| area.height)
        };
        let before = height(&h, a);
        assert_eq!(hit_at(&h, Hit::TitleRefresh(a)), None, "only when hovered");
        // Over B: its own ↻, A's goes.
        let over_b = hit_at(&h, Hit::ListRow(b)).unwrap();
        mouse_at(&mut h, MouseEventKind::Moved, (over_b.0 + 5, over_b.1));
        screen_rows(&mut h, width, 48);
        assert!(hit_at(&h, Hit::TitleRefresh(b)).is_some());
        assert_eq!(hit_at(&h, Hit::TitleRefresh(a)), None);
        // Over A: the ↻ right after its name, the row as tall as before.
        let over_a = hit_at(&h, Hit::ListRow(a)).unwrap();
        mouse_at(&mut h, MouseEventKind::Moved, (over_a.0 + 5, over_a.1));
        let screen = screen_rows(&mut h, width, 48);
        let refresh = hit_at(&h, Hit::TitleRefresh(a)).expect("the refresh");
        let line = list_part(&screen[usize::from(refresh.1)]);
        assert!(line.contains(" a ↻ "), "{line:?}");
        // The target is the space and the ↻.
        let at = line.chars().position(|c| c == '↻').unwrap();
        assert_eq!(at, usize::from(refresh.0) + 1, "{line:?}");
        // Nothing moves: the ↻ (and the pin toggle) take blank columns.
        let unmarked = line.replace(['↻', '☆'], " ");
        assert_eq!(unmarked, list_part(&away[usize::from(refresh.1)]));
        assert!(line.chars().count() <= usize::from(width));
        assert_eq!(
            height(&h, a),
            before,
            "hovering never changes a row's height"
        );
    }
    let refresh = hit_at(&h, Hit::TitleRefresh(row_of(&h, "a"))).unwrap();
    mouse_at(
        &mut h,
        MouseEventKind::Down(MouseButton::Left),
        (refresh.0 + 1, refresh.1),
    );
    mouse_at(
        &mut h,
        MouseEventKind::Up(MouseButton::Left),
        (refresh.0 + 1, refresh.1),
    );
    assert_eq!(
        *account.summarized.lock().unwrap(),
        [SessionId::from_string("A")]
    );
    assert_eq!(h.app.list.selection(), &selected, "the selection stays");
    // Being made: a spinner where the ↻ was, hovered or not, the name kept.
    assert!(h.app.title_refreshing(&SessionId::from_string("A")));
    mouse_at(&mut h, MouseEventKind::Moved, (100, 2));
    let screen = screen_rows(&mut h, 160, 48);
    let spinning: Vec<&str> = screen
        .iter()
        .map(|line| list_part(line))
        .filter(|line| line.chars().any(|c| ('\u{2800}'..='\u{28ff}').contains(&c)))
        .collect();
    assert_eq!(spinning.len(), 1, "{screen:#?}");
    let line = spinning[0];
    assert!(!line.contains('↻'), "{line:?}");
    let spinner = line
        .chars()
        .position(|c| ('\u{2800}'..='\u{28ff}').contains(&c))
        .unwrap();
    let before: String = line.chars().take(spinner).collect();
    assert!(before.ends_with(" a "), "{line:?}");
    // The service says so until it's made.
    account_tick(&mut h);
    assert!(h.app.title_refreshing(&SessionId::from_string("A")));
    account.refreshing.lock().unwrap().clear();
    // Past the next read, every 2 s.
    h.app
        .on_tick(std::time::Instant::now() + std::time::Duration::from_secs(240));
    h.app.process_pending();
    assert!(!h.app.title_refreshing(&SessionId::from_string("A")));
}

#[tokio::test]
async fn s_retitles_the_selected_session_once_at_a_time() {
    let (mut h, account) = titled().await;
    let selected = h.app.list.selected_id().unwrap().clone();
    h.press(KeyCode::Char('s')).await;
    assert_eq!(*account.summarized.lock().unwrap(), [selected.clone()]);
    // Already being made: nothing more.
    h.press(KeyCode::Char('s')).await;
    assert_eq!(account.summarized.lock().unwrap().len(), 1);
    // Another session: its spinner says it's on its way, no message.
    account.refreshing.lock().unwrap().clear();
    account_tick(&mut h);
    h.app.list.select(super::session_list::Selection::Session(
        SessionId::from_string("B"),
    ));
    h.press(KeyCode::Char('s')).await;
    assert_eq!(account.summarized.lock().unwrap().len(), 2);
    assert!(h.app.title_refreshing(&SessionId::from_string("B")));
    assert_eq!(h.app.status(), None);
}

#[tokio::test]
async fn s_says_where_to_sign_in_for_titles() {
    let (mut h, account) = account_harness(testing::FakeAccount::default());
    h.press(KeyCode::Char('s')).await;
    assert_eq!(
        h.app.status(),
        Some("Sign in for AI session titles: Settings → Account.")
    );
    let off = testing::FakeAccount::default();
    *off.account.lock().unwrap() = Some(crate::account::Account {
        titles: Some(false),
        ..testing::FakeAccount::person()
    });
    let (mut h, off) = account_harness(off);
    h.press(KeyCode::Char('s')).await;
    assert_eq!(
        h.app.status(),
        Some("AI session titles aren't on for your account yet.")
    );
    assert!(account.summarized.lock().unwrap().is_empty());
    assert!(off.summarized.lock().unwrap().is_empty());
    // Signed in with them on: one is made.
    let (mut h, on) = account_harness(testing::FakeAccount::signed_in());
    account_tick(&mut h);
    h.press(KeyCode::Char('s')).await;
    assert_eq!(on.summarized.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn signed_out_the_footer_offers_sign_in_and_a_tap_starts_it() {
    use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
    let footer = |h: &Harness| -> String {
        crate::components::footer::footer_line(&h.app, 120)
            .spans
            .iter()
            .map(|span| span.content.as_ref())
            .collect()
    };
    let (mut h, account) = account_harness(testing::FakeAccount::default());
    let version = crate::components::footer::version_text();
    assert!(
        footer(&h).ends_with(&format!(
            " , Settings   a Sign in   Upgrade plan   GitHub  {version}"
        )),
        "{:?}",
        footer(&h)
    );
    // Drawn at the bottom right, just before the links and the version, and
    // a tap there asks for a code at once.
    screen_rows(&mut h, 160, 48);
    let (area, _) = *h
        .app
        .hits
        .iter()
        .find(|(_, hit)| *hit == Hit::FooterKey(FooterKey::SignIn))
        .expect("the Sign in button");
    assert_eq!(area.y, 47);
    assert_eq!(
        usize::from(area.x + area.width),
        159 - crate::layout::str_width(&version)
            - crate::layout::str_width("  Upgrade plan   GitHub ")
    );
    for kind in [
        MouseEventKind::Down(MouseButton::Left),
        MouseEventKind::Up(MouseButton::Left),
    ] {
        h.app.handle_mouse(MouseEvent {
            kind,
            column: area.x + 1,
            row: area.y,
            modifiers: KeyModifiers::NONE,
        });
    }
    h.app.process_pending();
    assert!(account.calls().contains(&"sign_in"));
    assert!(matches!(
        account_state(&h),
        Some(super::types::AccountDialogState::Waiting(_))
    ));
    // Signed in, the same corner says so, and a tap there shows the account.
    let (mut h, _) = account_harness(testing::FakeAccount::signed_in());
    assert!(
        crate::components::footer::without_version(&footer(&h))
            .ends_with(" , Settings   a ✓ Signed in   Upgrade plan   GitHub  "),
        "{:?}",
        footer(&h)
    );
    screen_rows(&mut h, 160, 48);
    let (area, _) = *h
        .app
        .hits
        .iter()
        .find(|(_, hit)| *hit == Hit::FooterKey(FooterKey::Account))
        .expect("the Signed in button");
    assert_eq!(
        usize::from(area.x + area.width),
        159 - crate::layout::str_width(&version)
            - crate::layout::str_width("  Upgrade plan   GitHub ")
    );
    for kind in [
        MouseEventKind::Down(MouseButton::Left),
        MouseEventKind::Up(MouseButton::Left),
    ] {
        h.app.handle_mouse(MouseEvent {
            kind,
            column: area.x + 1,
            row: area.y,
            modifiers: KeyModifiers::NONE,
        });
    }
    h.app.process_pending();
    assert!(matches!(
        account_state(&h),
        Some(super::types::AccountDialogState::SignedIn(_))
    ));
}

#[tokio::test]
async fn the_footer_links_open_their_dialog_and_c_copies_the_url() {
    use super::links::{LinkDialog, GITHUB_URL, UPGRADE_URL};
    use base64::Engine;
    let (mut h, _) = account_harness(testing::FakeAccount::default());
    for (target, link, url) in [
        (FooterKey::Upgrade, LinkDialog::Upgrade, UPGRADE_URL),
        (FooterKey::GitHub, LinkDialog::GitHub, GITHUB_URL),
    ] {
        // At the bottom right, after the buttons with keys.
        let rows = screen_rows(&mut h, 160, 48);
        let footer = crate::components::footer::without_version(&rows[47]).to_owned();
        assert!(footer.ends_with(" Upgrade plan   GitHub  "), "{footer:?}");
        let (area, _) = *h
            .app
            .hits
            .iter()
            .find(|(_, hit)| *hit == Hit::FooterKey(target))
            .expect("the link");
        for kind in [
            MouseEventKind::Down(MouseButton::Left),
            MouseEventKind::Up(MouseButton::Left),
        ] {
            h.app.handle_mouse(MouseEvent {
                kind,
                column: area.x + 1,
                row: area.y,
                modifiers: KeyModifiers::NONE,
            });
        }
        assert!(matches!(h.app.mode, AppMode::Link(shown) if shown == link));
        // The dialog shows the URL (and, to upgrade, what Pro adds).
        let screen = screen_rows(&mut h, 160, 48).join("\n");
        assert!(screen.contains(url), "{screen}");
        assert!(screen.contains(link.title()), "{screen}");
        for point in link.points() {
            assert!(screen.contains(point), "{screen}");
        }
        h.app.take_terminal_output();
        h.press(KeyCode::Char('c')).await;
        let data = base64::engine::general_purpose::STANDARD.encode(url);
        assert_eq!(
            String::from_utf8(h.app.take_terminal_output()).unwrap(),
            format!("\x1b]52;c;{data}\x07")
        );
        h.press(KeyCode::Esc).await;
        assert!(matches!(h.app.mode, AppMode::Normal));
    }
}

#[tokio::test]
async fn hovering_a_session_shows_a_pin_that_a_click_toggles() {
    use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
    let mouse = |h: &mut Harness, kind, (column, row): (u16, u16)| {
        h.app.handle_mouse(MouseEvent {
            kind,
            column,
            row,
            modifiers: KeyModifiers::NONE,
        });
        h.app.process_pending();
    };
    let target = |h: &Harness, wanted: Hit| -> Option<(u16, u16)> {
        h.app
            .hits
            .iter()
            .find(|(_, hit)| *hit == wanted)
            .map(|(area, _)| (area.x + 1, area.y + area.height - 1))
    };
    let mut h = harness(vec![view("A", "a", 20), view("B", "b", 10)]).on_workspaces_tab();
    let selected = h.app.list.selection().clone();
    screen_rows(&mut h, 160, 48);
    let row = h
        .app
        .list
        .rows()
        .iter()
        .position(|row| matches!(row, ListRow::Session(s) if s.name == "b"))
        .unwrap();
    assert_eq!(target(&h, Hit::PinToggle(row)), None);
    // The pointer over B's row: its pin shows in the gutter left of its
    // name, a column in from where its repository's bar's starts, under
    // its status's row.
    let over = target(&h, Hit::ListRow(row)).unwrap();
    mouse(&mut h, MouseEventKind::Moved, over);
    assert_eq!(h.app.hovered_row, Some(row));
    let screen = screen_rows(&mut h, 160, 48);
    let pin = target(&h, Hit::PinToggle(row)).expect("the pin");
    assert!(
        screen[usize::from(pin.1)].starts_with("  ☆ b "),
        "{:?}",
        screen[usize::from(pin.1)]
    );
    assert!(
        screen
            .iter()
            .any(|line| line.starts_with("   No workspace ") && line.contains("2/2 live ▾")),
        "{}",
        screen.join("\n")
    );
    // A click on it pins B without selecting it.
    mouse(&mut h, MouseEventKind::Down(MouseButton::Left), pin);
    mouse(&mut h, MouseEventKind::Up(MouseButton::Left), pin);
    assert!(h.fake.calls().contains(&"pin B true".to_string()));
    assert_eq!(h.app.list.selection(), &selected);
    // Pinned, it moves; hovered again, its pin is the gold one, which unpins.
    screen_rows(&mut h, 160, 48);
    let row = h
        .app
        .list
        .rows()
        .iter()
        .position(|row| matches!(row, ListRow::Session(s) if s.name == "b"))
        .unwrap();
    let over = target(&h, Hit::ListRow(row)).unwrap();
    mouse(&mut h, MouseEventKind::Moved, over);
    let screen = screen_rows(&mut h, 160, 48);
    let pin = target(&h, Hit::PinToggle(row)).expect("the pin");
    assert!(screen[usize::from(pin.1)].starts_with("  ★ b "));
    mouse(&mut h, MouseEventKind::Down(MouseButton::Left), pin);
    assert!(h.fake.calls().contains(&"pin B false".to_string()));
    // Off the list, no pin shows.
    mouse(&mut h, MouseEventKind::Moved, (100, 2));
    assert_eq!(h.app.hovered_row, None);
    screen_rows(&mut h, 160, 48);
    assert_eq!(target(&h, Hit::PinToggle(row)), None);

    // A pinned session stays in its group, ready's period here, and shows
    // its gold pin without the pointer; the others' pins still show under
    // the pointer.
    let now = crate::components::format::now_secs();
    let done = |id: &str, pinned: bool| {
        let mut session = view(id, &id.to_lowercase(), now - 30);
        session.lifecycle = Lifecycle::Idle;
        session.pinned = pinned;
        session
    };
    let mut h = harness(vec![done("A", true), done("B", false)]);
    screen_rows(&mut h, 160, 48);
    let row_of = |h: &Harness, name: &str| {
        h.app
            .list
            .rows()
            .iter()
            .position(|row| matches!(row, ListRow::Session(s) if s.name == name))
            .unwrap()
    };
    let (a, b) = (row_of(&h, "a"), row_of(&h, "b"));
    let over = target(&h, Hit::ListRow(b)).unwrap();
    mouse(&mut h, MouseEventKind::Moved, over);
    let screen = screen_rows(&mut h, 160, 48);
    let pin = target(&h, Hit::PinToggle(b)).expect("the pin");
    // Both are under ready's sub-header, a column in from ready's: their
    // pins where the sub-header's clock is, their names where its words are.
    assert!(
        screen[usize::from(pin.1)].starts_with("  ☆ b "),
        "{}",
        screen.join("\n")
    );
    // A's gold pin shows without the pointer, but only the pointer makes it
    // a target: a phone's tap there (no hover) opens the session.
    assert_eq!(target(&h, Hit::PinToggle(a)), None);
    assert!(
        screen.iter().any(|line| line.starts_with("  ★ a ")),
        "{}",
        screen.join("\n")
    );
    let over = target(&h, Hit::ListRow(a)).unwrap();
    mouse(&mut h, MouseEventKind::Moved, over);
    screen_rows(&mut h, 160, 48);
    let gold = target(&h, Hit::PinToggle(a)).expect("A's pin, hovered");
    assert!(
        screen
            .iter()
            .any(|line| line.starts_with("  ◷ last hour  ")),
        "{}",
        screen.join("\n")
    );
    // A click on the gold pin unpins A.
    mouse(&mut h, MouseEventKind::Down(MouseButton::Left), gold);
    assert!(h.fake.calls().contains(&"pin A false".to_string()));
}

#[tokio::test]
async fn a_signs_in_and_c_copies_the_sign_in_link() {
    use base64::Engine;
    let (mut h, account) = account_harness(testing::FakeAccount::default());
    h.press(KeyCode::Char('a')).await;
    assert!(account.calls().contains(&"sign_in"));
    assert!(matches!(
        account_state(&h),
        Some(super::types::AccountDialogState::Waiting(_))
    ));
    let rows = screen_rows(&mut h, 160, 48).join("\n");
    assert!(rows.contains("Copy link"), "{rows}");
    h.app.take_terminal_output();
    h.press(KeyCode::Char('c')).await;
    let link = base64::engine::general_purpose::STANDARD
        .encode("https://site.example/connect?code=WDJB-MJHT");
    assert_eq!(
        String::from_utf8(h.app.take_terminal_output()).unwrap(),
        format!("\x1b]52;c;{link}\x07")
    );
    assert_eq!(h.app.status(), Some("Copied the sign-in link."));
    // Signed in, `a` shows the account.
    let (mut h, account) = account_harness(testing::FakeAccount::signed_in());
    h.press(KeyCode::Char('a')).await;
    assert!(!account.calls().contains(&"sign_in"));
    assert!(matches!(
        account_state(&h),
        Some(super::types::AccountDialogState::SignedIn(_))
    ));
}

#[tokio::test]
async fn a_sessions_details_follow_its_name_with_no_message_or_description_between() {
    let mut with_output = view("A", "api", 20);
    with_output.agent_output = Some("Bash: Run the tests".into());
    with_output.user_prompt = Some("Fix the flaky test".into());
    let mut h = harness(vec![with_output.clone(), view("B", "docs", 10)]).on_workspaces_tab();
    let plain = screen_rows(&mut h, 160, 48);
    let screen = plain.join("\n");
    assert!(!screen.contains("Fix the flaky test"), "{screen}");
    assert!(!screen.contains("Run the tests"), "{screen}");
    // Its rows are as tall as a session's without either.
    let mut without = with_output;
    without.agent_output = None;
    without.user_prompt = None;
    let mut h = harness(vec![without, view("B", "docs", 10)]).on_workspaces_tab();
    assert_eq!(screen_rows(&mut h, 160, 48), plain);
}

#[tokio::test]
async fn the_lines_under_a_name_stop_short_of_its_age_and_mark() {
    use session_core::{ids::WorkspaceId, workspace::Workspace};
    // A long app name and long workspace name.
    let ws = Workspace {
        id: WorkspaceId::from_string("W1"),
        name: "workspace".repeat(20),
        created_at: 0,
    };
    let mut long = view("A", "api", 20);
    long.workspace = Some(ws.id.clone());
    long.agent = Some(session_core::model::AgentInfo {
        kind: "agent".repeat(30),
        ..Default::default()
    });
    long.git = on_branch("main");
    let mut h = harness(vec![long]).on_workspaces_tab();
    h.app.workspaces = vec![ws];
    let screen = screen_rows(&mut h, 160, 48);
    let title = screen.iter().position(|row| row.contains(" api ")).unwrap();
    let list_width = usize::from(crate::layout::sidebar_width(160));
    let row = |line: &str| -> String { line.chars().take(list_width).collect() };
    let mark_end = row(&screen[title]).trim_end().chars().count();
    for below in [title + 1, title + 2] {
        let end = row(&screen[below]).trim_end().chars().count();
        assert!(end > 20, "{:?}", row(&screen[below]));
        assert!(
            end + 9 <= mark_end,
            "{:?}\n{:?}",
            row(&screen[title]),
            row(&screen[below])
        );
    }
}

#[tokio::test]
async fn settings_have_no_switches_for_what_signing_in_brings() {
    // Signed in or out: the account row, and nothing to turn on or off.
    for account in [
        testing::FakeAccount::default(),
        testing::FakeAccount::signed_in(),
    ] {
        let (h, _) = account_harness(account);
        // A server that has everything greys nothing out.
        h.fake.state.lock().unwrap().keeps_workspaces = true;
        let rows = h.app.modal_context(false).general;
        assert!(rows.iter().any(|row| row.label == "Account"));
        for row in &rows {
            assert_ne!(row.section, "Available on sign-in", "{}", row.label);
            assert!(!row.disabled, "{}", row.label);
        }
        for label in [
            "AI session titles",
            "Catchup",
            "Replies from rakumux.com",
            "New sessions from rakumux.com",
        ] {
            assert!(rows.iter().all(|row| row.label != label), "{label}");
        }
    }
}

#[tokio::test]
async fn ai_titles_off_for_the_account_clear_the_spinners_and_the_refresh() {
    use crossterm::event::MouseEventKind;
    let (mut h, account) = account_harness(testing::FakeAccount::signed_in());
    account
        .refreshing
        .lock()
        .unwrap()
        .insert(SessionId::from_string("A"));
    account_tick(&mut h);
    assert!(h.app.titles_on());
    assert!(h.app.title_refreshing(&SessionId::from_string("A")));
    // A rakumux.com from before they were always on says they're off.
    account.account.lock().unwrap().as_mut().unwrap().titles = Some(false);
    h.app.check_account();
    h.app.process_pending();
    assert!(!h.app.titles_on());
    assert!(!h.app.title_refreshing(&SessionId::from_string("A")));
    // No ↻ under the pointer either.
    screen_rows(&mut h, 160, 48);
    let over_a = hit_at(&h, Hit::ListRow(row_of(&h, "a"))).unwrap();
    mouse_at(&mut h, MouseEventKind::Moved, (over_a.0 + 5, over_a.1));
    screen_rows(&mut h, 160, 48);
    assert_eq!(hit_at(&h, Hit::TitleRefresh(row_of(&h, "a"))), None);
    h.app.retitle_selected();
    assert_eq!(
        h.app.status(),
        Some("AI session titles aren't on for your account yet.")
    );
}

/// A session's repositories are one line under its name, `▸` in the gutter
/// left of them; its places open under it with `e` for the selected one,
/// `E` for all of them, or a click on the `▸` or the names: where it works
/// now first, then the others.
#[tokio::test]
async fn a_sessions_places_open_under_its_row_with_w_or_a_click() {
    use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
    use session_core::model::{GitInfo, SessionPlace};
    let now = 1_000_000;
    let place = |path: &str, branch: &str, ago: i64, edited: bool| SessionPlace {
        path: path.into(),
        git: Some(GitInfo {
            repo_root: path.into(),
            branch: Some(branch.into()),
            ..GitInfo::default()
        }),
        last_at: now - ago,
        edited,
    };
    let mut agent = view("A", "agent", 20);
    agent.git = on_branch("main");
    agent.places = vec![
        place("/repo/worktrees/fix", "fix", 30, true),
        place("/repo", "main", 600, false),
    ];
    let mut h = harness(vec![agent, view("B", "plain", 10)]).on_workspaces_tab();
    // The list draws its ages from its clock: fixed, so a second passing
    // can't change them.
    h.app.list.set_clock(now);
    let a = SessionId::from_string("A");
    h.app.list.select(Selection::Session(a.clone()));
    // The list's part of a screen row: up to the divider beside it.
    let in_list = |line: &str| {
        let end = line.rfind('│').unwrap_or(line.len());
        line[..end].trim_end().to_string()
    };
    // The column `needle` starts in on `line`.
    let column = |line: &str, needle: &str| line.find(needle).map(|at| line[..at].chars().count());
    // Closed: the workspace alone, under the name, the toggle left of it.
    let screen = screen_rows(&mut h, 160, 48);
    let text = screen.join("\n");
    let name = screen
        .iter()
        .position(|line| line.contains(" agent "))
        .expect("its name");
    assert_eq!(in_list(&screen[name + 1]), "  ▸ No workspace", "{text}");
    assert_eq!(
        column(&screen[name + 1], "No workspace"),
        column(&screen[name], "agent")
    );
    assert!(!text.contains("worktrees/fix"), "closed: {text}");
    assert!(!text.contains("⎇ main"), "closed: {text}");

    // Open: where it works now, then the other place, each its path, then
    // its branch and age, a step further in.
    h.press(KeyCode::Char('e')).await;
    let screen = screen_rows(&mut h, 160, 48);
    let text = screen.join("\n");
    assert_eq!(in_list(&screen[name + 1]), "  ▾ No workspace", "{text}");
    let pair = |path: &str| {
        screen
            .iter()
            .position(|line| in_list(line).trim_start() == path)
            .unwrap_or_else(|| panic!("{path}: {text}"))
    };
    let (here, fix) = (pair("repo"), pair("worktrees/fix"));
    assert!(name + 1 < here && here < fix, "{text}");
    let branch = in_list(&screen[here + 1]);
    assert!(branch.trim_start().starts_with("⎇ main"), "{branch:?}");
    assert!(branch.ends_with(" 10m"), "{branch:?}");
    let branch = in_list(&screen[fix + 1]);
    assert!(branch.trim_start().starts_with("⎇ fix"), "{branch:?}");
    assert!(branch.ends_with(" 30s"), "{branch:?}");
    let step_in = column(&screen[name], "agent").map(|at| at + 2);
    assert_eq!(column(&screen[here], "repo"), step_in);
    assert_eq!(column(&screen[fix], "worktrees"), step_in);
    // Its app under them.
    h.press(KeyCode::Char('e')).await;
    assert!(!h.app.places_open(&a));

    // B, which changed files nowhere, opens too: where it works now.
    let b = SessionId::from_string("B");
    h.app.list.select(Selection::Session(b.clone()));
    h.press(KeyCode::Char('e')).await;
    assert!(h.app.places_open(&b));
    h.press(KeyCode::Char('e')).await;
    assert!(!h.app.places_open(&b));

    // W opens every session's, then closes them.
    h.press(KeyCode::Char('E')).await;
    assert!(h.app.places_open(&a) && h.app.places_open(&b));
    h.press(KeyCode::Char('E')).await;
    assert!(!h.app.places_open(&a) && !h.app.places_open(&b));

    // A click on A's ▸ or its names opens its places, another closes
    // them, and B stays selected.
    screen_rows(&mut h, 160, 48);
    let row = h
        .app
        .list
        .rows()
        .iter()
        .position(|row| matches!(row, ListRow::Session(s) if s.id == a))
        .unwrap();
    let toggles: Vec<ratatui::layout::Rect> = h
        .app
        .hits
        .iter()
        .filter(|(_, hit)| *hit == Hit::PlacesToggle(row))
        .map(|(area, _)| *area)
        .collect();
    assert_eq!(toggles.len(), 1, "its ▸ and names");
    let click = |h: &mut Harness, column: u16, row: u16| {
        for kind in [
            MouseEventKind::Down(MouseButton::Left),
            MouseEventKind::Up(MouseButton::Left),
        ] {
            h.app.handle_mouse(MouseEvent {
                kind,
                column,
                row,
                modifiers: KeyModifiers::NONE,
            });
        }
    };
    let screen = screen_rows(&mut h, 160, 48);
    let mark = toggles[0];
    assert_eq!(usize::from(mark.width), "▸ No workspace".chars().count());
    assert!(screen[usize::from(mark.y)][..].contains("▸ No workspace"));
    click(&mut h, mark.x, mark.y);
    assert!(h.app.places_open(&a));
    assert_eq!(h.app.list.selection(), &Selection::Session(b.clone()));
    let screen = screen_rows(&mut h, 160, 48);
    assert!(screen[usize::from(mark.y)][..].contains("▾ No workspace"));
    // A click on where it works now copies its path.
    let (path, _) = *h
        .app
        .hits
        .iter()
        .find(|(_, hit)| *hit == Hit::Place(row, places::PlaceRef::Current))
        .expect("A's current place");
    assert_eq!(path.height, 2, "its two lines");
    click(&mut h, path.x + 6, path.y);
    assert_eq!(copied(&mut h), "/repo");
    click(&mut h, mark.x + 3, mark.y);
    assert!(!h.app.places_open(&a));
    assert_eq!(h.app.list.selection(), &Selection::Session(b));
}

/// What a test copied to the clipboard (OSC 52).
fn copied(h: &mut Harness) -> String {
    use base64::Engine;
    let out = String::from_utf8(h.app.take_terminal_output()).unwrap();
    let data = out
        .strip_prefix("\x1b]52;c;")
        .and_then(|rest| rest.strip_suffix('\x07'))
        .unwrap_or_else(|| panic!("not a copy: {out:?}"));
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(data)
        .unwrap();
    String::from_utf8(bytes).unwrap()
}

/// A session with `places` (working trees on a branch named after their
/// last component), each worked in a minute ago, working in `/repo` on
/// `main`.
fn worked_in(id: &str, name: &str, places: &[&str]) -> session_core::model::SessionView {
    let now = crate::components::format::now_secs();
    let mut session = view(id, name, 20);
    session.git = on_branch("main");
    session.places = places
        .iter()
        .map(|path| session_core::model::SessionPlace {
            path: path.into(),
            git: Some(session_core::model::GitInfo {
                repo_root: path.into(),
                branch: std::path::Path::new(path)
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned()),
                ..Default::default()
            }),
            last_at: now - 60,
            edited: false,
        })
        .collect();
    session
}

/// The list keys step through a session's open places as rows under it,
/// and `y` copies the path of the one they're on, else of where the session
/// works now. Under the pointer, on either of its two lines, a place shows
/// ⧉, and a click on either copies it, leaving the selection.
#[tokio::test]
async fn an_open_places_path_copies_with_y_or_a_click() {
    let agent = worked_in("A", "agent", &["/repo/worktrees/fix", "/srv/other"]);
    let mut h = harness(vec![agent, view("B", "plain", 10)]).on_workspaces_tab();
    let a = SessionId::from_string("A");
    h.app.list.select(Selection::Session(a.clone()));
    screen_rows(&mut h, 160, 48);
    let place = |h: &Harness| h.app.list.selected_place().map(|p| p.display().to_string());

    // Closed, `↓` moves on, and `y` copies where A works now.
    h.press(KeyCode::Char('y')).await;
    assert_eq!(copied(&mut h), "/repo");
    assert_eq!(h.app.status(), Some("Copied /repo"));

    // Open, where it works now comes first, then the others.
    h.press(KeyCode::Char('e')).await;
    h.press(KeyCode::Char('j')).await;
    assert_eq!(h.app.list.selected_id(), Some(&a));
    assert_eq!(place(&h).as_deref(), Some("/repo"));
    h.press(KeyCode::Char('j')).await;
    assert_eq!(place(&h).as_deref(), Some("/repo/worktrees/fix"));
    let screen = screen_rows(&mut h, 160, 48).join("\n");
    assert!(screen.contains("⧉   worktrees/fix"), "{screen}");
    assert!(!screen.contains("⧉   /srv/other"), "{screen}");
    h.press(KeyCode::Char('y')).await;
    assert_eq!(copied(&mut h), "/repo/worktrees/fix");

    // Past the last place, on to the next row; back up, onto it again.
    h.press(KeyCode::Down).await;
    assert_eq!(place(&h).as_deref(), Some("/srv/other"));
    h.press(KeyCode::Down).await;
    assert_ne!(h.app.list.selected_id(), Some(&a));
    assert_eq!(place(&h), None);
    h.press(KeyCode::Up).await;
    assert_eq!(h.app.list.selected_id(), Some(&a));
    assert_eq!(place(&h).as_deref(), Some("/srv/other"));
    h.press(KeyCode::Char('k')).await;
    h.press(KeyCode::Char('k')).await;
    assert_eq!(place(&h).as_deref(), Some("/repo"));
    h.press(KeyCode::Char('k')).await;
    assert_eq!((h.app.list.selected_id(), place(&h)), (Some(&a), None));
    // Another selection forgets the place.
    h.press(KeyCode::Char('j')).await;
    let b = SessionId::from_string("B");
    h.app.list.select(Selection::Session(b.clone()));
    h.app.list.select(Selection::Session(a.clone()));
    assert_eq!(place(&h), None);

    // With B selected, the pointer over A's second place shows ⧉ there,
    // and a click copies it.
    h.app.list.select(Selection::Session(b.clone()));
    screen_rows(&mut h, 160, 48);
    let row = h
        .app
        .list
        .rows()
        .iter()
        .position(|row| matches!(row, ListRow::Session(s) if s.id == a))
        .unwrap();
    let (area, _) = *h
        .app
        .hits
        .iter()
        .find(|(_, hit)| *hit == Hit::Place(row, places::PlaceRef::Listed(1)))
        .expect("A's second place");
    assert_eq!(area.height, 2, "both its lines");
    let lines = screen_rows(&mut h, 160, 48);
    assert!(lines[usize::from(area.y)].contains("    /srv/other"));
    assert!(lines[usize::from(area.y) + 1].contains("    ⎇ other"));
    let mouse = |kind, row: u16| MouseEvent {
        kind,
        column: area.x + 6,
        row,
        modifiers: KeyModifiers::NONE,
    };
    let click = |h: &mut Harness, row: u16| {
        h.app
            .handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), row));
        h.app
            .handle_mouse(mouse(MouseEventKind::Up(MouseButton::Left), row));
    };
    for line in [area.y, area.y + 1] {
        h.app.handle_mouse(mouse(MouseEventKind::Moved, line));
        assert_eq!(
            h.app.hovered_place,
            Some((row, places::PlaceRef::Listed(1))),
            "{line}"
        );
        let screen = screen_rows(&mut h, 160, 48).join("\n");
        assert!(screen.contains("⧉   /srv/other"), "{screen}");
        assert!(!screen.contains("⧉   worktrees/fix"), "{screen}");
        click(&mut h, line);
        assert_eq!(copied(&mut h), "/srv/other", "{line}");
        assert_eq!(h.app.list.selection(), &Selection::Session(b.clone()));
    }
    // The first place's branch line copies the first.
    let (first, _) = *h
        .app
        .hits
        .iter()
        .find(|(_, hit)| *hit == Hit::Place(row, places::PlaceRef::Listed(0)))
        .expect("A's first place");
    click(&mut h, first.y + 1);
    assert_eq!(copied(&mut h), "/repo/worktrees/fix");
    assert!(h.app.places_open(&a));

    // The place it works in now too, the first pair: under the pointer,
    // its copy mark, and a click copies it.
    let (current, _) = *h
        .app
        .hits
        .iter()
        .find(|(_, hit)| *hit == Hit::Place(row, places::PlaceRef::Current))
        .expect("A's current place");
    assert_eq!(current.height, 2, "its two lines");
    let hover = |h: &mut Harness, column: u16, row: u16| {
        h.app.handle_mouse(MouseEvent {
            kind: MouseEventKind::Moved,
            column,
            row,
            modifiers: KeyModifiers::NONE,
        });
        screen_rows(h, 160, 48)
    };
    let screen = hover(&mut h, current.x + 6, current.y);
    assert_eq!(h.app.hovered_place, Some((row, places::PlaceRef::Current)));
    let at = usize::from(current.y);
    assert!(screen[at].starts_with("  ⧉   repo"), "{:?}", screen[at]);
    click(&mut h, current.y);
    assert_eq!(copied(&mut h), "/repo");
    assert!(h.app.places_open(&a));
}

/// A session whose open places make it taller than the list still shows,
/// scrolled to the place the list keys are on.
#[tokio::test]
async fn a_session_taller_than_the_list_scrolls_to_its_place() {
    let paths: Vec<String> = (1..=12).map(|n| format!("/srv/place{n:02}")).collect();
    let paths: Vec<&str> = paths.iter().map(String::as_str).collect();
    let mut h = harness(vec![worked_in("A", "agent", &paths)]).on_workspaces_tab();
    let a = SessionId::from_string("A");
    h.app.list.select(Selection::Session(a.clone()));
    h.app.places_open.insert(a);
    // Above the footer, which names the selected session too.
    let list = |h: &mut Harness| screen_rows(h, 160, 16)[..15].join("\n");
    let screen = list(&mut h);
    assert!(screen.contains("agent"), "{screen}");
    assert!(screen.contains("place01"), "{screen}");
    assert!(!screen.contains("place12"), "{screen}");
    // Where it works now, then the twelve others.
    for _ in 0..13 {
        h.press(KeyCode::Char('j')).await;
    }
    let screen = list(&mut h);
    assert!(screen.contains("⧉   /srv/place12"), "{screen}");
    assert!(screen.contains("    ⎇ place12"), "{screen}");
    assert!(!screen.contains("place01"), "{screen}");
    // The hit targets are where the places are drawn.
    let row = h.app.list.selected_row();
    let (area, _) = *h
        .app
        .hits
        .iter()
        .find(|(_, hit)| *hit == Hit::Place(row, places::PlaceRef::Listed(11)))
        .expect("the last place");
    let line = &screen_rows(&mut h, 160, 16)[usize::from(area.y)];
    assert!(line.contains("/srv/place12"), "{line}");
}

/// A session in the folder `/work/focal-md` (the main checkout of the
/// repository `focal-md`) that works in its worktree
/// `/work/focal-md-<worktree>` on `branch` now (last used `ago` seconds
/// before `now`), running `agent`, after `prompt`, and has changed files in
/// `places` (worktrees, branches, days ago).
fn in_focal_md(
    (id, name, ago): (&str, &str, i64),
    (agent, prompt): (&str, &str),
    (current, branch): (&str, &str),
    places: &[(&str, &str, i64)],
    now: i64,
) -> session_core::model::SessionView {
    use session_core::model::{GitInfo, SessionPlace};
    let path = |worktree: &str| format!("/work/focal-md-{worktree}");
    let mut session = view(id, name, now - ago);
    session.scope = ScopeRoot::from_canonical("/work/focal-md".into());
    session.cwd = "/work/focal-md".into();
    session.user_prompt = Some(prompt.into());
    session.agent = Some(session_core::model::AgentInfo {
        kind: agent.into(),
        ..Default::default()
    });
    session.git = Some(GitInfo {
        repo_root: path(current).into(),
        branch: Some(branch.into()),
        repo: Some("focal-md".into()),
        ..GitInfo::default()
    });
    session.places = places
        .iter()
        .map(|(worktree, branch, days)| SessionPlace {
            path: path(worktree).into(),
            git: Some(GitInfo {
                repo_root: path(worktree).into(),
                branch: Some(branch.to_string()),
                repo: Some("focal-md".into()),
                ..GitInfo::default()
            }),
            last_at: now - days * 86_400,
            edited: true,
        })
        .collect();
    session
}

/// "Paper links", working in its `paper-links` worktree, which has also
/// changed files in three others.
fn paper_links(now: i64) -> session_core::model::SessionView {
    in_focal_md(
        ("A", "Paper links", 3_600),
        ("claude", "Re-review passed; record committed on the branch"),
        ("paper-links", "paper-links"),
        &[
            ("paper-links", "paper-links", 9),
            ("pubmed-pmc-audit", "audit/pubmed-pmc-ingest-20261008", 10),
            ("mvp-trial-workspaces", "feature/mvp-trial-workspaces", 10),
            ("citations", "fix/citation-format", 11),
        ],
        now,
    )
}

/// A session that started in its folder's main checkout, then made
/// worktrees and changed files in them, on a phone's 60 and 40 columns. The
/// daemon lists only the worktrees where files were changed, not the main
/// checkout it only started in. Closed, the row's repositories are one line
/// in line with its name, `▸` in the gutter left of them, its app under
/// them; opened (`▾`), where it works now and the three others are pairs a
/// step further in with nothing left of them, a rule above each, the one
/// the keys are on with ⧉.
#[tokio::test]
async fn open_places_read_as_pairs_on_a_phone() {
    let now = 1_000_000_000;
    let mut h = harness(vec![paper_links(now)]);
    h.app.list.set_clock(now);
    let a = SessionId::from_string("A");
    h.app.list.select(Selection::Session(a.clone()));
    let places = |h: &mut Harness, width: u16| {
        let screen = screen_rows(h, width, 24);
        let first = screen
            .iter()
            .position(|line| line.contains("Paper links"))
            .unwrap_or_else(|| panic!("{}", screen.join("\n")));
        let block: Vec<String> = screen[first..]
            .iter()
            .map(|line| line.trim_end().to_string())
            .take_while(|line| !line.is_empty())
            .collect();
        // The whole row, for `--nocapture`; the lines under its name are
        // checked.
        eprintln!("{width} columns:\n{}\n", block.join("\n"));
        block[1.min(block.len())..].to_vec()
    };
    assert_eq!(places(&mut h, 60), [" ▸ No workspace", "   claude"]);
    assert_eq!(places(&mut h, 40), [" ▸ No workspace", "   claude"]);
    h.app.places_open.insert(a);
    // Past where it works now, onto the second of the others.
    h.press(KeyCode::Char('j')).await;
    h.press(KeyCode::Char('j')).await;
    h.press(KeyCode::Char('j')).await;
    assert_eq!(
        places(&mut h, 60),
        [
            " ▾ No workspace",
            "     ──────────────────────────────────────────────────────",
            "     /work/focal-md-paper-links",
            "     focal-md ⎇ paper-links                              9d",
            "     ──────────────────────────────────────────────────────",
            "     /work/focal-md-pubmed-pmc-audit",
            "     focal-md ⎇ audit/pubmed-pmc-ingest-20261008        10d",
            "     ──────────────────────────────────────────────────────",
            " ⧉   /work/focal-md-mvp-trial-workspaces",
            "     focal-md ⎇ feature/mvp-trial-workspaces            10d",
            "     ──────────────────────────────────────────────────────",
            "     /work/focal-md-citations",
            "     focal-md ⎇ fix/citation-format                     11d",
            "   claude",
        ]
    );
    assert_eq!(
        places(&mut h, 40),
        [
            " ▾ No workspace",
            "     ──────────────────────────────────",
            "     /work/focal-md-paper-links",
            "     focal-md ⎇ paper-links          9d",
            "     ──────────────────────────────────",
            "     /work/focal-md-pubmed-pmc-audit",
            "     ⎇ audit/pubmed-pmc-ingest-202… 10d",
            "     ──────────────────────────────────",
            " ⧉   …ork/focal-md-mvp-trial-workspaces",
            "     ⎇ feature/mvp-trial-workspaces 10d",
            "     ──────────────────────────────────",
            "     /work/focal-md-citations",
            "     focal-md ⎇ fix/citation-format 11d",
            "   claude",
        ]
    );
    assert_eq!(
        h.app.list.selected_place(),
        Some(std::path::Path::new("/work/focal-md-mvp-trial-workspaces"))
    );
}

/// A place names its repository before its branch (`focal-md ⎇
/// paper-links`), but not where its folder has the repository's name (a
/// main checkout: `focal-md  ⎇ main`, or `/work/rakumux`'s `⎇ main`). On a
/// phone's 60 and 40 columns: one session's places open with the keys on
/// one, another's closed, and one working in its folder's main checkout.
/// Short of room the path is cut first, then the repository's name, then
/// the branch.
#[tokio::test]
async fn places_name_their_repository_before_the_branch() {
    use session_core::model::{GitInfo, Lifecycle, SessionPlace};
    let now = 1_000_000_000;
    let mut paper = in_focal_md(
        ("A", "Paper links", 3_600),
        ("claude", "Re-review passed; record committed on the branch"),
        ("paper-links", "paper-links"),
        &[
            ("paper-links", "paper-links", 9),
            ("pubmed-pmc-audit", "audit/pubmed-pmc-ingest-20261008", 10),
            ("citations", "fix/citation-format", 11),
        ],
        now,
    );
    paper.lifecycle = Lifecycle::Idle;
    // It changed files in another repository too, a main checkout named
    // like it.
    paper.places.insert(
        2,
        SessionPlace {
            path: "/work/rakumux".into(),
            git: Some(GitInfo {
                repo_root: "/work/rakumux".into(),
                branch: Some("main".into()),
                repo: Some("rakumux".into()),
                ..GitInfo::default()
            }),
            last_at: now - 10 * 86_400,
            edited: true,
        },
    );
    let mut citations = in_focal_md(
        ("B", "Citations", 600),
        ("codex", "Fix the citation format in the export"),
        ("citations", "fix/citation-format"),
        &[
            ("citations", "fix/citation-format", 0),
            ("paper-links", "paper-links", 2),
        ],
        now,
    );
    citations.lifecycle = Lifecycle::Idle;
    let mut release = in_focal_md(
        ("C", "Release notes", 120),
        ("claude", "Draft the release notes"),
        ("main", "main"),
        &[],
        now,
    );
    release.lifecycle = Lifecycle::Idle;
    release.git = Some(GitInfo {
        repo_root: "/work/focal-md".into(),
        branch: Some("main".into()),
        repo: Some("focal-md".into()),
        ..GitInfo::default()
    });
    let mut h = harness(vec![paper, citations, release]).on_workspaces_tab();
    h.app.list.set_clock(now);
    let a = SessionId::from_string("A");
    h.app.list.select(Selection::Session(a.clone()));
    h.app.places_open.insert(a);
    // Past where it works now, onto the second of the others.
    h.press(KeyCode::Char('j')).await;
    h.press(KeyCode::Char('j')).await;
    h.press(KeyCode::Char('j')).await;
    assert_eq!(
        h.app.list.selected_place(),
        Some(std::path::Path::new("/work/rakumux"))
    );
    let list = |h: &mut Harness, width: u16| {
        let screen = screen_rows(h, width, 48);
        let first = screen
            .iter()
            .position(|line| line.trim_end().ends_with(['▾', '▸']))
            .unwrap_or_else(|| panic!("{}", screen.join("\n")));
        let last = screen
            .iter()
            .position(|line| line.contains("+ New session"))
            .unwrap_or_else(|| panic!("{}", screen.join("\n")));
        let block: Vec<String> = screen[first..=last]
            .iter()
            .map(|line| line.trim_end().to_string())
            .collect();
        eprintln!("{width} columns:\n{}\n", block.join("\n"));
        block
    };
    assert_eq!(
        list(&mut h, 60),
        [
            "   No workspace                                 3/3 live ▾",
            "",
            "  ○ ready                                     3 sessions",
            "",
            "    Paper links                                        1h ○",
            "  ▾ No workspace",
            "      ─────────────────────────────────────────────────────",
            "      /work/focal-md-paper-links",
            "      focal-md ⎇ paper-links                             9d",
            "      ─────────────────────────────────────────────────────",
            "      /work/focal-md-pubmed-pmc-audit",
            "      focal-md ⎇ audit/pubmed-pmc-ingest-20261008       10d",
            "      ─────────────────────────────────────────────────────",
            "  ⧉   /work/rakumux",
            "      ⎇ main                                            10d",
            "      ─────────────────────────────────────────────────────",
            "      /work/focal-md-citations",
            "      focal-md ⎇ fix/citation-format                    11d",
            "    claude",
            "",
            "    Citations                                         10m ○",
            "  ▸ No workspace",
            "    codex",
            "",
            "    Release notes                                      2m ○",
            "  ▸ No workspace",
            "    claude",
            "",
            " + New session                                     ☁ Sprite",
        ]
    );
    // Short of room, the path is cut at its start, then the repository's
    // name goes, then the branch is cut; the count of places stays at the
    // end, and nothing wraps.
    assert_eq!(
        list(&mut h, 40),
        [
            "   No workspace             3/3 live ▾",
            "",
            "  ○ ready                 3 sessions",
            "",
            "    Paper links                    1h ○",
            "  ▾ No workspace",
            "      ─────────────────────────────────",
            "      /work/focal-md-paper-links",
            "      focal-md ⎇ paper-links         9d",
            "      ─────────────────────────────────",
            "      /work/focal-md-pubmed-pmc-audit",
            "      ⎇ audit/pubmed-pmc-ingest-20… 10d",
            "      ─────────────────────────────────",
            "  ⧉   /work/rakumux",
            "      ⎇ main                        10d",
            "      ─────────────────────────────────",
            "      /work/focal-md-citations",
            "      focal-… ⎇ fix/citation-format 11d",
            "    claude",
            "",
            "    Citations                     10m ○",
            "  ▸ No workspace",
            "    codex",
            "",
            "    Release notes                  2m ○",
            "  ▸ No workspace",
            "    claude",
            "",
            " + New session                 ☁ Sprite",
        ]
    );
}

/// A session row's text starts where its header's does, its marks in the
/// gutter left of it (where a status's mark is), and where it works now is
/// one line in line with its app line; its other places, open, are pairs a
/// step further in, nothing left of any of them. Ready's sub-headers
/// (`◷ last hour`) and their rows are a column in from ready's header. On a
/// phone's 60 and 40 columns, one session's places open, the other's
/// closed.
#[tokio::test]
async fn session_rows_line_up_with_their_headers_text() {
    use session_core::model::Lifecycle;
    let now = 1_000_000_000;
    let mut paper = paper_links(now);
    paper.lifecycle = Lifecycle::Idle;
    let mut citations = in_focal_md(
        ("B", "Citations", 600),
        ("codex", "Fix the citation format in the export"),
        ("citations", "fix/citation-format"),
        &[
            ("citations", "fix/citation-format", 0),
            ("paper-links", "paper-links", 2),
        ],
        now,
    );
    citations.lifecycle = Lifecycle::Done;
    let mut h = harness(vec![paper, citations]).on_workspaces_tab();
    h.app.list.set_clock(now);
    let a = SessionId::from_string("A");
    h.app.list.select(Selection::Session(a.clone()));
    h.app.places_open.insert(a);
    // Past where it works now, onto the second of the others.
    h.press(KeyCode::Char('j')).await;
    h.press(KeyCode::Char('j')).await;
    h.press(KeyCode::Char('j')).await;
    // The list, from its first header to `+ New session`.
    let list = |h: &mut Harness, width: u16, height: u16| {
        let screen = screen_rows(h, width, height);
        let first = screen
            .iter()
            .position(|line| line.trim_end().ends_with(['▾', '▸']))
            .unwrap_or_else(|| panic!("{}", screen.join("\n")));
        let last = screen
            .iter()
            .position(|line| line.contains("+ New session"))
            .unwrap_or_else(|| panic!("{}", screen.join("\n")));
        let block: Vec<String> = screen[first..=last]
            .iter()
            .map(|line| line.trim_end().to_string())
            .collect();
        eprintln!("{width} columns:\n{}\n", block.join("\n"));
        block
    };
    assert_eq!(
        list(&mut h, 60, 40),
        [
            "   No workspace                                 2/2 live ▾",
            "",
            "  ● unread                                     1 session",
            "",
            "    Citations                                         10m ●",
            "  ▸ No workspace",
            "    codex",
            "",
            "  ○ ready                                      1 session",
            "",
            "    Paper links                                        1h ○",
            "  ▾ No workspace",
            "      ─────────────────────────────────────────────────────",
            "      /work/focal-md-paper-links",
            "      focal-md ⎇ paper-links                             9d",
            "      ─────────────────────────────────────────────────────",
            "      /work/focal-md-pubmed-pmc-audit",
            "      focal-md ⎇ audit/pubmed-pmc-ingest-20261008       10d",
            "      ─────────────────────────────────────────────────────",
            "  ⧉   /work/focal-md-mvp-trial-workspaces",
            "      focal-md ⎇ feature/mvp-trial-workspaces           10d",
            "      ─────────────────────────────────────────────────────",
            "      /work/focal-md-citations",
            "      focal-md ⎇ fix/citation-format                    11d",
            "    claude",
            "",
            " + New session                                     ☁ Sprite",
        ]
    );
    // Short of room, a path is cut at its start, then the branch at its
    // end; nothing wraps.
    assert_eq!(
        list(&mut h, 40, 40),
        [
            "   No workspace             2/2 live ▾",
            "",
            "  ● unread                 1 session",
            "",
            "    Citations                     10m ●",
            "  ▸ No workspace",
            "    codex",
            "",
            "  ○ ready                  1 session",
            "",
            "    Paper links                    1h ○",
            "  ▾ No workspace",
            "      ─────────────────────────────────",
            "      /work/focal-md-paper-links",
            "      focal-md ⎇ paper-links         9d",
            "      ─────────────────────────────────",
            "      /work/focal-md-pubmed-pmc-audit",
            "      ⎇ audit/pubmed-pmc-ingest-20… 10d",
            "      ─────────────────────────────────",
            "  ⧉   …rk/focal-md-mvp-trial-workspaces",
            "      ⎇ feature/mvp-trial-workspac… 10d",
            "      ─────────────────────────────────",
            "      /work/focal-md-citations",
            "      focal-… ⎇ fix/citation-format 11d",
            "    claude",
            "",
            " + New session                 ☁ Sprite",
        ]
    );
    // The copy mark of the place the keys are on is the accent.
    let colour_at = |h: &mut Harness, symbol: &str, line: &str| {
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(60, 40)).unwrap();
        terminal.draw(|f| crate::ui::draw(f, &mut h.app)).unwrap();
        let buffer = terminal.backend().buffer().clone();
        let rows: Vec<String> = buffer
            .content()
            .chunks(60)
            .map(|row| row.iter().map(|c| c.symbol()).collect())
            .collect();
        let y = rows
            .iter()
            .position(|row| row.contains(line))
            .unwrap_or_else(|| panic!("{line}: {}", rows.join("\n")));
        let x = rows[y]
            .chars()
            .position(|c| c.to_string() == symbol)
            .unwrap();
        buffer.get(x as u16, y as u16).fg
    };
    let p = crate::theme::palette();
    assert_eq!(colour_at(&mut h, "⧉", "⧉   /work"), p.accent_primary);

    // Ready's sub-header is a column in from ready's header (its clock a
    // column right of ready's mark), and a row under it a column in from
    // where it would be under any header: its text, gutter and places.
    h.app.show_tab(super::grouping::Grouping::Status);
    h.app.process_pending();
    assert_eq!(
        list(&mut h, 60, 40),
        [
            " ● unread                                      1 session ▾",
            "",
            "   Citations                                          10m ●",
            " ▸ No workspace",
            "   codex",
            "",
            " ○ ready                                       1 session ▾",
            "",
            "  ◷ last hour                                  1 session",
            "",
            "    Paper links                                        1h ○",
            "  ▾ No workspace",
            "      ─────────────────────────────────────────────────────",
            "      /work/focal-md-paper-links",
            "      focal-md ⎇ paper-links                             9d",
            "      ─────────────────────────────────────────────────────",
            "      /work/focal-md-pubmed-pmc-audit",
            "      focal-md ⎇ audit/pubmed-pmc-ingest-20261008       10d",
            "      ─────────────────────────────────────────────────────",
            "  ⧉   /work/focal-md-mvp-trial-workspaces",
            "      focal-md ⎇ feature/mvp-trial-workspaces           10d",
            "      ─────────────────────────────────────────────────────",
            "      /work/focal-md-citations",
            "      focal-md ⎇ fix/citation-format                    11d",
            "    claude",
            "",
            " + New session                                     ☁ Sprite",
        ]
    );
}

#[tokio::test]
async fn new_sessions_go_to_the_sprite_once_its_folder_is_toggled() {
    let mut h = harness(vec![view("A", "a", 10)]);
    h.press(KeyCode::Char('N')).await;
    assert!(h.app.runs_on_sprite(&scope()));
    assert_eq!(
        h.app.settings.sessions.sprite_folders,
        vec![scope().path().to_path_buf()]
    );

    // No Sprite set up yet: the dialog asks for a token, nothing is created.
    h.press(KeyCode::Char('n')).await;
    assert!(matches!(
        h.app.mode,
        AppMode::Sprite(crate::app::types::SpriteDialog {
            state: crate::app::types::SpriteState::Paste { .. }
        })
    ));
    assert!(h.fake.creates().is_empty());
    h.press(KeyCode::Enter).await;
    assert!(
        matches!(
            &h.app.mode,
            AppMode::Sprite(crate::app::types::SpriteDialog {
                state: crate::app::types::SpriteState::Paste { error: Some(_), .. }
            })
        ),
        "an empty token is refused"
    );
    h.press(KeyCode::Esc).await;
    assert!(matches!(h.app.mode, AppMode::Normal));

    // Set up: the session runs there, in the machine's own environment.
    let home = h
        .app
        .config_path
        .as_ref()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf();
    let machine = session_core::ids::MachineId::from_string("M1");
    crate::sprites::save(
        &home,
        &crate::sprites::Saved {
            token: Some("org/1/secret".into()),
            sprite: Some("rakumux".into()),
            machine: Some(machine.to_string()),
            home: None,
        },
    )
    .unwrap();
    h.fake.state.lock().unwrap().machines = vec![session_core::model::MachineView {
        id: machine.clone(),
        name: "rakumux".into(),
        url: "https://rakumux-x.sprites.app".into(),
        state: session_core::model::MachineState::Connected,
        version: None,
        error: None,
        added_at: 1,
    }];
    h.press(KeyCode::Char('n')).await;
    let create = h.fake.creates().pop().expect("created on the Sprite");
    assert_eq!(create.machine, Some(machine));
    assert_eq!(create.scope, Some(scope()));
    assert!(create.env.is_empty(), "the Sprite's own environment");

    // Toggled off (from the list): back to this machine.
    h.app.focus = Focus::List;
    h.press(KeyCode::Char('N')).await;
    assert!(!h.app.runs_on_sprite(&scope()));
    h.press(KeyCode::Char('n')).await;
    assert_eq!(h.fake.creates().pop().unwrap().machine, None);
}

#[tokio::test]
async fn a_sprite_session_types_the_clone_and_asks_once_about_env_files() {
    let mut h = harness(vec![view("A", "a", 10)]);
    let dir = tempfile::tempdir().unwrap();
    let path = std::fs::canonicalize(dir.path()).unwrap().join("focal-md");
    std::fs::create_dir_all(&path).unwrap();
    std::fs::write(path.join(".env"), "KEY=1").unwrap();
    let folder = ScopeRoot::from_canonical(path);
    let origin = "git@github.com:me/focal-md.git";
    h.app.folders.known.push(session_core::model::ProjectView {
        path: folder.clone(),
        name: "focal-md".into(),
        sessions: 0,
        live: 0,
        last_active_at: None,
        added_at: 0,
        git: Some(session_core::model::GitInfo {
            origin: Some(origin.into()),
            ..Default::default()
        }),
    });
    let home = h
        .app
        .config_path
        .as_ref()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf();
    let machine = session_core::ids::MachineId::from_string("M1");
    crate::sprites::save(
        &home,
        &crate::sprites::Saved {
            token: Some("org/1/secret".into()),
            sprite: Some("my-sprite".into()),
            machine: Some(machine.to_string()),
            home: Some("/home/sprite".into()),
        },
    )
    .unwrap();
    h.fake.state.lock().unwrap().machines = vec![session_core::model::MachineView {
        id: machine.clone(),
        name: "my-sprite".into(),
        url: "https://my-sprite-x.sprites.app".into(),
        state: session_core::model::MachineState::Connected,
        version: None,
        error: None,
        added_at: 1,
    }];
    let api = h.app.connection.api().unwrap();

    h.app.open_new_sprite_session(folder.clone(), api.clone());
    h.app.process_pending();
    assert!(matches!(
        &h.app.mode,
        AppMode::Sprite(crate::app::types::SpriteDialog {
            state: crate::app::types::SpriteState::Env { files, .. }
        }) if *files == [std::path::PathBuf::from(".env")]
    ));
    assert!(h.fake.creates().is_empty(), "asked first");

    h.press(KeyCode::Char('n')).await;
    let create = h.fake.creates().pop().expect("created on the Sprite");
    assert_eq!(create.machine, Some(machine));
    assert_eq!(
        create.prefill,
        Some(crate::sprites::clone_command(origin, folder.path(), false)),
        "the clone, without the .env files"
    );
    assert_eq!(
        h.app.settings.sessions.sprite_env_copy.get(folder.path()),
        Some(&false)
    );

    h.app.open_new_sprite_session(folder.clone(), api);
    h.app.process_pending();
    assert!(matches!(h.app.mode, AppMode::Normal), "asked once");
    assert_eq!(h.fake.creates().len(), 2);
}

#[tokio::test]
async fn a_sprite_set_up_shows_whats_there_then_enter_opens_the_session() {
    let mut h = harness(vec![view("A", "a", 10)]);
    h.app.mode = AppMode::Sprite(crate::app::types::SpriteDialog {
        state: crate::app::types::SpriteState::Working {
            step: crate::sprites::Step::Feed,
        },
    });
    h.app.on_sprite_set_up(Ok(crate::sprites::Connected {
        machine: session_core::model::MachineView {
            id: session_core::ids::MachineId::from_string("M1"),
            name: "my-sprite".into(),
            url: "https://my-sprite-x.sprites.app".into(),
            state: session_core::model::MachineState::Connected,
            version: None,
            error: None,
            added_at: 1,
        },
        feed: crate::sprites::FeedSetUp::On,
        tools: vec!["claude".into(), "gh".into()],
    }));
    assert!(matches!(
        &h.app.mode,
        AppMode::Sprite(crate::app::types::SpriteDialog {
            state: crate::app::types::SpriteState::Ready { sprite, tools, .. }
        }) if sprite == "my-sprite" && *tools == ["claude", "gh"]
    ));
    assert!(h.fake.creates().is_empty(), "the card waits");
    h.press(KeyCode::Enter).await;
    assert!(matches!(h.app.mode, AppMode::Normal));
    assert_eq!(h.fake.creates().len(), 1, "then the session");
}

/// A session `name`d after its id, pinned.
fn pinned_view(id: &str, at: i64) -> session_core::model::SessionView {
    let mut session = view(id, &id.to_lowercase(), at);
    session.pinned = true;
    session
}

/// `id`'s session, pinned, in `lifecycle`.
fn pinned_in(
    id: &str,
    at: i64,
    lifecycle: session_core::model::Lifecycle,
) -> session_core::model::SessionView {
    let mut session = pinned_view(id, at);
    session.lifecycle = lifecycle;
    session
}

#[tokio::test]
async fn star_shows_the_pinned_tab_by_status_whose_rows_order_and_unpin() {
    use grouping::Grouping;
    use session_core::model::Lifecycle;
    let mut h = harness(vec![
        pinned_in("A", 10, Lifecycle::Working),
        pinned_in("B", 20, Lifecycle::Working),
        pinned_in("R", 25, Lifecycle::Idle),
        view("C", "c", 30),
    ]);
    h.press(KeyCode::Char('*')).await;
    assert_eq!(h.app.list.grouping(), Grouping::Pinned);
    assert!(!h.app.drawer_open(), "the drawer stays out of it");
    // Only the pinned sessions, working before ready.
    assert_eq!(visible_ids(&h), ["A", "B", "R"]);
    let headers: Vec<String> = h
        .app
        .list
        .rows()
        .iter()
        .filter_map(|row| match row {
            ListRow::SectionHeader(section) => Some(section.label().to_string()),
            _ => None,
        })
        .collect();
    assert_eq!(headers, ["working", "ready"]);

    // J moves a row among its status; saved as the pinned sessions' order,
    // keeping the others'.
    h.app.list.select(Selection::Session(id("A")));
    shift(&mut h, 'J').await;
    assert_eq!(visible_ids(&h), ["B", "A", "R"]);
    let saved: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(h.home.path().join("config.json")).unwrap())
            .unwrap();
    let order = saved["sessions"]["section_order"]["pinned"].clone();
    let order: Vec<String> = serde_json::from_value(order).unwrap();
    assert_eq!(order.len(), 3, "{order:?}");
    assert!(
        order.iter().position(|s| s == "B") < order.iter().position(|s| s == "A"),
        "{order:?}"
    );
    // It can't leave its status.
    shift(&mut h, 'J').await;
    assert_eq!(visible_ids(&h), ["B", "A", "R"]);

    // p unpins the row, which leaves the tab.
    h.fake.clear_calls();
    h.press(KeyCode::Char('p')).await;
    assert!(h.fake.calls().contains(&"pin A false".to_string()));
    assert_eq!(visible_ids(&h), ["B", "R"]);

    // Enter goes in.
    h.app.list.select(Selection::Session(id("B")));
    h.press(KeyCode::Enter).await;
    assert_eq!(h.selected().as_deref(), Some("B"));
    assert_eq!(h.app.focus, Focus::Session);
}

/// `D` in Rakumux mode pairs a device at once (`rakumux devices pair`): the
/// pairing's code shows without going through the list, and the Keys table
/// lists it.
#[tokio::test]
async fn d_pairs_a_device_from_the_list() {
    use rakumux_sensagent::feed::{PairingAction, PairingView};
    use rakumux_sensagent::signing::pairing::PairingState as Signer;
    let (mut h, account) = account_harness(testing::FakeAccount::signed_in());
    *account.pairing.lock().unwrap() = Some(PairingView {
        code: "K7QM-4XPA-9F2D".into(),
        link: "https://rakumux-sign.com/pair#K7QM-4XPA-9F2D".into(),
        expires_at: 0,
        state: Signer::Open,
        opened: true,
    });
    assert!(matches!(h.app.mode, AppMode::Normal));
    h.press(KeyCode::Char('D')).await;
    h.app.process_pending();
    assert!(account
        .pairing_asks
        .lock()
        .unwrap()
        .contains(&PairingAction::Start));
    let rows = screen_rows(&mut h, 160, 48).join("\n");
    assert!(rows.contains("K7QM-4XPA-9F2D"), "{rows}");
    h.press(KeyCode::Esc).await;
    assert!(matches!(h.app.mode, AppMode::Normal));
    assert_eq!(
        crate::help::KeyAction::PairDevice.keys_for(&h.app.modal_context(false)),
        "D",
        "the Keys table names D"
    );
}

/// Settings → Paired devices: a pairing's code (with its link) shows, the
/// device sent with it is confirmed with `y`, and a device is forgotten with
/// `d` twice.
#[tokio::test]
async fn a_device_is_paired_from_settings_and_forgotten() {
    use rakumux_sensagent::feed::{DeviceView, PairingAction, PairingView};
    use rakumux_sensagent::signing::pairing::PairingState as Signer;
    use rakumux_sensagent::signing::KeyFormat;
    let (mut h, account) = account_harness(testing::FakeAccount::signed_in());
    let view = |state| PairingView {
        code: "K7QM-4XPA-9F2D".into(),
        link: "https://rakumux-sign.com/pair#K7QM-4XPA-9F2D".into(),
        expires_at: 0,
        state,
        opened: true,
    };
    h.app.open_devices_dialog();
    h.app.process_pending();
    let rows = screen_rows(&mut h, 160, 48).join("\n");
    assert!(rows.contains("No paired devices."), "{rows}");
    *account.pairing.lock().unwrap() = Some(view(Signer::Open));
    h.press(KeyCode::Enter).await;
    h.app.process_pending();
    let rows = screen_rows(&mut h, 160, 48).join("\n");
    assert!(rows.contains("K7QM-4XPA-9F2D"), "{rows}");
    *account.pairing.lock().unwrap() = Some(view(Signer::Proposed {
        name: "iPhone".into(),
        fingerprint: "ab12 · cd34 · 9f0e".into(),
    }));
    account_tick(&mut h);
    let rows = screen_rows(&mut h, 160, 48).join("\n");
    assert!(rows.contains("Pair iPhone?"), "{rows}");
    assert!(rows.contains("ab12 · cd34 · 9f0e"), "{rows}");
    *account.pairing.lock().unwrap() = Some(view(Signer::Paired {
        name: "iPhone".into(),
    }));
    account.devices.lock().unwrap().push(DeviceView {
        key_id: "a2V5".into(),
        format: KeyFormat::P256,
        name: "iPhone".into(),
        fingerprint: "ab12 · cd34 · 9f0e".into(),
        paired_at: 1,
        last_used_at: None,
    });
    h.press(KeyCode::Char('y')).await;
    h.app.process_pending();
    assert!(account
        .pairing_asks
        .lock()
        .unwrap()
        .contains(&PairingAction::Answer { yes: true }));
    let rows = screen_rows(&mut h, 160, 48).join("\n");
    assert!(rows.contains("Paired iPhone."), "{rows}");
    h.press(KeyCode::Enter).await;
    h.app.process_pending();
    let rows = screen_rows(&mut h, 160, 48).join("\n");
    assert!(rows.contains("iPhone  key  ab12"), "{rows}");
    h.press(KeyCode::Char('d')).await;
    h.press(KeyCode::Char('d')).await;
    h.app.process_pending();
    assert!(account.devices.lock().unwrap().is_empty());
    h.press(KeyCode::Esc).await;
    assert!(matches!(h.app.mode, AppMode::Normal));
}
