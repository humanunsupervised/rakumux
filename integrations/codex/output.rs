//! Codex's latest output, from the rollout file of its thread.
use super::{contains, first_line, prompt_line, tool_line, Step};
use crate::host::ProcessInfo;
use serde_json::Value;
use std::path::{Path, PathBuf};

/// Original rollouts keep their byte positions. A continuation starts at
/// byte zero and can reuse ordinals from the discarded end of the thread.
/// Order it by the segment UUIDv7's creation time (in microseconds) plus
/// the record ordinal, identical for live replies and transcript replays.
pub(super) fn position(path: &Path, entry: &Value, offset: u64) -> u64 {
    let Some(segment) = crate::resume::codex_segment(path) else {
        return offset;
    };
    let clock = u64::from_str_radix(&segment[..13].replace('-', ""), 16);
    let ordinal = entry
        .get("ordinal")
        .and_then(Value::as_u64)
        .unwrap_or(offset);
    clock
        .ok()
        .and_then(|ms| (ms * 1_000).checked_add(ordinal))
        .filter(|position| *position <= (1 << 53) - 1)
        .unwrap_or(offset)
}

/// A shared app server writes many threads. Only follow a binding or a
/// unique named, open TUI thread in this folder or a linked worktree.
#[derive(Debug, PartialEq)]
pub(super) enum Target {
    Bound(String),
    Named { name: String, folder: String },
}

/// Fast path while the thread's only open rollout is still the one being
/// read. When the shared server has both files open, consult its database.
pub(super) fn still_open(pid: u32, thread: &str, path: &Path) -> bool {
    let files = crate::procinfo::open_files(pid);
    files.iter().any(|file| file == path)
        && !files
            .iter()
            .any(|file| file != path && crate::resume::codex_rollout_matches(file, thread))
}

impl Target {
    pub(super) fn from_screen(bound: Option<&str>, title: &str) -> Option<Self> {
        if let Some(id) = bound {
            return Some(Self::Bound(id.to_owned()));
        }
        let (name, folder) = title.rsplit_once(" | ")?;
        let name = name
            .trim_start_matches(|c: char| matches!(c, '⠁'..='⣿' | '✳' | '✓' | ' '))
            .trim();
        // While an async question is pending Codex prefixes the usual thread
        // title. Keep following that same thread as the status comes and goes.
        let name = name
            .strip_prefix("[ ! ] Action Required | ")
            .or_else(|| name.strip_prefix("[ . ] Action Required | "))
            .unwrap_or(name);
        (!name.is_empty()).then(|| Self::Named {
            name: name.to_owned(),
            folder: folder.to_owned(),
        })
    }

    pub(super) fn log(&self, process: &ProcessInfo) -> Option<(String, PathBuf)> {
        let home = crate::resume::codex_home()?;
        let db = crate::resume::codex_state(&home)?;
        let cwd = crate::procinfo::cwd_of(process.pid)?;
        let (id, path) = self.lookup(&db, &cwd)?;
        if matches!(self, Self::Named { .. }) {
            let pid = crate::resume::codex_shared_server()?;
            if !crate::procinfo::open_files(pid).contains(&path) {
                return None;
            }
        }
        Some((id, path))
    }

