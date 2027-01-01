use std::sync::Arc;
use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use rakumux_sensagent::feed::{
    FeedEntry, FeedPage, FeedReply, FeedStatus, FeedTurn, FeedTurnStatus, ReplyStatus, ReplyWrite,
    ReplyWriteStatus,
};
use session_core::api::{TranscriptMessage, TranscriptPart, TranscriptRole};

use super::{FeedStore, ThreadItem, MAX_ENTRIES};
use crate::app::grouping::Grouping;
use crate::app::left::LeftTab;
use crate::app::testing::{options, scope, start, view, FakeAccount, FakeApi, Harness};
use crate::app::types::{AppMode, Focus};
use crate::app::Hit;
use crate::layout::{self, SessionLayout};

pub fn entry(id: &str, session: &str, finished_at: i64, seq: Option<u64>) -> FeedEntry {
    FeedEntry {
        id: id.into(),
        seq,
        machine: "studio".into(),
        session_id: session.into(),
        session_name: format!("session {session}"),
        folder: Some("repo".into()),
        branch: None,
        agent: "claude-code".into(),
        conversation_id: None,
        text: format!("Reply {id}"),
        truncated: false,
        finished_at,
        position: None,
        reply_to: None,
        thread: None,
        prompt: None,
    }
}

pub fn page(generation: u64, revision: u64, entries: Vec<FeedEntry>, more: bool) -> FeedPage {
    FeedPage {
        status: FeedStatus::Ready,
        generation,
        revision,
        entries,
        replies: Vec::new(),
        more,
        open: None,
        machine: Some("studio".into()),
        release: None,
        has_older: false,
    }
}

fn ids(store: &FeedStore) -> Vec<&str> {
    store.entries().iter().map(|e| e.id.as_str()).collect()
}

fn card_ids(store: &FeedStore) -> Vec<String> {
    store.cards().into_iter().map(|c| c.key()).collect()
}

#[test]
fn entries_are_newest_first_and_the_selection_stays_on_its_reply() {
    let mut store = FeedStore::new("studio".into());
    assert_eq!(store.status(), None);
    assert_eq!(store.cursor(), (None, None));
    store.apply(page(
        1,
        2,
        vec![
            entry("A", "S1", 1_000, Some(1)),
            entry("B", "S2", 3_000, Some(2)),
        ],
        false,
    ));
    assert_eq!(ids(&store), ["B", "A"]);
    assert_eq!(store.cursor(), (Some(2), Some(1)));
    assert_eq!(store.selected().unwrap().id, "B", "the newest by default");
    store.move_selection(1);
    assert_eq!(store.selected().unwrap().id, "A");
    // A newer reply arrives on top; the selection stays on A. A newer entry
    // in the same session replaces the older one so only one card per session shows.
    let mut confirmed = entry("A", "S1", 1_000, Some(1));
    confirmed.text = "Edited".into();
    store.apply(page(
        1,
        4,
        vec![
            entry("C", "S3", 5_000, Some(3)),
            entry("D", "S4", 5_000, None),
            entry("B2", "S2", 4_000, Some(4)),
            confirmed,
        ],
        false,
    ));
    assert_eq!(card_ids(&store), ["D", "C", "B2", "A"]);
    assert_eq!(store.selected().unwrap().text, "Edited");
    store.move_selection(-10);
    assert_eq!(store.selected_index(), Some(0));
    store.move_selection(10);
    assert_eq!(store.selected_index(), Some(3));
}

#[test]
fn another_generation_replaces_everything_held() {
    let mut store = FeedStore::new("studio".into());
    store.apply(page(1, 1, vec![entry("A", "S", 1, Some(1))], false));
    store.scroll = 5;
    store.apply(page(2, 1, vec![entry("B", "S", 2, Some(1))], false));
    assert_eq!(ids(&store), ["B"]);
    assert_eq!(store.scroll, 0);
    assert_eq!(store.cursor(), (Some(1), Some(2)));
}

#[test]
fn the_feed_keeps_the_newest_five_hundred() {
    let mut store = FeedStore::new("studio".into());
    let entries = (0..MAX_ENTRIES as i64 + 20)
        .map(|i| entry(&format!("E{i}"), "S", i, Some(i as u64 + 1)))
        .collect();
    store.apply(page(1, 1, entries, false));
    assert_eq!(store.entries().len(), MAX_ENTRIES);
    assert_eq!(store.entries()[0].id, format!("E{}", MAX_ENTRIES + 19));
    assert_eq!(store.entries().last().unwrap().id, "E20");
}

#[test]
fn text_is_stripped_of_what_a_terminal_would_act_on() {
    assert_eq!(super::plain("a\u{1b}[31mb\u{202e}c\td\ne"), "a[31mbc d\ne");
    assert_eq!(super::agent_name("claude-code"), "claude");
    assert_eq!(super::agent_name("codex"), "codex");
}

fn remote_peer_view(
    id: &str,
    name: &str,
    machine: &str,
    age: i64,
) -> session_core::model::SessionView {
    let mut s = view(id, name, age);
    s.machine = Some(session_core::model::MachineRef {
        id: session_core::ids::MachineId::from_string(format!("M_{machine}")),
        name: machine.into(),
        scope: std::path::PathBuf::from("/remote/repo"),
    });
    s
}

fn feed_harness_with(
    account: FakeAccount,
    layout: SessionLayout,
    sessions: Vec<session_core::model::SessionView>,
) -> (Harness, Arc<FakeAccount>) {
    let fake = FakeApi::new(sessions);
    let dir = tempfile::tempdir().unwrap();
    let account = Arc::new(account);
    let mut options = options(&fake, scope(), &dir);
    options.account = account.clone();
    options.settings.sessions.layout = layout;
    (start(options, fake, dir), account)
}

fn feed_harness(account: FakeAccount, layout: SessionLayout) -> (Harness, Arc<FakeAccount>) {
    feed_harness_with(
        account,
        layout,
        vec![
            view("A", "api", 20),
            view("B", "docs", 10),
            view("S", "session S", 15),
            view("S1", "session S1", 14),
            view("S2", "session S2", 13),
            view("S3", "session S3", 12),
            view("T", "session T", 11),
            remote_peer_view("elsewhere", "elsewhere", "lab", 5),
        ],
    )
}

fn tick(h: &mut Harness, after: Duration) {
    h.app.on_tick(Instant::now() + after);
    h.app.process_pending();
}

/// rakumux.com says a newer release is out (through the account service's
/// feed pages, as it's published): recorded for the home's windows and
/// offered at once, without waiting for the hourly check: installed by itself
/// with automatic updates on, else the update modal. An older or the same
/// version changes nothing.
#[tokio::test]
async fn a_release_rakumux_com_announces_is_offered_at_once() {
    use crate::app::testing::FakeUpdater;
    for auto_update in [false, true] {
        let (mut h, account) = feed_harness(FakeAccount::with_feed(), SessionLayout::Sidebar);
        // No release found by a check of its own.
        let updater = Arc::new(FakeUpdater::default());
        h.app.updater = updater.clone();
        h.app.settings.sessions.auto_update = auto_update;
        tick(&mut h, Duration::from_secs(1));
        assert!(h.app.pending_update_version.is_none());
        // A read every 10 s or so: each page is read by the next tick.
        let mut at = 1;
        let mut read = |h: &mut Harness, page: FeedPage| {
            let asked = account.feed_asks().len();
            account.feed_pages.lock().unwrap().push_back(page);
            while account.feed_asks().len() == asked {
                at += 11;
                tick(h, Duration::from_secs(at));
            }
        };
        for version in ["0.0.1", crate::app::app_version()] {
            let mut same = page(1, 1, vec![], false);
            same.release = Some(version.into());
            read(&mut h, same);
            assert!(h.app.pending_update_version.is_none(), "{version}");
        }
        let mut announced = page(1, 2, vec![], false);
        announced.release = Some("99.3.0".into());
        read(&mut h, announced);
        let state =
            crate::updater::UpdateState::load_from(&h.home.path().join("update_state.json"))
                .unwrap();
        assert_eq!(state.latest_version.as_deref(), Some("99.3.0"));
        if auto_update {
            assert!(
                updater.calls().contains(&"install 99.3.0".to_string()),
                "installed by itself: {:?}",
                updater.calls()
            );
        } else {
            assert_eq!(h.app.pending_update_version.as_deref(), Some("99.3.0"));
            tick(&mut h, Duration::from_secs(41));
            assert!(
                matches!(&h.app.mode, AppMode::Upgrade(dialog) if dialog.prompted && dialog.latest_version.as_deref() == Some("99.3.0")),
                "{:?}",
                h.app.mode
            );
            assert!(
                !updater.calls().iter().any(|c| c.starts_with("install")),
                "nothing installed before Update now"
            );
        }
    }
}

/// The feed shown with `f`, with the keys.
async fn show_feed(h: &mut Harness) {
    h.press(KeyCode::Char('f')).await;
    assert!(h.app.feed_has_keys(), "the inbox has the keys");
    assert!(h.app.feed_shown(), "the inbox shows");
}

/// Entries that finished after this window started (so they can be new).
fn fresh(id: &str, session: &str, seq: u64) -> FeedEntry {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64;
    entry(id, session, now + seq as i64, Some(seq))
}

/// Draw the screen at the harness's size, for the click targets.
fn draw(h: &mut Harness) {
    let area = h.app.area;
    let backend = ratatui::backend::TestBackend::new(area.width, area.height);
    let mut terminal = ratatui::Terminal::new(backend).unwrap();
    terminal.draw(|f| crate::ui::draw(f, &mut h.app)).unwrap();
}

/// A left click at `(column, row)`.
fn click_at(h: &mut Harness, column: u16, row: u16) {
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
    h.app.process_pending();
}

/// Where `hit` was last drawn.
fn target(h: &mut Harness, hit: Hit) -> ratatui::layout::Rect {
    draw(h);
    h.app
        .hits
        .iter()
        .find(|(_, candidate)| *candidate == hit)
        .map(|(rect, _)| *rect)
        .unwrap_or_else(|| panic!("{hit:?} on screen"))
}

/// A reply made here in session B (newest, so selected first) and one
/// from the machine `lab`.
fn here_and_elsewhere(account: &FakeAccount) {
    let mut remote = entry("R", "elsewhere", 1_000, Some(1));
    remote.machine = "lab".into();
    account.queue_feed(page(
        1,
        2,
        vec![entry("L", "B", 2_000, Some(2)), remote],
        false,
    ));
}

#[tokio::test]
async fn nothing_shows_a_hidden_feed_by_itself() {
    for layout in SessionLayout::ALL {
        let (mut h, account) = feed_harness(FakeAccount::with_feed(), layout);
        assert_eq!(h.app.list.grouping(), Grouping::Status);
        // The feed is kept in the background to count what's new, asked
        // without counting as shown, and learning the account's feed
        // is on brings nothing on screen.
        for after in [10, 11_000, 22_000] {
            tick(&mut h, Duration::from_millis(after));
            h.app.check_account();
            h.app.process_pending();
        }
        assert_eq!(account.feed_asks()[0], (None, None), "{layout:?}");
        assert!(
            account.feed_shown().iter().all(|shown| !shown),
            "{layout:?}"
        );
        assert_eq!(h.app.feed.status(), Some(FeedStatus::Ready));
        assert_eq!(h.app.left_tab(), LeftTab::Sessions, "{layout:?}");
        assert!(h.app.bar_panels().is_empty(), "{layout:?}");
        // Nor on a phone.
        h.app.resize(45, 40);
        tick(&mut h, Duration::from_secs(40));
        assert_eq!(h.app.left_tab(), LeftTab::Sessions, "{layout:?}");
    }
    // Off: nothing is asked while it's hidden.
    let (mut h, account) = feed_harness(FakeAccount::signed_in(), SessionLayout::Sidebar);
    tick(&mut h, Duration::from_secs(120));
    assert!(account.feed_asks().is_empty());
}

