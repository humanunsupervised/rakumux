//! The agent feed's state: what agents said when they finished a turn, on
//! this machine and the account's others, as the account service
//! (`crate::account::AccountAccess::feed`) hands it out. Entries are kept
//! newest first, with the selection, the scroll of the reply being read
//! and where the service's pages are up to, and the whole turns of the
//! entries read lately (`AccountAccess::feed_turn`), and the replies written
//! back to entries (`AccountAccess::feed_reply`, `r`), which with the entries
//! that answer them make threads, and which entries were on screen, to count
//! the new ones. Nothing here draws or knows where it's shown: `pane.rs`
//! puts it on screen, and `components/feed.rs` draws it into any area.

mod pane;
mod reply;
#[cfg(test)]
mod tests;

use std::cell::Cell;
use std::cmp::Reverse;
use std::collections::{HashSet, VecDeque};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use rakumux_sensagent::feed::{
    FeedEntry, FeedOlder, FeedPage, FeedPrompt, FeedReply, FeedStatus, FeedTurn, FeedTurnStatus,
    OpenTurn, ReplyStatus,
};
use session_core::api::TranscriptMessage;

/// Entries kept by default, newest first (the service caches as many).
pub const MAX_ENTRIES: usize = 500;
/// Items shown in the Inbox by default, and added per infinite-scroll page.
pub const PAGE_SIZE: usize = 50;
/// Start paging the next [`PAGE_SIZE`] when selection is within this many
/// cards of the bottom of the current page.
const LOAD_AHEAD: usize = 10;
/// Hard ceiling on entries kept in memory while infinite-scrolling deep history.
const MAX_LOADED_ENTRIES: usize = 5_000;
/// Whole turns kept, the most recently read.
const MAX_TURNS: usize = 20;
/// The most messages of one turn held (its start).
const MAX_TURN_MESSAGES: usize = 2000;
/// Replies kept (the service keeps as many).
const MAX_REPLIES: usize = 500;

/// One step of a thread: an entry (an agent's finished turn) or a reply
/// written back to one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThreadItem<'a> {
    Entry(&'a FeedEntry),
    Reply(&'a FeedReply),
}

/// An entry's whole turn, as far as it was read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TurnState {
    /// Asked for, nothing back yet.
    Loading,
    /// Its messages so far, in order; `next` while more are to come.
    Ready {
        messages: Vec<TranscriptMessage>,
        next: Option<u64>,
    },
    /// It couldn't be read; the reply alone is shown.
    Unavailable,
}

/// A live question or permission prompt, derived locally from the daemon.
/// It can precede the very first feed entry and never goes into the reply queue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WaitingRequest {
    key: String,
    machine: String,
    session_id: String,
    session_name: String,
    agent: String,
    pub at: i64,
    pub question: String,
    pub detail: Option<String>,
}

impl WaitingRequest {
    fn collect(session: &session_core::model::SessionView, machine: &str, out: &mut Vec<Self>) {
        let blocked = session.lifecycle == session_core::model::Lifecycle::Blocked;
        let Some(terminal) = session.terminal.as_ref() else {
            return;
        };
        let chat = session
            .agent_turn
            .as_ref()
            .and_then(|turn| turn.conversation_id.as_deref())
            .unwrap_or_default();
        let mut add = |key: String, question: &str, detail: Option<&str>| {
            out.push(Self {
                key: format!("request:{}:{chat}:{key}", session.id),
                machine: machine.to_owned(),
                session_id: session.id.to_string(),
                session_name: session.name.clone(),
                agent: session
                    .agent
                    .as_ref()
                    .map(|a| a.kind.clone())
                    .or_else(|| terminal.foreground_process.clone())
                    .unwrap_or_default(),
                at: session.last_message_at.unwrap_or(session.last_active_at),
                question: plain(question),
                detail: detail.map(plain),
            });
        };
        if let Some(choice) = terminal.choice.as_ref().filter(|_| blocked) {
            add(
                format!("choice:{}", choice.key),
                &choice.question,
                choice.detail.as_deref().or(choice.title.as_deref()),
            );
        } else if blocked && terminal.questions.iter().all(|q| q.asynchronous) {
            let turn = session.agent_turn.as_ref().map_or(0, |turn| turn.id);
            add(
                format!("terminal:{turn}"),
                "Review the prompt in the terminal.",
                None,
            );
        }
        for q in &terminal.questions {
            add(
                format!("question:{}:{}", q.call_id, q.index),
                &q.question,
                None,
            );
        }
    }
}

