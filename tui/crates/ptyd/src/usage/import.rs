//! Incremental usage ingestion for Codex threads and delegated jobs.
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use rusqlite::{params, Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use session_core::paths::Layout;
use session_core::usage::UsageEvent;

use super::ledger::Ledger;
use super::links::{workspace_at, Links, Match};
use super::rollout::State;

mod other;
mod reconcile;

const BYTE_BUDGET: usize = 16 * 1024 * 1024;
const CHUNK_BUDGET: usize = 512 * 1024;
const JOBS_INTERVAL_MS: i64 = 15_000;

const MACHINE_KEY: &str = "import:machine_id";
const ROTATION_KEY: &str = "import:codex:rotation";
const THREAD_PREFIX: &str = "import:codex:thread:";
const JOBS_LAST_KEY: &str = "import:jobs:last_ms";

#[derive(Default, Clone, Debug, Serialize, Deserialize)]
struct ThreadCursor {
    #[serde(default)]
    offset: u64,
    #[serde(default)]
    state: State,
    #[serde(default)]
    latest_run: Option<String>,
    /// Job ID to parent run. `None` records an observed conflict.
    #[serde(default)]
    launched: BTreeMap<String, Option<String>>,
}

struct ActiveThread {
    index: usize,
    thread: String,
    path: PathBuf,
    cursor: ThreadCursor,
    done: bool,
}

struct ChunkResult {
    offset: u64,
    more: bool,
    changed: bool,
    events: Vec<UsageEvent>,
}

#[derive(Clone)]
struct Candidate {
    run_id: String,
    thread: String,
}

struct IndexEntry {
    candidate: Option<Candidate>,
    ambiguous: bool,
    private: bool,
}

fn storage_error() -> String {
    "usage storage unavailable".into()
}

fn registry_error() -> String {
    "usage registry unavailable".into()
}

fn safe_slug(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 128
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-._:/".contains(&b))
}

fn valid_ulid(s: &str) -> bool {
    let bytes = s.as_bytes();
    if bytes.len() != 26 {
        return false;
    }
    const ALPHABET: &[u8] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
    let upper: Vec<u8> = bytes.iter().map(u8::to_ascii_uppercase).collect();
    upper[0] <= b'7' && upper.iter().all(|b| ALPHABET.contains(b))
}

fn thread_key(thread: &str) -> String {
    format!("{THREAD_PREFIX}{thread}")
}

fn machine_id(home: &Path, ledger: &mut Ledger, now_ms: i64) -> Result<String, String> {
    let path = home.join(".rakumux").join("sensagent").join("machine.json");
    let from_file = fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        .and_then(|row| row.get("id")?.as_str().map(str::to_owned))
        .filter(|id| valid_ulid(id));

    let stored = ledger.cursor(MACHINE_KEY)?.filter(|id| safe_slug(id));
    let id = match (from_file, stored) {
        (Some(id), _) => id,
        (None, Some(id)) => id,
        (None, None) => {
            let generated = session_core::ids::SessionId::generate().as_str().to_owned();
            if !safe_slug(&generated) {
                return Err("invalid generated machine id".into());
            }
            generated
        }
    };

    if ledger.cursor(MACHINE_KEY)?.as_deref() != Some(id.as_str()) {
        ledger.commit(MACHINE_KEY, &id, &[], now_ms)?;
    }
    Ok(id)
}

fn explicit_turn_id(row: &Value) -> Option<&str> {
    let payload = row.get("payload");
    let top = row.get("type").and_then(Value::as_str);
    let inner = payload.and_then(|p| p.get("type")).and_then(Value::as_str);
    let kind = top.or(inner)?;
    let direct = || row.get("turn_id").and_then(Value::as_str);
    let nested = || {
        payload
            .and_then(|p| p.get("turn_id"))
            .and_then(Value::as_str)
    };
    match kind {
        "turn_context" => nested().or_else(direct),
        "task_started" => nested().or_else(direct),
        "event_msg" if inner == Some("task_started") => nested().or_else(direct),
        _ => None,
    }
}

fn record_launch(launched: &mut BTreeMap<String, Option<String>>, job: String, run: &str) {
    match launched.get_mut(&job) {
        None => {
            launched.insert(job, Some(run.to_owned()));
        }
        Some(current) if current.as_deref() == Some(run) => {}
        Some(current) => *current = None,
    }
}

fn chunk(
    active: &mut ActiveThread,
    budget: usize,
    machine: &str,
    db: &Connection,
    links: &Links,
) -> Result<ChunkResult, String> {
    let before = active.cursor.offset;
    let mut events = Vec::new();
    let mut changed = false;
    let mut failed = false;
    let thread = active.thread.clone();

    let result = super::scan::lines(&active.path, before, budget, |row| {
        if failed {
            return;
        }
        if let Some(turn) = explicit_turn_id(&row) {
            if safe_slug(turn) {
                let run = format!("{thread}:{turn}");
                if active.cursor.latest_run.as_deref() != Some(run.as_str()) {
                    active.cursor.latest_run = Some(run);
                    changed = true;
                }
            }
        }
        if let Some(run) = active.cursor.latest_run.clone() {
            for job in super::jobs::launched(&row) {
                if safe_slug(&job) {
                    record_launch(&mut active.cursor.launched, job, &run);
                    changed = true;
                }
            }
        }
        if let Some(mut event) = active.cursor.state.consume(&row, &thread, machine) {
            match links.resolve_at("codex", &thread, event.at_ms) {
                Match::Private => return,
                Match::Unknown => {
                    event.session_id = None;
                    event.workspace_id = None;
                }
                Match::Session(session) => {
                    event.session_id = Some(session.clone());
                    match workspace_at(db, &session, event.at_ms) {
                        Ok(workspace) => event.workspace_id = workspace,
                        Err(_) => {
                            failed = true;
                            return;
                        }
                    }
                }
            }
            if let Some(parent) = links.codex_parent(&thread) {
                event.delegated = true;
                if event.parent_run_id.is_none() {
                    event.parent_run_id = Some(format!("thread:{parent}"));
                }
            }
            events.push(event);
        }
    });

    let (offset, more) = result.map_err(|e| format!("usage scan failed: {e}"))?;
    if failed {
        return Err(registry_error());
    }
    if offset != before {
        active.cursor.offset = offset;
        changed = true;
    }
    Ok(ChunkResult {
        offset,
        more,
        changed,
        events,
    })
}

fn commit_thread(
    ledger: &mut Ledger,
    thread: &str,
    cursor: &ThreadCursor,
    events: &[UsageEvent],
    now_ms: i64,
) -> Result<(), String> {
    let value = serde_json::to_string(cursor).map_err(|_| "invalid usage cursor".to_string())?;
    ledger.commit(&thread_key(thread), &value, events, now_ms)
}

fn reset_if_truncated(
    ledger: &mut Ledger,
    thread: &str,
    cursor: &mut ThreadCursor,
    len: u64,
    now_ms: i64,
) -> Result<(), String> {
    if len < cursor.offset {
        *cursor = ThreadCursor::default();
        commit_thread(ledger, thread, cursor, &[], now_ms)?;
    }
    Ok(())
}

fn load_cursor(ledger: &Ledger, thread: &str) -> Result<ThreadCursor, String> {
    match ledger.cursor(&thread_key(thread))? {
        Some(value) => Ok(serde_json::from_str(&value).unwrap_or_default()),
        None => Ok(ThreadCursor::default()),
    }
}

fn load_all_thread_cursors(ledger: &Ledger) -> Result<Vec<(String, ThreadCursor)>, String> {
    let mut stmt = ledger
        .conn
        .prepare("SELECT key,value FROM cursors WHERE key LIKE ?1")
        .map_err(|_| storage_error())?;
    let pattern = format!("{THREAD_PREFIX}%");
    let rows = stmt
        .query_map([pattern], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })
        .map_err(|_| storage_error())?;
    let mut result = Vec::new();
    for row in rows {
        let (key, value) = row.map_err(|_| storage_error())?;
        let Some(thread) = key.strip_prefix(THREAD_PREFIX) else {
            continue;
        };
        if !safe_slug(thread) {
            continue;
        }
        if let Ok(cursor) = serde_json::from_str::<ThreadCursor>(&value) {
            result.push((thread.to_owned(), cursor));
        }
    }
    Ok(result)
}