#[tokio::test]
async fn f_shows_the_inbox_in_the_left_column_and_esc_and_f_go_back_to_the_sessions() {
    let (mut h, _) = feed_harness(FakeAccount::with_feed(), SessionLayout::Sidebar);
    let before = h.app.screen();
    show_feed(&mut h).await;
    // In the list's place: nothing moves, the session keeps its columns.
    assert_eq!(h.app.screen(), before);
    assert_eq!(h.app.left_tab(), LeftTab::Inbox);
    assert_eq!(h.app.left_pane(), before.list);
    // ←/→ and `h` do nothing while the Inbox has the keys.
    for code in [KeyCode::Left, KeyCode::Right, KeyCode::Char('h')] {
        h.press(code).await;
        assert!(h.app.feed_has_keys(), "{code:?}");
    }
    assert_eq!(h.app.list.grouping(), Grouping::Status);
    // Esc cancels a pending key first, then goes back to the sessions.
    h.press(KeyCode::Char('g')).await;
    h.press(KeyCode::Esc).await;
    assert!(h.app.feed_has_keys());
    h.press(KeyCode::Esc).await;
    assert!(!h.app.feed_has_keys() && !h.app.feed_shown());
    assert_eq!(h.app.left_tab(), LeftTab::Sessions);
    assert_eq!(h.app.focus, Focus::List);
    // The list keeps focus, and left switches Status to Workspaces.
    h.press(KeyCode::Left).await;
    assert_eq!(h.app.list.grouping(), Grouping::Workspace);
    assert_eq!(h.app.focus, Focus::List);
    // `f` shows it, `f` again goes back.
    h.press(KeyCode::Char('f')).await;
    assert!(h.app.feed_has_keys());
    h.press(KeyCode::Char('f')).await;
    assert_eq!(h.app.left_tab(), LeftTab::Sessions);
    // From Heartbeats it goes to the Inbox, and B back to Heartbeats.
    h.press(KeyCode::Char('B')).await;
    assert!(h.app.beats_has_keys());
    h.press(KeyCode::Char('f')).await;
    assert!(h.app.feed_has_keys());
    h.press(KeyCode::Char('B')).await;
    assert!(h.app.beats_has_keys() && !h.app.feed_shown());
    // Picking a grouping (P, a tab's modal) shows the sessions.
    show_feed(&mut h).await;
    h.app.show_tab(Grouping::App);
    assert_eq!(h.app.left_tab(), LeftTab::Sessions);
    // With the column hidden, f shows it again, on the Inbox.
    h.press(KeyCode::Char('b')).await;
    assert!(h.app.screen().rail.is_some());
    h.press(KeyCode::Char('f')).await;
    assert!(h.app.feed_has_keys() && h.app.feed_shown());
    assert!(h.app.screen().rail.is_none());
    // Hidden while it shows the Inbox, the keys move the sessions.
    h.press(KeyCode::Char('b')).await;
    assert!(!h.app.feed_has_keys() && !h.app.feed_shown());
}

#[tokio::test]
async fn the_inbox_shows_top_50_by_default_and_pages_older_entries_on_scroll() {
    use rakumux_sensagent::feed::FeedOlder;
    let open_sessions = (1..=125)
        .map(|seq| view(&format!("S{seq:03}"), &format!("session {seq:03}"), seq))
        .collect();
    let (mut h, account) = feed_harness_with(
        FakeAccount::with_feed(),
        SessionLayout::Sidebar,
        open_sessions,
    );
    // Initial cloud cache has 75 distinct-session entries (seq 51..=125) and more older entries in the cloud.
    let initial: Vec<FeedEntry> = (51..=125)
        .map(|seq| {
            entry(
                &format!("E{seq:03}"),
                &format!("S{seq:03}"),
                seq as i64 * 1_000,
                Some(seq),
            )
        })
        .collect();
    account.queue_feed(FeedPage {
        has_older: true,
        ..page(1, 1, initial, false)
    });
    // Cloud older page before seq 51 returns 50 older entries (seq 1..=50).
    let older_batch: Vec<FeedEntry> = (1..=50)
        .map(|seq| {
            entry(
                &format!("E{seq:03}"),
                &format!("S{seq:03}"),
                seq as i64 * 1_000,
                Some(seq),
            )
        })
        .collect();
    account
        .feed_older_pages
        .lock()
        .unwrap()
        .push_back(FeedOlder {
            status: FeedStatus::Ready,
            entries: older_batch,
            has_older: false,
        });

    show_feed(&mut h).await;
    // By default, only the top 50 cards are displayed.
    assert_eq!(h.app.feed.cards().len(), super::PAGE_SIZE);
    assert_eq!(h.app.feed.cards()[0].key(), "E125");
    assert_eq!(h.app.feed.cards()[49].key(), "E076");
    assert!(account.feed_older_asks.lock().unwrap().is_empty());

    // Scrolling near the end of the first 50 expands to show the cached 75 locally,
    // and moving down near the end of those 75 triggers fetching the next 50 from cloud.
    h.app.move_feed_selection(45);
    h.app.process_pending();
    assert_eq!(h.app.feed.cards().len(), 75);
    assert!(account.feed_older_asks.lock().unwrap().is_empty());

    h.app.move_feed_selection(25);
    h.app.process_pending();
    assert_eq!(*account.feed_older_asks.lock().unwrap(), vec![51]);
    assert_eq!(h.app.feed.cards().len(), 125);
    assert_eq!(h.app.feed.cards().last().unwrap().key(), "E001");
}

#[tokio::test]
async fn the_left_columns_tabs_switch_what_it_shows() {
    let (mut h, account) = feed_harness(FakeAccount::with_feed(), SessionLayout::Sidebar);
    here_and_elsewhere(&account);
    for tab in [LeftTab::Beats, LeftTab::Inbox, LeftTab::Sessions] {
        let area = target(&mut h, Hit::LeftTab(tab));
        // At the top of the column.
        let list = h.app.screen().list.unwrap();
        assert_eq!(area.y, list.y);
        click_at(&mut h, area.x + 2, area.y + 1);
        assert_eq!(h.app.left_tab(), tab);
        assert_eq!(h.app.keys_panel(), tab.panel());
    }
    // Clicking Catchup keeps focus on Catchup.
    show_feed(&mut h).await;
    tick(&mut h, Duration::from_secs(3));
    let inbox = target(&mut h, Hit::LeftTab(LeftTab::Inbox));
    click_at(&mut h, inbox.x + 2, inbox.y + 1);
    assert!(h.app.feed_has_keys());
    // Session mode leaves the tab; a click on one gives Rakumux mode the
    // keys there.
    h.press(KeyCode::Esc).await;
    h.press(KeyCode::Enter).await;
    assert_eq!(h.app.focus, Focus::Session);
    let beats = target(&mut h, Hit::LeftTab(LeftTab::Beats));
    click_at(&mut h, beats.x + 2, beats.y + 1);
    assert_eq!(h.app.focus, Focus::List);
    assert!(h.app.beats_has_keys());
    // Working in a session from there, the column stays on it.
    h.press(KeyCode::Char('1')).await;
    assert_eq!(h.app.focus, Focus::Session);
    assert_eq!(h.app.left_tab(), LeftTab::Beats);
    h.rakumux().await;
    assert!(h.app.beats_has_keys());
}

#[tokio::test]
async fn the_session_takes_the_size_the_drawer_leaves_it() {
    use session_core::api::StreamCommand;
    use session_core::client::AttachOutgoing;
    let (mut h, _) = feed_harness(FakeAccount::with_feed(), SessionLayout::Sidebar);
    let (index, _) = h.last_attach();
    h.fake.outgoing(index);
    let wide = h.app.terminal_size();
    // The Inbox leaves it alone: it's in the list's place.
    show_feed(&mut h).await;
    h.press(KeyCode::Esc).await;
    assert!(h.fake.outgoing(index).is_empty());
    // Observed in Rakumux mode: it's fitted to the narrower pane.
    h.press(KeyCode::Char('t')).await;
    let narrow = h.app.terminal_size();
    assert_eq!(narrow.0, h.app.screen().detail.unwrap().width);
    assert!(narrow.0 < wide.0);
    assert_eq!(
        h.fake.outgoing(index),
        vec![AttachOutgoing::Command(StreamCommand::Fit {
            cols: narrow.0,
            rows: narrow.1
        })]
    );
    // Working in it, the drawer stays beside it and the list gets the keys
    // when Rakumux mode comes back.
    h.press(KeyCode::Esc).await;
    h.press(KeyCode::Enter).await;
    assert_eq!(h.app.focus, Focus::Session);
    assert!(h.app.rtop_shown());
    assert!(!h.app.rtop_has_keys());
    assert_eq!(h.app.screen().terminal.unwrap().width, narrow.0);
    h.rakumux().await;
    assert!(!h.app.rtop_has_keys());
    // Hidden: the session gets its columns back.
    h.fake.outgoing(index);
    h.press(KeyCode::Char('t')).await;
    h.press(KeyCode::Char('t')).await;
    assert!(!h.app.drawer_open());
    assert_eq!(h.app.terminal_size(), wide);
    assert_eq!(
        h.fake.outgoing(index),
        vec![AttachOutgoing::Command(StreamCommand::Fit {
            cols: wide.0,
            rows: wide.1
        })]
    );
}

#[tokio::test]
async fn dragging_the_line_left_of_the_drawer_resizes_it_and_saves_its_width() {
    let (mut h, _) = feed_harness(FakeAccount::with_feed(), SessionLayout::Sidebar);
    h.press(KeyCode::Char('t')).await;
    let line = h.app.screen().feed_divider.unwrap();
    let mouse = |kind, column| MouseEvent {
        kind,
        column,
        row: 10,
        modifiers: KeyModifiers::NONE,
    };
    h.app
        .handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), line.x));
    assert!(h.app.feed_divider.dragging);
    h.app
        .handle_mouse(mouse(MouseEventKind::Drag(MouseButton::Left), 120));
    assert_eq!(h.app.screen().feed.unwrap().width, 39);
    assert_eq!(h.app.terminal_size().0, 120 - 49);
    // Never narrower than its minimum, nor so wide the session can't keep
    // its columns beside the list.
    h.app
        .handle_mouse(mouse(MouseEventKind::Drag(MouseButton::Left), 150));
    assert_eq!(h.app.screen().feed.unwrap().width, layout::FEED_MIN_COLS);
    h.app
        .handle_mouse(mouse(MouseEventKind::Drag(MouseButton::Left), 20));
    let screen = h.app.screen();
    assert_eq!(screen.feed.unwrap().width, 50);
    assert_eq!(screen.detail.unwrap().width, layout::FEED_SESSION_MIN_COLS);
    h.app
        .handle_mouse(mouse(MouseEventKind::Drag(MouseButton::Left), 120));
    h.app
        .handle_mouse(mouse(MouseEventKind::Up(MouseButton::Left), 120));
    assert!(!h.app.feed_divider.dragging);
    let saved: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(h.home.path().join("config.json")).unwrap())
            .unwrap();
    assert_eq!(saved["sessions"]["feed_width"], 39);
    // rtop keeps the keys it had; the list's divider still keeps the
    // docked session's columns.
    assert!(h.app.rtop_has_keys());
    let divider = h.app.screen().divider.unwrap();
    h.app
        .handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), divider.x));
    h.app
        .handle_mouse(mouse(MouseEventKind::Drag(MouseButton::Left), 110));
    h.app
        .handle_mouse(mouse(MouseEventKind::Up(MouseButton::Left), 110));
    let screen = h.app.screen();
    assert_eq!(screen.detail.unwrap().width, layout::FEED_SESSION_MIN_COLS);
    assert_eq!(screen.feed.unwrap().width, 39);
}

