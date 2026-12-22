//! The feed on screen: the left column's Inbox (`app/left.rs` says where
//! that is and who has the keys). In the pane, Enter reads the
//! selected card's reply whole in the cards' place (Esc back), and Enter
//! there goes into its session when it runs here; the Feed tab of the Tabs
//! layout, wide enough, shows the cards and the selected reply side by side,
//! and Enter goes in.
//!
//! The service is asked for changes every 2 s while the feed is on screen,
//! and every 10 s otherwise while the account's feed is on (without
//! counting as showing it), so the footer's button and the Feed tab can
//! count the entries that arrived since it was last on screen. `r` writes
//! back to the selected entry (`reply.rs`).

use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use rakumux_sensagent::feed::{FeedOlder, FeedPage, FeedTurn};
use ratatui::layout::Rect;
use session_core::api::{ApiError, CAPABILITY_MACHINES};
use session_core::ids::SessionId;
use session_core::model::{MachineState, MachineView};

use super::{Card, CatchupFilter, WaitingRequest};
use crate::app::drawer::Panel;
use crate::app::grouping::Grouping;
use crate::app::left::LeftTab;
use crate::app::runtime::AppEvent;
use crate::app::types::{AccountStatus, Focus};
use crate::app::{App, DividerState};
use crate::layout::{self, PaneSizes};

/// How often the feed is asked for changes while it's shown.
const FEED_EVERY: Duration = Duration::from_secs(2);
/// How often otherwise, while the account's feed is on: to count
/// what's new.
pub(in crate::app) const FEED_HIDDEN_EVERY: Duration = Duration::from_secs(10);

impl App {
    /// The feed has Rakumux mode's keys.
    pub fn feed_has_keys(&self) -> bool {
        self.keys_panel() == Some(Panel::Feed)
    }

    /// The feed is on screen: the left column shows the Inbox (its cards, or
    /// a reply read whole).
    pub fn feed_shown(&self) -> bool {
        self.left_tab_shown(LeftTab::Inbox)
    }

    /// The cards, the line and the selected reply side by side: the Tabs
    /// layout's Inbox, wide enough (`layout::feed_tab_columns`).
    pub fn feed_columns(&self) -> Option<(Rect, Rect, Rect)> {
        if self.left_tab() != LeftTab::Inbox {
            return None;
        }
        let panel = self.screen().panel?;
        layout::feed_tab_columns(layout::left_panel_body(panel, true))
    }

    /// The selected reply is on screen whole: Catchup shows the active card directly.
    pub fn feed_reply_shown(&self) -> bool {
        self.feed_shown() && self.feed.selected_card().is_some()
    }

    /// `f`, the footer's Inbox button or Settings: the left column's Inbox
    /// with the keys, or back to the sessions while it has them.
    pub fn toggle_feed(&mut self) {
        self.record_feature(crate::usage::Feature::Inbox);
        self.toggle_left_tab(LeftTab::Inbox);
    }

    /// The feed's Esc: a reply read in the cards' place goes back to them,
    /// else the left column goes back to the sessions.
    pub fn feed_back(&mut self) {
        if self.feed.reading && self.feed_columns().is_none() {
            self.feed.reading = false;
        } else {
            self.show_sessions_tab();
        }
    }

    /// When the feed comes on screen or leaves it, what it holds is seen;
    /// coming on, it's asked for changes at once.
    fn note_feed_on_screen(&mut self, now: Instant) {
        let shown = self.feed_shown();
        if shown != self.feed_on_screen {
            self.feed_on_screen = shown;
            self.feed.mark_seen();
            if shown {
                self.feed.due = Some(now);
            }
        }
    }

    /// The line left of the docked drawer dragged to `column`: it takes
    /// the columns right of it, within what docks.
    pub(in crate::app) fn drag_feed_divider(&mut self, column: u16) {
        let wanted = self.area.right().saturating_sub(column.saturating_add(1));
        let sizes = PaneSizes {
            feed_cols: Some(wanted),
            ..self.pane_sizes()
        };
        let Some(width) = layout::docked_feed_width(self.area.width, self.session_layout(), sizes)
        else {
            return;
        };
        if Some(width) != self.settings.sessions.feed_width {
            self.settings.sessions.feed_width = Some(width);
            self.sync_terminal_size();
        }
    }

    /// Let go of the line left of the pane: its width is saved.
    pub(in crate::app) fn drop_feed_divider(&mut self) {
        self.feed_divider = DividerState::default();
        if let Err(error) = self.save_settings() {
            self.set_status(format!("rtop's width changed but not saved: {error}"));
        }
    }

    /// The account was checked: signed out, the feed is forgotten (but what
    /// was seen). With the feed on, the next tick starts keeping it, to count
    /// what's new.
    pub(in crate::app) fn on_feed_switch(&mut self) {
        if matches!(self.account, AccountStatus::SignedOut) {
            self.feed.clear();
        }
    }

