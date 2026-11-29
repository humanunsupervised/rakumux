//! Live screens (`contracts/feed/` "Live screens"): while someone has a
//! session open on rakumux.com or in the app, its terminal as text, through
//! the realtime worker to them, stored nowhere. The worker says which of this
//! machine's sessions are watched (`screen_wanted`, over the realtime
//! connection, `poke.rs`); [`ScreenSync`] on the owner thread starts a
//! watcher for each one the session list has (live, never private) and stops
//! it once it's no longer wanted, or none was said for [`WANTED_FOR`].
//!
//! A watcher (`watch.rs`, a thread of its own) attaches to the session as an
//! observer, so it never takes control or changes the terminal's size, keeps
//! a passive emulator of it and, at most every 500 ms when it changed, puts a
//! frame (`frame.rs`: masked text rows, whole or those that changed, and
//! Claude Code's card while it works) in the [`Outbox`], which the realtime
//! connection's thread sends.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use session_core::ids::SessionId;

mod frame;
mod watch;

pub(crate) use frame::Ended;
pub(crate) use watch::watch;

/// What the session list says (`capabilities`), and the hello over the
/// realtime connection: this machine sends watched sessions' screens.
pub(crate) const LIVE_SCREENS: &str = "live_screens";
/// How long the worker's last `screen_wanted` holds: it says it again at
/// least every 10 s while someone watches.
const WANTED_FOR: Duration = Duration::from_secs(30);
/// A watcher that ended (the daemon couldn't attach it, or its stream
/// closed) is started again this much later while still wanted.
const RESTART_AFTER: Duration = Duration::from_secs(5);
/// The contract's bound on watched sessions.
const MAX_WATCHED: usize = 16;
/// Frames waiting this long a queue mean the connection doesn't keep up (or
/// is closing): they're dropped and every watcher sends a whole frame next.
const MAX_QUEUED: usize = 64;

/// What one watcher and the owner share.
#[derive(Debug, Default)]
pub(crate) struct Shared {
    /// Stop as soon as it can.
    pub stop: AtomicBool,
    /// Send a whole frame next (a viewer came, or missed one).
    pub resync: AtomicBool,
    /// Read the agent's card (Claude Code, while it works).
    pub card: AtomicBool,
    /// The watcher ended by itself.
    pub done: AtomicBool,
}

/// Frames for the realtime connection, which drains them; shared by every
/// watcher. Closed while no connection runs: frames are dropped then.
#[derive(Clone, Debug, Default)]
pub(crate) struct Outbox(Arc<Mutex<OutboxState>>);

#[derive(Debug, Default)]
struct OutboxState {
    open: bool,
    queue: VecDeque<String>,
    /// Bumped whenever frames are dropped: a watcher that sees another epoch
    /// sends a whole frame next.
    epoch: u64,
}

impl Outbox {
    fn lock(&self) -> MutexGuard<'_, OutboxState> {
        self.0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// A connection opened (frames go to it) or closed (frames are dropped).
    pub fn set_open(&self, open: bool) {
        let mut state = self.lock();
        if state.open != open || !open {
            state.queue.clear();
            state.epoch += 1;
        }
        state.open = open;
    }

    /// Queue `message`, unless closed or too many wait (then every frame
    /// waiting is dropped too). Returns the epoch after: another one than the
    /// sender knew says what it sent before is lost.
    pub fn push(&self, message: String) -> u64 {
        let mut state = self.lock();
        if !state.open {
            return state.epoch;
        }
        if state.queue.len() >= MAX_QUEUED {
            state.queue.clear();
            state.epoch += 1;
        } else {
            state.queue.push_back(message);
        }
        state.epoch
    }

    pub fn epoch(&self) -> u64 {
        self.lock().epoch
    }

    /// Everything queued, oldest first.
    pub fn take(&self) -> Vec<String> {
        self.lock().queue.drain(..).collect()
    }
}

/// Whether a wanted session may be watched, as the session list has it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Target {
    /// Live and listed: watch it, with its agent's card when `card`.
    Watch { card: bool },
    /// Listed but its terminal isn't running.
    NotLive,
    /// Private, another machine's, or not in the list at all.
    Private,
}

struct Watched {
    shared: Arc<Shared>,
    /// When a watcher that ended may start again.
    restart_at: Duration,
}

/// Starts a watcher thread for a session: false when it couldn't.
pub(crate) type Spawn = Box<dyn FnMut(&SessionId, Arc<Shared>) -> bool>;

