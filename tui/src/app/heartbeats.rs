//! The left column's Heartbeats tab: the user's heartbeats, tasks the daemon runs on a
//! clock (each run a new session given the task). Read from the daemon
//! (`heartbeat_list`, off the UI thread) every 2 s while the tab is on
//! screen; the daemon sends no heartbeat events.
//!
//! With Rakumux mode's keys: `↑`/`↓` (`j`/`k`) select, `Enter` reads the
//! selected heartbeat whole (its prompt, command and every run, from the
//! daemon's record of them, `heartbeat_runs`, each run's sessions under it:
//! those its session started, `SessionView::heartbeat_run`; there `↑`/`↓`
//! pick a run or one of its sessions, the session pane shows it, live while
//! it runs, and `Enter` goes into it; a
//! text taller than its room scrolls with PgUp/PgDn and the wheel over it), `e`
//! enables a paused one (from the list it first shows the heartbeat whole, so
//! its prompt and command are read before they run), `p` pauses, `r` runs it now, `c` edits it, `d` twice deletes it, `n` (or Enter or a click on `+ New heartbeat`, the list's last
//! row) opens the New heartbeat form (`heartbeat_form.rs`), `Esc` goes back.
//! The selected heartbeat shows these as buttons ([`BeatAction`]). `B` (or
//! Settings) shows the tab.

use std::cell::Cell;
use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::Rect;
use session_core::api::{ApiError, ErrorCode};
use session_core::client::SessionApi;
use session_core::heartbeat::{
    Heartbeat, HeartbeatRunPage, HeartbeatRunRecord, RunOutcome, RunPlace, MAX_RUN_RECORD_LIMIT,
};
use session_core::ids::{HeartbeatId, SessionId};
use session_core::model::{Lifecycle, SessionStatus, SessionView};

use super::drawer::Panel;
use super::left::LeftTab;
use super::runtime::AppEvent;
use super::types::Focus;
use super::App;

/// How often the tab reads the heartbeats while it's on screen.
const EVERY: Duration = Duration::from_secs(2);
/// Runs of the heartbeat read whole read at first, and more each time the
/// selection nears the last of them.
const RUN_PAGE: usize = 100;

/// A button of the selected (or read) heartbeat.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BeatAction {
    Run,
    /// Enable it, or (from the list) show it whole first.
    Enable,
    Pause,
    Edit,
    Delete,
}

impl BeatAction {
    /// `heartbeat`'s buttons, in order.
    pub fn of(heartbeat: &Heartbeat) -> Vec<BeatAction> {
        let mut actions = Vec::new();
        if heartbeat.is_complete() {
            actions.push(BeatAction::Run);
        }
        if heartbeat.enabled {
            actions.push(BeatAction::Pause);
        } else if heartbeat.is_complete() {
            actions.push(BeatAction::Enable);
        }
        actions.extend([BeatAction::Edit, BeatAction::Delete]);
        actions
    }

    /// Its key and what the button says.
    pub fn label(self) -> (&'static str, &'static str) {
        match self {
            BeatAction::Run => ("r", "run"),
            BeatAction::Enable => ("e", "enable"),
            BeatAction::Pause => ("p", "pause"),
            BeatAction::Edit => ("c", "edit"),
            BeatAction::Delete => ("d", "delete"),
        }
    }
}

/// What the Heartbeats tab keeps for this window.
#[derive(Debug, Default)]
pub struct BeatsView {
    /// The heartbeats as last read, in the tab's order.
    pub heartbeats: Vec<Heartbeat>,
    /// The selected heartbeat.
    pub selected: Option<HeartbeatId>,
    /// `+ New heartbeat` is selected, under them.
    pub on_new: bool,
    /// The heartbeat read whole.
    pub reading: Option<HeartbeatId>,
    /// The run selected there, by its `seq`; None: the newest.
    pub run: Option<u64>,
    /// A session of that run selected under it; None: the run itself.
    pub session: Option<SessionId>,
    /// The run record of the heartbeat read whole, as last read.
    pub record: Option<RunRecord>,
    /// The heartbeat read whole: its text's first row on screen (PgUp/PgDn
    /// and the wheel move it, when it's taller than its room).
    pub text_top: usize,
    /// Kept by the drawing: the largest `text_top` that's useful (0 when it
    /// all shows), the rows shown and where.
    pub text_max: Cell<usize>,
    pub text_rows: Cell<usize>,
    pub text_area: Cell<Rect>,
    /// How many of its runs to read.
    want: usize,
    /// `d` was pressed once on this heartbeat: a second deletes it.
    pub deleting: Option<HeartbeatId>,
    /// Why the heartbeats can't be read.
    pub error: Option<String>,
    /// Read once at least.
    pub loaded: bool,
    busy: bool,
    due: Option<Instant>,
    /// Bumped when the tab leaves the screen: answers asked for before are
    /// dropped.
    generation: u64,
}