#[tokio::test]
async fn a_click_gives_the_keys_to_the_side_it_lands_on_and_a_second_opens_a_card() {
    let (mut h, account) = feed_harness(FakeAccount::with_feed(), SessionLayout::Sidebar);
    here_and_elsewhere(&account);
    show_feed(&mut h).await;
    tick(&mut h, Duration::from_secs(3));
    assert_eq!(ids(&h.app.feed), ["L", "R"]);
    // rtop beside it: a click on either gives it the keys.
    h.press(KeyCode::Char('t')).await;
    assert!(h.app.rtop_has_keys() && h.app.feed_shown());
    let pane = h.app.screen().list.unwrap();
    click_at(&mut h, pane.right() - 2, pane.y);
    assert!(h.app.feed_has_keys());
    let drawer = h.app.screen().feed.unwrap();
    draw(&mut h);
    click_at(&mut h, drawer.right() - 2, drawer.y + 1);
    assert!(h.app.rtop_has_keys());
    h.press(KeyCode::Char('t')).await;
    assert!(h.app.feed_has_keys());
    // Next/prev clicks step through cards, Keep unread advances, Read marks read.
    let next = target(&mut h, Hit::FeedNext);
    click_at(&mut h, next.x, next.y);
    assert_eq!(h.app.feed.selected_index(), Some(1));
    let prev = target(&mut h, Hit::FeedPrev);
    click_at(&mut h, prev.x, prev.y);
    assert_eq!(h.app.feed.selected_index(), Some(0));
    let keep = target(&mut h, Hit::FeedKeepUnread);
    click_at(&mut h, keep.x + 1, keep.y);
    assert_eq!(h.app.feed.selected_index(), Some(1));
    let mark_read = target(&mut h, Hit::FeedMarkRead);
    click_at(&mut h, mark_read.x + 1, mark_read.y);
    assert_eq!(h.app.feed.unread_count(), 1);
    assert_eq!(h.app.feed.read_count(), 1);
    // From a session a click on the Catchup Read tab focuses Catchup on Read.
    h.press(KeyCode::Char('1')).await;
    assert_eq!(h.app.focus, Focus::Session);
    let read_tab = target(&mut h, Hit::FeedFilter(super::CatchupFilter::Read));
    click_at(&mut h, read_tab.x + 1, read_tab.y);
    assert_eq!(h.app.focus, Focus::List);
    assert!(h.app.feed_has_keys());
    assert_eq!(h.app.feed.filter(), super::CatchupFilter::Read);
}

#[tokio::test]
async fn enter_reads_a_reply_in_the_pane_and_again_goes_into_its_session() {
    let (mut h, account) = feed_harness(FakeAccount::with_feed(), SessionLayout::Sidebar);
    let mut remote = entry("R", "elsewhere", 2_000, Some(2));
    remote.machine = "lab".into();
    account.queue_feed(page(
        1,
        2,
        vec![entry("L", "B", 1_000, Some(1)), remote],
        false,
    ));
    // The sessions were last grouped by app.
    h.app.show_tab(Grouping::App);
    show_feed(&mut h).await;
    assert_eq!(ids(&h.app.feed), ["R", "L"]);
    // Catchup cards start scrolled at the bottom (`scroll == 0`); ↑ scrolls up, ↓ back to bottom,
    // and gg jumps to the top.
    assert!(h.app.feed_reply_shown());
    assert_eq!(h.app.feed.scroll, 0);
    h.press(KeyCode::Up).await;
    assert_eq!(h.app.feed.scroll, 1);
    assert_eq!(h.app.feed.selected_index(), Some(0));
    h.press(KeyCode::Down).await;
    assert_eq!(h.app.feed.scroll, 0);
    h.press(KeyCode::Char('g')).await;
    h.press(KeyCode::Char('g')).await;
    assert_eq!(h.app.feed.scroll, usize::MAX);
    // Enter on the first card opens its session (`elsewhere` peer session).
    // Step right to `L` (`B`) and open it: Enter goes into `B`, grouped as it was,
    // with Catchup still beside it.
    h.press(KeyCode::Right).await;
    assert_eq!(h.app.feed.selected_index(), Some(1));
    h.press(KeyCode::Enter).await;
    assert_eq!(h.app.focus, Focus::Session);
    assert_eq!(h.selected().as_deref(), Some("B"));
    assert_eq!(h.app.list.grouping(), Grouping::App, "as they were");
    assert!(h.app.feed_shown());
    assert!(!h.app.feed_has_keys());
    // Back in Rakumux mode it has the keys again.
    h.rakumux().await;
    assert_eq!(h.app.focus, Focus::List);
    assert!(h.app.feed_has_keys());
}

/// Reading a session (going into it) marks its Catchup cards read, and the cards of turns that
/// finish while the user is in it; a turn that finishes after they left stays unread.
#[tokio::test]
async fn going_into_a_session_marks_its_catchup_cards_read() {
    let (mut h, account) = feed_harness(FakeAccount::with_feed(), SessionLayout::Sidebar);
    account.queue_feed(page(
        1,
        2,
        vec![
            entry("EA", "A", 2_000, Some(2)),
            entry("EB", "B", 1_000, Some(1)),
        ],
        false,
    ));
    show_feed(&mut h).await;
    assert_eq!(h.app.feed.unread_count(), 2);
    // Esc back to the sessions, then into B.
    h.press(KeyCode::Esc).await;
    h.app
        .go_into(session_core::ids::SessionId::from_string("B"));
    h.app.process_pending();
    assert_eq!(h.app.focus, Focus::Session);
    assert_eq!(h.selected().as_deref(), Some("B"));
    assert_eq!(h.app.feed.unread_count(), 1, "B's card is read");
    assert_eq!(h.app.feed.read_count(), 1);
    assert_eq!(card_ids(&h.app.feed), ["EA"]);

    // B's next turn finishes while the user is in it: read too.
    account.queue_feed(page(1, 3, vec![entry("EB2", "B", 3_000, Some(3))], false));
    tick(&mut h, Duration::from_secs(11));
    assert!(ids(&h.app.feed).contains(&"EB2"), "the page arrived");
    assert_eq!(h.app.feed.unread_count(), 1);
    assert_eq!(card_ids(&h.app.feed), ["EA"]);

    // Back in Rakumux mode, a turn that finishes is unread.
    h.rakumux().await;
    account.queue_feed(page(1, 4, vec![entry("EB3", "B", 4_000, Some(4))], false));
    tick(&mut h, Duration::from_secs(30));
    assert!(ids(&h.app.feed).contains(&"EB3"), "the page arrived");
    assert_eq!(h.app.feed.unread_count(), 2);
}

#[tokio::test]
async fn catchup_limits_ordinary_turns_to_currently_open_non_heartbeat_sessions() {
    use session_core::heartbeat::{HeartbeatRunParent, HeartbeatRunRef};
    use session_core::ids::{HeartbeatId, SessionId};
    use session_core::model::SessionStatus;

    let live = view("LIVE", "open-chat", 30);
    let mut exited = view("EXITED", "finished-shell", 25);
    exited.status = SessionStatus::Exited;
    let mut dead = view("DEAD", "dead-shell", 20);
    dead.status = SessionStatus::Dead;
    let mut hb_run = view("HB_RUN", "nightly #1", 15);
    hb_run.heartbeat = Some(HeartbeatRunRef {
        heartbeat: HeartbeatId::from_string("01J000000000000000000000HB"),
        run: 1,
    });
    let mut hb_child = view("HB_CHILD", "nightly helper", 10);
    hb_child.heartbeat_run = Some(HeartbeatRunParent {
        heartbeat: HeartbeatId::from_string("01J000000000000000000000HB"),
        run: 1,
        session: SessionId::from_string("HB_RUN"),
    });

    let (mut h, account) = feed_harness_with(
        FakeAccount::with_feed(),
        SessionLayout::Sidebar,
        vec![live, exited, dead, hb_run, hb_child],
    );
    account.queue_feed(page(
        1,
        1,
        vec![
            entry("E_LIVE", "LIVE", 6_000, Some(6)),
            entry("E_EXITED", "EXITED", 5_000, Some(5)),
            entry("E_DEAD", "DEAD", 4_000, Some(4)),
            entry("E_CLOSED", "CLOSED_GONE", 3_000, Some(3)),
            entry("E_HB_RUN", "HB_RUN", 2_000, Some(2)),
            entry("E_HB_CHILD", "HB_CHILD", 1_000, Some(1)),
        ],
        false,
    ));
    show_feed(&mut h).await;
    tick(&mut h, Duration::from_secs(3));

    assert_eq!(card_ids(&h.app.feed), ["E_LIVE"]);
    assert_eq!(h.app.feed.unread_count(), 1);
    assert_eq!(h.app.feed.total_latest_count(), 1);

    // Once the live session is closed/deleted, its Catchup card disappears immediately.
    h.app.handle_event(crate::app::runtime::AppEvent::Deleted {
        id: SessionId::from_string("LIVE"),
        result: Ok(()),
    });
    assert!(card_ids(&h.app.feed).is_empty());
    assert_eq!(h.app.feed.unread_count(), 0);
}

#[tokio::test]
async fn catchup_opens_waiting_heartbeat_runs_and_their_children_but_skips_routine_turns() {
    use super::Card;
    use session_core::api::SessionEvent;
    use session_core::heartbeat::{HeartbeatRunParent, HeartbeatRunRef};
    use session_core::ids::HeartbeatId;
    use session_core::model::{Lifecycle, QuestionPreview, SessionStatus};

    let heartbeat = HeartbeatId::from_string("01J000000000000000000000HB");
    let mut run = view("RUN", "nightly", 20);
    run.heartbeat = Some(HeartbeatRunRef {
        heartbeat: heartbeat.clone(),
        run: 1,
    });
    run.lifecycle = Lifecycle::Blocked;
    let mut child = view("CHILD", "helper", 10);
    child.heartbeat_run = Some(HeartbeatRunParent {
        heartbeat,
        run: 1,
        session: run.id.clone(),
    });
    child.lifecycle = Lifecycle::Working;
    child
        .terminal
        .as_mut()
        .unwrap()
        .questions
        .push(QuestionPreview {
            call_id: "request".into(),
            index: 0,
            question: "Which branch?".into(),
            asynchronous: true,
        });
    let (mut h, account) = feed_harness_with(
        FakeAccount::with_feed(),
        SessionLayout::Sidebar,
        vec![run.clone(), child.clone()],
    );
    account.queue_feed(page(
        1,
        1,
        vec![
            entry("ER", "RUN", 4_000, Some(3)),
            entry("EC", "CHILD", 2_000, Some(2)),
        ],
        false,
    ));
    show_feed(&mut h).await;
    assert_eq!(h.app.feed.unread_count(), 2);
    assert!(h
        .app
        .feed
        .cards()
        .iter()
        .all(|c| matches!(c, Card::Request(_))));
    assert!(matches!(h.app.feed.selected_card(), Some(Card::Request(q)) if q.session_id == "RUN"));
    draw(&mut h);
    h.press(KeyCode::Enter).await;
    assert_eq!(h.selected().as_deref(), Some("RUN"));
    assert_eq!(h.app.focus, Focus::Session);
    assert_eq!(h.app.feed.unread_count(), 2);
    run.lifecycle = Lifecycle::Working;
    h.event("RUN", SessionEvent::Updated { session: run });
    assert_eq!(h.app.feed.unread_count(), 1);
    assert!(
        matches!(h.app.feed.selected_card(), Some(Card::Request(q)) if q.question == "Which branch?")
    );
    child.status = SessionStatus::Exited;
    h.event("CHILD", SessionEvent::Updated { session: child });
    assert!(h.app.feed.latest_cards().is_empty());
}

