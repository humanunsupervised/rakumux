use rusqlite::{Connection, OpenFlags};
use serde_json::Value;
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Seek, SeekFrom};
use std::path::{Path, PathBuf};

const LIMIT: usize = 1024;
const MAX_LINE: u64 = 8 * 1024 * 1024;

pub fn codex(home: &Path) -> Result<Vec<(String, PathBuf)>, String> {
    let db_path = home.join(".codex").join("state_5.sqlite");
    match fs::metadata(&db_path) {
        Ok(meta) if meta.is_file() => {}
        Ok(_) => return Ok(Vec::new()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => return Err(format!("stat {}: {err}", db_path.display())),
    }
    let db = Connection::open_with_flags(&db_path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|err| format!("open {}: {err}", db_path.display()))?;
    let roots = codex_roots(home);
    let mut stmt = db
        .prepare("SELECT id,rollout_path FROM threads ORDER BY updated_at DESC")
        .map_err(|err| format!("prepare codex threads: {err}"))?;
    let mut rows = stmt
        .query([])
        .map_err(|err| format!("query codex threads: {err}"))?;
    let mut found = Vec::new();
    while found.len() < LIMIT {
        let Some(row) = rows
            .next()
            .map_err(|err| format!("read codex threads: {err}"))?
        else {
            break;
        };
        let (Ok(id), Ok(Some(raw))) = (row.get::<_, String>(0), row.get::<_, Option<String>>(1))
        else {
            continue;
        };
        if let Some(path) = codex_rollout(&roots, &id, &raw) {
            found.push((id, path));
        }
    }
    Ok(found)
}

fn codex_roots(home: &Path) -> Vec<PathBuf> {
    [".codex/sessions", ".codex/archived_sessions"]
        .into_iter()
        .filter_map(|rel| fs::canonicalize(home.join(rel)).ok())
        .collect()
}

fn codex_rollout(roots: &[PathBuf], id: &str, raw: &str) -> Option<PathBuf> {
    if roots.is_empty() || !super::links::thread_id(id) {
        return None;
    }
    let path = PathBuf::from(raw);
    let name = path.file_name()?.to_str()?;
    let stem = name.strip_suffix(".jsonl")?;
    if !stem.ends_with(id) {
        return None;
    }
    let meta = fs::symlink_metadata(&path).ok()?;
    if !meta.file_type().is_file() {
        return None;
    }
    let real = fs::canonicalize(&path).ok()?;
    if !roots.iter().any(|root| real.starts_with(root)) {
        return None;
    }
    Some(real)
}

pub fn other(home: &Path) -> Vec<(String, PathBuf)> {
    let mut found = Vec::new();
    collect_jsonl(home, &[".claude", "projects"], "claude-code", &mut found);
    collect_jsonl(home, &[".pi", "agent", "sessions"], "pi", &mut found);
    found
}

fn collect_jsonl(home: &Path, parts: &[&str], key: &str, found: &mut Vec<(String, PathBuf)>) {
    if found.len() >= LIMIT {
        return;
    }
    let mut root = home.to_path_buf();
    for part in parts {
        root.push(part);
        match fs::symlink_metadata(&root) {
            Ok(meta) if meta.file_type().is_dir() => {}
            _ => return,
        }
    }
    let mut stack = vec![root];
    while let Some(dir) = stack.pop() {
        if found.len() >= LIMIT {
            return;
        }
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            if found.len() >= LIMIT {
                return;
            }
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_symlink() {
                continue;
            }
            let path = entry.path();
            if kind.is_dir() {
                stack.push(path);
            } else if kind.is_file() && is_jsonl(&path) {
                found.push((key.to_owned(), path));
            }
        }
    }
}

fn is_jsonl(path: &Path) -> bool {
    path.extension().and_then(|ext| ext.to_str()) == Some("jsonl")
}

enum Line {
    Eof,
    Partial,
    Complete { data: Option<Vec<u8>>, len: u64 },
}

fn read_line<R: BufRead>(reader: &mut R) -> io::Result<Line> {
    let mut data = Vec::new();
    let mut content = 0u64;
    let mut total = 0u64;
    let mut oversized = false;
    loop {
        let buf = reader.fill_buf()?;
        if buf.is_empty() {
            return Ok(if total == 0 { Line::Eof } else { Line::Partial });
        }
        let newline = buf.iter().position(|&byte| byte == b'\n');
        let payload = newline.unwrap_or(buf.len());
        let take = newline.map_or(buf.len(), |at| at + 1);
        if !oversized {
            if content.saturating_add(payload as u64) > MAX_LINE {
                oversized = true;
                data = Vec::new();
            } else {
                data.extend_from_slice(&buf[..take]);
            }
        }
        content = content.saturating_add(payload as u64);
        total = total.saturating_add(take as u64);
        reader.consume(take);
        if newline.is_some() {
            return Ok(Line::Complete {
                data: if oversized { None } else { Some(data) },
                len: total,
            });
        }
    }
}

pub fn lines(
    path: &Path,
    offset: u64,
    budget: usize,
    mut visit: impl FnMut(Value),
) -> io::Result<(u64, bool)> {
    let mut file = File::open(path)?;
    let len = file.metadata()?.len();
    if offset >= len || budget == 0 {
        return Ok((offset, false));
    }
    file.seek(SeekFrom::Start(offset))?;
    let mut reader = BufReader::with_capacity(64 * 1024, file);
    let mut cursor = offset;
    let mut remaining = budget as u64;
    loop {
        let line_start = cursor;
        match read_line(&mut reader)? {
            Line::Eof => return Ok((cursor, false)),
            Line::Partial => return Ok((line_start, false)),
            Line::Complete {
                data: Some(data),
                len,
            } => {
                if len > remaining {
                    return Ok((line_start, true));
                }
                if let Ok(value) = serde_json::from_slice::<Value>(&data) {
                    visit(value);
                }
                cursor += len;
                remaining -= len;
            }
            Line::Complete { data: None, len } => {
                if remaining == 0 {
                    return Ok((line_start, true));
                }
                cursor += len;
                if len >= remaining {
                    remaining = 0;
                } else {
                    remaining -= len;
                }
            }
        }
    }
}