impl BeatsView {
    /// Take a reading: by folder and name.
    fn take(&mut self, mut heartbeats: Vec<Heartbeat>) {
        heartbeats.sort_by(|a, b| {
            (a.scope.path(), a.name.to_lowercase()).cmp(&(b.scope.path(), b.name.to_lowercase()))
        });
        self.heartbeats = heartbeats;
        self.loaded = true;
        self.error = None;
        let gone = |id: &Option<HeartbeatId>, list: &[Heartbeat]| {
            id.as_ref()
                .is_some_and(|id| !list.iter().any(|h| &h.id == id))
        };
        if gone(&self.reading, &self.heartbeats) {
            self.reading = None;
        }
        if self.selected.is_none() || gone(&self.selected, &self.heartbeats) {
            self.selected = self.heartbeats.first().map(|h| h.id.clone());
        }
    }

    /// Show `id` whole, selected, its newest run selected.
    pub(super) fn show(&mut self, id: &HeartbeatId) {
        self.selected = Some(id.clone());
        self.on_new = false;
        self.read_whole(id);
    }

    fn read_whole(&mut self, id: &HeartbeatId) {
        if self.reading.as_ref() != Some(id) {
            self.run = None;
            self.session = None;
            self.want = RUN_PAGE;
            self.text_top = 0;
        }
        self.reading = Some(id.clone());
    }

    /// The runs of the heartbeat read whole, newest first, once read.
    pub fn runs(&self) -> Option<&[HeartbeatRunRecord]> {
        let record = self.record.as_ref()?;
        (self.reading.as_ref() == Some(&record.heartbeat)).then_some(record.runs.as_slice())
    }

    /// The selected run's index among [`BeatsView::runs`].
    pub fn run_index(&self) -> usize {
        let (Some(runs), Some(seq)) = (self.runs(), self.run) else {
            return 0;
        };
        runs.iter().position(|run| run.seq == seq).unwrap_or(0)
    }

    /// The selected run.
    pub fn selected_run(&self) -> Option<&HeartbeatRunRecord> {
        self.runs()?.get(self.run_index())
    }

    /// Select run `index`: the first follows the newest.
    fn select_run(&mut self, index: usize) {
        self.run = match index {
            0 => None,
            _ => self
                .runs()
                .and_then(|runs| runs.get(index))
                .map(|run| run.seq),
        };
    }

    /// `+ New heartbeat` is selected (there's nothing else without any).
    pub fn new_selected(&self) -> bool {
        self.on_new || self.heartbeats.is_empty()
    }

    /// The selected heartbeat's index; `+ New heartbeat`'s after them all.
    pub fn selected_index(&self) -> usize {
        if self.new_selected() {
            return self.heartbeats.len();
        }
        self.selected
            .as_ref()
            .and_then(|id| self.heartbeats.iter().position(|h| &h.id == id))
            .unwrap_or(0)
    }

    /// The selected heartbeat.
    pub fn selected(&self) -> Option<&Heartbeat> {
        self.heartbeats.get(self.selected_index())
    }

    /// The heartbeat read whole.
    pub fn read(&self) -> Option<&Heartbeat> {
        let id = self.reading.as_ref()?;
        self.heartbeats.iter().find(|h| &h.id == id)
    }

    /// Waiting for an answer, nothing shown yet: a spinner.
    pub fn waiting(&self) -> bool {
        self.busy && !self.loaded
    }
}

/// A row of the runs of a heartbeat read whole: a run, or a session it
/// started, listed under it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunRow {
    /// The run's index among [`BeatsView::runs`].
    pub run: usize,
    /// A session the run started (or one of those did); None: the run's
    /// own row.
    pub session: Option<SessionId>,
}

/// A heartbeat's runs as the daemon recorded them (`heartbeat_runs`).
#[derive(Debug)]
pub struct RunRecord {
    pub heartbeat: HeartbeatId,
    /// Newest first.
    pub runs: Vec<HeartbeatRunRecord>,
    /// Older runs than those read.
    pub more: bool,
    /// Why they can't be read.
    pub error: Option<String>,
}