    fn lookup(&self, db: &rusqlite::Connection, cwd: &Path) -> Option<(String, PathBuf)> {
        let (id, path): (String, String) = match self {
            Self::Bound(id) => db
                .query_row(
                    "SELECT id, rollout_path FROM threads WHERE id=?1 AND archived=0",
                    [id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .ok()?,
            Self::Named { name, folder } => {
                let mut query = db
                    .prepare(
                        "SELECT id, rollout_path, cwd FROM threads
                         WHERE name=?1 AND originator='codex-tui'
                           AND thread_source='user' AND archived=0",
                    )
                    .ok()?;
                let mut rows = query.query([name]).ok()?;
                let mut found = None;
                while let Some(row) = rows.next().ok()? {
                    let dir = PathBuf::from(row.get::<_, String>(2).ok()?);
                    if dir == cwd || resumed_in_worktree(cwd, &dir, folder) {
                        if found.is_some() {
                            return None;
                        }
                        found = Some((row.get(0).ok()?, row.get(1).ok()?));
                    }
                }
                found?
            }
        };
        let path = PathBuf::from(path);
        (crate::resume::codex_rollout_matches(&path, &id)
            && crate::resume::codex_rollout_thread(&path)? == id)
            .then_some((id, path))
    }
}

/// On resume the TUI can stay in the launching worktree while the title
/// shows the thread's original folder. A name alone can't identify a chat.
fn resumed_in_worktree(cwd: &Path, dir: &Path, folder: &str) -> bool {
    if !dir.is_absolute() || dir.file_name().and_then(|s| s.to_str()) != Some(folder) {
        return false;
    }
    match (crate::git::repository(cwd), crate::git::repository(dir)) {
        (Some(here), Some(there)) => (here.linked || there.linked) && here.common == there.common,
        _ => false,
    }
}

/// Newer Codex versions emit completed items instead of legacy message
/// events. Only these user items distinguish typed text from instructions.
pub(super) fn completed(entry: &Value, kind: &str) -> Option<String> {
    let payload = entry.get("payload")?;
    if entry["type"] != "event_msg"
        || payload["type"] != "item_completed"
        || payload["item"]["type"] != kind
    {
        return None;
    }
    let parts = payload["item"]["content"].as_array()?;
    let text = parts
        .iter()
        .filter_map(|part| match part["type"].as_str()? {
            "text" | "Text" => part["text"].as_str(),
            "image" | "localImage" => Some("[image]"),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n");
    (!text.is_empty()).then_some(text)
}

/// Its reasoning summaries, tool calls and messages, as one line.
pub(super) fn line(entry: &Value) -> Option<String> {
    messages(entry)
        .iter()
        .rev()
        .find_map(|message| first_line(message))
}

/// An entry's messages, oldest first: reasoning summaries and replies as
/// written, tool calls as lines. Each counts once: a rollout records a
/// reply both as an event and as an item, and the event is the one taken
/// (the item for reasoning and tool calls).
pub(super) fn messages(entry: &Value) -> Vec<String> {
    let text = |value: Option<&Value>| {
        value
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .map(String::from)
    };
    let Some(payload) = entry.get("payload") else {
        return Vec::new();
    };
    let kinds = (
        entry.get("type").and_then(Value::as_str),
        payload.get("type").and_then(Value::as_str),
    );
    match kinds {
        (Some("event_msg"), Some("item_completed")) => {
            completed(entry, "AgentMessage").into_iter().collect()
        }
        (Some("event_msg"), Some("agent_message")) => {
            text(payload.get("message")).into_iter().collect()
        }
        (Some("response_item"), Some("reasoning")) => payload
            .get("summary")
            .and_then(Value::as_array)
            .map(|parts| {
                parts
                    .iter()
                    .filter_map(|part| text(part.get("text")))
                    .collect()
            })
            .unwrap_or_default(),
        _ => call(entry).into_iter().collect(),
    }
}

/// A tool call as a line.
fn call(entry: &Value) -> Option<String> {
    let payload = entry.get("payload")?;
    match (entry.get("type")?.as_str()?, payload.get("type")?.as_str()?) {
        ("response_item", "function_call") => {
            let name = payload.get("name")?.as_str()?;
            let arguments: Option<Value> = payload
                .get("arguments")
                .and_then(Value::as_str)
                .and_then(|arguments| serde_json::from_str(arguments).ok());
            let command = arguments.as_ref().and_then(command);
            match name {
                "shell" | "exec_command" | "local_shell" => tool_line("Shell", command.as_deref()),
                _ => tool_line(name, None),
            }
        }
        ("response_item", "custom_tool_call") => tool_line(payload.get("name")?.as_str()?, None),
        _ => None,
    }
}

/// What the user typed (`user_message`), as one line.
pub(super) fn prompt(entry: &Value) -> Option<String> {
    prompt_line(&typed(entry)?)
}

/// What the user typed (`user_message`), as written.
pub(super) fn typed(entry: &Value) -> Option<String> {
    let payload = entry.get("payload")?;
    match (entry.get("type")?.as_str()?, payload.get("type")?.as_str()?) {
        ("event_msg", "item_completed") => completed(entry, "UserMessage"),
        ("event_msg", "user_message") => Some(payload.get("message")?.as_str()?.to_string()),
        _ => None,
    }
}

/// Whether a log line may be one [`typed`] takes, before it's parsed.
pub(super) fn may_be_typed(line: &[u8]) -> bool {
    contains(line, br#""user_message""#) || contains(line, br#""UserMessage""#)
}

/// A shell call's command, without its `bash -lc` wrapper.
fn command(arguments: &Value) -> Option<String> {
    match arguments.get("command").or_else(|| arguments.get("cmd"))? {
        Value::String(command) => Some(command.clone()),
        Value::Array(parts) => {
            let parts: Vec<&str> = parts.iter().filter_map(Value::as_str).collect();
            let wrapped = parts.len() == 3
                && matches!(parts[0], "bash" | "sh" | "zsh")
                && matches!(parts[1], "-c" | "-lc");
            Some(if wrapped {
                parts[2].to_string()
            } else {
                parts.join(" ")
            })
        }
        _ => None,
    }
}

/// How an entry changes the turn's reply: a new turn starts it over, and its
/// `task_complete` holds the whole reply (`last_agent_message`).
pub(super) fn reply_step(entry: &Value) -> Step {
    let Some(payload) = entry.get("payload") else {
        return Step::Keep;
    };
    let kind = |value: &Value| value.get("type").and_then(Value::as_str).map(String::from);
    if kind(entry).as_deref() != Some("event_msg") {
        return Step::Keep;
    }
    match kind(payload).as_deref() {
        Some("item_completed") if payload["item"]["type"] == "UserMessage" => Step::Reset,
        Some("user_message" | "task_started") => Step::Reset,
        Some("task_complete") => {
            let text = payload
                .get("last_agent_message")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|text| !text.is_empty());
            match (text, payload.get("turn_id").and_then(Value::as_str)) {
                (Some(text), Some(turn)) => Step::Complete {
                    key: turn.to_owned(),
                    text: text.to_owned(),
                },
                _ => Step::Reset,
            }
        }
        _ => Step::Keep,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn threads() -> rusqlite::Connection {
        let db = rusqlite::Connection::open_in_memory().unwrap();
        db.execute_batch("CREATE TABLE threads (id TEXT, rollout_path TEXT, name TEXT, cwd TEXT, originator TEXT, thread_source TEXT, archived INTEGER)").unwrap();
        db
    }

    fn review(db: &rusqlite::Connection, root: &Path, id: &str, cwd: &Path) -> PathBuf {
        let path = root.join(format!("rollout-date-{id}.jsonl"));
        std::fs::write(
            &path,
            json!({"type":"session_meta","payload":{"id":id,"source":"vscode"}}).to_string(),
        )
        .unwrap();
        db.execute(
            "INSERT INTO threads VALUES (?1, ?2, 'Review', ?3, 'codex-tui', 'user', 0)",
            [id, path.to_str().unwrap(), cwd.to_str().unwrap()],
        )
        .unwrap();
        path
    }

    #[test]
    fn shared_threads_need_an_exact_binding_or_unique_title_in_this_folder() {
        let dir = tempfile::tempdir().unwrap();
        let db = threads();
        let cwd = Path::new("/repo");
        let first = review(&db, dir.path(), "first", cwd);
        let target = Target::from_screen(None, "⠏ Review | repo").unwrap();
        assert_eq!(
            Target::from_screen(None, "[ ! ] Action Required | Review | repo"),
            Target::from_screen(None, "Review | repo")
        );
        assert_eq!(
            Target::from_screen(None, "[ ! ] Action Required | Review | UI | repo"),
            Some(Target::Named {
                name: "Review | UI".into(),
                folder: "repo".into()
            })
        );
        assert_eq!(
            Target::from_screen(None, "[ . ] Action Required | Review | repo"),
            Target::from_screen(None, "Review | repo")
        );
        assert_eq!(target.lookup(&db, cwd), Some(("first".into(), first)));
        assert!(target.lookup(&db, Path::new("/elsewhere")).is_none());
        let second = review(&db, dir.path(), "second", cwd);
        assert!(target.lookup(&db, cwd).is_none());
        let exact = Target::from_screen(Some("second"), "").unwrap();
        assert_eq!(exact.lookup(&db, cwd), Some(("second".into(), second)));
    }

    #[test]
    fn a_resumed_chat_needs_a_unique_folder_in_the_same_repository() {
        use std::fs;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let repo = root.join("repo");
        let work = root.join("work");
        fs::create_dir_all(repo.join(".git/worktrees/work")).unwrap();
        fs::create_dir(&work).unwrap();
        fs::write(work.join(".git"), "gitdir: ../repo/.git/worktrees/work\n").unwrap();
        let db = threads();
        let add = |id: &str, cwd: &Path| review(&db, root, id, cwd);
        let target = Target::from_screen(None, "Review | repo").unwrap();
        let other = root.join("other/repo");
        fs::create_dir_all(other.join(".git")).unwrap();
        add("unrelated", &other);
        assert_eq!(target.lookup(&db, &work), None);
        let main = add("main", &repo);
        assert_eq!(
            target.lookup(&db, &work),
            Some(("main".into(), main.clone()))
        );
        let different = Target::from_screen(None, "Review | docs").unwrap();
        assert_ne!(target, different);
        assert_eq!(different.lookup(&db, &work), None);
        let docs = repo.join("docs");
        fs::create_dir(&docs).unwrap();
        let second = add("docs", &docs);
        assert_eq!(target.lookup(&db, &work), Some(("main".into(), main)));
        assert_eq!(different.lookup(&db, &work), Some(("docs".into(), second)));
        // A thread's folder in a title cannot redirect to a different rollout.
        fs::write(
            root.join("rollout-date-docs.jsonl"),
            r#"{"payload":{"id":"other"}}"#,
        )
        .unwrap();
        assert_eq!(different.lookup(&db, &work), None);
        add("duplicate", &repo);
        assert_eq!(target.lookup(&db, &work), None);
    }

    #[test]
    fn completed_items_supply_the_prompt_and_live_reply() {
        let item = |kind: &str, text: &str| {
            json!({"type":"event_msg","payload":{
            "type":"item_completed","item":{"type":kind,"content":[{"type":"text","text":text}]}}})
        };
        let user = item("UserMessage", "Fix the tests");
        assert!(may_be_typed(user.to_string().as_bytes()));
        assert_eq!(typed(&user).as_deref(), Some("Fix the tests"));
        assert!(matches!(reply_step(&user), Step::Reset));
        let agent = item("AgentMessage", "Checking");
        assert_eq!(messages(&agent), ["Checking"]);
        assert!(typed(&agent).is_none());
    }

    #[test]
    fn reasoning_tool_calls_and_messages_are_lines() {
        assert_eq!(
            line(
                &json!({"type": "response_item", "payload": {"type": "reasoning",
                "summary": [{"type": "summary_text", "text": "**Exploring the parser**\n\nI think…"}]}})
            ),
            Some("Exploring the parser".into())
        );
        assert_eq!(
            line(
                &json!({"type": "response_item", "payload": {"type": "function_call", "name": "shell",
                "arguments": "{\"command\":[\"bash\",\"-lc\",\"cargo test -p tui\"]}"}})
            ),
            Some("Shell: cargo test -p tui".into())
        );
        assert_eq!(
            line(
                &json!({"type": "response_item", "payload": {"type": "custom_tool_call", "name": "apply_patch", "input": "secret"}})
            ),
            Some("apply_patch".into())
        );
        assert_eq!(
            line(
                &json!({"type": "event_msg", "payload": {"type": "agent_message", "message": "Done: tests pass."}})
            ),
            Some("Done: tests pass.".into())
        );
    }

    #[test]
    fn user_messages_are_prompts() {
        assert_eq!(
            prompt(
                &json!({"type": "event_msg", "payload": {"type": "user_message", "message": "Run the tests"}})
            ),
            Some("Run the tests".into())
        );
        assert_eq!(
            prompt(
                &json!({"type": "event_msg", "payload": {"type": "agent_message", "message": "Done"}})
            ),
            None
        );
    }

    #[test]
    fn prompts_and_tool_output_are_not_lines() {
        assert_eq!(
            line(
                &json!({"type": "event_msg", "payload": {"type": "user_message", "message": "my prompt"}})
            ),
            None
        );
        assert_eq!(
            line(
                &json!({"type": "response_item", "payload": {"type": "function_call_output", "output": "secret"}})
            ),
            None
        );
    }

    fn event(payload: Value) -> Value {
        json!({"timestamp": "2026-10-23T00:00:00Z", "type": "event_msg", "payload": payload})
    }

    #[test]
    fn the_reply_is_the_finished_turns_last_message() {
        assert_eq!(
            reply_step(&event(json!({"type": "task_complete", "turn_id": "t1",
                "last_agent_message": "All done.\n"}))),
            Step::Complete {
                key: "t1".into(),
                text: "All done.".into()
            }
        );
        assert_eq!(
            reply_step(&event(json!({"type": "task_complete", "turn_id": "t2",
                "last_agent_message": null}))),
            Step::Reset
        );
        assert_eq!(
            reply_step(&event(json!({"type": "user_message", "message": "next"}))),
            Step::Reset
        );
        assert_eq!(
            reply_step(&event(
                json!({"type": "agent_message", "message": "Working on it"})
            )),
            Step::Keep
        );
    }
}