fn build_job_index(ledger: &Ledger, links: &Links) -> Result<HashMap<String, IndexEntry>, String> {
    let cursors = load_all_thread_cursors(ledger)?;
    let mut index: HashMap<String, IndexEntry> = HashMap::new();
    for (thread, cursor) in cursors {
        let private = matches!(links.resolve("codex", &thread), Match::Private);
        for (job, run) in cursor.launched {
            let entry = index.entry(job).or_insert_with(|| IndexEntry {
                candidate: None,
                ambiguous: false,
                private: false,
            });
            if private {
                entry.private = true;
            }
            let Some(run_id) = run else {
                entry.ambiguous = true;
                continue;
            };
            match &entry.candidate {
                None => {
                    entry.candidate = Some(Candidate {
                        run_id,
                        thread: thread.clone(),
                    });
                }
                Some(existing) if existing.run_id == run_id && existing.thread == thread => {}
                Some(_) => entry.ambiguous = true,
            }
        }
    }
    Ok(index)
}

fn lookup_job<'a>(
    index: &'a HashMap<String, IndexEntry>,
    event: &UsageEvent,
) -> Option<&'a IndexEntry> {
    if let Some(entry) = index.get(&event.id) {
        return Some(entry);
    }
    event
        .task_id
        .as_deref()
        .filter(|task| *task != event.id)
        .and_then(|task| index.get(task))
}