#[tokio::test]
async fn in_tabs_the_inbox_takes_the_sessions_place_with_a_tab_of_its_own() {
    use crate::app::drawer::Panel;
    let (mut h, account) = feed_harness(FakeAccount::with_feed(), SessionLayout::Tabs);
    account.queue_feed(page(1, 1, vec![entry("L", "B", 1_000, Some(1))], false));
    let before = h.app.screen();
    let selected = h.selected();
    assert!(h.app.bar_panels().is_empty());
    show_feed(&mut h).await;
    assert_eq!(h.app.bar_panels(), [Panel::Feed]);
    // The tab bar stays; the Inbox fills the rest, its cards beside the
    // selected reply.
    let screen = h.app.screen();
    assert_eq!(screen.tabs, before.tabs);
    assert_eq!(screen.panel, before.detail);
    assert!(screen.detail.is_none() && screen.terminal.is_none());
    assert!(h.app.feed_columns().is_some());
    assert!(h.app.feed_reply_shown());
    // Esc, or f: the session you were on.
    h.press(KeyCode::Char('f')).await;
    for code in [KeyCode::Esc, KeyCode::Char('f')] {
        show_feed(&mut h).await;
        h.press(code).await;
        assert!(!h.app.feed_has_keys());
        assert!(h.app.bar_panels().is_empty());
        assert_eq!(h.app.screen(), before);
        assert_eq!(h.selected(), selected);
    }
    // A click on a session's tab goes back to the sessions.
    show_feed(&mut h).await;
    draw(&mut h);
    let (_, first) = h.app.tab_hits[0];
    click_at(&mut h, first.x + 1, first.y);
    assert!(!h.app.feed_has_keys());
    assert!(h.app.screen().detail.is_some());
    // Enter on a reply made here: into its session, under its tab.
    h.press(KeyCode::Char('f')).await;
    h.press(KeyCode::Enter).await;
    assert_eq!(h.app.focus, Focus::Session);
    assert_eq!(h.selected().as_deref(), Some("B"));
    assert!(h.app.screen().detail.is_some());
    // In session mode its tab stays; a click on it gives Rakumux mode the
    // Inbox.
    let tab = target(&mut h, Hit::PanelTab(Panel::Feed));
    click_at(&mut h, tab.x + 1, tab.y);
    assert_eq!(h.app.focus, Focus::List);
    assert!(h.app.feed_has_keys());
    // rtop has a tab beside it; either's click shows it, and its own
    // bottom tabs go between the three.
    h.press(KeyCode::Char('t')).await;
    assert_eq!(h.app.bar_panels(), [Panel::Feed, Panel::Rtop]);
    assert!(h.app.rtop_has_keys() && h.app.screen().panel.is_none());
    let tab = target(&mut h, Hit::PanelTab(Panel::Feed));
    click_at(&mut h, tab.x + 1, tab.y);
    assert!(h.app.feed_has_keys());
    let beats = target(&mut h, Hit::LeftTab(LeftTab::Beats));
    click_at(&mut h, beats.x + 1, beats.y);
    assert!(h.app.beats_has_keys());
    assert_eq!(h.app.bar_panels(), [Panel::Beats, Panel::Rtop]);
    let sessions = target(&mut h, Hit::LeftTab(LeftTab::Sessions));
    click_at(&mut h, sessions.x + 1, sessions.y);
    assert_eq!(h.selected().as_deref(), Some("B"));
    assert!(h.app.screen().detail.is_some());
}

#[tokio::test]
async fn on_a_phone_the_inbox_is_a_tap_on_its_tab_away() {
    let (mut h, account) = feed_harness(FakeAccount::with_feed(), SessionLayout::Sidebar);
    h.app.resize(45, 40);
    here_and_elsewhere(&account);
    let list = h.app.screen().list;
    let tab = target(&mut h, Hit::LeftTab(LeftTab::Inbox));
    click_at(&mut h, tab.x + 1, tab.y + 1);
    assert!(h.app.feed_has_keys());
    tick(&mut h, Duration::from_secs(3));
    let screen = h.app.screen();
    assert_eq!(screen.list, list, "the whole screen, as the sessions");
    assert!(screen.tabs.is_none() && screen.detail.is_none());
    // → moves to the next card; Esc returns to sessions.
    h.press(KeyCode::Right).await;
    assert_eq!(h.app.feed.selected_index(), Some(1));
    h.press(KeyCode::Esc).await;
    assert_eq!(h.app.left_tab(), LeftTab::Sessions);
    // Back in Catchup on card 0 (`L`, session B): clicking the header enters its session full screen.
    show_feed(&mut h).await;
    h.press(KeyCode::Left).await;
    let header = target(&mut h, Hit::FeedOpenSession);
    click_at(&mut h, header.x + 2, header.y);
    assert_eq!(h.app.focus, Focus::Session);
    assert_eq!(h.selected().as_deref(), Some("B"));
    assert!(h.app.left_pane().is_none());
    // The Tabs layout: under its bar.
    let (mut h, _) = feed_harness(FakeAccount::with_feed(), SessionLayout::Tabs);
    h.app.resize(45, 40);
    show_feed(&mut h).await;
    let screen = h.app.screen();
    assert!(screen.tabs.is_some() && screen.detail.is_none());
    assert_eq!(screen.panel.map(|panel| panel.height), Some(38));
}

#[tokio::test]
async fn too_narrow_to_dock_it_the_drawer_takes_the_sessions_place_in_rakumux_mode() {
    let (mut h, _) = feed_harness(FakeAccount::with_feed(), SessionLayout::Sidebar);
    h.app.resize(120, 40);
    let before = h.app.screen();
    let size = h.app.terminal_size();
    h.press(KeyCode::Char('t')).await;
    // The list stays; rtop is where the session was.
    let screen = h.app.screen();
    assert_eq!(screen.list, before.list);
    assert_eq!(screen.feed, before.detail);
    assert!(screen.terminal.is_none() && screen.feed_divider.is_none());
    assert_eq!(h.app.terminal_size(), size);
    // The list takes the keys back; rtop stays.
    h.press(KeyCode::Esc).await;
    assert!(!h.app.rtop_has_keys());
    assert_eq!(h.app.screen().feed, before.detail);
    // A session keeps every column: no drawer beside it.
    h.press(KeyCode::Enter).await;
    assert_eq!(h.app.focus, Focus::Session);
    assert!(h.app.screen().feed.is_none());
    assert_eq!(h.app.screen().terminal, before.detail);
    h.rakumux().await;
    // Hiding the list makes room: it docks beside the session.
    h.press(KeyCode::Char('b')).await;
    let screen = h.app.screen();
    assert!(screen.rail.is_some() && screen.feed_divider.is_some());
    assert!(screen.detail.unwrap().width >= layout::FEED_SESSION_MIN_COLS);
    assert_eq!(screen.feed.unwrap().right(), 120);
    // Stacked (a narrow window): under the list, where the session was.
    h.press(KeyCode::Char('b')).await;
    h.app.resize(90, 40);
    let screen = h.app.screen();
    assert!(screen.stacked);
    assert_eq!(screen.feed.unwrap().y, screen.divider.unwrap().bottom());
    assert!(screen.detail.is_none());
    // The Inbox takes all of a stacked screen; the session under the list
    // comes back with the sessions.
    h.press(KeyCode::Char('t')).await;
    h.press(KeyCode::Char('t')).await;
    let stacked = h.app.screen();
    show_feed(&mut h).await;
    let screen = h.app.screen();
    assert!(!screen.stacked && screen.detail.is_none());
    assert_eq!(screen.list.map(|list| list.height), Some(39));
    h.press(KeyCode::Esc).await;
    assert_eq!(h.app.screen(), stacked);
}

#[tokio::test]
async fn the_feed_is_asked_every_two_seconds_while_shown_and_every_ten_while_kept() {
    let (mut h, account) = feed_harness(FakeAccount::signed_in(), SessionLayout::Sidebar);
    account.queue_feed(page(7, 1, vec![entry("A", "S1", 1, Some(1))], true));
    account.queue_feed(page(7, 2, vec![entry("B", "S2", 2, Some(2))], false));
    show_feed(&mut h).await;
    // The first page said more: asked again at once from where it ended.
    assert_eq!(account.feed_asks(), [(None, None), (Some(1), Some(7))]);
    assert_eq!(account.feed_shown(), [true, true]);
    assert_eq!(ids(&h.app.feed), ["B", "A"]);
    tick(&mut h, Duration::from_millis(500));
    assert_eq!(account.feed_asks().len(), 2, "not before 2 s");
    tick(&mut h, Duration::from_secs(3));
    assert_eq!(account.feed_asks().last(), Some(&(Some(2), Some(7))));
    // Hidden with the switch off: no more questions.
    h.press(KeyCode::Char('f')).await;
    let asked = account.feed_asks().len();
    tick(&mut h, Duration::from_secs(30));
    assert_eq!(account.feed_asks().len(), asked);
    // With it on: every 10 s, not counting as shown.
    *account.account.lock().unwrap() = FakeAccount::with_feed().account.lock().unwrap().clone();
    h.app.check_account();
    h.app.process_pending();
    tick(&mut h, Duration::from_secs(30));
    assert_eq!(account.feed_asks().len(), asked + 1);
    assert_eq!(account.feed_shown().last(), Some(&false));
    tick(&mut h, Duration::from_secs(35));
    assert_eq!(account.feed_asks().len(), asked + 1, "not before 10 s");
    tick(&mut h, Duration::from_secs(41));
    assert_eq!(account.feed_asks().len(), asked + 2);
}

#[tokio::test]
async fn replies_that_came_while_the_feed_was_hidden_are_counted_until_it_shows() {
    let (mut h, account) = feed_harness(FakeAccount::with_feed(), SessionLayout::Sidebar);
    // What finished before this window started isn't new.
    account.queue_feed(page(1, 1, vec![entry("old", "S", 1_000, Some(1))], false));
    tick(&mut h, Duration::from_millis(10));
    assert_eq!(ids(&h.app.feed), ["old"]);
    assert_eq!(h.app.feed_unseen(), 0);
    // Two arrive while the sessions show.
    account.queue_feed(page(
        1,
        3,
        vec![fresh("N1", "S", 2), fresh("N2", "S", 3)],
        false,
    ));
    tick(&mut h, Duration::from_secs(11));
    assert_eq!(h.app.feed_unseen(), 2);
    // Shown: none is new, and they stay seen once it's hidden again.
    show_feed(&mut h).await;
    assert_eq!(h.app.feed_unseen(), 0);
    h.press(KeyCode::Char('f')).await;
    assert_eq!(h.app.feed_unseen(), 0);
    // One more, then the account signs out and in: what was seen stays seen.
    account.queue_feed(page(1, 4, vec![fresh("N3", "S", 4)], false));
    tick(&mut h, Duration::from_secs(30));
    assert_eq!(h.app.feed_unseen(), 1);
    h.app.feed.clear();
    account.queue_feed(page(
        2,
        1,
        vec![
            fresh("N1", "S1", 2),
            fresh("N2", "S2", 3),
            fresh("N3", "S3", 4),
        ],
        false,
    ));
    tick(&mut h, Duration::from_secs(60));
    assert_eq!(ids(&h.app.feed).len(), 3);
    assert_eq!(h.app.feed_unseen(), 1);
}

#[tokio::test]
async fn signing_out_empties_the_feed() {
    let (mut h, account) = feed_harness(FakeAccount::with_feed(), SessionLayout::Sidebar);
    account.queue_feed(page(1, 1, vec![entry("A", "S", 1, Some(1))], false));
    show_feed(&mut h).await;
    tick(&mut h, Duration::from_secs(3));
    assert_eq!(h.app.feed.entries().len(), 1);
    h.app.sign_out();
    h.app.process_pending();
    assert!(h.app.feed.entries().is_empty());
}

fn said(position: u64, role: TranscriptRole, parts: Vec<TranscriptPart>) -> TranscriptMessage {
    TranscriptMessage {
        id: position.to_string(),
        position,
        role,
        at: None,
        parts,
        subagent: None,
    }
}

fn turn(messages: Vec<TranscriptMessage>, next: Option<u64>) -> FeedTurn {
    FeedTurn {
        status: FeedTurnStatus::Ready,
        messages,
        next,
    }
}

// The reply's own tests read it in the Feed tab (Tabs), where it shows
// beside the cards, as wide as the session would be.