/// One card of the feed: a finished turn (its prompt, when known, and its
/// answer), or a prompt still waiting for its answer. A prompt's card
/// becomes its answer's when that arrives.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Card<'a> {
    Request(&'a WaitingRequest),
    Entry(&'a FeedEntry),
    Open(&'a OpenTurn),
}

impl<'a> Card<'a> {
    /// What the selection holds: an entry's id, or an open prompt's.
    pub fn key(&self) -> String {
        match self {
            Card::Entry(entry) => entry.id.clone(),
            Card::Open(open) => format!("open:{}", open.prompt.id),
            Card::Request(request) => request.key.clone(),
        }
    }

    /// When it last changed: its turn finished, or its prompt was sent (an
    /// open one of unknown time counts as now).
    pub fn at(&self) -> i64 {
        match self {
            Card::Entry(entry) => entry.finished_at,
            Card::Open(open) => open.prompt.at.unwrap_or(i64::MAX),
            Card::Request(request) => request.at.saturating_mul(1000),
        }
    }

    pub fn entry(&self) -> Option<&'a FeedEntry> {
        match self {
            Card::Entry(entry) => Some(entry),
            Card::Open(_) | Card::Request(_) => None,
        }
    }

    pub fn prompt(&self) -> Option<&'a FeedPrompt> {
        match self {
            Card::Entry(entry) => entry.prompt.as_ref(),
            Card::Open(open) => Some(&open.prompt),
            Card::Request(_) => None,
        }
    }

    pub fn machine(&self) -> &'a str {
        match self {
            Card::Entry(entry) => &entry.machine,
            Card::Open(open) => &open.machine,
            Card::Request(request) => &request.machine,
        }
    }

    pub fn session_id(&self) -> &'a str {
        match self {
            Card::Entry(entry) => &entry.session_id,
            Card::Open(open) => &open.session_id,
            Card::Request(request) => &request.session_id,
        }
    }

    pub fn session_name(&self) -> &'a str {
        match self {
            Card::Entry(entry) => &entry.session_name,
            Card::Open(open) => &open.session_name,
            Card::Request(request) => &request.session_name,
        }
    }

    pub fn agent(&self) -> &'a str {
        match self {
            Card::Entry(entry) => &entry.agent,
            Card::Open(open) => &open.agent,
            Card::Request(request) => &request.agent,
        }
    }

    /// Its session's folder name.
    pub fn folder(&self) -> Option<&'a str> {
        match self {
            Card::Entry(entry) => entry.folder.as_deref(),
            Card::Open(open) => open.folder.as_deref(),
            Card::Request(_) => None,
        }
    }

    /// The branch its agent worked on.
    pub fn branch(&self) -> Option<&'a str> {
        match self {
            Card::Entry(entry) => entry.branch.as_deref(),
            Card::Open(open) => open.branch.as_deref(),
            Card::Request(_) => None,
        }
    }
}

/// Where a reply written in the feed goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReplyTo {
    /// A feed entry (its id): the reply joins its thread.
    Entry(String),
    /// A session itself on its machine, a session message: typed in once an
    /// agent there waits for input, whatever chat it shows.
    Session { machine: String, session: String },
}

/// Whether `entry` answers `open`: it names the same prompt, or it finished
/// in the same chat after the prompt was sent.
fn answers(entry: &FeedEntry, open: &OpenTurn) -> bool {
    if let Some(prompt) = &entry.prompt {
        return prompt.id == open.prompt.id;
    }
    entry.machine == open.machine
        && entry.session_id == open.session_id
        && entry.conversation_id.as_deref() == Some(open.conversation_id.as_str())
        && open.prompt.at.is_some_and(|at| entry.finished_at >= at)
}

/// Where a feed entry is up to, as its card says at the right of its top
/// border (rakumux.com's Feed says the same words).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryStatus {
    /// A prompt whose answer hasn't come yet.
    Working,
    /// This machine's, not uploaded yet.
    Sending,
    /// The agent finished its turn and nobody wrote back.
    Done,
    /// The newest reply written back to it is waiting to be typed in.
    ReplyWaiting,
    /// It was typed into the session; no answer yet.
    ReplyTypedIn,
    /// The agent answered it.
    Answered,
    /// It failed or expired.
    ReplyNotSent,
}

/// Which Catchup deck is shown: unread cards or read cards.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CatchupFilter {
    #[default]
    Unread,
    Read,
}