/// What the session pane shows for the run selected in a heartbeat read
/// whole.
#[derive(Debug, Clone)]
pub(super) enum RunPeek {
    /// Its session, live or ended.
    Listed(SessionView),
    /// Its session in the session history: its saved output.
    Deleted(SessionId),
    /// No session to show: why.
    Note(String),
}

/// A few words on what became of `run`, its session's `view` when listed
/// here.
pub fn run_state(run: &HeartbeatRunRecord, view: Option<&SessionView>) -> String {
    let detail = |what: &str| match &run.run.detail {
        Some(detail) => format!("{what}: {detail}"),
        None => what.to_string(),
    };
    match run.run.outcome {
        RunOutcome::Skipped => return detail("skipped"),
        RunOutcome::Failed => return detail("failed"),
        RunOutcome::NoAgent => return "agent didn't start".into(),
        _ => {}
    }
    let (status, lifecycle) = match view {
        Some(view) => (Some(view.status), Some(view.lifecycle)),
        None => (run.status, run.lifecycle),
    };
    match (run.place, status, lifecycle) {
        (Some(RunPlace::History), ..) => "deleted".into(),
        (Some(RunPlace::Gone), ..) => "output gone".into(),
        (_, Some(SessionStatus::Live), Some(Lifecycle::Unknown))
            if run.run.outcome == RunOutcome::Started =>
        {
            "starting".into()
        }
        (_, Some(status), lifecycle) if status != SessionStatus::Unknown => {
            state_words(status, lifecycle.unwrap_or_default()).into()
        }
        _ => run.run.outcome.label().into(),
    }
}

/// A few words on what a session of a run is doing.
pub fn session_state(view: &SessionView) -> &'static str {
    state_words(view.status, view.lifecycle)
}

fn state_words(status: SessionStatus, lifecycle: Lifecycle) -> &'static str {
    match (status, lifecycle) {
        (SessionStatus::Live, Lifecycle::Working) => "working",
        (SessionStatus::Live, Lifecycle::Blocked) => "waiting for you",
        (SessionStatus::Live, Lifecycle::Done) => "done",
        (SessionStatus::Live, Lifecycle::Idle) => "idle",
        (SessionStatus::Live, _) => "running",
        (SessionStatus::Exited | SessionStatus::Dead, _) => "ended",
        (SessionStatus::Unknown, _) => "unknown",
    }
}

/// Up to `want` of heartbeat `id`'s runs, newest first, page after page.
fn read_runs(api: &dyn SessionApi, id: &HeartbeatId, want: usize) -> Result<RunRecord, ApiError> {
    let mut runs: Vec<HeartbeatRunRecord> = Vec::new();
    let mut more = true;
    while more && runs.len() < want {
        let limit = (want - runs.len()).min(MAX_RUN_RECORD_LIMIT as usize) as u32;
        let before = runs.last().map(|run| run.seq);
        let page: HeartbeatRunPage = api.heartbeat_runs(id, Some(limit), before)?;
        more = page.more && !page.runs.is_empty();
        runs.extend(page.runs);
    }
    Ok(RunRecord {
        heartbeat: id.clone(),
        runs,
        more,
        error: None,
    })
}

/// What a heartbeat's setup session types for its agent (not sent: the user
/// adds to it or presses Enter): fill `heartbeat` in.
pub fn setup_prompt(heartbeat: &Heartbeat) -> String {
    let handle = heartbeat.handle();
    let todo = match heartbeat.prompt.trim().is_empty() {
        true => "It's empty: ask me what task it should run and how often".to_string(),
        false => format!(
            "Read it with `\"$RAKUMUX_BIN\" heartbeat show {handle}` and ask me what to change \
             about its task and how often it runs"
        ),
    };
    format!(
        "Rakumux heartbeat {handle} (\"{}\") runs a task in this folder on a schedule, each run a \
         new session whose agent gets the task. {todo}, then save both with \
         `\"$RAKUMUX_BIN\" heartbeat update {handle} --prompt '<the task, self-contained>' \
         --every 30m` (or --daily HH:MM, or --days mon,fri --at HH:MM), or Rakumux's \
         update_heartbeat tool.",
        heartbeat.name.replace(['"', '\''], "")
    )
}

impl App {
    /// The Heartbeats tab is on screen.
    pub fn beats_shown(&self) -> bool {
        self.left_tab_shown(LeftTab::Beats)
    }

    /// The Heartbeats tab has Rakumux mode's keys.
    pub fn beats_has_keys(&self) -> bool {
        self.keys_panel() == Some(Panel::Beats)
    }