fn remove_delegate(ledger: &Ledger, event: &UsageEvent) -> Result<(), String> {
    ledger
        .conn
        .execute(
            "DELETE FROM events WHERE machine=?1 AND source=?2 AND id=?3",
            params![event.machine, event.source, event.id],
        )
        .map(|_| ())
        .map_err(|_| storage_error())
}

fn link_and_commit_jobs(
    ledger: &mut Ledger,
    home: &Path,
    db: &Connection,
    links: &Links,
    machine: &str,
    index: &HashMap<String, IndexEntry>,
    now_ms: i64,
) -> Result<(), String> {
    let last = ledger
        .cursor(JOBS_LAST_KEY)?
        .and_then(|v| v.parse::<i64>().ok());
    if let Some(last) = last {
        if now_ms >= last && now_ms - last < JOBS_INTERVAL_MS {
            return Ok(());
        }
    }

    let jobs = super::jobs::collect(home, machine);
    let mut rows = Vec::with_capacity(jobs.len());
    for mut event in jobs {
        match lookup_job(index, &event) {
            None => {
                event.parent_run_id = None;
                rows.push(event);
            }
            Some(entry) if entry.private => {
                remove_delegate(ledger, &event)?;
            }
            Some(entry) => {
                let parent = if entry.ambiguous {
                    None
                } else {
                    entry.candidate.as_ref()
                };
                let Some(parent) = parent else {
                    event.parent_run_id = None;
                    event.session_id = None;
                    event.workspace_id = None;
                    rows.push(event);
                    continue;
                };
                event.parent_run_id = Some(parent.run_id.clone());
                match links.resolve_at("codex", &parent.thread, event.at_ms) {
                    Match::Private => {
                        remove_delegate(ledger, &event)?;
                    }
                    Match::Unknown => {
                        event.session_id = None;
                        event.workspace_id = None;
                        rows.push(event);
                    }
                    Match::Session(session) => {
                        event.session_id = Some(session.clone());
                        event.workspace_id = workspace_at(db, &session, event.at_ms)
                            .map_err(|_| registry_error())?;
                        rows.push(event);
                    }
                }
            }
        }
    }
    let checkpoint = now_ms.to_string();
    ledger.commit(JOBS_LAST_KEY, &checkpoint, &rows, now_ms)
}

fn stored_rotation(ledger: &Ledger) -> Result<usize, String> {
    Ok(ledger
        .cursor(ROTATION_KEY)?
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(0))
}

fn save_rotation(ledger: &mut Ledger, rotation: usize, now_ms: i64) -> Result<(), String> {
    let value = rotation.to_string();
    if ledger.cursor(ROTATION_KEY)?.as_deref() != Some(value.as_str()) {
        ledger.commit(ROTATION_KEY, &value, &[], now_ms)?;
    }
    Ok(())
}