    /// Signed in with the account's feed on.
    fn feed_switch_on(&self) -> bool {
        matches!(&self.account, AccountStatus::SignedIn(account) if account.feed == Some(true))
    }

    /// Entries that arrived since the feed was last on screen (none while
    /// it is, or while the switch is off and it isn't kept): what the
    /// footer's Feed button and the Feed tab count.
    pub fn feed_unseen(&self) -> usize {
        if self.feed_shown() || !self.feed_switch_on() {
            0
        } else {
            self.feed.unseen()
        }
    }

    /// The tick's feed work: note whether it's on screen, ask for changes
    /// when due (while it's shown, or while the switch is on, to count
    /// what's new), and for the selected reply's turn while it's read.
    pub(in crate::app) fn feed_timers(&mut self, now: Instant) {
        self.note_feed_on_screen(now);
        if self.feed_shown() {
            self.follow_turn();
        } else if !self.feed_switch_on() {
            return;
        }
        if self.feed.busy {
            return;
        }
        if self.feed.due.is_none_or(|due| now >= due) {
            self.read_feed(now);
        }
    }

    /// Ask for the selected reply's turn while it's on screen whole, unless
    /// one is being asked for.
    fn follow_turn(&mut self) {
        if self.feed_reply_shown() && !self.feed.turn_busy {
            self.read_turn();
        }
    }

    /// Ask for the selected reply's turn, or the rest of it.
    fn read_turn(&mut self) {
        let Some((entry, after)) = self.feed.turn_due() else {
            return;
        };
        self.feed.turn_asked(&entry);
        self.feed.turn_busy = true;
        let generation = self.feed.request_generation;
        let access = self.account_access.clone();
        self.exec.job(move || {
            let result = access.feed_turn(&entry, after);
            AppEvent::FeedTurn {
                generation,
                entry,
                appended: after.is_some(),
                result,
            }
        });
    }

    pub(in crate::app) fn on_feed_turn(
        &mut self,
        generation: u64,
        entry: String,
        appended: bool,
        result: Result<FeedTurn, String>,
    ) {
        if generation != self.feed.request_generation {
            return;
        }
        self.feed.turn_busy = false;
        let turn = result.unwrap_or_else(|_| {
            FeedTurn::failed(rakumux_sensagent::feed::FeedFailure::Unavailable(None))
        });
        self.feed.apply_turn(&entry, turn, appended);
        // The rest of it at once, or the turn selected meanwhile.
        self.follow_turn();
    }

    /// Ask for the changes since what's held; the service reads the cloud
    /// more often only while the feed is on screen.
    fn read_feed(&mut self, now: Instant) {
        let shown = self.feed_shown();
        let every = if shown { FEED_EVERY } else { FEED_HIDDEN_EVERY };
        self.feed.due = Some(now + every);
        self.feed.busy = true;
        let generation = self.feed.request_generation;
        let (after, held) = self.feed.cursor();
        let access = self.account_access.clone();
        self.exec.job(move || AppEvent::Feed {
            generation,
            result: access.feed(after, held, shown),
        });
    }

    pub(in crate::app) fn on_feed(&mut self, generation: u64, result: Result<FeedPage, String>) {
        if generation != self.feed.request_generation {
            return;
        }
        self.feed.busy = false;
        // A failure (the service restarting) keeps what's shown.
        let Ok(mut page) = result else { return };
        // rakumux.com says a newer release is out: offered at once.
        if let Some(release) = page.release.take() {
            self.release_known(release);
        }
        let more = self.feed.apply(page);
        self.sync_feed_open_sessions();
        if self.feed_shown() {
            // On screen: none of it is new.
            self.feed.mark_seen();
        }
        if more {
            self.read_feed(Instant::now());
        }
        self.maybe_load_older_feed();
        self.follow_turn();
    }

    /// Expand the visible Inbox page by 50 and fetch older entries from
    /// rakumux.com when selection approaches the end of the current page.
    fn maybe_load_older_feed(&mut self) {
        if let Some(before) = self.feed.page_more_if_needed() {
            self.read_feed_older(before);
        }
    }

    fn read_feed_older(&mut self, before: u64) {
        self.feed.older_busy = true;
        let generation = self.feed.request_generation;
        let access = self.account_access.clone();
        self.exec.job(move || AppEvent::FeedOlder {
            generation,
            result: access.feed_older(before),
        });
    }

    pub(in crate::app) fn on_feed_older(
        &mut self,
        generation: u64,
        result: Result<FeedOlder, String>,
    ) {
        if generation != self.feed.request_generation {
            return;
        }
        self.feed.older_busy = false;
        match result {
            Ok(page) => {
                self.feed.apply_older(page);
                if self.feed_shown() {
                    self.feed.mark_seen();
                }
            }
            Err(_) => {
                self.feed.older_failed = true;
            }
        }
    }