    /// `B` or Settings: the left column's Heartbeats with the keys, or back to the
    /// sessions while it has them.
    pub fn toggle_beats(&mut self) {
        self.record_feature(crate::usage::Feature::Heartbeats);
        self.toggle_left_tab(LeftTab::Beats);
    }

    /// The tick's Heartbeats work: coming on screen it reads at once, then every
    /// [`EVERY`] while on screen; leaving it drops answers in flight.
    pub(super) fn beats_timers(&mut self, now: Instant) {
        let shown = self.beats_shown();
        if shown != self.beats_on_screen {
            self.beats_on_screen = shown;
            self.beats.generation += 1;
            self.beats.busy = false;
            self.beats.due = None;
        }
        if shown && !self.beats.busy && self.beats.due.is_none_or(|due| now >= due) {
            self.read_heartbeats(now);
        }
    }

    fn read_heartbeats(&mut self, now: Instant) {
        let api = self.api();
        let view = &mut self.beats;
        view.due = Some(now + EVERY);
        let Some(api) = api else {
            view.error = Some("Not connected to the Rakumux server.".into());
            return;
        };
        view.busy = true;
        let generation = view.generation;
        let reading = view.reading.clone();
        let want = view.want.max(RUN_PAGE);
        self.exec.job(move || AppEvent::Heartbeats {
            generation,
            result: api.heartbeats(None),
            runs: reading.map(|id| {
                let read = read_runs(&*api, &id, want);
                (id, read)
            }),
        });
    }

    /// Read again at once (after a change this window made).
    pub(crate) fn reread_heartbeats(&mut self) {
        self.beats.due = None;
        if !self.beats.busy && self.beats_shown() {
            self.read_heartbeats(Instant::now());
        }
    }

    pub(super) fn on_heartbeats(
        &mut self,
        generation: u64,
        result: Result<Vec<Heartbeat>, ApiError>,
        runs: Option<(HeartbeatId, Result<RunRecord, ApiError>)>,
    ) {
        let view = &mut self.beats;
        if view.generation != generation {
            return;
        }
        view.busy = false;
        if let Some((id, read)) = runs {
            view.record = Some(match read {
                Ok(record) => record,
                Err(error) => RunRecord {
                    heartbeat: id,
                    runs: Vec::new(),
                    more: false,
                    error: Some(match error.code {
                        ErrorCode::Unsupported => {
                            "The running Rakumux server keeps no record of runs: restart it (S)."
                                .into()
                        }
                        _ => error.message,
                    }),
                },
            });
        }
        self.reconcile_detail();
        let view = &mut self.beats;
        match result {
            Ok(heartbeats) => view.take(heartbeats),
            Err(error) if error.code == ErrorCode::Unsupported => {
                view.error = Some(
                    "The running Rakumux server is older than this app: restart it (S) for \
                     heartbeats."
                        .into(),
                )
            }
            Err(error) => view.error = Some(error.message),
        }
    }

    /// A heartbeat this window made or changed, as the daemon answered it:
    /// listed so at once (a reading under way may not have it).
    pub(super) fn beats_take_changed(&mut self, heartbeat: &Heartbeat) {
        let view = &mut self.beats;
        let mut heartbeats = std::mem::take(&mut view.heartbeats);
        heartbeats.retain(|known| known.id != heartbeat.id);
        heartbeats.push(heartbeat.clone());
        view.take(heartbeats);
        view.generation += 1;
        view.busy = false;
        view.due = None;
    }

    /// A change this window asked for came back: say so and read again.
    pub(super) fn on_heartbeat_done(&mut self, result: Result<String, ApiError>) {
        match result {
            Ok(message) => self.set_status(message),
            Err(error) => self.set_status(format!("Heartbeat: {}", error.message)),
        }
        self.reread_heartbeats();
    }

    /// What the session pane shows while a heartbeat is read whole in
    /// Rakumux mode: its selected run. None otherwise, or before its runs
    /// are read.
    pub(super) fn run_peek(&self) -> Option<RunPeek> {
        if self.focus != Focus::List || !self.beats_shown() {
            return None;
        }
        self.beats.reading.as_ref()?;
        let runs = self.beats.runs()?;
        if let Some(view) = self.beats_selected_started() {
            return Some(RunPeek::Listed(view.clone()));
        }
        let Some(run) = self.beats.selected_run() else {
            return Some(RunPeek::Note(match runs.is_empty() {
                true => "No runs yet".into(),
                false => String::new(),
            }));
        };
        let Some(id) = run.run.session_id.clone() else {
            return Some(RunPeek::Note(capitalized(&run_state(run, None))));
        };
        if let Some(view) = self.list.get_anywhere(&id) {
            return Some(RunPeek::Listed(view.clone()));
        }
        match run.place {
            Some(RunPlace::History) => Some(RunPeek::Deleted(id)),
            Some(RunPlace::Gone) => Some(RunPeek::Note(
                "Its output is gone: the session history keeps it 90 days".into(),
            )),
            // Just started, not in this window's list yet.
            _ => None,
        }
    }