/// The feed as this window has it.
#[derive(Debug, Clone)]
pub struct FeedStore {
    /// This machine's name, as the service names it in entries it uploads.
    machine: String,
    entries: Vec<FeedEntry>,
    /// Prompts still waiting for their answers, as the service last said.
    open: Vec<OpenTurn>,
    requests: Vec<WaitingRequest>,
    /// Replies written back to entries, by when they were written.
    replies: Vec<FeedReply>,
    /// `None` until the service first answered.
    status: Option<FeedStatus>,
    /// The service's generation and revision these entries are at.
    generation: Option<u64>,
    revision: Option<u64>,
    /// Which Catchup deck is active (`Unread` or `Read`).
    filter: CatchupFilter,
    /// Catchup card keys the user has marked as read.
    read_keys: HashSet<String>,
    /// Currently open (`SessionStatus::Live`), non-heartbeat sessions as `(machine, session_id)`.
    /// `None` leaves standalone store tests unfiltered; `Some(set)` restricts Catchup to open sessions.
    open_sessions: Option<HashSet<(String, String)>>,
    /// The selected card's key ([`Card::key`]); `None` selects the newest.
    selected: Option<String>,
    /// Rows scrolled up from the bottom of the selected Catchup card (`0` = at the bottom).
    pub scroll: usize,
    /// Last drawn maximum scroll offset (`total - room`) for the active card.
    max_scroll: Cell<Option<usize>>,
    /// The selected reply is read whole in the cards' place (Enter on a
    /// card; Esc goes back to them).
    pub reading: bool,
    /// A page was asked for and hasn't come back.
    pub(super) busy: bool,
    /// When to ask the service again.
    pub(super) due: Option<Instant>,
    /// Answers for an older request generation are dropped.
    pub(super) request_generation: u64,
    /// Entries' turns, the most recently read last.
    turns: VecDeque<(String, TurnState)>,
    /// A turn is being read.
    pub(super) turn_busy: bool,
    /// Entries that were in the feed while it was on screen, by id.
    seen: HashSet<String>,
    /// Entries that finished before this (Unix milliseconds: when this
    /// window started) are never new.
    pub(super) since: i64,
    /// How many cards the Inbox currently displays (50 by default, +50 per page).
    visible_limit: usize,
    /// Whether rakumux.com holds entries older than our oldest cached seq.
    has_older: bool,
    /// Whether this window has already fetched at least one older page itself.
    fetched_older: bool,
    /// An older page was asked for and hasn't come back.
    pub older_busy: bool,
    /// The last older-page request failed (cleared on further scroll down).
    pub(super) older_failed: bool,
}

