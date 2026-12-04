//! Persistent state for anonymous usage statistics (`~/.rakumux/usage-stats.json`).
//!
//! Stored separately from `config.json` with mode `0600` and atomic writes under
//! its own `flock` lock so concurrent TUI windows and CLI commands never clobber
//! each other or lose a declined consent.

use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::Result;
use serde::{Deserialize, Serialize};
use session_core::paths::Layout;

use super::events::{UsageEvent, MAX_QUEUE_LEN};

/// Filename under the Rakumux home directory (`~/.rakumux/usage-stats.json`).
pub const USAGE_STATS_FILE: &str = "usage-stats.json";

/// User consent for anonymous usage statistics.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Consent {
    Granted,
    Declined,
}

impl Consent {
    pub fn as_str(self) -> &'static str {
        match self {
            Consent::Granted => "granted",
            Consent::Declined => "declined",
        }
    }
}

/// On-disk state in `~/.rakumux/usage-stats.json`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct UsageState {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub consent: Option<Consent>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub install_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub first_run_at: Option<String>,
    /// Local day (`YYYY-MM-DD`) -> CLI subcommand name -> count.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub cli_counts: BTreeMap<String, BTreeMap<String, u64>>,
    /// Any unsent queued events persisted for inspection (`rakumux usage-stats show`)
    /// or flushing on the next run.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub queued_events: Vec<UsageEvent>,
}

impl UsageState {
    pub fn is_granted(&self) -> bool {
        self.consent == Some(Consent::Granted) && self.install_id.is_some()
    }
}

/// Locked, atomic persistence for `usage-stats.json`.
#[derive(Debug, Clone)]
pub struct UsageStore {
    path: PathBuf,
}

impl UsageStore {
    pub fn new(path: PathBuf) -> Self {
        Self { path }
    }

    pub fn for_layout(layout: &Layout) -> Self {
        Self::new(layout.home.join(USAGE_STATS_FILE))
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Read the current state; returns [`UsageState::default`] if the file does not exist.
    pub fn load(&self) -> Result<UsageState> {
        read_state(&self.path)
    }

    /// Grant consent, creating a 128-bit base32 `install_id` if absent and
    /// recording `first_run_at` if never set. Returns `(state, is_first_run)`.
    pub fn grant_consent(&self, now_rfc3339: &str) -> Result<(UsageState, bool)> {
        with_usage_lock(&self.path, || {
            let mut state = read_state(&self.path).unwrap_or_default();
            state.consent = Some(Consent::Granted);
            if state.install_id.is_none() {
                state.install_id = Some(session_core::remote::generate_token()?);
            }
            let first_run = state.first_run_at.is_none();
            if first_run {
                state.first_run_at = Some(now_rfc3339.to_string());
            }
            write_state_atomic(&self.path, &state)?;
            Ok((state, first_run))
        })
    }

    /// Decline / disable usage statistics: deletes `install_id` and clears
    /// all queued events and pending CLI counts.
    pub fn decline_consent(&self) -> Result<UsageState> {
        with_usage_lock(&self.path, || {
            let mut state = read_state(&self.path).unwrap_or_default();
            state.consent = Some(Consent::Declined);
            state.install_id = None;
            state.cli_counts.clear();
            state.queued_events.clear();
            write_state_atomic(&self.path, &state)?;
            Ok(state)
        })
    }

    /// Increment the local CLI subcommand count for `local_day` when consent is granted.
    /// Does nothing and creates no files when consent has not been granted.
    pub fn record_cli_command(&self, local_day: &str, command: &'static str) -> Result<bool> {
        // Fast path: do not touch disk or create lock files before consent is granted.
        if !self.path.exists() {
            return Ok(false);
        }
        with_usage_lock(&self.path, || {
            let mut state = read_state(&self.path).unwrap_or_default();
            if !state.is_granted() {
                return Ok(false);
            }
            let day = state.cli_counts.entry(local_day.to_string()).or_default();
            *day.entry(command.to_string()).or_insert(0) += 1;
            write_state_atomic(&self.path, &state)?;
            Ok(true)
        })
    }

    /// Drain all recorded `cli_counts` from disk (only when consent is granted).
    pub fn drain_cli_counts(&self) -> Result<BTreeMap<String, BTreeMap<String, u64>>> {
        if !self.path.exists() {
            return Ok(BTreeMap::new());
        }
        with_usage_lock(&self.path, || {
            let mut state = read_state(&self.path).unwrap_or_default();
            if !state.is_granted() || state.cli_counts.is_empty() {
                return Ok(BTreeMap::new());
            }
            let counts = std::mem::take(&mut state.cli_counts);
            write_state_atomic(&self.path, &state)?;
            Ok(counts)
        })
    }

    /// Drain persisted `queued_events` from disk (only when consent is granted).
    pub fn drain_queued_events(&self) -> Result<Vec<UsageEvent>> {
        if !self.path.exists() {
            return Ok(Vec::new());
        }
        with_usage_lock(&self.path, || {
            let mut state = read_state(&self.path).unwrap_or_default();
            if !state.is_granted() || state.queued_events.is_empty() {
                return Ok(Vec::new());
            }
            let events = std::mem::take(&mut state.queued_events);
            write_state_atomic(&self.path, &state)?;
            Ok(events)
        })
    }

    /// Persist unsent queued events (bounded to [`MAX_QUEUE_LEN`]) when consent is granted.
    pub fn store_queued_events(&self, mut events: Vec<UsageEvent>) -> Result<()> {
        if !self.path.exists() {
            return Ok(());
        }
        with_usage_lock(&self.path, || {
            let mut state = read_state(&self.path).unwrap_or_default();
            if !state.is_granted() {
                return Ok(());
            }
            if events.len() > MAX_QUEUE_LEN {
                let drop_count = events.len() - MAX_QUEUE_LEN;
                events.drain(..drop_count);
            }
            if state.queued_events == events {
                return Ok(());
            }
            state.queued_events = events;
            write_state_atomic(&self.path, &state)?;
            Ok(())
        })
    }
}

fn read_state(path: &Path) -> Result<UsageState> {
    match fs::read_to_string(path) {
        Ok(content) => Ok(serde_json::from_str(&content)?),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(UsageState::default()),
        Err(err) => Err(err.into()),
    }
}

fn write_state_atomic(path: &Path, state: &UsageState) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut content = serde_json::to_vec_pretty(state)?;
    content.push(b'\n');
    static SEQUENCE: AtomicU64 = AtomicU64::new(0);
    let sequence = SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let temporary = path.with_file_name(format!(
        ".usage-stats.{}.{}.tmp",
        std::process::id(),
        sequence
    ));
    let result = (|| -> Result<()> {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&temporary)?;
        file.write_all(&content)?;
        file.sync_all()?;
        fs::rename(&temporary, path)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

fn with_usage_lock<T>(path: &Path, operation: impl FnOnce() -> Result<T>) -> Result<T> {
    use std::os::fd::AsRawFd;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let name = path
        .file_name()
        .ok_or_else(|| anyhow::anyhow!("usage state path has no filename"))?;
    let lock_path = path.with_file_name(format!("{}.lock", name.to_string_lossy()));
    let lock = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(lock_path)?;
    loop {
        // SAFETY: lock is a valid open file descriptor borrowed for this flock call.
        if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX) } == 0 {
            break;
        }
        let error = std::io::Error::last_os_error();
        if error.kind() != std::io::ErrorKind::Interrupted {
            return Err(error.into());
        }
    }
    operation()
}