fn screen(h: &mut Harness) -> String {
    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(160, 48)).unwrap();
    terminal.draw(|f| crate::ui::draw(f, &mut h.app)).unwrap();
    let buffer = terminal.backend().buffer().clone();
    (0..buffer.area.height)
        .map(|y| {
            (0..buffer.area.width)
                .map(|x| buffer.get(x, y).symbol().to_string())
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[tokio::test]
async fn a_shown_reply_brings_its_whole_turn_in_order() {
    let (mut h, account) = feed_harness(FakeAccount::with_feed(), SessionLayout::Tabs);
    let mut remote = entry("R", "elsewhere", 2_000, Some(2));
    remote.machine = "lab".into();
    account.queue_feed(page(1, 1, vec![remote], false));
    account.turns.lock().unwrap().extend([
        turn(
            vec![
                said(
                    0,
                    TranscriptRole::User,
                    vec![TranscriptPart::Text {
                        text: "Fix the flaky test".into(),
                        truncated: false,
                    }],
                ),
                said(
                    5,
                    TranscriptRole::Assistant,
                    vec![
                        TranscriptPart::Reasoning {
                            text: "It depends on map order.".into(),
                            truncated: false,
                        },
                        TranscriptPart::ToolCall {
                            call_id: Some("c1".into()),
                            name: "Bash".into(),
                            input: r#"{"command":"cargo test","description":"Run the tests"}"#
                                .into(),
                            truncated: false,
                        },
                    ],
                ),
            ],
            Some(5),
        ),
        turn(
            vec![
                said(
                    9,
                    TranscriptRole::Tool,
                    vec![TranscriptPart::ToolResult {
                        call_id: Some("c1".into()),
                        output: (1..=9).map(|n| format!("line {n}\n")).collect(),
                        error: false,
                        truncated: false,
                    }],
                ),
                said(
                    12,
                    TranscriptRole::Assistant,
                    vec![TranscriptPart::Text {
                        text: "Fixed: the test sorts the keys.".into(),
                        truncated: false,
                    }],
                ),
            ],
            None,
        ),
    ]);
    show_feed(&mut h).await;
    tick(&mut h, Duration::from_secs(3));
    // Asked for once it's shown, then the rest at once.
    assert_eq!(
        *account.turn_asks.lock().unwrap(),
        [("R".to_owned(), None), ("R".to_owned(), Some(5))]
    );
    let text = screen(&mut h);
    let at = |needle: &str| {
        text.find(needle)
            .unwrap_or_else(|| panic!("{needle:?} not in\n{text}"))
    };
    assert!(at(" Fix the flaky test") < at("It depends on map order."));
    assert!(at("It depends on map order.") < at("● Bash Run the tests"));
    assert!(at("● Bash Run the tests") < at("⎿ line 1"));
    assert!(at("line 6") < at("… 3 more lines"));
    assert!(!text.contains("line 7"));
    assert!(at("… 3 more lines") < at("Fixed: the test sorts the keys."));
    // Kept: nothing asked again on the next ticks.
    tick(&mut h, Duration::from_secs(6));
    assert_eq!(account.turn_asks.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn a_turn_that_cant_be_read_shows_the_reply_alone() {
    let (mut h, account) = feed_harness(FakeAccount::with_feed(), SessionLayout::Tabs);
    account.queue_feed(page(1, 1, vec![entry("A", "S", 1_000, Some(1))], false));
    account
        .turns
        .lock()
        .unwrap()
        .push_back(FeedTurn::failed(rakumux_sensagent::feed::FeedFailure::Off));
    show_feed(&mut h).await;
    tick(&mut h, Duration::from_secs(3));
    let text = screen(&mut h);
    assert!(text.contains("Reply A"), "{text}");
    assert!(!text.contains("Loading the whole turn"), "{text}");
}

fn written(id: &str, entry: &str, thread: &str, created_at: i64, status: ReplyStatus) -> FeedReply {
    FeedReply {
        seq: 1,
        id: id.into(),
        entry: entry.into(),
        thread: thread.into(),
        machine: "studio".into(),
        session_id: "S".into(),
        session_name: "session S".into(),
        folder: Some("repo".into()),
        agent: "claude-code".into(),
        conversation_id: "c".into(),
        text: format!("Reply back {id}"),
        attachments: Vec::new(),
        from: Some("studio".into()),
        status,
        failure: None,
        response: None,
        created_at,
        status_at: created_at,
    }
}

#[test]
fn a_thread_is_its_first_entry_the_replies_and_their_answers_in_order() {
    let mut store = FeedStore::new("studio".into());
    let root = entry("E1", "S", 1_000, Some(1));
    let mut answer = entry("E2", "S", 3_000, Some(3));
    answer.reply_to = Some("R1".into());
    answer.thread = Some("E1".into());
    let other = entry("E3", "S", 4_000, Some(4));
    let mut p = page(1, 2, vec![root, answer, other], false);
    p.replies = vec![written("R1", "E1", "E1", 2_000, ReplyStatus::Delivered)];
    store.apply(p);
    let steps = |store: &FeedStore, id: &str| -> Vec<String> {
        let entry = store.entries().iter().find(|e| e.id == id).unwrap().clone();
        store
            .thread(&entry)
            .into_iter()
            .map(|item| match item {
                ThreadItem::Entry(entry) => entry.id.clone(),
                ThreadItem::Reply(reply) => reply.id.clone(),
            })
            .collect()
    };
    assert_eq!(steps(&store, "E1"), ["E1", "R1", "E2"]);
    assert_eq!(steps(&store, "E2"), ["E1", "R1", "E2"]);
    assert!(steps(&store, "E3").is_empty(), "nobody replied");
    // A newer status replaces the held one; an older doesn't.
    let mut answered = written("R1", "E1", "E1", 2_000, ReplyStatus::Delivered);
    answered.seq = 5;
    answered.response = Some("E2".into());
    store.take_reply(answered);
    store.take_reply(written("R1", "E1", "E1", 2_000, ReplyStatus::Pending));
    let entry = store
        .entries()
        .iter()
        .find(|e| e.id == "E1")
        .unwrap()
        .clone();
    let thread = store.thread(&entry);
    assert!(
        matches!(thread[1], ThreadItem::Reply(reply) if reply.response.as_deref() == Some("E2"))
    );
}

fn conversing(id: &str) -> FeedEntry {
    let mut entry = entry(id, "S", 1_000, Some(1));
    entry.conversation_id = Some("c".into());
    entry
}

#[tokio::test]
async fn r_writes_back_to_a_reply_which_then_shows_in_its_thread() {
    let (mut h, account) = feed_harness(FakeAccount::with_feed(), SessionLayout::Tabs);
    account.queue_feed(page(1, 1, vec![conversing("A")], false));
    show_feed(&mut h).await;
    tick(&mut h, Duration::from_secs(3));
    account.reply_answers.lock().unwrap().push_back(ReplyWrite {
        status: ReplyWriteStatus::Sent,
        reply: Some(written("R1", "A", "A", 2_000, ReplyStatus::Pending)),
    });
    h.press(KeyCode::Char('r')).await;
    assert!(matches!(h.app.mode, AppMode::FeedReply(_)));
    // Empty, it isn't sent.
    h.press(KeyCode::Enter).await;
    assert!(account.replies_written.lock().unwrap().is_empty());
    h.type_text("Now add a test").await;
    h.press(KeyCode::Enter).await;
    h.app.process_pending();
    assert_eq!(
        *account.replies_written.lock().unwrap(),
        [("A".to_owned(), "Now add a test".to_owned())]
    );
    assert!(matches!(h.app.mode, AppMode::Normal));
    let status = h.app.status().unwrap_or_default().to_owned();
    assert!(status.contains("Sent"), "{status}");
    // Sending a reply marks the card read; switching to Read shows its thread.
    assert_eq!(h.app.feed.unread_count(), 0);
    assert_eq!(h.app.feed.read_count(), 1);
    h.press(KeyCode::Tab).await;
    let text = screen(&mut h);
    assert!(text.contains("Thread"), "{text}");
    assert!(text.contains("↩ you · "), "{text}");
    assert!(text.contains("waiting for its agent"), "{text}");
    assert!(text.contains("Reply back R1"), "{text}");
}

#[tokio::test]
async fn only_a_sessions_newest_message_can_be_answered() {
    let (mut h, account) = feed_harness(FakeAccount::with_feed(), SessionLayout::Tabs);
    let mut newer = conversing("B");
    newer.finished_at = 5_000;
    newer.seq = Some(2);
    let older = conversing("A");
    account.queue_feed(page(1, 1, vec![older.clone(), newer], false));
    show_feed(&mut h).await;
    tick(&mut h, Duration::from_secs(3));
    // Only the newest card (`B`) is shown for the session; older `A` is deduplicated and cannot be answered.
    assert_eq!(card_ids(&h.app.feed), ["B"]);
    assert!(h.app.feed.reply_to(super::Card::Entry(&older)).is_none());
    let rendered = screen(&mut h);
    assert!(
        rendered.contains("Reply to this message… (r)") && rendered.contains("↑"),
        "{rendered}"
    );
    let button = h
        .app
        .hits
        .iter()
        .find(|(_, hit)| *hit == Hit::FeedReply)
        .map(|(rect, _)| *rect)
        .expect("a Reply bar");
    for kind in [
        MouseEventKind::Down(MouseButton::Left),
        MouseEventKind::Up(MouseButton::Left),
    ] {
        h.app.handle_mouse(MouseEvent {
            kind,
            column: button.x,
            row: button.y,
            modifiers: KeyModifiers::NONE,
        });
    }
    assert!(matches!(h.app.mode, AppMode::FeedReply(_)));
}

#[tokio::test]
async fn a_reply_that_isnt_stored_keeps_its_box_open_and_says_why() {
    let (mut h, account) = feed_harness(FakeAccount::with_feed(), SessionLayout::Tabs);
    let unknown = entry("U", "T", 2_000, Some(2));
    account.queue_feed(page(1, 1, vec![conversing("A"), unknown], false));
    show_feed(&mut h).await;
    tick(&mut h, Duration::from_secs(3));
    // The newest has no known chat: nothing to write back to.
    h.press(KeyCode::Char('r')).await;
    assert!(matches!(h.app.mode, AppMode::Normal));
    assert!(h
        .app
        .status()
        .unwrap_or_default()
        .contains("can't be answered"));

    h.press(KeyCode::Right).await;
    account.reply_answers.lock().unwrap().push_back(ReplyWrite {
        status: ReplyWriteStatus::Off,
        reply: None,
    });
    h.press(KeyCode::Char('r')).await;
    h.type_text("Try again").await;
    h.press(KeyCode::Enter).await;
    h.app.process_pending();
    let AppMode::FeedReply(dialog) = &h.app.mode else {
        panic!("the box closed");
    };
    assert!(dialog
        .error_message
        .as_deref()
        .unwrap_or_default()
        .contains("inbox isn't on"));
    assert_eq!(dialog.input.value(), "Try again");
    h.press(KeyCode::Esc).await;
    assert!(matches!(h.app.mode, AppMode::Normal));
}

#[tokio::test]
async fn a_reply_sent_again_keeps_its_id_until_its_text_changes() {
    let (mut h, account) = feed_harness(FakeAccount::with_feed(), SessionLayout::Tabs);
    account.queue_feed(page(1, 1, vec![conversing("A")], false));
    show_feed(&mut h).await;
    tick(&mut h, Duration::from_secs(3));
    // rakumux.com couldn't be reached twice (the second time, it may have
    // stored the reply before the answer was lost), then it takes it.
    for status in [ReplyWriteStatus::Unavailable, ReplyWriteStatus::Unavailable] {
        account.reply_answers.lock().unwrap().push_back(ReplyWrite {
            status,
            reply: None,
        });
    }
    h.press(KeyCode::Char('r')).await;
    h.type_text("Run it").await;
    h.press(KeyCode::Enter).await;
    h.app.process_pending();
    h.press(KeyCode::Enter).await;
    h.app.process_pending();
    // Changed, it's another reply.
    h.type_text(" again").await;
    h.press(KeyCode::Enter).await;
    h.app.process_pending();
    assert!(matches!(h.app.mode, AppMode::Normal));
    let ids = account.reply_ids.lock().unwrap().clone();
    assert_eq!(ids.len(), 3);
    assert_eq!(ids[0], ids[1], "the same text keeps its id");
    assert_ne!(ids[1], ids[2], "a changed text gets a new one");
    assert!(ids
        .iter()
        .all(|id| rakumux_sensagent::feed::is_entry_id(id)));
    // A new reply box (on Read tab) makes a new id.
    h.press(KeyCode::Tab).await;
    h.press(KeyCode::Char('r')).await;
    h.type_text("Run it").await;
    h.press(KeyCode::Enter).await;
    h.app.process_pending();
    let ids = account.reply_ids.lock().unwrap().clone();
    assert!(!ids[..3].contains(&ids[3]));
}

#[tokio::test]
async fn replies_show_their_markdown_drawn_not_its_markers() {
    let (mut h, account) = feed_harness(FakeAccount::with_feed(), SessionLayout::Tabs);
    let mut done = conversing("A");
    done.text = "## Fixed\n\nThe **parser** passes now:\n\n- `cargo test`\n- the e2e run".into();
    account.queue_feed(page(1, 1, vec![done], false));
    account
        .turns
        .lock()
        .unwrap()
        .push_back(FeedTurn::failed(rakumux_sensagent::feed::FeedFailure::Off));
    show_feed(&mut h).await;
    tick(&mut h, Duration::from_secs(3));
    let text = screen(&mut h);
    assert!(text.contains("• cargo test"), "{text}");
    assert!(text.contains("The parser passes now:"), "{text}");
    assert!(!text.contains("**"), "{text}");
    assert!(!text.contains("## Fixed"), "{text}");
}

fn asked(id: &str, session: &str, at: i64, text: &str) -> rakumux_sensagent::feed::FeedPrompt {
    let _ = session;
    rakumux_sensagent::feed::FeedPrompt {
        id: id.into(),
        text: text.into(),
        truncated: false,
        at: Some(at),
    }
}

fn open_turn(
    prompt: &str,
    session: &str,
    at: i64,
    text: &str,
) -> rakumux_sensagent::feed::OpenTurn {
    rakumux_sensagent::feed::OpenTurn {
        machine: "studio".into(),
        session_id: session.into(),
        session_name: format!("session {session}"),
        folder: Some("repo".into()),
        branch: Some("main".into()),
        agent: "claude-code".into(),
        conversation_id: "c".into(),
        prompt: asked(prompt, session, at, text),
        subagents: Vec::new(),
    }
}

#[test]
fn a_prompt_is_a_card_until_its_answer_takes_it_over() {
    let mut store = FeedStore::new("studio".into());
    let mut first = page(1, 1, vec![conversing("A")], false);
    first.open = Some(vec![open_turn("p2", "S", 2_000, "Now add a test")]);
    store.apply(first);
    let keys =
        |store: &FeedStore| -> Vec<String> { store.cards().iter().map(super::Card::key).collect() };
    // The waiting prompt replaces the older entry for the same session.
    assert_eq!(keys(&store), ["open:p2"]);
    assert_eq!(store.selected_card().unwrap().key(), "open:p2");
    assert!(store.selected().is_none(), "no entry yet");

    // Its answer arrives with the same prompt: still one card, still selected.
    let mut answer = conversing("B");
    answer.finished_at = 3_000;
    answer.seq = Some(2);
    answer.prompt = Some(asked("p2", "S", 2_000, "Now add a test"));
    let mut second = page(1, 2, vec![answer], false);
    second.open = Some(Vec::new());
    store.apply(second);
    assert_eq!(keys(&store), ["B"]);
    assert_eq!(store.selected().unwrap().id, "B");
}

#[test]
fn this_machines_answer_not_yet_uploaded_borrows_its_prompt() {
    let mut store = FeedStore::new("studio".into());
    let mut pending = conversing("L");
    pending.seq = None;
    pending.finished_at = 5_000;
    let mut read = page(1, 1, vec![pending], false);
    read.open = Some(vec![open_turn("p1", "S", 4_000, "Fix the parser")]);
    store.apply(read);
    let cards = store.cards();
    assert_eq!(cards.len(), 1, "the prompt's card is the answer's");
    assert_eq!(cards[0].prompt().unwrap().text, "Fix the parser");
}

#[tokio::test]
async fn cards_show_the_prompt_then_the_answer_or_that_it_is_coming() {
    let (mut h, account) = feed_harness(FakeAccount::with_feed(), SessionLayout::Tabs);
    let mut done = conversing("A");
    done.prompt = Some(asked("p1", "S", 500, "Fix the flaky parser test"));
    let mut read = page(1, 1, vec![done], false);
    read.open = Some(vec![open_turn("p2", "T", 2_000, "Now the docs")]);
    account.queue_feed(read);
    show_feed(&mut h).await;
    tick(&mut h, Duration::from_secs(3));
    let text = screen(&mut h);
    // Card 1: the waiting prompt card shows its prompt and that the agent is working.
    assert!(
        text.contains("Unread 2") && text.contains("1 / 2"),
        "{text}"
    );
    assert!(
        text.contains("PROMPT") && text.contains("Now the docs"),
        "{text}"
    );
    assert!(text.contains("working…"), "{text}");
    assert!(text.contains("agent is working on a reply"), "{text}");
    assert!(!text.to_lowercase().contains("waiting for"), "{text}");
    assert!(h.app.feed.working());
    // Card 2: the finished turn card shows its prompt then the answer.
    h.press(KeyCode::Right).await;
    let second = screen(&mut h);
    assert!(
        second.contains("2 / 2")
            && second.contains("Fix the flaky parser test")
            && second.contains("Reply A"),
        "{second}"
    );
}

#[test]
fn a_waiting_prompt_replies_to_its_chats_newest_entry_else_to_its_session() {
    use super::{Card, ReplyTo};
    let reply_to = |store: &FeedStore, key: &str| {
        let card = store
            .cards()
            .into_iter()
            .find(|card| card.key() == key)
            .unwrap_or_else(|| panic!("no card {key}"));
        store.reply_to(card)
    };
    let to_session = |session: &str| ReplyTo::Session {
        machine: "studio".into(),
        session: session.into(),
    };

    // A prompt waiting in the chat of the session's newest entry: the reply
    // goes to that entry, so its thread goes on; the entry itself, no longer
    // the session's newest, takes none.
    let mut store = FeedStore::new("studio".into());
    let older = conversing("A");
    let mut read = page(1, 1, vec![older.clone()], false);
    read.open = Some(vec![open_turn("p2", "S", 2_000, "Now add a test")]);
    store.apply(read);
    assert_eq!(
        reply_to(&store, "open:p2"),
        Some(ReplyTo::Entry("A".into()))
    );
    assert_eq!(store.reply_to(Card::Entry(&older)), None);

    // In a new chat, or a session with no entry yet: the session itself.
    let mut store = FeedStore::new("studio".into());
    let mut fresh_chat = open_turn("p3", "S", 2_000, "Start on the parser");
    fresh_chat.conversation_id = "new".into();
    let mut read = page(1, 1, vec![conversing("A")], false);
    read.open = Some(vec![fresh_chat, open_turn("p4", "T", 2_500, "Hello")]);
    store.apply(read);
    assert_eq!(reply_to(&store, "open:p3"), Some(to_session("S")));
    assert_eq!(reply_to(&store, "open:p4"), Some(to_session("T")));

    // The session's newest entry not uploaded yet: rakumux.com doesn't know
    // it, so the session itself.
    let mut store = FeedStore::new("studio".into());
    let mut pending = conversing("L");
    pending.seq = None;
    pending.finished_at = 1_500;
    let mut read = page(1, 1, vec![pending], false);
    read.open = Some(vec![open_turn("p5", "S", 2_000, "And the docs")]);
    store.apply(read);
    assert_eq!(reply_to(&store, "open:p5"), Some(to_session("S")));

    // A prompt older than the session's newest entry (in another chat) isn't
    // the session's newest card: the entry takes the reply.
    let mut store = FeedStore::new("studio".into());
    let mut newer = conversing("B");
    newer.finished_at = 3_000;
    newer.seq = Some(2);
    let mut other_chat = open_turn("p6", "S", 2_000, "Old question");
    other_chat.conversation_id = "other".into();
    let mut read = page(1, 1, vec![newer], false);
    read.open = Some(vec![other_chat.clone()]);
    store.apply(read);
    assert_eq!(store.reply_to(Card::Open(&other_chat)), None);
    assert_eq!(reply_to(&store, "B"), Some(ReplyTo::Entry("B".into())));
    assert!(matches!(store.cards()[0], Card::Entry(_)));
}

#[tokio::test]
async fn r_on_a_working_card_replies_to_its_chat_or_writes_to_its_session() {
    let (mut h, account) = feed_harness(FakeAccount::with_feed(), SessionLayout::Tabs);
    let mut read = page(1, 1, vec![conversing("A")], false);
    read.open = Some(vec![open_turn("p2", "S", 2_000, "Now add a test")]);
    account.queue_feed(read);
    show_feed(&mut h).await;
    tick(&mut h, Duration::from_secs(3));
    // The waiting prompt is the session's newest card: it has the reply bar.
    let rendered = screen(&mut h);
    assert!(rendered.contains("Reply to this message… (r)") && rendered.contains("↑"));
    assert!(h.app.hits.iter().any(|(_, hit)| *hit == Hit::FeedReply));
    // In the entry's chat: the reply goes to the entry.
    h.press(KeyCode::Char('r')).await;
    let AppMode::FeedReply(dialog) = &h.app.mode else {
        panic!("no reply box");
    };
    assert_eq!(dialog.answering, "Now add a test");
    h.type_text("Use the fixtures").await;
    h.press(KeyCode::Enter).await;
    h.app.process_pending();
    assert_eq!(
        *account.replies_written.lock().unwrap(),
        [("A".to_owned(), "Use the fixtures".to_owned())]
    );
    assert!(account.messages_written.lock().unwrap().is_empty());
    assert!(matches!(h.app.mode, AppMode::Normal));

    // A new prompt in a new chat replaces the old read card in Unread and sends a session message.
    let mut fresh_chat = open_turn("p3", "S", 4_000, "Start on the parser");
    fresh_chat.conversation_id = "new".into();
    let mut read = page(1, 2, Vec::new(), false);
    read.open = Some(vec![fresh_chat]);
    account.queue_feed(read);
    tick(&mut h, Duration::from_secs(6));
    assert_eq!(h.app.feed.selected_card().unwrap().key(), "open:p3");
    h.press(KeyCode::Char('r')).await;
    h.type_text("Only the lexer").await;
    h.press(KeyCode::Enter).await;
    h.app.process_pending();
    assert_eq!(
        *account.messages_written.lock().unwrap(),
        [(
            "studio".to_owned(),
            "S".to_owned(),
            "Only the lexer".to_owned()
        )]
    );
    assert_eq!(account.replies_written.lock().unwrap().len(), 1);
    assert!(matches!(h.app.mode, AppMode::Normal));
    let status = h.app.status().unwrap_or_default().to_owned();
    assert!(status.contains("Sent"), "{status}");
}

#[test]
fn the_services_name_for_this_machine_replaces_the_hostname() {
    let mut store = FeedStore::new("studio".into());
    store.apply(page(1, 1, vec![], false));
    assert_eq!(store.machine(), "studio", "an older service names none");
    store.apply(FeedPage {
        machine: Some("studio-6m8b".into()),
        ..page(1, 2, vec![], false)
    });
    assert_eq!(store.machine(), "studio-6m8b");
}

/// The active Catchup card has a rounded accent border while focused and
/// steps cleanly between cards with `←`/`→`.
#[tokio::test]
async fn the_selected_card_is_drawn_heavy_all_round() {
    let (mut h, account) = feed_harness(FakeAccount::with_feed(), SessionLayout::Sidebar);
    let entries = (1..=3)
        .map(|n| {
            entry(
                &format!("E{n}"),
                &format!("S{n}"),
                1_000 * n,
                Some(n as u64),
            )
        })
        .collect();
    account.queue_feed(page(1, 1, entries, false));
    h.app.resize(160, 48);
    show_feed(&mut h).await;
    tick(&mut h, Duration::from_millis(10));
    let lines = feed_lines(&mut h);
    assert!(
        lines[0].contains("Unread 3") && lines[0].contains("1 / 3"),
        "{lines:#?}"
    );
    assert!(
        lines.iter().any(|l| l.contains('╭') && l.contains('╮')),
        "{lines:#?}"
    );
    assert!(lines.iter().any(|l| l.contains("Reply E3")), "{lines:#?}");
    let area = h.app.area;
    let mut terminal =
        ratatui::Terminal::new(ratatui::backend::TestBackend::new(area.width, area.height))
            .unwrap();
    terminal.draw(|f| crate::ui::draw(f, &mut h.app)).unwrap();
    let body = h.app.left_panel_body().unwrap();
    let border_row = lines.iter().position(|l| l.contains('╭')).unwrap();
    let border_col = lines[border_row].chars().position(|c| c == '╭').unwrap();
    let cell = terminal
        .backend()
        .buffer()
        .get(body.x + border_col as u16, body.y + border_row as u16)
        .clone();
    assert_eq!(cell.fg, crate::theme::palette().accent_primary);
    // Right arrow steps to card 2 / 3.
    h.press(KeyCode::Right).await;
    let next = feed_lines(&mut h);
    assert!(next[0].contains("2 / 3"), "{next:#?}");
    assert!(next.iter().any(|l| l.contains("Reply E2")), "{next:#?}");
}

/// The card body has a scrollbar (`▐`) once a message overflows the card;
/// none while it fits.
#[tokio::test]
async fn the_inbox_has_a_scrollbar_when_its_cards_overflow() {
    let (mut h, account) = feed_harness(FakeAccount::with_feed(), SessionLayout::Sidebar);
    account.queue_feed(page(1, 1, vec![entry("E1", "A", 1_000, Some(1))], false));
    h.app.resize(160, 24);
    show_feed(&mut h).await;
    tick(&mut h, Duration::from_millis(10));
    let lines = feed_lines(&mut h);
    assert!(!lines.iter().any(|l| l.contains('▐')), "{lines:#?}");

    let mut long = entry("L", "A", 100_000, Some(41));
    long.text = (1..=80)
        .map(|n| format!("Line {n} of the answer."))
        .collect::<Vec<_>>()
        .join("\n\n");
    account.queue_feed(page(2, 1, vec![long], false));
    tick(&mut h, Duration::from_secs(3));
    let lines = feed_lines(&mut h);
    let bottom_thumb = lines
        .iter()
        .rposition(|l| l.contains('▐'))
        .unwrap_or_else(|| panic!("expected scrollbar thumb:\n{lines:#?}"));
    for _ in 0..400 {
        h.press(KeyCode::Up).await;
    }
    let scrolled = feed_lines(&mut h);
    let top_thumb = scrolled
        .iter()
        .position(|l| l.contains('▐'))
        .unwrap_or_else(|| panic!("expected scrolled thumb:\n{scrolled:#?}"));
    assert!(bottom_thumb > top_thumb, "{bottom_thumb} -> {top_thumb}");
}

#[test]
fn a_scrollbar_thumb_covers_the_share_shown() {
    use crate::components::feed::scroll_thumb;
    assert_eq!(scroll_thumb(20, 0, 5, 5), None);
    assert_eq!(scroll_thumb(20, 0, 0, 0), None);
    assert_eq!(scroll_thumb(20, 0, 5, 10), Some((0, 10)));
    assert_eq!(scroll_thumb(20, 5, 5, 10), Some((10, 20)));
    // Off the top and the bottom while neither end shows.
    assert_eq!(scroll_thumb(20, 1, 1, 100), Some((1, 2)));
    assert_eq!(scroll_thumb(20, 98, 1, 100), Some((18, 19)));
    // At least a row.
    assert_eq!(scroll_thumb(10, 0, 1, 500), Some((0, 1)));
    assert_eq!(scroll_thumb(10, 499, 1, 500), Some((9, 10)));
}

/// The feed's lines from its left edge, each row's end trimmed.
fn feed_lines(h: &mut Harness) -> Vec<String> {
    let area = h.app.area;
    let backend = ratatui::backend::TestBackend::new(area.width, area.height);
    let mut terminal = ratatui::Terminal::new(backend).unwrap();
    terminal.draw(|f| crate::ui::draw(f, &mut h.app)).unwrap();
    let feed = h.app.left_panel_body().unwrap();
    let buffer = terminal.backend().buffer();
    (feed.y..feed.bottom())
        .map(|y| {
            (feed.x..feed.right())
                .map(|x| buffer.get(x, y).symbol().to_string())
                .collect::<String>()
                .trim_end()
                .to_string()
        })
        .collect()
}

#[tokio::test]
async fn cards_show_ten_lines_of_an_answer_and_expand_to_show_all_they_say() {
    let mut here = view("B", "docs", 10);
    here.git = crate::app::testing::on_branch("paper-links");
    if let Some(git) = here.git.as_mut() {
        git.repo = Some("focal-md".into());
    }
    let fake = FakeApi::new(vec![
        view("A", "api", 20),
        here,
        remote_peer_view("elsewhere", "nightly", "lab", 5),
    ]);
    let dir = tempfile::tempdir().unwrap();
    let account = Arc::new(FakeAccount::with_feed());
    let mut options = options(&fake, scope(), &dir);
    options.account = account.clone();
    options.settings.sessions.sidebar_width = Some(70);
    let mut h = start(options, fake, dir);
    let mut long = entry("L", "B", 2_000, Some(2));
    long.session_name = "docs".into();
    long.branch = Some("paper-links".into());
    long.text = (1..=20)
        .map(|n| format!("Line {n} of the answer."))
        .collect::<Vec<_>>()
        .join("\n\n");
    let mut short = entry("S", "elsewhere", 1_000, Some(1));
    short.machine = "lab".into();
    short.session_name = "nightly".into();
    short.branch = Some("main".into());
    let mut first = page(1, 2, vec![long, short], false);
    first.machine = Some("studio".into());
    account.queue_feed(first);
    h.app.resize(240, 60);
    show_feed(&mut h).await;
    tick(&mut h, Duration::from_millis(10));

    let lines = feed_lines(&mut h);
    assert!(
        lines[0].contains("Unread 2") && lines[0].contains("1 / 2"),
        "{lines:#?}"
    );
    assert!(
        lines
            .iter()
            .any(|line| line.contains("claude · repo · focal-md ⎇ paper-links")),
        "{lines:#?}"
    );
    assert!(
        lines
            .iter()
            .any(|line| line.contains("Line 1 of the answer.")),
        "{lines:#?}"
    );
    assert!(
        lines
            .iter()
            .any(|line| line.contains("Line 20 of the answer.")),
        "{lines:#?}"
    );
    assert!(
        lines
            .iter()
            .any(|line| line.contains("Keep unread") && line.contains("Read (d)")),
        "{lines:#?}"
    );

    // Clicking Keep unread advances to card 2 (`nightly`), keeping card 1 unread.
    let keep = target(&mut h, Hit::FeedKeepUnread);
    click_at(&mut h, keep.x + 1, keep.y);
    let second = feed_lines(&mut h);
    assert!(
        second[0].contains("Unread 2") && second[0].contains("2 / 2"),
        "{second:#?}"
    );
    assert!(
        second.iter().any(|line| line.contains("nightly")),
        "{second:#?}"
    );
    assert!(
        second.iter().any(|line| line.contains("Reply S")),
        "{second:#?}"
    );
}

#[tokio::test]
async fn catchup_shows_each_request_before_turns_and_opens_the_asking_session() {
    use super::Card;
    use session_core::api::SessionEvent;
    use session_core::model::{Lifecycle, QuestionPreview};

    let mut asking = view("B", "build", 10);
    asking.lifecycle = Lifecycle::Working;
    asking.terminal.as_mut().unwrap().questions = ["Which machine?", "Which folder?"]
        .iter()
        .enumerate()
        .map(|(index, question)| QuestionPreview {
            call_id: "call".into(),
            index,
            question: question.to_string(),
            asynchronous: true,
        })
        .collect();
    let (mut h, account) = feed_harness_with(
        FakeAccount::with_feed(),
        SessionLayout::Sidebar,
        vec![view("A", "another", 12), asking.clone()],
    );
    account.queue_feed(page(
        1,
        1,
        vec![
            entry("EB", "B", 2_000, Some(2)),
            entry("EA", "A", 1_000, Some(1)),
        ],
        false,
    ));
    show_feed(&mut h).await;
    assert_eq!(h.app.feed.unread_count(), 3);
    let cards = h.app.feed.cards();
    assert!(matches!(cards[0], Card::Request(q) if q.question == "Which machine?"));
    assert!(matches!(cards[1], Card::Request(q) if q.question == "Which folder?"));
    assert_eq!(cards[2].key(), "EA");
    assert_ne!(cards[0].key(), cards[1].key());
    assert!(h.app.feed.reply_to(cards[0]).is_none());
    assert_eq!(h.app.feed.scroll, usize::MAX);
    h.press(KeyCode::Char('d')).await;
    assert_eq!(h.app.feed.unread_count(), 2);
    assert_eq!(h.app.feed.read_count(), 1);
    draw(&mut h);
    h.press(KeyCode::Enter).await;
    assert_eq!(h.selected().as_deref(), Some("B"));
    assert_eq!(h.app.focus, Focus::Session);
    // Just visiting doesn't resolve an item. An update from the daemon does.
    assert_eq!(h.app.feed.unread_count(), 2);
    asking.terminal.as_mut().unwrap().questions.pop();
    h.event(
        "B",
        SessionEvent::Updated {
            session: asking.clone(),
        },
    );
    assert_eq!(h.app.feed.unread_count(), 1);
    assert_eq!(h.app.feed.read_count(), 1);
    asking.terminal.as_mut().unwrap().questions.clear();
    h.event("B", SessionEvent::Updated { session: asking });
    assert_eq!(
        h.app
            .feed
            .latest_cards()
            .iter()
            .map(Card::key)
            .collect::<Vec<_>>(),
        ["EB", "EA"]
    );
}

#[tokio::test]
async fn catchup_offers_the_blocking_choice_without_an_entry_or_inline_send() {
    use super::Card;
    use session_core::api::SessionEvent;
    use session_core::model::{ChoicePrompt, Lifecycle};

    let mut asking = view("A", "approval", 10);
    asking.lifecycle = Lifecycle::Blocked;
    asking.terminal.as_mut().unwrap().choice = Some(ChoicePrompt {
        key: "allow".into(),
        title: Some("Bash".into()),
        detail: Some("npm test".into()),
        question: "Proceed?".into(),
        options: Vec::new(),
    });
    let mut private = asking.clone();
    private.private = true;
    private.id = session_core::ids::SessionId::from_string("PRIVATE");
    let (mut h, account) = feed_harness_with(
        FakeAccount::with_feed(),
        SessionLayout::Sidebar,
        vec![asking.clone(), private],
    );
    account.queue_feed(page(1, 1, Vec::new(), false));
    show_feed(&mut h).await;
    assert_eq!(h.app.feed.unread_count(), 1);
    assert!(
        matches!(h.app.feed.selected_card(), Some(Card::Request(q)) if q.question == "Proceed?" && q.detail.as_deref() == Some("npm test"))
    );
    draw(&mut h);
    assert!(!h.app.hits.iter().any(|(_, hit)| *hit == Hit::FeedReply));
    asking
        .terminal
        .as_mut()
        .unwrap()
        .questions
        .push(session_core::model::QuestionPreview {
            call_id: "earlier".into(),
            index: 0,
            question: "Which branch?".into(),
            asynchronous: true,
        });
    h.event(
        "A",
        SessionEvent::Updated {
            session: asking.clone(),
        },
    );
    assert_eq!(h.app.feed.unread_count(), 2);
    asking.terminal.as_mut().unwrap().questions.clear();
    asking.terminal.as_mut().unwrap().choice = None;
    h.event(
        "A",
        SessionEvent::Updated {
            session: asking.clone(),
        },
    );
    assert!(
        matches!(h.app.feed.selected_card(), Some(Card::Request(q)) if q.question.contains("terminal"))
    );
    asking.lifecycle = Lifecycle::Working;
    h.event("A", SessionEvent::Updated { session: asking });
    assert_eq!(h.app.feed.unread_count(), 0);
}

fn seed_reply_suggestion(h: &mut Harness, suggestion: &str, request: &str) {
    let AppMode::FeedReply(dialog) = &mut h.app.mode else {
        panic!("no reply box");
    };
    assert!(dialog.input.value().is_empty());
    dialog.suggestion = Some(suggestion.into());
    dialog.suggestion_request = Some(request.into());
}

#[tokio::test]
async fn space_accepts_a_reply_suggestion_without_submitting_and_stays_editable() {
    let (mut h, account) = feed_harness(FakeAccount::with_feed(), SessionLayout::Tabs);
    account.queue_feed(page(1, 1, vec![conversing("A")], false));
    show_feed(&mut h).await;
    tick(&mut h, Duration::from_secs(3));
    h.press(KeyCode::Char('r')).await;
    seed_reply_suggestion(&mut h, "Draft the reply", "request-1");

    h.press(KeyCode::Char(' ')).await;
    let AppMode::FeedReply(dialog) = &h.app.mode else {
        panic!("Space submitted instead of accepting the suggestion");
    };
    assert_eq!(dialog.input.value(), "Draft the reply");
    assert!(account.replies_written.lock().unwrap().is_empty());

    h.type_text(" edited").await;
    let AppMode::FeedReply(dialog) = &h.app.mode else {
        panic!("typing after accepting closed the dialog");
    };
    assert_eq!(dialog.input.value(), "Draft the reply edited");

    account.reply_answers.lock().unwrap().push_back(ReplyWrite {
        status: ReplyWriteStatus::Sent,
        reply: Some(written("R1", "A", "A", 2_000, ReplyStatus::Pending)),
    });
    h.press(KeyCode::Enter).await;
    h.app.process_pending();
    assert!(matches!(h.app.mode, AppMode::Normal));
    assert_eq!(
        *account.replies_written.lock().unwrap(),
        [("A".to_owned(), "Draft the reply edited".to_owned())]
    );
}

#[tokio::test]
async fn typing_or_pasting_clears_a_reply_suggestion_and_pending_request() {
    let (mut h, account) = feed_harness(FakeAccount::with_feed(), SessionLayout::Tabs);
    account.queue_feed(page(1, 1, vec![conversing("A")], false));
    show_feed(&mut h).await;
    tick(&mut h, Duration::from_secs(3));

    h.press(KeyCode::Char('r')).await;
    seed_reply_suggestion(&mut h, "Suggested reply", "request-2");
    h.type_text("hello world").await;
    let AppMode::FeedReply(dialog) = &h.app.mode else {
        panic!("typing closed the reply dialog");
    };
    assert_eq!(dialog.input.value(), "hello world");
    assert!(dialog.suggestion.is_none());
    assert!(dialog.suggestion_request.is_none());
    h.press(KeyCode::Esc).await;
    assert!(matches!(h.app.mode, AppMode::Normal));

    h.press(KeyCode::Char('r')).await;
    seed_reply_suggestion(&mut h, "Suggested reply", "request-3");
    h.app.handle_paste("pasted words");
    let AppMode::FeedReply(dialog) = &h.app.mode else {
        panic!("paste closed the reply dialog");
    };
    assert_eq!(dialog.input.value(), "pasted words");
    assert!(dialog.suggestion.is_none());
    assert!(dialog.suggestion_request.is_none());
}

#[tokio::test]
async fn a_configured_reply_suggestion_renders_and_space_accepts_it_editable() {
    let (mut h, account) = feed_harness(FakeAccount::with_feed(), SessionLayout::Tabs);
    account.queue_feed(page(1, 1, vec![conversing("A")], false));
    *account.feed_suggestion.lock().unwrap() = Some("Draft the reply".into());
    show_feed(&mut h).await;
    tick(&mut h, Duration::from_secs(3));

    h.press(KeyCode::Char('r')).await;
    h.app.process_pending();
    let AppMode::FeedReply(dialog) = &h.app.mode else {
        panic!("no reply box");
    };
    assert!(dialog.input.value().is_empty());
    let text = screen(&mut h);
    assert!(text.contains("Draft the reply"), "{text}");
    assert!(
        text.contains("Press Space to accept this suggestion."),
        "{text}"
    );

    h.press(KeyCode::Char(' ')).await;
    let AppMode::FeedReply(dialog) = &h.app.mode else {
        panic!("Space submitted instead of accepting the suggestion");
    };
    assert_eq!(dialog.input.value(), "Draft the reply");
    assert!(account.replies_written.lock().unwrap().is_empty());
    assert!(account.messages_written.lock().unwrap().is_empty());

    h.type_text(" edited").await;
    let AppMode::FeedReply(dialog) = &h.app.mode else {
        panic!("typing after accepting closed the dialog");
    };
    assert_eq!(dialog.input.value(), "Draft the reply edited");
    assert!(account.replies_written.lock().unwrap().is_empty());
    assert!(account.messages_written.lock().unwrap().is_empty());
}

#[tokio::test]
async fn an_open_turn_offers_no_reply_suggestion() {
    let (mut h, account) = feed_harness(FakeAccount::with_feed(), SessionLayout::Tabs);
    let mut read = page(1, 1, Vec::new(), false);
    read.open = Some(vec![open_turn("p2", "S", 2_000, "Now add a test")]);
    account.queue_feed(read);
    show_feed(&mut h).await;
    tick(&mut h, Duration::from_secs(3));
    h.press(KeyCode::Char('r')).await;
    let AppMode::FeedReply(dialog) = &h.app.mode else {
        panic!("no reply box");
    };
    assert!(dialog.suggestion.is_none());
    assert!(dialog.suggestion_request.is_none());
}

fn live_coding_session(
    lifecycle: session_core::model::Lifecycle,
) -> session_core::model::SessionView {
    let mut session = view("A", "api", 20);
    session.lifecycle = lifecycle;
    session.agent = Some(session_core::model::AgentInfo {
        kind: "claude-code".into(),
        agent_session_id: None,
        agent_session_path: None,
    });
    session.agent_turn = Some(session_core::model::AgentTurn {
        id: 1,
        messages: 2,
        conversation_id: Some("chat-1".into()),
    });
    session
}

fn live_feed_entry(session: &str, conversation: &str) -> FeedEntry {
    let mut entry = entry("E_live", session, 2_000, Some(1));
    entry.conversation_id = Some(conversation.into());
    entry
}

fn sync_feed_and_enter(h: &mut Harness, at: &mut u64) {
    *at += 11_000;
    tick(h, Duration::from_millis(*at));
    h.app
        .go_into(session_core::ids::SessionId::from_string("A"));
    h.app.process_pending();
    assert_eq!(h.app.focus, Focus::Session);
}

fn dwell_for_suggestion(h: &mut Harness, at: &mut u64) {
    *at += 100;
    tick(h, Duration::from_millis(*at));
    *at += 500;
    tick(h, Duration::from_millis(*at));
    *at += 100;
    tick(h, Duration::from_millis(*at));
}

#[tokio::test]
async fn live_idle_session_offers_f6_while_the_suggestion_is_visible() {
    let (mut h, account) = feed_harness_with(
        FakeAccount::with_feed(),
        SessionLayout::Sidebar,
        vec![live_coding_session(session_core::model::Lifecycle::Idle)],
    );
    *account.feed_suggestion.lock().unwrap() = Some("Draft the reply".into());
    let mut other = entry("E_other", "B", 3_000, Some(2));
    other.conversation_id = Some("other-chat".into());
    account.queue_feed(page(
        1,
        1,
        vec![live_feed_entry("A", "chat-1"), other],
        false,
    ));
    let mut at = 0;
    sync_feed_and_enter(&mut h, &mut at);
    assert_eq!(h.app.live_suggestion(), None, "not before the dwell");
    dwell_for_suggestion(&mut h, &mut at);
    assert_eq!(h.app.live_suggestion(), Some("Draft the reply"));
    let text = screen(&mut h);
    assert!(text.contains("Draft the reply"), "{text}");
    assert!(text.contains("F6"), "{text}");

    // While the suggestion is visible, a plain F6 opens the normal reply box
    // prefilled for the matching entry, without sending.
    h.press(KeyCode::F(6)).await;
    let AppMode::FeedReply(dialog) = &h.app.mode else {
        panic!("F6 did not open the reply box");
    };
    assert_eq!(dialog.input.value(), "Draft the reply");
    assert!(account.replies_written.lock().unwrap().is_empty());
    assert!(account.messages_written.lock().unwrap().is_empty());

    h.type_text(" edited").await;
    let AppMode::FeedReply(dialog) = &h.app.mode else {
        panic!("typing after F6 closed the reply box");
    };
    assert_eq!(dialog.input.value(), "Draft the reply edited");
    assert!(account.replies_written.lock().unwrap().is_empty());
    h.press(KeyCode::Enter).await;
    h.app.process_pending();
    assert!(matches!(h.app.mode, AppMode::Normal));
    assert_eq!(
        *account.replies_written.lock().unwrap(),
        [("E_live".to_owned(), "Draft the reply edited".to_owned())]
    );
    assert!(account.messages_written.lock().unwrap().is_empty());
}

#[tokio::test]
async fn live_done_session_offers_the_suggestion_and_space_forwards_and_dismisses_it() {
    let (mut h, account) = feed_harness_with(
        FakeAccount::with_feed(),
        SessionLayout::Sidebar,
        vec![live_coding_session(session_core::model::Lifecycle::Done)],
    );
    *account.feed_suggestion.lock().unwrap() = Some("Draft the reply".into());
    account.queue_feed(page(1, 1, vec![live_feed_entry("A", "chat-1")], false));
    let mut at = 0;
    sync_feed_and_enter(&mut h, &mut at);
    dwell_for_suggestion(&mut h, &mut at);
    assert_eq!(h.app.live_suggestion(), Some("Draft the reply"));

    // Ordinary Space still goes to the session's agent, never accepting the
    // suggestion, and dismisses it.
    let (attach, _) = h.last_attach();
    let _ = h.fake.outgoing(attach);
    h.press(KeyCode::Char(' ')).await;
    assert_eq!(h.app.live_suggestion(), None, "Space dismisses it");
    assert!(
        matches!(h.app.mode, AppMode::Normal),
        "Space opened a dialog"
    );
    assert!(
        !h.fake.outgoing(attach).is_empty(),
        "Space did not reach the session"
    );
    assert!(account.replies_written.lock().unwrap().is_empty());
    assert!(account.messages_written.lock().unwrap().is_empty());
}

#[tokio::test]
async fn working_and_other_conversation_sessions_get_no_live_suggestion() {
    use session_core::model::Lifecycle;
    for (lifecycle, entry_conversation) in [
        (Lifecycle::Working, "chat-1"),
        (Lifecycle::Idle, "other-chat"),
    ] {
        let (mut h, account) = feed_harness_with(
            FakeAccount::with_feed(),
            SessionLayout::Sidebar,
            vec![live_coding_session(lifecycle)],
        );
        *account.feed_suggestion.lock().unwrap() = Some("Draft the reply".into());
        account.queue_feed(page(
            1,
            1,
            vec![live_feed_entry("A", entry_conversation)],
            false,
        ));
        let mut at = 0;
        sync_feed_and_enter(&mut h, &mut at);
        dwell_for_suggestion(&mut h, &mut at);
        assert_eq!(
            h.app.live_suggestion(),
            None,
            "{lifecycle:?} with {entry_conversation}"
        );
        let text = screen(&mut h);
        assert!(!text.contains("Draft the reply"), "{text}");
        assert!(!text.contains("F6"), "{text}");
    }
}
