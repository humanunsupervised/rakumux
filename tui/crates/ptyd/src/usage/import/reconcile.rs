//! Bounded, restart-safe repair of pre-existing unassigned usage events.
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use session_core::usage::UsageEvent;

use super::super::ledger::Ledger;
use super::super::links::{self, workspace_at, Links, Match};

const KEY: &str = "import:reconcile:v1";
const PAGE_LIMIT: i64 = 1000;
const DONE: &str = "done";

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Progress {
    highwater: i64,
    last_rowid: i64,
}

enum Cursor {
    Done,
    Running(Progress),
}

fn decode(value: &str) -> Option<Cursor> {
    if value == DONE {
        return Some(Cursor::Done);
    }
    serde_json::from_str(value).ok().map(Cursor::Running)
}

fn target(event: &UsageEvent) -> Option<(&'static str, &str)> {
    if event.session_id.is_some() || event.workspace_id.is_some() {
        return None;
    }
    let harness = match event.source.as_str() {
        "codex" => "codex",
        "claude-code" => "claude-code",
        _ => return None,
    };
    if event.harness.as_str() != harness {
        return None;
    }
    let (thread, turn) = event.run_id.split_once(':')?;
    if turn.is_empty() || !links::thread_id(thread) {
        return None;
    }
    Some((harness, thread))
}

fn highwater(conn: &Connection) -> Result<i64, String> {
    conn.query_row("SELECT COALESCE(MAX(rowid),0) FROM events", [], |row| {
        row.get(0)
    })
    .map_err(|_| super::storage_error())
}

fn page(conn: &Connection, progress: &Progress) -> Result<Vec<(i64, String)>, String> {
    let mut stmt = conn
        .prepare(
            "SELECT rowid,data FROM events WHERE rowid>?1 AND rowid<=?2
             ORDER BY rowid LIMIT ?3",
        )
        .map_err(|_| super::storage_error())?;
    let rows = stmt
        .query_map(
            params![progress.last_rowid, progress.highwater, PAGE_LIMIT],
            |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?)),
        )
        .map_err(|_| super::storage_error())?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row.map_err(|_| super::storage_error())?);
    }
    Ok(out)
}

pub(super) fn run(
    ledger: &mut Ledger,
    db: &Connection,
    links: &Links,
    now_ms: i64,
) -> Result<bool, String> {
    let mut progress = match ledger.cursor(KEY)?.as_deref().and_then(decode) {
        Some(Cursor::Done) => return Ok(false),
        Some(Cursor::Running(progress)) => progress,
        None => Progress {
            highwater: highwater(&ledger.conn)?,
            last_rowid: 0,
        },
    };

    if progress.highwater <= progress.last_rowid {
        ledger.commit(KEY, DONE, &[], now_ms)?;
        return Ok(false);
    }

    let rows = page(&ledger.conn, &progress)?;
    if let Some((last, _)) = rows.last() {
        progress.last_rowid = *last;
    }

    let mut updated = Vec::new();
    for (_, data) in &rows {
        let Ok(mut event) = serde_json::from_str::<UsageEvent>(data) else {
            continue;
        };
        let Some((harness, thread)) = target(&event) else {
            continue;
        };
        if let Match::Session(session) = links.resolve_at(harness, thread, event.at_ms) {
            let workspace =
                workspace_at(db, &session, event.at_ms).map_err(|_| super::registry_error())?;
            event.session_id = Some(session);
            event.workspace_id = workspace;
            updated.push(event);
        }
    }

    let done = (rows.len() as i64) < PAGE_LIMIT || progress.last_rowid >= progress.highwater;
    let value = if done {
        DONE.to_owned()
    } else {
        serde_json::to_string(&progress).map_err(|_| "invalid usage cursor".to_string())?
    };
    ledger.commit(KEY, &value, &updated, now_ms)?;
    Ok(!done)
}