    /// Switch Catchup between `Unread` and `Read` decks.
    pub fn set_feed_filter(&mut self, filter: CatchupFilter) {
        self.feed.set_filter(filter);
        self.maybe_load_older_feed();
        self.follow_turn();
    }

    /// Toggle Catchup between `Unread` and `Read` decks.
    pub fn toggle_feed_filter(&mut self) {
        self.feed.toggle_filter();
        self.maybe_load_older_feed();
        self.follow_turn();
    }

    /// Keep unread CTA: in `Unread`, advance to next card keeping this one unread;
    /// in `Read`, move the card back to `Unread`.
    pub fn keep_unread_feed_card(&mut self) {
        self.feed.keep_unread_current();
        self.maybe_load_older_feed();
        self.follow_turn();
    }

    /// Read CTA: mark the current Catchup card as read.
    pub fn mark_read_feed_card(&mut self) {
        self.feed.mark_read_current();
        self.maybe_load_older_feed();
        self.follow_turn();
    }

    /// Rakumux mode keys while Catchup has them; `false` leaves the key to
    /// the list's handler (`f` among them).
    /// - `←`/`→` or `h`/`l`: previous / next card in the deck
    /// - `↑`/`↓` or `j`/`k`: scroll inside the active card
    /// - `Tab`: switch between `Unread` and `Read`
    /// - `u`: Keep unread (advance, or move back to Unread from Read)
    /// - `d` / `Space`: Mark as Read
    /// - `r`: Reply to this card
    /// - `Enter`: Open this card's session (all caught up: back to Status)
    /// - `Esc`: Back to Workspaces
    pub fn feed_key(&mut self, key: KeyEvent) -> bool {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let page = self.feed_page_rows();
        match key.code {
            KeyCode::Char('d') if ctrl => self.feed.scroll_by(page / 2),
            KeyCode::Char('u') if ctrl => self.feed.scroll_by(-(page / 2)),
            KeyCode::Char('e') if ctrl => self.feed.scroll_by(1),
            KeyCode::Char('y') if ctrl => self.feed.scroll_by(-1),
            KeyCode::PageDown => self.feed.scroll_by(page),
            KeyCode::PageUp => self.feed.scroll_by(-page),
            _ if ctrl => return false,
            KeyCode::Left | KeyCode::Char('h') => self.move_feed_selection(-1),
            KeyCode::Right | KeyCode::Char('l') => self.move_feed_selection(1),
            KeyCode::Up | KeyCode::Char('k') => self.feed.scroll_by(-1),
            KeyCode::Down | KeyCode::Char('j') => self.feed.scroll_by(1),
            KeyCode::Home => self.feed_to_top(),
            KeyCode::End | KeyCode::Char('G') => self.move_feed_selection(isize::MAX / 2),
            KeyCode::Char('g') => self.pending_key = Some('g'),
            KeyCode::Tab => self.toggle_feed_filter(),
            KeyCode::Char('u') => self.keep_unread_feed_card(),
            KeyCode::Char('d') | KeyCode::Char(' ') => self.mark_read_feed_card(),
            KeyCode::Enter | KeyCode::Char('i') if self.feed_caught_up() => {
                self.show_tab(Grouping::Status);
            }
            KeyCode::Enter | KeyCode::Char('i') => self.go_into_feed_session(),
            KeyCode::Char('r') => self.open_feed_reply(),
            KeyCode::Esc => self.feed_back(),
            KeyCode::Char(
                'p' | 's' | 'J' | 'K' | 'x' | 'z' | 'c' | '/' | '{' | '}' | 'e' | 'E' | 'W' | 'y',
            ) => {}
            _ => return false,
        }
        true
    }

    /// The Unread deck is empty though Catchup has cards: "You're all caught
    /// up", whose "Back to Status" Enter takes.
    pub fn feed_caught_up(&self) -> bool {
        self.feed.filter() == CatchupFilter::Unread
            && self.feed.cards().is_empty()
            && self.feed.total_latest_count() > 0
    }

    /// `gg` and Home while Catchup has the keys: scroll to the top of the card.
    pub fn feed_to_top(&mut self) {
        self.feed.scroll_to_top();
    }

    /// Select the card `delta` along (the newest first).
    pub fn move_feed_selection(&mut self, delta: isize) {
        if delta > 0 {
            self.feed.older_failed = false;
        }
        self.feed.move_selection(delta);
        self.maybe_load_older_feed();
        self.follow_turn();
    }