/// The watched sessions, on the owner thread.
pub(crate) struct ScreenSync {
    enabled: bool,
    /// A realtime connection is open.
    open: bool,
    /// Each wanted session and until when.
    wanted: BTreeMap<SessionId, Duration>,
    watching: HashMap<SessionId, Watched>,
    /// Wanted sessions told why they send nothing (`screen_end`) and not told
    /// again until that changes.
    ended: HashMap<SessionId, Ended>,
    outbox: Outbox,
    spawn: Spawn,
}

impl ScreenSync {
    pub fn new(outbox: Outbox, spawn: Spawn) -> Self {
        Self {
            enabled: false,
            open: false,
            wanted: BTreeMap::new(),
            watching: HashMap::new(),
            ended: HashMap::new(),
            outbox,
            spawn,
        }
    }

    pub fn outbox(&self) -> &Outbox {
        &self.outbox
    }

    /// Follow the account (signed in, the feed on, the name confirmed): off,
    /// nothing is watched.
    pub fn set_enabled(&mut self, enabled: bool) {
        if enabled != self.enabled {
            self.enabled = enabled;
            if !enabled {
                self.stop_all();
            }
        }
    }

    /// The realtime connection opened or closed: what it said is forgotten
    /// either way (a new one says it again).
    pub fn connection(&mut self, open: bool) {
        if !open && !self.open {
            return;
        }
        self.open = open;
        self.stop_all();
        self.outbox.set_open(open);
    }

    fn stop_all(&mut self) {
        self.wanted.clear();
        self.ended.clear();
        for (_, watched) in self.watching.drain() {
            watched.shared.stop.store(true, Ordering::SeqCst);
        }
    }

    /// The worker's `screen_wanted`: these sessions now (the whole set), whole
    /// frames for those in `resync`.
    pub fn wanted(&mut self, sessions: &[SessionId], resync: &[SessionId], now: Duration) {
        if !self.enabled {
            return;
        }
        self.wanted.retain(|id, _| sessions.contains(id));
        for id in sessions.iter().take(MAX_WATCHED) {
            self.wanted.insert(id.clone(), now + WANTED_FOR);
        }
        for id in resync {
            if let Some(watched) = self.watching.get(id) {
                watched.shared.resync.store(true, Ordering::SeqCst);
            }
            // Told why it sends nothing: told again.
            self.ended.remove(id);
        }
    }

    /// Start and stop watchers as wanted and as `target` says each wanted
    /// session may be.
    pub fn follow(&mut self, now: Duration, target: &dyn Fn(&SessionId) -> Target) {
        self.wanted.retain(|_, until| now < *until);
        let wanted = &self.wanted;
        self.watching.retain(|id, watched| {
            let keep = wanted.contains_key(id);
            if !keep {
                watched.shared.stop.store(true, Ordering::SeqCst);
            }
            keep
        });
        self.ended.retain(|id, _| wanted.contains_key(id));
        let ids: Vec<SessionId> = self.wanted.keys().cloned().collect();
        for id in ids {
            match target(&id) {
                Target::Watch { card } => {
                    self.ended.remove(&id);
                    self.watch(&id, card, now);
                }
                Target::NotLive => self.end(&id, Ended::NotLive),
                Target::Private => self.end(&id, Ended::Private),
            }
        }
    }

    fn watch(&mut self, id: &SessionId, card: bool, now: Duration) {
        if let Some(watched) = self.watching.get_mut(id) {
            watched.shared.card.store(card, Ordering::SeqCst);
            if !watched.shared.done.load(Ordering::SeqCst) {
                return;
            }
            if now < watched.restart_at {
                return;
            }
            self.watching.remove(id);
        }
        let shared = Arc::new(Shared::default());
        shared.card.store(card, Ordering::SeqCst);
        let restart_at = now + RESTART_AFTER;
        if !(self.spawn)(id, shared.clone()) {
            shared.done.store(true, Ordering::SeqCst);
        }
        self.watching
            .insert(id.clone(), Watched { shared, restart_at });
    }

    /// `id` sends nothing, for `why`: its watcher stops and its viewers are
    /// told once.
    fn end(&mut self, id: &SessionId, why: Ended) {
        if let Some(watched) = self.watching.remove(id) {
            watched.shared.stop.store(true, Ordering::SeqCst);
        }
        if self.ended.get(id) != Some(&why) {
            self.ended.insert(id.clone(), why);
            self.outbox.push(frame::end(id, why));
        }
    }

    /// The sessions watched now, for tests.
    #[cfg(test)]
    fn watching(&self) -> Vec<SessionId> {
        let mut ids: Vec<SessionId> = self
            .watching
            .iter()
            .filter(|(_, watched)| !watched.shared.done.load(Ordering::SeqCst))
            .map(|(id, _)| id.clone())
            .collect();
        ids.sort();
        ids
    }
}

#[cfg(test)]
mod tests;