impl FeedStore {
    pub fn new(machine: String) -> Self {
        let since = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |now| i64::try_from(now.as_millis()).unwrap_or(i64::MAX));
        Self {
            machine,
            entries: Vec::new(),
            open: Vec::new(),
            requests: Vec::new(),
            replies: Vec::new(),
            status: None,
            generation: None,
            revision: None,
            filter: CatchupFilter::Unread,
            read_keys: HashSet::new(),
            open_sessions: None,
            selected: None,
            scroll: 0,
            max_scroll: Cell::new(None),
            reading: false,
            busy: false,
            due: None,
            request_generation: 0,
            turns: VecDeque::new(),
            turn_busy: false,
            seen: HashSet::new(),
            since,
            visible_limit: PAGE_SIZE,
            has_older: false,
            fetched_older: false,
            older_busy: false,
            older_failed: false,
        }
    }

    /// Everything held was on screen: none of it is new any more.
    pub fn mark_seen(&mut self) {
        // Ids of entries no longer held go once the set outgrows them.
        if self.seen.len() > 2 * MAX_ENTRIES {
            let held: HashSet<&str> = self.entries.iter().map(|e| e.id.as_str()).collect();
            self.seen.retain(|id| held.contains(id.as_str()));
        }
        self.seen
            .extend(self.entries.iter().map(|entry| entry.id.clone()));
    }

    /// Entries that arrived since the feed was last on screen: finished in
    /// this window's run and never shown, belonging to currently open non-heartbeat sessions.
    pub fn unseen(&self) -> usize {
        let requests = self
            .requests
            .iter()
            .filter(|request| !self.read_keys.contains(&request.key))
            .count();
        requests
            + self
                .entries
                .iter()
                .filter(|entry| {
                    !self
                        .requests
                        .iter()
                        .any(|r| r.machine == entry.machine && r.session_id == entry.session_id)
                        && entry.finished_at > self.since
                        && !self.seen.contains(&entry.id)
                        && self.allows_session(&entry.machine, &entry.session_id)
                })
                .count()
    }

    fn set_requests(&mut self, mut requests: Vec<WaitingRequest>) {
        // A working agent's next tool call must not re-order its open requests.
        for request in &mut requests {
            if let Some(previous) = self.requests.iter().find(|old| old.key == request.key) {
                request.at = previous.at;
            }
        }
        requests.sort_by_key(|q| Reverse(q.at));
        if requests == self.requests {
            return;
        }
        let index = self.selected_index();
        self.requests = requests;
        self.reconcile_selection_after_move(index);
    }

    /// Restrict Catchup cards, working state, and unseen counts to currently open
    /// (`SessionStatus::Live`), non-heartbeat sessions (`(machine, session_id)`).
    pub fn set_open_sessions(&mut self, open: HashSet<(String, String)>) {
        if self.open_sessions.as_ref() == Some(&open) {
            return;
        }
        let before_index = self.selected_index();
        self.open_sessions = Some(open);
        self.reconcile_selection_after_move(before_index);
    }

    /// Whether `(machine, session_id)` is currently open (and not a heartbeat run).
    pub fn allows_session(&self, machine: &str, session_id: &str) -> bool {
        match &self.open_sessions {
            None => true,
            Some(open) => open.iter().any(|(m, s)| m == machine && s == session_id),
        }
    }

    /// Entry `id`'s turn, if it was asked for.
    pub fn turn(&self, id: &str) -> Option<&TurnState> {
        self.turns
            .iter()
            .find(|(held, _)| held == id)
            .map(|(_, turn)| turn)
    }

    /// What to read of the selected entry's turn next: from its start when
    /// it wasn't asked for, else after `next` while more are to come.
    pub(super) fn turn_due(&self) -> Option<(String, Option<u64>)> {
        let entry = self.selected()?;
        entry.seq?;
        match self.turn(&entry.id) {
            None => Some((entry.id.clone(), None)),
            Some(TurnState::Ready {
                messages,
                next: Some(next),
            }) if messages.len() < MAX_TURN_MESSAGES => Some((entry.id.clone(), Some(*next))),
            Some(_) => None,
        }
    }

    /// Entry `id`'s turn is being read (from its start).
    pub(super) fn turn_asked(&mut self, id: &str) {
        if self.turn(id).is_none() {
            self.turns.push_back((id.to_owned(), TurnState::Loading));
            while self.turns.len() > MAX_TURNS {
                self.turns.pop_front();
            }
        }
    }

    /// Take in a read of entry `id`'s turn: from its start, or after what's
    /// held (`appended`).
    pub(super) fn apply_turn(&mut self, id: &str, turn: FeedTurn, appended: bool) {
        let Some(at) = self.turns.iter().position(|(held, _)| held == id) else {
            return;
        };
        let state = match (turn.status, &mut self.turns[at].1) {
            (FeedTurnStatus::Ready, TurnState::Ready { messages, next }) if appended => {
                messages.extend(turn.messages);
                messages.truncate(MAX_TURN_MESSAGES);
                *next = turn.next;
                return;
            }
            (FeedTurnStatus::Ready, _) => TurnState::Ready {
                messages: turn.messages,
                next: turn.next,
            },
            // A continuation that failed keeps what was read.
            (_, TurnState::Ready { next, .. }) if appended => {
                *next = None;
                return;
            }
            _ => TurnState::Unavailable,
        };
        self.turns[at].1 = state;
    }

    /// This machine's name in entries.
    pub fn machine(&self) -> &str {
        &self.machine
    }

    /// Where the feed is up to; `None` until the service answered.
    pub fn status(&self) -> Option<FeedStatus> {
        self.status
    }

    /// Newest first.
    #[cfg(test)]
    pub fn entries(&self) -> &[FeedEntry] {
        &self.entries
    }

    /// All loaded cards, newest first: every entry held, and each prompt still
    /// waiting for an answer that no entry has given yet.
    fn all_cards(&self) -> Vec<Card<'_>> {
        let mut cards: Vec<Card> = self.entries.iter().map(Card::Entry).collect();
        cards.extend(
            self.open
                .iter()
                .filter(|open| !self.entries.iter().any(|entry| answers(entry, open)))
                .map(Card::Open),
        );
        // Entries are newest first already; open prompts go where their time puts them.
        cards.sort_by_key(|card| Reverse(card.at()));
        cards
    }

    /// Each waiting item gets its own card before ordinary turns, with no
    /// redundant working or older turn card from the same session.
    pub fn latest_cards(&self) -> Vec<Card<'_>> {
        let mut seen_sessions: HashSet<(&str, &str)> = HashSet::new();
        let mut latest = Vec::new();
        for request in &self.requests {
            let card = Card::Request(request);
            seen_sessions.insert((card.machine(), card.session_id()));
            latest.push(card);
        }
        for card in self.all_cards() {
            if !self.allows_session(card.machine(), card.session_id()) {
                continue;
            }
            if seen_sessions.insert((card.machine(), card.session_id())) {
                latest.push(card);
            }
        }
        latest
    }

    /// Which Catchup deck is active (`Unread` or `Read`).
    pub fn filter(&self) -> CatchupFilter {
        self.filter
    }

    /// Switch between `Unread` and `Read` decks, resetting selection to the first card.
    pub fn set_filter(&mut self, filter: CatchupFilter) {
        if self.filter != filter {
            self.filter = filter;
            self.selected = None;
            self.reset_scroll();
            self.reading = false;
        }
    }

    /// Toggle between `Unread` and `Read`.
    pub fn toggle_filter(&mut self) {
        let next = match self.filter {
            CatchupFilter::Unread => CatchupFilter::Read,
            CatchupFilter::Read => CatchupFilter::Unread,
        };
        self.set_filter(next);
    }

    /// Whether `card` has been marked read.
    pub fn is_read(&self, card: Card<'_>) -> bool {
        self.read_keys.contains(&card.key())
    }

    /// Number of unread latest-per-session Catchup cards.
    pub fn unread_count(&self) -> usize {
        self.latest_cards()
            .into_iter()
            .filter(|card| !self.read_keys.contains(&card.key()))
            .count()
    }

    /// Number of read latest-per-session Catchup cards.
    pub fn read_count(&self) -> usize {
        self.latest_cards()
            .into_iter()
            .filter(|card| self.read_keys.contains(&card.key()))
            .count()
    }

    /// Total unique-session Catchup cards across Unread and Read.
    pub fn total_latest_count(&self) -> usize {
        self.latest_cards().len()
    }

    /// Mark `key` as read and keep selection smoothly positioned in the active deck.
    pub fn mark_read(&mut self, key: &str) {
        let before_index = self.selected_index();
        self.read_keys.insert(key.to_owned());
        self.reconcile_selection_after_move(before_index);
    }

    /// The user is in session `session_id` on `machine`, reading it: its cards so far are read
    /// (and the cards of turns that finish while they're in it, as this is called again).
    pub fn mark_session_read(&mut self, machine: &str, session_id: &str) {
        let keys: Vec<String> = self
            .all_cards()
            .into_iter()
            .filter(|card| card.machine() == machine && card.session_id() == session_id)
            .map(|card| card.key())
            .filter(|key| !self.read_keys.contains(key))
            .collect();
        if keys.is_empty() {
            return;
        }
        let before_index = self.selected_index();
        self.read_keys.extend(keys);
        self.reconcile_selection_after_move(before_index);
    }

    /// Mark `key` as unread and keep selection smoothly positioned in the active deck.
    pub fn mark_unread(&mut self, key: &str) {
        let before_index = self.selected_index();
        self.read_keys.remove(key);
        self.reconcile_selection_after_move(before_index);
    }

    /// Keep unread CTA: in `Read`, move the current card back to `Unread`; in `Unread`,
    /// leave it unread and step to the next card if there is one.
    pub fn keep_unread_current(&mut self) {
        let Some(key) = self.selected_card().map(|c| c.key()) else {
            return;
        };
        match self.filter {
            CatchupFilter::Read => self.mark_unread(&key),
            CatchupFilter::Unread => self.move_selection(1),
        }
    }

    /// Read CTA: mark the current card read (moving it from `Unread` to `Read`).
    pub fn mark_read_current(&mut self) {
        let Some(key) = self.selected_card().map(|c| c.key()) else {
            return;
        };
        if !self.read_keys.contains(&key) {
            self.mark_read(&key);
        }
    }

    fn reconcile_selection_after_move(&mut self, before_index: Option<usize>) {
        let deck = self.cards();
        if deck.is_empty() {
            self.selected = None;
            self.reset_scroll();
            return;
        }
        if let Some(current) = &self.selected {
            if deck.iter().any(|c| &c.key() == current) {
                return;
            }
        }
        let next_idx = before_index.unwrap_or(0).min(deck.len() - 1);
        self.selected = Some(deck[next_idx].key());
        self.reset_scroll();
    }

    /// The cards shown in the active Catchup deck (`Unread` or `Read`), deduplicated to
    /// the latest card per session, newest first: top 50 by default, growing by 50 on page.
    pub fn cards(&self) -> Vec<Card<'_>> {
        let want_read = self.filter == CatchupFilter::Read;
        let mut cards: Vec<Card<'_>> = self
            .latest_cards()
            .into_iter()
            .filter(|card| self.read_keys.contains(&card.key()) == want_read)
            .collect();
        cards.truncate(self.visible_limit + self.requests.len());
        cards
    }

    /// The oldest cloud `seq` currently held, for paging older entries.
    pub fn oldest_seq(&self) -> Option<u64> {
        self.entries.iter().filter_map(|entry| entry.seq).min()
    }

    /// Expand the visible page by [`PAGE_SIZE`] when selection nears the bottom
    /// of what is currently shown, and return the `before` seq to fetch from
    /// rakumux.com when nearing the end of what is cached locally.
    pub fn page_more_if_needed(&mut self) -> Option<u64> {
        let selected = self.selected_index().unwrap_or(0);
        let deck_total = self.latest_cards().len();
        let shown = self.cards().len();
        if shown > 0 && selected.saturating_add(LOAD_AHEAD) < shown {
            return None;
        }
        while self.visible_limit < MAX_LOADED_ENTRIES
            && deck_total > self.visible_limit
            && selected.saturating_add(LOAD_AHEAD) >= self.visible_limit
        {
            self.visible_limit = (self.visible_limit + PAGE_SIZE).min(MAX_LOADED_ENTRIES);
        }
        let shown = self.cards().len();
        if (shown == 0 || selected.saturating_add(LOAD_AHEAD) >= shown)
            && self.has_older
            && !self.older_busy
            && !self.older_failed
            && self.entries.len() < MAX_LOADED_ENTRIES
        {
            return self.oldest_seq();
        }
        None
    }

    /// Merge an older page fetched on demand as the user scrolled down.
    pub fn apply_older(&mut self, page: FeedOlder) {
        self.fetched_older = true;
        if page.status != FeedStatus::Ready {
            self.older_failed = true;
            return;
        }
        self.older_failed = false;
        self.has_older = page.has_older;
        let added = !page.entries.is_empty();
        for entry in page.entries {
            match self.entries.iter_mut().find(|held| held.id == entry.id) {
                Some(held) => *held = entry,
                None => self.entries.push(entry),
            }
        }
        self.entries
            .sort_by_key(|entry| Reverse((entry.finished_at, entry.seq.unwrap_or(u64::MAX))));
        let cap = (self.visible_limit + PAGE_SIZE)
            .max(MAX_ENTRIES)
            .min(MAX_LOADED_ENTRIES);
        self.entries.truncate(cap);
        if added && self.entries.len() > self.visible_limit {
            self.visible_limit = (self.visible_limit + PAGE_SIZE).min(MAX_LOADED_ENTRIES);
        }
    }

    /// A prompt here still waits for its answer (its spinner turns).
    pub fn working(&self) -> bool {
        self.open.iter().any(|open| {
            self.allows_session(&open.machine, &open.session_id)
                && !self.entries.iter().any(|entry| answers(entry, open))
        })
    }

    /// What to ask the service next: changes after this revision, of this
    /// generation.
    pub fn cursor(&self) -> (Option<u64>, Option<u64>) {
        (self.revision, self.generation)
    }

    /// Take in a page; returns whether more changes wait (ask again now).
    /// A page of another generation replaces everything held.
    pub fn apply(&mut self, page: FeedPage) -> bool {
        let selected = self.selected_index();
        if self.generation != Some(page.generation) {
            self.entries.clear();
            self.open.clear();
            self.replies.clear();
            self.reset_scroll();
            self.visible_limit = PAGE_SIZE;
            self.has_older = page.has_older;
            self.fetched_older = false;
            self.older_busy = false;
            self.older_failed = false;
        } else if !self.fetched_older {
            self.has_older = page.has_older;
        }
        if let Some(open) = page.open {
            self.open = open;
        }
        // The service's name for this machine (it keeps one, and takes
        // another when a machine of the account had it), not the hostname.
        if let Some(machine) = page.machine {
            self.machine = machine;
        }
        for reply in page.replies {
            self.take_reply(reply);
        }
        self.generation = Some(page.generation);
        self.revision = Some(page.revision);
        self.status = Some(page.status);
        for entry in page.entries {
            match self.entries.iter_mut().find(|held| held.id == entry.id) {
                Some(held) => *held = entry,
                None => self.entries.push(entry),
            }
        }
        // Newest first; this machine's pending one first among equals.
        self.entries
            .sort_by_key(|entry| Reverse((entry.finished_at, entry.seq.unwrap_or(u64::MAX))));
        let cap = self.visible_limit.max(MAX_ENTRIES).min(MAX_LOADED_ENTRIES);
        self.entries.truncate(cap);
        // This machine's entry not uploaded yet says which prompt it answers.
        for entry in &mut self.entries {
            if entry.prompt.is_none() {
                if let Some(open) = self.open.iter().find(|open| answers(entry, open)) {
                    entry.prompt = Some(open.prompt.clone());
                }
            }
        }
        // A prompt that was answered stays selected as its answer's card.
        if let Some(prompt) = self
            .selected
            .as_deref()
            .and_then(|key| key.strip_prefix("open:"))
        {
            let gone = !self.open.iter().any(|open| open.prompt.id == prompt);
            let answer = self
                .entries
                .iter()
                .find(|entry| entry.prompt.as_ref().is_some_and(|p| p.id == prompt));
            if let (true, Some(answer)) = (gone, answer) {
                self.selected = Some(answer.id.clone());
            }
        }
        // A card that went away leaves the selection where it was.
        if self.selected_index().is_none() && self.selected.is_some() {
            let cards = self.cards();
            self.selected = selected
                .map(|index| index.min(cards.len().saturating_sub(1)))
                .and_then(|index| cards.get(index))
                .map(Card::key);
        }
        page.more
    }

    /// A reply as written or read back: one with a newer status replaces it.
    pub fn take_reply(&mut self, reply: FeedReply) {
        match self.replies.iter_mut().find(|held| held.id == reply.id) {
            Some(held) if held.seq > reply.seq => {}
            Some(held) => *held = reply,
            None => self.replies.push(reply),
        }
        self.replies
            .sort_by(|a, b| (a.created_at, &a.id).cmp(&(b.created_at, &b.id)));
        if self.replies.len() > MAX_REPLIES {
            let over = self.replies.len() - MAX_REPLIES;
            self.replies.drain(..over);
        }
    }

    /// Whether `entry` can be written back to: uploaded, with a known chat,
    /// and the newest entry of its session (its machine's and session's
    /// latest by when it finished, then its seq), as rakumux.com requires.
    pub fn can_reply(&self, entry: &FeedEntry) -> bool {
        let key = |held: &FeedEntry| (held.finished_at, held.seq.unwrap_or(u64::MAX));
        entry.seq.is_some()
            && entry.conversation_id.is_some()
            && !self.entries.iter().any(|held| {
                held.machine == entry.machine
                    && held.session_id == entry.session_id
                    && key(held) > key(entry)
            })
    }

    /// Where a reply written to `card` goes, when it takes one. Only a
    /// session's newest card does (its machine's and session's first in
    /// [`Self::cards`]). An entry is answered itself when it can be
    /// ([`Self::can_reply`]); a prompt still waiting for its answer answers
    /// the session's newest entry when that's in the prompt's chat, so the
    /// thread goes on, and otherwise writes to the session itself.
    pub fn reply_to(&self, card: Card<'_>) -> Option<ReplyTo> {
        let newest = self.all_cards().into_iter().find(|other| {
            other.machine() == card.machine() && other.session_id() == card.session_id()
        })?;
        if newest.key() != card.key() {
            return None;
        }
        match card {
            Card::Request(_) => None,
            Card::Entry(entry) => self
                .can_reply(entry)
                .then(|| ReplyTo::Entry(entry.id.clone())),
            Card::Open(open) => {
                // Entries are newest first.
                let latest = self.entries.iter().find(|entry| {
                    entry.machine == open.machine && entry.session_id == open.session_id
                });
                Some(match latest {
                    Some(entry)
                        if self.can_reply(entry)
                            && entry.conversation_id.as_deref()
                                == Some(open.conversation_id.as_str()) =>
                    {
                        ReplyTo::Entry(entry.id.clone())
                    }
                    _ => ReplyTo::Session {
                        machine: open.machine.clone(),
                        session: open.session_id.clone(),
                    },
                })
            }
        }
    }

    /// Where `entry` is up to: sending, done, or what became of the newest
    /// reply written back to it.
    pub fn status_of(&self, entry: &FeedEntry) -> EntryStatus {
        if entry.seq.is_none() {
            return EntryStatus::Sending;
        }
        let newest = self
            .replies
            .iter()
            .rev()
            .find(|reply| reply.entry == entry.id);
        match newest.map(|reply| (reply.status, reply.response.is_some())) {
            Some((ReplyStatus::Pending, _)) => EntryStatus::ReplyWaiting,
            Some((ReplyStatus::Delivered, true)) => EntryStatus::Answered,
            Some((ReplyStatus::Delivered, false)) => EntryStatus::ReplyTypedIn,
            Some((ReplyStatus::Failed | ReplyStatus::Expired, _)) => EntryStatus::ReplyNotSent,
            Some((ReplyStatus::Unknown, _)) | None => EntryStatus::Done,
        }
    }

    /// `entry`'s thread, oldest first: the entry that started it, the
    /// replies written back and the entries that answer them. Empty while
    /// nobody replied.
    pub fn thread(&self, entry: &FeedEntry) -> Vec<ThreadItem<'_>> {
        let root = entry.thread.as_deref().unwrap_or(&entry.id);
        let replies: Vec<&FeedReply> = self
            .replies
            .iter()
            .filter(|reply| reply.thread == root)
            .collect();
        if replies.is_empty() && entry.reply_to.is_none() {
            return Vec::new();
        }
        let mut items: Vec<(i64, ThreadItem)> = self
            .entries
            .iter()
            .filter(|held| held.id == root || held.thread.as_deref() == Some(root))
            .map(|held| (held.finished_at, ThreadItem::Entry(held)))
            .chain(
                replies
                    .into_iter()
                    .map(|reply| (reply.created_at, ThreadItem::Reply(reply))),
            )
            .collect();
        items.sort_by_key(|(at, _)| *at);
        items.into_iter().map(|(_, item)| item).collect()
    }

    /// The selected card's position; `None` when there are none.
    pub fn selected_index(&self) -> Option<usize> {
        let cards = self.cards();
        if cards.is_empty() {
            return None;
        }
        match &self.selected {
            None => Some(0),
            Some(key) => cards.iter().position(|card| &card.key() == key),
        }
    }

    pub fn selected_card(&self) -> Option<Card<'_>> {
        let index = self.selected_index()?;
        self.cards().into_iter().nth(index)
    }

    /// The selected card's entry; `None` for a prompt still waiting.
    pub fn selected(&self) -> Option<&FeedEntry> {
        self.selected_card().and_then(|card| card.entry())
    }

    /// Select the card at `index` (clamped); it starts scrolled to the bottom.
    pub fn select(&mut self, index: usize) {
        let cards = self.cards();
        let Some(last) = cards.len().checked_sub(1) else {
            return;
        };
        let key = cards[index.min(last)].key();
        if self.selected.as_ref() != Some(&key) {
            self.selected = Some(key);
            self.reset_scroll();
        }
    }

    /// Move the selection `delta` entries, stopping at either end.
    pub fn move_selection(&mut self, delta: isize) {
        let current = self.selected_index().unwrap_or(0) as isize;
        self.select((current + delta).max(0) as usize);
    }

    /// Record the active card's maximum scrollable distance from the last draw.
    pub fn set_max_scroll(&self, max: usize) {
        self.max_scroll.set(Some(max));
    }

    /// Read a request from the question at the top. For a turn show its latest response.
    pub fn reset_scroll(&mut self) {
        self.scroll = if matches!(self.selected_card(), Some(Card::Request(_))) {
            usize::MAX
        } else {
            0
        };
        self.max_scroll.set(None);
    }

    /// Jump to the top of the active card (`gg` / `Home`).
    pub fn scroll_to_top(&mut self) {
        self.scroll = self.max_scroll.get().unwrap_or(usize::MAX);
    }

    /// Scroll the selected card `delta` rows (positive = down toward bottom,
    /// negative = up toward top), clamped between bottom (`0`) and top.
    pub fn scroll_by(&mut self, delta: isize) {
        match self.max_scroll.get() {
            Some(max) => {
                let current = self.scroll.min(max) as isize;
                self.scroll = (current - delta).clamp(0, max as isize) as usize;
            }
            None => {
                self.scroll = (self.scroll as isize - delta).max(0) as usize;
            }
        }
    }

    /// Forget everything (the account signed out elsewhere) but what was
    /// seen, so signing in again brings back nothing as new.
    pub fn clear(&mut self) {
        *self = Self {
            request_generation: self.request_generation + 1,
            seen: std::mem::take(&mut self.seen),
            open_sessions: std::mem::take(&mut self.open_sessions),
            since: self.since,
            ..Self::new(std::mem::take(&mut self.machine))
        };
    }
}

/// `text` without anything a terminal would act on: controls other than a
/// line break or tab, and bidi and zero-width format characters.
pub fn plain(text: &str) -> String {
    text.chars()
        .filter(|c| {
            !((c.is_control() && *c != '\n' && *c != '\t')
                || matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}'))
        })
        .map(|c| if c == '\t' { ' ' } else { c })
        .collect()
}

/// An agent as the feed names it: `claude` for Claude Code.
pub fn agent_name(agent: &str) -> &str {
    match agent {
        "claude-code" => "claude",
        other => other,
    }
}