    /// Into the selected entry's session when it runs here (the list gets
    /// the keys back); otherwise say where it's from.
    pub fn go_into_feed_session(&mut self) {
        let Some((session, machine)) = self.feed.selected_card().map(|card| {
            (
                SessionId::from_string(card.session_id().to_owned()),
                card.machine().to_owned(),
            )
        }) else {
            return;
        };
        // In another workspace too: going in shows every session.
        if self.list.get_anywhere(&session).is_some() {
            self.go_into(session);
            return;
        }
        let place = if machine == self.feed.machine() {
            "It came from a session that's gone.".to_owned()
        } else {
            format!("It came from {machine}; its session runs there.")
        };
        self.set_status(place);
    }

    /// Keep stale peer prompts out of Catchup even when the session list is unchanged.
    pub(in crate::app) fn refresh_machines(&mut self) {
        self.machines_due = None;
        let Some(api) = self.api() else { return };
        if !api
            .daemon_capabilities()
            .is_some_and(|caps| caps.iter().any(|c| c == CAPABILITY_MACHINES))
        {
            self.online_peers.clear();
            return;
        }
        let generation = self.sync_generation;
        self.exec.job(move || AppEvent::Machines {
            generation,
            result: api.machines(),
        });
    }

    pub(in crate::app) fn machine_timers(&mut self, now: Instant) {
        if self.machines_due.is_some_and(|due| now >= due) {
            self.refresh_machines();
        }
    }

    pub(in crate::app) fn on_machines(&mut self, result: Result<Vec<MachineView>, ApiError>) {
        self.machines_due = Some(Instant::now() + Duration::from_secs(10));
        let Ok(machines) = result else { return };
        if machines.iter().any(|m| m.state == MachineState::Connecting) {
            self.machines_due = Some(Instant::now() + Duration::from_secs(1));
        }
        self.online_peers = machines
            .into_iter()
            .filter(|m| m.state == MachineState::Connected)
            .map(|m| m.id)
            .collect();
    }

    /// Catchup skips routine heartbeat turns. A live agent waiting on the
    /// user needs attention even if a heartbeat started its session.
    pub fn sync_feed_open_sessions(&mut self) {
        let local_machine = self.feed.machine();
        let mut open = std::collections::HashSet::new();
        let mut requests = Vec::new();
        for session in self.list.every_session() {
            if session.status != session_core::model::SessionStatus::Live {
                continue;
            }
            let machine = session
                .machine
                .as_ref()
                .map_or(local_machine, |peer| peer.name.as_str());
            if session.run_session().is_none() {
                open.insert((machine.to_owned(), session.id.as_str().to_owned()));
            }
            let online = session
                .machine
                .as_ref()
                .is_none_or(|peer| self.online_peers.contains(&peer.id));
            if online && !session.private {
                WaitingRequest::collect(session, machine, &mut requests);
            }
        }
        self.feed.set_open_sessions(open);
        self.feed.set_requests(requests);
        self.mark_feed_session_read();
    }

    /// The session the user is in (session mode) is read: its Catchup cards move to Read.
    pub fn mark_feed_session_read(&mut self) {
        if self.focus != Focus::Session {
            return;
        }
        let Some(id) = self.detail.session_id() else {
            return;
        };
        let machine = self
            .list
            .get_anywhere(id)
            .and_then(|session| session.machine.as_ref())
            .map_or_else(|| self.feed.machine().to_owned(), |m| m.name.clone());
        let session_id = id.as_str().to_owned();
        self.feed.mark_session_read(&machine, &session_id);
    }

    /// The selected card's session when it runs here: what the footer
    /// names while the feed has the keys.
    pub fn feed_session(&self) -> Option<&session_core::model::SessionView> {
        let card = self.feed.selected_card()?;
        self.list
            .get_anywhere(&SessionId::from_string(card.session_id().to_owned()))
    }

    /// `card`'s session when it's this machine's and listed here: what its
    /// card reads the repository's name from (entries carry none).
    pub fn feed_card_session(&self, card: Card<'_>) -> Option<&session_core::model::SessionView> {
        if card.machine() != self.feed.machine() {
            return None;
        }
        self.list
            .get_anywhere(&SessionId::from_string(card.session_id().to_owned()))
    }

    /// The name of the workspace `card`'s session is in, when it's this
    /// machine's and listed here (entries carry none).
    pub fn feed_card_workspace(&self, card: Card<'_>) -> Option<&str> {
        let id = self.feed_card_session(card)?.id.clone();
        self.workspace_of(&id).map(|w| w.name.as_str())
    }

    /// Rows of the area the selected reply is read in, for paging.
    fn feed_page_rows(&self) -> isize {
        let area = self
            .feed_columns()
            .map(|(_, _, reply)| reply)
            .or_else(|| self.left_panel_body());
        area.map_or(20, |area| (area.height.saturating_sub(4) as isize).max(1))
    }
}