    /// The listed session of the row selected in a heartbeat read whole:
    /// one of its run's sessions, else the run's own.
    fn selected_run_session(&self) -> Option<&SessionView> {
        self.beats.reading.as_ref()?;
        if let Some(view) = self.beats_selected_started() {
            return Some(view);
        }
        let id = self.beats.selected_run()?.run.session_id.as_ref()?;
        self.list.get_anywhere(id)
    }

    /// The rows of the heartbeat read whole: each run, newest first, each
    /// followed by the listed sessions it started (and those they did),
    /// oldest first.
    pub fn beats_rows(&self) -> Vec<RunRow> {
        let Some(runs) = self.beats.runs() else {
            return Vec::new();
        };
        let mut started: std::collections::HashMap<&SessionId, Vec<&SessionView>> =
            std::collections::HashMap::new();
        for session in self.list.every_session() {
            if let Some(parent) = &session.heartbeat_run {
                started.entry(&parent.session).or_default().push(session);
            }
        }
        let mut rows = Vec::with_capacity(runs.len());
        for (index, run) in runs.iter().enumerate() {
            rows.push(RunRow {
                run: index,
                session: None,
            });
            let Some(sessions) = run
                .run
                .session_id
                .as_ref()
                .and_then(|id| started.get_mut(id))
            else {
                continue;
            };
            sessions
                .sort_by(|a, b| (a.created_at, a.id.as_str()).cmp(&(b.created_at, b.id.as_str())));
            rows.extend(sessions.iter().map(|session| RunRow {
                run: index,
                session: Some(session.id.clone()),
            }));
        }
        rows
    }

    /// The selected row's index among `rows` ([`Self::beats_rows`]): its
    /// run's own when the session selected under it is gone.
    pub fn beats_row_index(&self, rows: &[RunRow]) -> usize {
        let run = self.beats.run_index();
        rows.iter()
            .position(|row| row.run == run && row.session == self.beats.session)
            .or_else(|| {
                rows.iter()
                    .position(|row| row.run == run && row.session.is_none())
            })
            .unwrap_or(0)
    }

    /// Select row `index` of `rows`: a run (the first follows the newest),
    /// or a session under one (which keeps its run selected as runs come).
    fn beats_select_row(&mut self, rows: &[RunRow], index: usize) {
        let Some(row) = rows.get(index) else {
            return;
        };
        match &row.session {
            None => self.beats.select_run(row.run),
            Some(_) => {
                self.beats.run = self
                    .beats
                    .runs()
                    .and_then(|runs| runs.get(row.run))
                    .map(|run| run.seq);
            }
        }
        self.beats.session = row.session.clone();
    }

    /// The session selected under a run of the heartbeat read whole, while
    /// it's listed and still that run's.
    fn beats_selected_started(&self) -> Option<&SessionView> {
        let id = self.beats.session.as_ref()?;
        let run = self.beats.selected_run()?.run.session_id.as_ref()?;
        self.list.get_anywhere(id).filter(|view| {
            view.heartbeat_run
                .as_ref()
                .is_some_and(|parent| &parent.session == run)
        })
    }

