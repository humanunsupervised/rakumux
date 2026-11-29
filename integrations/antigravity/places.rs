//! Where Antigravity CLI works, from its conversation's log: its tool
//! calls' files (`write_file` and `edit_file` change them, `read_file`
//! reads them), a workflow's folder, and its `run_command` commands (`cd`,
//! `git -C`), which run in its directory. A subagent's calls are in its own
//! conversation's log and aren't read.
use super::{Collect, Touch};
use serde_json::Value;
use std::path::{Path, PathBuf};

/// The touches of one step of the log.
pub(super) fn entry(
    entry: &Value,
    cwd: &mut Option<PathBuf>,
    home: Option<&Path>,
    at: Option<i64>,
    touches: &mut Vec<Touch>,
) {
    let mut collect = Collect::new(cwd.as_deref(), home);
    collect.at = at;
    for made in super::super::antigravity::calls(entry) {
        call(made, &mut collect);
    }
    touches.extend(collect.touches);
}

/// One tool call's paths.
fn call(made: &Value, collect: &mut Collect) {
    let Some(name) = made.get("name").and_then(Value::as_str) else {
        return;
    };
    let field = |key: &str| made.get("args")?.get(key)?.as_str();
    match name {
        "read_file" => {
            if let Some(file) = field("Path") {
                collect.file(file, false);
            }
        }
        "write_file" | "edit_file" => {
            if let Some(file) = field("Path") {
                collect.file(file, true);
            }
        }
        "run_command" => {
            if let Some(command) = field("CommandLine") {
                collect.command(command);
            }
        }
        "run_workflow" => {
            if let Some(dir) = field("Cwd") {
                collect.dir(dir);
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn touches(step: Value) -> Vec<(PathBuf, bool)> {
        let mut cwd = Some(PathBuf::from("/home/me/proj"));
        let mut found = Vec::new();
        entry(
            &step,
            &mut cwd,
            Some(Path::new("/home/me")),
            Some(5),
            &mut found,
        );
        found
            .into_iter()
            .map(|touch| (touch.dir, touch.edited))
            .collect()
    }

    fn step(calls: Value) -> Value {
        json!({"step_index": 3, "source": "MODEL", "type": "PLANNER_RESPONSE",
            "status": "DONE", "created_at": "2026-11-28T23:36:15Z", "tool_calls": calls})
    }

    #[test]
    fn its_edits_change_places_and_its_reads_and_commands_work_in_them() {
        assert_eq!(
            touches(step(json!([
                {"name": "write_file", "args": {"Path": "/home/me/proj/web/hi.txt", "Content": "secret"}},
                {"name": "edit_file", "args": {"Path": "/home/me/other/src/a.rs", "Target": "x"}},
                {"name": "read_file", "args": {"Path": "/home/me/lib/README.md"}},
                {"name": "run_command", "args": {"CommandLine": "cd api && git -C ../tools status", "toolSummary": "x"}},
                {"name": "run_workflow", "args": {"Cwd": "/home/me/wf", "Script": "secret"}},
                {"name": "search_web", "args": {"query": "/etc/passwd"}},
            ]))),
            vec![
                (PathBuf::from("/home/me/proj/web"), true),
                (PathBuf::from("/home/me/other/src"), true),
                (PathBuf::from("/home/me/lib"), false),
                (PathBuf::from("/home/me/proj/api"), false),
                (PathBuf::from("/home/me/proj/tools"), false),
                (PathBuf::from("/home/me/wf"), false),
            ]
        );
        // A tool's result, a prompt: nothing.
        assert!(touches(json!({"type": "GENERIC", "content": "Path: /home/me/x"})).is_empty());
        assert!(touches(json!({"type": "USER_INPUT", "content": "cd /tmp"})).is_empty());
    }
}