/// Ingest one bounded, incremental slice of usage data.
///
/// Returns `Ok(true)` when ingestion is partial because data remains for a
/// later tick or another collector reported partial progress.
pub fn tick(layout: &Layout, ledger: &mut Ledger, now_ms: i64) -> Result<bool, String> {
    ledger.purge(now_ms)?;
    if !ledger.settings()?.enabled {
        return Ok(false);
    }

    let home = layout
        .home
        .parent()
        .ok_or_else(|| "invalid home path".to_string())?;
    let machine = machine_id(home, ledger, now_ms)?;

    let db = Connection::open_with_flags(layout.registry_db(), OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|_| registry_error())?;
    let links = Links::load(&db).map_err(|_| registry_error())?;
    let links = links
        .with_codex_children(home)
        .map_err(|_| registry_error())?;
    let reconcile_partial = reconcile::run(ledger, &db, &links, now_ms)?;

    let threads = super::scan::codex(home)?;
    let mut seen = HashSet::new();
    let mut ordered = Vec::new();
    for (thread, path) in threads {
        if safe_slug(&thread) && seen.insert(thread.clone()) {
            ordered.push((thread, path));
        }
    }

    let mut active = Vec::new();
    for (index, (thread, path)) in ordered.iter().enumerate() {
        let metadata = match fs::metadata(path) {
            Ok(meta) => meta,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
            Err(err) => return Err(format!("usage scan failed: {err}")),
        };
        let mut cursor = load_cursor(ledger, thread)?;
        reset_if_truncated(ledger, thread, &mut cursor, metadata.len(), now_ms)?;
        if metadata.len() > cursor.offset {
            active.push(ActiveThread {
                index,
                thread: thread.clone(),
                path: path.clone(),
                cursor,
                done: false,
            });
        }
    }

    let n = ordered.len();
    let mut rotation = if n == 0 {
        0
    } else {
        stored_rotation(ledger)? % n
    };
    let mut partial = false;

    if !active.is_empty() {
        let count = active.len();
        let start = active.iter().position(|a| a.index >= rotation).unwrap_or(0);
        let mut remaining = BYTE_BUDGET;
        let mut last_index: Option<usize> = None;

        while remaining > 0 {
            let mut any = false;
            let mut round_progress = false;
            for checked in 0..count {
                let pos = (start + checked) % count;
                if active[pos].done {
                    continue;
                }
                any = true;
                last_index = Some(active[pos].index);
                let before = active[pos].cursor.offset;
                let budget = remaining.min(CHUNK_BUDGET);
                let out = chunk(&mut active[pos], budget, &machine, &db, &links)?;
                let delta = out.offset.saturating_sub(before) as usize;
                let charged = if out.more { budget } else { delta };
                remaining = remaining.saturating_sub(charged.min(remaining));
                if delta > 0 {
                    round_progress = true;
                }
                if out.changed || !out.events.is_empty() || delta > 0 {
                    commit_thread(
                        ledger,
                        &active[pos].thread,
                        &active[pos].cursor,
                        &out.events,
                        now_ms,
                    )?;
                }

                if out.more && delta == 0 {
                    if remaining > 0 {
                        let retry_budget = remaining;
                        let retry = chunk(&mut active[pos], retry_budget, &machine, &db, &links)?;
                        let delta2 = retry.offset.saturating_sub(out.offset) as usize;
                        let charged2 = if retry.more { retry_budget } else { delta2 };
                        remaining = remaining.saturating_sub(charged2.min(remaining));
                        if delta2 > 0 {
                            round_progress = true;
                        }
                        if retry.changed || !retry.events.is_empty() || delta2 > 0 {
                            commit_thread(
                                ledger,
                                &active[pos].thread,
                                &active[pos].cursor,
                                &retry.events,
                                now_ms,
                            )?;
                        }
                        if !retry.more {
                            active[pos].done = true;
                        }
                    }
                } else if !out.more {
                    active[pos].done = true;
                }

                if remaining == 0 {
                    break;
                }
            }
            if remaining == 0 || !any || !round_progress {
                break;
            }
            if active.iter().all(|a| a.done) {
                break;
            }
        }

        partial = active.iter().any(|a| !a.done);
        if let Some(index) = last_index {
            rotation = (index + 1) % n;
        }
        save_rotation(ledger, rotation, now_ms)?;
    }

    let index = build_job_index(ledger, &links)?;
    link_and_commit_jobs(ledger, home, &db, &links, &machine, &index, now_ms)?;

    let other_partial = other::collect(home, &machine, &db, &links, ledger, now_ms)?;
    Ok(partial || reconcile_partial || other_partial)
}