    /// Rakumux mode keys while Heartbeats has them; `false` leaves the key to the
    /// list's handler (`f`, `t`, `B` among them).
    pub fn beats_key(&mut self, key: KeyEvent) -> bool {
        if key.modifiers.contains(KeyModifiers::CONTROL) {
            return false;
        }
        let deleting = self.beats.deleting.take();
        // Read whole, a text that doesn't all show scrolls; else they go on
        // to the session pane, the run's output.
        let scrolls = self.beats.reading.is_some() && self.beats.text_max.get() > 0;
        let page = self.beats.text_rows.get().saturating_sub(1).max(1) as isize;
        match key.code {
            KeyCode::PageUp if scrolls => self.beats_scroll_text(-page),
            KeyCode::PageDown if scrolls => self.beats_scroll_text(page),
            KeyCode::Down | KeyCode::Char('j') => self.beats_move(1),
            KeyCode::Up | KeyCode::Char('k') => self.beats_move(-1),
            KeyCode::Home => self.beats_move(isize::MIN / 2),
            KeyCode::End | KeyCode::Char('G') => self.beats_move(isize::MAX / 2),
            KeyCode::Char('g') => self.pending_key = Some('g'),
            KeyCode::Enter | KeyCode::Char('i') | KeyCode::Char('l') => self.beats_enter(),
            KeyCode::Esc | KeyCode::Char('h') | KeyCode::Left => self.beats_back(),
            KeyCode::Char('e') => self.beats_enable(),
            KeyCode::Char('p') => self.beats_set_enabled(false),
            KeyCode::Char('r') => self.beats_run(),
            KeyCode::Char('n') => self.new_heartbeat(),
            KeyCode::Char('c') => self.beats_edit(),
            KeyCode::Char('d') => self.beats_delete(deleting),
            // Keys that act on the list's session do nothing here.
            KeyCode::Char('J' | 'K' | 'x' | 'z' | '/' | '{' | '}' | 'E' | 'W' | 'y' | 's') => {}
            _ => return false,
        }
        true
    }

    /// The text of the heartbeat read whole, `delta` rows up or down.
    pub fn beats_scroll_text(&mut self, delta: isize) {
        let max = self.beats.text_max.get();
        self.beats.text_top = self
            .beats
            .text_top
            .min(max)
            .saturating_add_signed(delta)
            .min(max);
    }

    /// Move the selection (or, reading one, the selected run or session
    /// under it) `delta`.
    pub fn beats_move(&mut self, delta: isize) {
        if self.beats.reading.is_some() {
            let (count, more) = self
                .beats
                .record
                .as_ref()
                .map_or((0, false), |record| (record.runs.len(), record.more));
            let rows = self.beats_rows();
            let index = self
                .beats_row_index(&rows)
                .saturating_add_signed(delta)
                .min(rows.len().saturating_sub(1));
            self.beats_select_row(&rows, index);
            if more && self.beats.run_index() + 10 >= count {
                self.beats.want = count + RUN_PAGE;
                self.reread_heartbeats();
            }
            self.reconcile_detail();
            return;
        }
        let count = self.beats.heartbeats.len();
        let index = self
            .beats
            .selected_index()
            .saturating_add_signed(delta)
            .min(count);
        self.beats.on_new = index == count;
        if let Some(heartbeat) = self.beats.heartbeats.get(index) {
            self.beats.selected = Some(heartbeat.id.clone());
        }
    }

    /// Enter: read the selected heartbeat whole (or make a new one); reading
    /// one, go into its selected run (one in the session history is
    /// restored first), or the session of it selected under it.
    pub fn beats_enter(&mut self) {
        if self.beats.reading.is_none() {
            if self.beats.new_selected() {
                self.new_heartbeat();
            } else if let Some(id) = self.beats.selected().map(|h| h.id.clone()) {
                self.beats_read_whole(&id);
            }
            return;
        }
        if let Some(id) = self.beats_selected_started().map(|view| view.id.clone()) {
            return self.go_into(id);
        }
        let Some(run) = self.beats.selected_run().cloned() else {
            self.set_status("No runs yet: r runs it now.");
            return;
        };
        let Some(id) = run.run.session_id.clone() else {
            self.set_status(capitalized(&run_state(&run, None)));
            return;
        };
        if self.list.get_anywhere(&id).is_some() {
            return self.go_into(id);
        }
        if run.place != Some(RunPlace::History) {
            self.set_status(capitalized(&run_state(&run, None)));
            return;
        }
        let Some(api) = self.api() else {
            self.set_status("Not connected to the daemon.");
            return;
        };
        self.set_status(format!("Restoring run #{}…", run.run.run));
        self.exec.job(move || AppEvent::Restored {
            result: api.restore(&id),
        });
    }

    /// Read heartbeat `id` whole: its runs are read at once.
    fn beats_read_whole(&mut self, id: &HeartbeatId) {
        self.beats.read_whole(id);
        self.reread_heartbeats();
        self.reconcile_detail();
    }

    /// Esc: from a heartbeat read whole back to the list; from the list, the
    /// left column goes back to the sessions.
    pub fn beats_back(&mut self) {
        if self.beats.reading.take().is_none() {
            self.show_sessions_tab();
        } else {
            self.reconcile_detail();
        }
    }

