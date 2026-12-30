use crate::usage::ledger::Ledger;
use crate::usage::links::{workspace_at, Links, Match};
use crate::usage::providers;
use crate::usage::scan;
use rusqlite::{params, Connection, OpenFlags, OptionalExtension};
use serde_json::{json, Value};
use session_core::usage::UsageEvent;
use std::fs;
use std::path::Path;

const TICK_BUDGET: usize = 8 * 1024 * 1024 + 1;
const DB_PAGE: usize = 500;
const OPAQUE_MAX: usize = 128;

struct DbCursor {
    time: i64,
    id: String,
}

fn db_error(_: rusqlite::Error) -> String {
    "usage source unavailable".into()
}

fn opaque(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= OPAQUE_MAX
        && value.bytes().all(|b| (0x21..=0x7e).contains(&b))
}

fn source_key(kind: &str, path: &Path) -> String {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for byte in kind.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash ^= 0xff;
    hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    for byte in path.to_string_lossy().bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("other:{kind}:{hash:016x}")
}

fn read_file_cursor(raw: Option<&str>) -> (u64, String) {
    let Some(raw) = raw else {
        return (0, String::new());
    };
    if let Ok(offset) = raw.parse::<u64>() {
        return (offset, String::new());
    }
    let Ok(value) = serde_json::from_str::<Value>(raw) else {
        return (0, String::new());
    };
    let offset = value.get("offset").and_then(Value::as_u64).unwrap_or(0);
    let conversation = value
        .get("conversation")
        .and_then(Value::as_str)
        .filter(|value| opaque(value))
        .unwrap_or_default()
        .to_owned();
    (offset, conversation)
}

fn write_file_cursor(offset: u64, conversation: &str) -> String {
    if conversation.is_empty() {
        json!({ "offset": offset }).to_string()
    } else {
        json!({ "offset": offset, "conversation": conversation }).to_string()
    }
}

fn read_db_cursor(raw: Option<&str>) -> Option<DbCursor> {
    let value = serde_json::from_str::<Value>(raw?).ok()?;
    let time = value
        .get("time")
        .or_else(|| value.get("time_updated"))
        .and_then(Value::as_i64)?;
    let id = value.get("id").and_then(Value::as_str)?;
    if id.is_empty() {
        return None;
    }
    Some(DbCursor {
        time,
        id: id.to_owned(),
    })
}

fn attach(
    db: &Connection,
    links: &Links,
    harness: &str,
    conversation: &str,
    mut event: UsageEvent,
) -> Result<Option<UsageEvent>, String> {
    match links.resolve(harness, conversation) {
        Match::Private => Ok(None),
        Match::Unknown => {
            event.session_id = None;
            event.workspace_id = None;
            Ok(Some(event))
        }
        Match::Session(session) => {
            let workspace = workspace_at(db, &session, event.at_ms)
                .map_err(|_| "usage links unavailable".to_string())?;
            event.session_id = Some(session);
            event.workspace_id = workspace;
            Ok(Some(event))
        }
    }
}

fn is_true(value: &Value, key: &str) -> bool {
    matches!(value.get(key), Some(Value::Bool(true)))
}

fn ignored_opencode(data: &Value) -> bool {
    if is_true(data, "ephemeral")
        || is_true(data, "isEphemeral")
        || is_true(data, "ephemeralDelegate")
        || is_true(data, "ephemeral_delegate")
        || is_true(data, "summary")
        || is_true(data, "isSummary")
    {
        return true;
    }
    if matches!(data.get("ephemeral"), Some(Value::Object(_)))
        || matches!(data.get("summary"), Some(Value::Object(_)))
    {
        return true;
    }
    if matches!(
        data.get("type").and_then(Value::as_str),
        Some("summary" | "ephemeral" | "delegate")
    ) {
        return true;
    }
    if let Some(agent) = data
        .get("agent")
        .or_else(|| data.get("mode"))
        .and_then(Value::as_str)
    {
        if matches!(agent, "title" | "summary" | "compaction") {
            return true;
        }
    }
    if let Some(meta) = data.get("metadata") {
        if is_true(meta, "ephemeral") || is_true(meta, "summary") {
            return true;
        }
    }
    if let Some(delegate) = data.get("delegate") {
        if is_true(delegate, "ephemeral") {
            return true;
        }
    }
    false
}

fn opencode_partial(data: &Value) -> bool {
    let Some(time) = data.get("time").and_then(Value::as_object) else {
        return false;
    };
    let completed = time
        .get("completed")
        .map_or(false, |value| !value.is_null());
    let settled = data.get("finish").map_or(false, |value| !value.is_null())
        || data.get("error").map_or(false, |value| !value.is_null());
    !completed && !settled
}

