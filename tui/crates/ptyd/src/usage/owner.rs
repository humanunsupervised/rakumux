use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use session_core::paths::Layout;
use session_core::usage::{UsageQuery, UsageReport, UsageSettings};

use super::ledger::Ledger;

const STALE_MS: i64 = 30_000;

const COVERAGE: [&str; 6] = [
    "Codex",
    "Delegate",
    "OpenCode",
    "Claude Code",
    "Pi",
    "Other agents (unsupported)",
];

#[derive(Default)]
struct State {
    busy: AtomicBool,
    error: AtomicBool,
    updated_ms: AtomicI64,
}

pub struct Owner {
    layout: Arc<Layout>,
    stop: Arc<AtomicBool>,
    state: Arc<State>,
    worker: Option<JoinHandle<()>>,
}

impl Owner {
    pub fn new(layout: Layout) -> Self {
        let layout = Arc::new(layout);
        let stop = Arc::new(AtomicBool::new(false));
        let state = Arc::new(State::default());
        let worker = if is_default_home(layout.as_ref()) {
            let worker_layout = Arc::clone(&layout);
            let worker_stop = Arc::clone(&stop);
            let worker_state = Arc::clone(&state);
            thread::Builder::new()
                .name("usage-owner".into())
                .spawn(move || run(worker_layout, worker_stop, worker_state))
                .ok()
        } else {
            None
        };
        Self {
            layout,
            stop,
            state,
            worker,
        }
    }

    pub fn query(&self, q: &UsageQuery) -> Result<UsageReport, String> {
        let db = self.layout.home.join("usage.sqlite3");
        let ledger = Ledger::open(&db)?;
        let mut rows = ledger.events(q.from_ms, q.to_ms, 50001)?;
        let more = rows.len() > 50_000;
        if more {
            rows.truncate(50_000);
        }
        let mut report = session_core::usage::report::report(&rows, q)?;
        let settings = ledger.settings()?;
        report.enabled = settings.enabled;
        report.retention_days = settings.retention_days;
        report.coverage = COVERAGE.iter().map(|source| source.to_string()).collect();
        let updated = self.state.updated_ms.load(Ordering::Relaxed);
        let now = now_ms();
        let stale = updated == 0 || now.saturating_sub(updated) > STALE_MS;
        let worker_absent_or_finished = self
            .worker
            .as_ref()
            .map_or(true, |worker| worker.is_finished());
        report.partial = report.partial
            || more
            || stale
            || worker_absent_or_finished
            || self.state.busy.load(Ordering::Relaxed)
            || self.state.error.load(Ordering::Relaxed);
        report.updated_ms = updated;
        Ok(report)
    }

    pub fn configure(&self, s: &UsageSettings) -> Result<(), String> {
        let db = self.layout.home.join("usage.sqlite3");
        let mut ledger = Ledger::open(&db)?;
        ledger.configure(s, now_ms())
    }
}

impl Drop for Owner {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(worker) = self.worker.take() {
            worker.thread().unpark();
        }
    }
}

fn run(layout: Arc<Layout>, stop: Arc<AtomicBool>, state: Arc<State>) {
    let db = layout.home.join("usage.sqlite3");
    let mut ledger: Option<Ledger> = None;
    while !stop.load(Ordering::Acquire) {
        let now = now_ms();
        let mut busy = false;
        let mut error = false;

        if ledger.is_none() {
            match Ledger::open(&db) {
                Ok(opened) => ledger = Some(opened),
                Err(_) => error = true,
            }
        }

        if let Some(ledger) = ledger.as_mut() {
            match ledger.settings() {
                Ok(settings) if settings.enabled => {
                    match super::import::tick(&layout, ledger, now) {
                        Ok(more) => {
                            busy = more;
                            state.updated_ms.store(now, Ordering::Relaxed);
                        }
                        Err(_) => error = true,
                    }
                }
                Ok(_) => {}
                Err(_) => error = true,
            }
        }

        state.busy.store(busy, Ordering::Relaxed);
        state.error.store(error, Ordering::Relaxed);

        let wait = if busy {
            Duration::from_secs(1)
        } else {
            Duration::from_secs(10)
        };
        let until = Instant::now() + wait;
        while !stop.load(Ordering::Acquire) {
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            thread::park_timeout(left);
        }
    }
}

fn is_default_home(layout: &Layout) -> bool {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .map(|home| home.join(".rakumux") == layout.home)
        .unwrap_or(false)
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}