    /// The heartbeat the keys act on: the one read whole, else the
    /// selected one.
    fn beats_target(&self) -> Option<Heartbeat> {
        self.beats.read().or_else(|| self.beats.selected()).cloned()
    }

    /// `e`: read whole, enable it; from the list, show it whole first (its
    /// prompt and command), so nothing runs unread.
    pub fn beats_enable(&mut self) {
        if self.beats.reading.is_none() {
            if let Some(id) = self.beats.selected().map(|h| h.id.clone()) {
                self.beats_read_whole(&id);
            }
            return;
        }
        self.beats_set_enabled(true);
    }

    fn beats_set_enabled(&mut self, enabled: bool) {
        let Some(heartbeat) = self.beats_target() else {
            return;
        };
        let Some(api) = self.api() else {
            self.set_status("Not connected to the daemon.");
            return;
        };
        let name = heartbeat.name.clone();
        self.exec.job(move || AppEvent::HeartbeatDone {
            result: api
                .heartbeat_enable(&heartbeat.id, enabled)
                .map(|_| match enabled {
                    true => format!("{name} runs on its schedule"),
                    false => format!("Paused {name}"),
                }),
        });
    }

    /// `r`: start a run of it now.
    pub fn beats_run(&mut self) {
        let Some(heartbeat) = self.beats_target() else {
            return;
        };
        let Some(api) = self.api() else {
            self.set_status("Not connected to the daemon.");
            return;
        };
        self.exec.job(move || AppEvent::HeartbeatDone {
            result: api
                .heartbeat_run(&heartbeat.id)
                .map(|session| format!("Started {}", session.name)),
        });
    }

    /// `c`: change it, in the form.
    pub fn beats_edit(&mut self) {
        if let Some(heartbeat) = self.beats_target() {
            self.edit_heartbeat(heartbeat);
        }
    }

    /// A click on one of the selected (or read) heartbeat's buttons.
    pub fn click_beat_action(&mut self, action: BeatAction) {
        let deleting = self.beats.deleting.take();
        self.show_left_tab(LeftTab::Beats);
        match action {
            BeatAction::Run => self.beats_run(),
            BeatAction::Enable => self.beats_enable(),
            BeatAction::Pause => self.beats_set_enabled(false),
            BeatAction::Edit => self.beats_edit(),
            BeatAction::Delete => self.beats_delete(deleting),
        }
    }

    /// `d`: the first asks, a second (next key) deletes it.
    fn beats_delete(&mut self, armed: Option<HeartbeatId>) {
        let Some(heartbeat) = self.beats_target() else {
            return;
        };
        if armed.as_ref() != Some(&heartbeat.id) {
            self.set_status(format!(
                "Delete heartbeat {}? Again deletes it (its runs stay).",
                heartbeat.name
            ));
            self.beats.deleting = Some(heartbeat.id);
            return;
        }
        let Some(api) = self.api() else {
            self.set_status("Not connected to the daemon.");
            return;
        };
        self.beats.reading = None;
        self.reconcile_detail();
        let name = heartbeat.name.clone();
        self.exec.job(move || AppEvent::HeartbeatDone {
            result: api
                .heartbeat_delete(&heartbeat.id)
                .map(|()| format!("Deleted heartbeat {name}")),
        });
    }

    /// How many of heartbeat `id`'s listed runs, and the sessions they
    /// started, wait for the user (a question, a permission).
    pub fn beats_waiting(&self, id: &HeartbeatId) -> usize {
        self.list
            .every_session()
            .filter(|session| {
                let of = session
                    .heartbeat
                    .as_ref()
                    .map(|run| &run.heartbeat)
                    .or(session
                        .heartbeat_run
                        .as_ref()
                        .map(|parent| &parent.heartbeat));
                of == Some(id)
                    && session.status == SessionStatus::Live
                    && session.lifecycle == Lifecycle::Blocked
            })
            .count()
    }

    /// The session the footer names while Heartbeats has the keys: the selected
    /// run's, reading a heartbeat whole.
    pub fn beats_session(&self) -> Option<&SessionView> {
        self.selected_run_session()
    }

    /// A click on row `index` (a heartbeat, or reading one, a run or a
    /// session under it): Heartbeats gets the keys and it's selected; again
    /// (a tap on a phone), Enter.
    pub fn click_beat_row(&mut self, index: usize) {
        let rows = self.beats_rows();
        let again = self.beats_has_keys()
            && match &self.beats.reading {
                Some(_) => self.beats_row_index(&rows) == index,
                None => self.beats.selected_index() == index,
            };
        self.show_left_tab(LeftTab::Beats);
        self.beats.deleting = None;
        match self.beats.reading.clone() {
            Some(_) => {
                self.beats_select_row(&rows, index);
                self.reconcile_detail();
            }
            None => {
                self.beats.on_new = false;
                if let Some(heartbeat) = self.beats.heartbeats.get(index) {
                    self.beats.selected = Some(heartbeat.id.clone());
                }
            }
        }
        if again || self.phone() {
            self.beats_enter();
        }
    }
}