fn collect_opencode(
    path: &Path,
    machine: &str,
    db: &Connection,
    links: &Links,
    ledger: &mut Ledger,
    now_ms: i64,
) -> Result<bool, String> {
    if !path.is_file() {
        return Ok(false);
    }
    let conn =
        Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).map_err(db_error)?;
    let present = conn
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type='table' AND name='session_message'",
            [],
            |_| Ok(()),
        )
        .optional()
        .map_err(db_error)?
        .is_some();
    if !present {
        return Ok(false);
    }

    let key = source_key("opencode", path);
    let raw_cursor = ledger.cursor(&key)?;
    let cursor = read_db_cursor(raw_cursor.as_deref());
    let (time, id) = match &cursor {
        Some(cursor) => (Some(cursor.time), Some(cursor.id.as_str())),
        None => (None, None),
    };
    let mut stmt = conn
        .prepare(
            "SELECT id,session_id,data,time_updated FROM session_message
             WHERE \"type\"='assistant'
               AND (?1 IS NULL OR time_updated > ?1
                    OR (time_updated = ?1 AND id > ?2))
             ORDER BY time_updated ASC, id ASC
             LIMIT 501",
        )
        .map_err(db_error)?;
    let rows = stmt
        .query_map(params![time, id], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, Option<String>>(1)?,
                row.get::<_, Option<String>>(2)?,
                row.get::<_, i64>(3)?,
            ))
        })
        .map_err(db_error)?;

    let mut events = Vec::new();
    let mut last = None;
    let mut seen = 0usize;
    let mut unfinished = false;
    for row in rows {
        let (row_id, session_id, data, updated) = row.map_err(db_error)?;
        if seen == DB_PAGE {
            unfinished = true;
            break;
        }
        seen += 1;
        last = Some(DbCursor {
            time: updated,
            id: row_id.clone(),
        });
        let session_id = session_id.unwrap_or_default();
        let Some(raw) = data else {
            continue;
        };
        let Ok(mut value) = serde_json::from_str::<Value>(&raw) else {
            continue;
        };
        if !value.is_object() || ignored_opencode(&value) || opencode_partial(&value) {
            continue;
        }
        if let Some(object) = value.as_object_mut() {
            if object
                .get("role")
                .map_or(true, |role| role.is_null() || role.as_str() == Some(""))
            {
                object.insert("role".to_owned(), Value::String("assistant".to_owned()));
            }
            let missing = object
                .get("id")
                .and_then(Value::as_str)
                .map_or(true, str::is_empty);
            if missing {
                object.insert("id".to_owned(), Value::String(row_id.clone()));
            }
        }
        let Some(mut event) = providers::parse(&value, "opencode", &session_id, machine) else {
            continue;
        };
        if event.id.is_empty() {
            event.id = row_id;
        }
        if let Some(event) = attach(db, links, "opencode", &session_id, event)? {
            events.push(event);
        }
    }

    if let Some(cursor) = last {
        let encoded = json!({ "time": cursor.time, "id": cursor.id }).to_string();
        ledger.commit(&key, &encoded, &events, now_ms)?;
    }
    Ok(unfinished)
}

fn collect_files(
    home: &Path,
    machine: &str,
    db: &Connection,
    links: &Links,
    ledger: &mut Ledger,
    now_ms: i64,
) -> Result<bool, String> {
    let mut remaining = TICK_BUDGET;
    let mut unfinished = false;

    for (harness, path) in scan::other(home) {
        let key = source_key(&harness, &path);
        let raw_cursor = ledger.cursor(&key)?;
        let (mut offset, mut conversation) = read_file_cursor(raw_cursor.as_deref());
        let Ok(metadata) = fs::metadata(&path) else {
            continue;
        };
        let len = metadata.len();
        if offset > len {
            offset = 0;
            conversation.clear();
        }
        if offset == len {
            continue;
        }
        if remaining == 0 {
            unfinished = true;
            continue;
        }

        let file_remaining = len.saturating_sub(offset);
        let budget = remaining.min(usize::try_from(file_remaining).unwrap_or(usize::MAX));
        let old_conversation = conversation.clone();
        let mut events = Vec::new();
        let mut failure = None;
        let first = offset == 0;
        let result = scan::lines(&path, offset, budget, |row| {
            if failure.is_some() {
                return;
            }
            if harness == "claude-code" {
                if let Some(id) = row.get("sessionId").and_then(Value::as_str) {
                    if opaque(id) {
                        conversation.clear();
                        conversation.push_str(id);
                    }
                }
            } else if harness == "pi" && first {
                if row.get("type").and_then(Value::as_str) == Some("session") {
                    if let Some(id) = row.get("id").and_then(Value::as_str) {
                        if opaque(id) {
                            conversation.clear();
                            conversation.push_str(id);
                        }
                    }
                }
            }
            if let Some(event) = providers::parse(&row, &harness, &conversation, machine) {
                match attach(db, links, &harness, &conversation, event) {
                    Ok(Some(event)) => events.push(event),
                    Ok(None) => {}
                    Err(err) => failure = Some(err),
                }
            }
        });
        let next = match result {
            Ok((next, _)) => next,
            Err(_) => return Err("usage log unavailable".into()),
        };
        if let Some(err) = failure {
            return Err(err);
        }
        remaining = remaining.saturating_sub(budget);
        if next != offset || conversation != old_conversation || !events.is_empty() {
            let encoded = write_file_cursor(next, &conversation);
            ledger.commit(&key, &encoded, &events, now_ms)?;
        }
        if next < len {
            unfinished = true;
        }
    }

    Ok(unfinished)
}

pub(super) fn collect(
    home: &Path,
    machine: &str,
    db: &Connection,
    links: &Links,
    ledger: &mut Ledger,
    now_ms: i64,
) -> Result<bool, String> {
    let db_path = home
        .join(".local")
        .join("share")
        .join("opencode")
        .join("opencode.db");
    let opencode = collect_opencode(&db_path, machine, db, links, ledger, now_ms)?;
    let files = collect_files(home, machine, db, links, ledger, now_ms)?;
    Ok(opencode || files)
}