/// `text` with its first letter upper case.
fn capitalized(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use session_core::heartbeat::Schedule;
    use session_core::model::{Creator, ScopeRoot};

    fn heartbeat(name: &str, waiting: bool) -> Heartbeat {
        Heartbeat {
            id: HeartbeatId::from_string(name),
            scope: ScopeRoot::from_canonical("/w".into()),
            name: name.into(),
            agent: Some("claude".into()),
            command: "claude".into(),
            prompt: "do it".into(),
            schedule: Some(Schedule::Every { minutes: 30 }),
            enabled: !waiting,
            awaiting_approval: waiting,
            created_by: Creator::User,
            created_at: 0,
            updated_at: 0,
            next_run_at: None,
            runs: 0,
            last_run: None,
        }
    }

    #[test]
    fn heartbeats_go_by_folder_and_name_and_the_selection_stays() {
        let mut view = BeatsView::default();
        view.take(vec![
            heartbeat("b", false),
            heartbeat("z", true),
            heartbeat("a", false),
        ]);
        let names: Vec<&str> = view.heartbeats.iter().map(|h| h.name.as_str()).collect();
        assert_eq!(names, ["a", "b", "z"], "one being set up among them");
        assert_eq!(view.selected().map(|h| h.name.as_str()), Some("a"));
        view.selected = Some(HeartbeatId::from_string("b"));
        view.reading = Some(HeartbeatId::from_string("a"));
        view.take(vec![heartbeat("b", false)]);
        assert_eq!(view.selected().map(|h| h.name.as_str()), Some("b"));
        assert!(view.reading.is_none(), "a heartbeat gone is no longer read");
    }

    #[test]
    fn new_heartbeat_is_the_row_after_the_last() {
        let mut view = BeatsView::default();
        assert!(view.new_selected(), "nothing else to select");
        view.take(vec![heartbeat("a", false)]);
        assert!(!view.new_selected());
        view.on_new = true;
        assert_eq!(view.selected_index(), 1);
        assert!(view.selected().is_none());
        // It stays selected as the heartbeats are read again.
        view.take(vec![heartbeat("a", false), heartbeat("b", false)]);
        assert_eq!(view.selected_index(), 2);
    }

    #[test]
    fn a_heartbeats_buttons_are_what_it_can_do() {
        let on = heartbeat("a", false);
        assert_eq!(
            BeatAction::of(&on),
            [
                BeatAction::Run,
                BeatAction::Pause,
                BeatAction::Edit,
                BeatAction::Delete
            ]
        );
        // One its agent is setting up, complete: run or enabled.
        let waiting = heartbeat("b", true);
        assert_eq!(
            BeatAction::of(&waiting),
            [
                BeatAction::Run,
                BeatAction::Enable,
                BeatAction::Edit,
                BeatAction::Delete
            ]
        );
        assert_eq!(BeatAction::Enable.label(), ("e", "enable"));
        let mut empty = heartbeat("c", false);
        empty.enabled = false;
        empty.prompt.clear();
        assert_eq!(
            BeatAction::of(&empty),
            [BeatAction::Edit, BeatAction::Delete]
        );
    }

    #[test]
    fn the_setup_prompt_is_one_line_naming_the_heartbeat() {
        let mut empty = heartbeat("Heartbeat \"2\"", false);
        empty.id = HeartbeatId::from_string("01ABC");
        empty.prompt.clear();
        let text = setup_prompt(&empty);
        assert!(text.contains("It's empty"), "{text}");
        let mut begun = empty.clone();
        begun.prompt = "Run the tests.\nFix them.".into();
        let begun = setup_prompt(&begun);
        assert!(begun.contains("heartbeat show hb_01ABC"), "{begun}");
        assert!(!begun.chars().any(char::is_control), "{begun}");
        assert!(!text.chars().any(char::is_control), "{text}");
        assert!(text.contains("hb_01ABC (\"Heartbeat 2\")"), "{text}");
        assert!(
            text.contains("heartbeat update hb_01ABC --prompt"),
            "{text}"
        );
    }
}
