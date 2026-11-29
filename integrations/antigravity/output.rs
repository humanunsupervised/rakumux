//! Antigravity CLI's latest output, from its conversation's log,
//! `~/.gemini/antigravity-cli/brain/<id>/.system_generated/logs/transcript_full.jsonl`:
//! one JSON line per step, appended as each finishes (a background command,
//! as it goes there, once), `{step_index, source, type, status, created_at,
//! …}`. What the user typed is a `USER_INPUT` (`source: USER_EXPLICIT`) whose
//! `content` holds it in `<USER_REQUEST>`, with what Antigravity adds after
//! it; the model's turns are `PLANNER_RESPONSE`s (`thinking`, `content`,
//! `tool_calls: [{name, args}]`), each call's result a `GENERIC` step after
//! it, and what wakes it (a background task done, a subagent's message) a
//! `SYSTEM_MESSAGE`.
use super::{contains, first_line, prompt_line, short_path, tool_line, Step};
use serde_json::Value;
use std::path::PathBuf;

/// Thinking and replies longer than this are cut, in bytes, before they're
/// shaped into a line or a summary's message.
const MAX_BLOCK: usize = 8 * 1024;

/// The conversation process `pid` shows, with its log.
pub(super) fn current(pid: u32, bound: Option<&str>) -> Option<(String, PathBuf)> {
    let data = crate::resume::antigravity_data_dir()?;
    let cwd = crate::procinfo::cwd_of(pid);
    let id = crate::resume::antigravity_conversation(&data, pid, cwd.as_deref(), bound)?;
    let log = crate::resume::antigravity_transcript(&data, &id)?;
    Some((id, log))
}

/// Follow the conversation process `pid` shows now (`/new`, `/resume` and
/// a rewind change it): another one's log is read from its tail. Returns
/// whether it switched.
pub(super) fn switch(
    pid: u32,
    bound: Option<&str>,
    conversation: &mut Option<String>,
    path: &mut PathBuf,
    offset: &mut u64,
    partial: &mut Vec<u8>,
) -> bool {
    let Some((current, log)) = current(pid, bound) else {
        return false;
    };
    if conversation.as_deref() == Some(current.as_str()) {
        return false;
    }
    *path = log;
    *offset = 0;
    partial.clear();
    *conversation = Some(current);
    true
}

/// A step's type.
fn kind(entry: &Value) -> Option<&str> {
    entry.get("type")?.as_str()
}

/// When a step was written (Unix milliseconds): its `created_at`.
pub(crate) fn timestamp(entry: &Value) -> Option<i64> {
    entry
        .get("created_at")
        .and_then(Value::as_str)
        .and_then(super::transcript::timestamp)
}

/// A string field, cut at [`MAX_BLOCK`] and trimmed.
fn block(entry: &Value, key: &str) -> Option<String> {
    let text = entry.get(key)?.as_str()?.trim();
    let end = (0..=text.len().min(MAX_BLOCK))
        .rev()
        .find(|at| text.is_char_boundary(*at))?;
    (!text.is_empty()).then(|| text[..end].trim_end().to_string())
}

/// What the user typed: the `<USER_REQUEST>` of a `USER_INPUT` step, without
/// what Antigravity adds after it (the time, settings changed).
pub(crate) fn typed(entry: &Value) -> Option<String> {
    if kind(entry)? != "USER_INPUT" {
        return None;
    }
    let content = entry.get("content")?.as_str()?;
    let request = match content.split_once("<USER_REQUEST>") {
        Some((_, rest)) => rest
            .split_once("</USER_REQUEST>")
            .map_or(rest, |(it, _)| it),
        None => content,
    };
    let request = request.trim();
    (!request.is_empty()).then(|| request.to_owned())
}

/// Whether a log line may be one [`typed`] takes, before it's parsed.
pub(super) fn may_be_typed(line: &[u8]) -> bool {
    contains(line, br#""USER_INPUT""#)
}

/// What the user typed, as one line.
pub(super) fn prompt(entry: &Value) -> Option<String> {
    prompt_line(&typed(entry)?)
}

/// Its thinking, reply or tool call, as one line.
pub(super) fn line(entry: &Value) -> Option<String> {
    messages(entry)
        .iter()
        .rev()
        .find_map(|message| first_line(message))
}

/// A model step's tool calls.
pub(crate) fn calls(entry: &Value) -> &[Value] {
    match kind(entry) {
        Some("PLANNER_RESPONSE") => entry
            .get("tool_calls")
            .and_then(Value::as_array)
            .map_or(&[], Vec::as_slice),
        _ => &[],
    }
}

/// A model step's messages: its thinking and reply as written, each tool
/// call as a line. A subagent works in a conversation of its own.
pub(super) fn messages(entry: &Value) -> Vec<String> {
    if kind(entry) != Some("PLANNER_RESPONSE") {
        return Vec::new();
    }
    let mut messages: Vec<String> = ["thinking", "content"]
        .iter()
        .filter_map(|key| block(entry, key))
        .collect();
    messages.extend(calls(entry).iter().filter_map(call));
    messages
}

/// A tool call as a line: what Antigravity calls it, and what it works on.
fn call(call: &Value) -> Option<String> {
    let name = call.get("name")?.as_str()?;
    let field = |key: &str| call.get("args")?.get(key)?.as_str();
    let (label, subject) = match name {
        // Its own one-line summary says more than the command.
        "run_command" => (
            "Run",
            field("toolSummary")
                .or_else(|| field("CommandLine"))
                .map(String::from),
        ),
        "read_file" => ("Read", field("Path").map(short_path)),
        "write_file" => ("Write", field("Path").map(short_path)),
        "edit_file" => ("Edit", field("Path").map(short_path)),
        "search_web" => ("Search", field("query").map(String::from)),
        "invoke_subagent" => (
            "Subagent",
            field("Role").or_else(|| field("Prompt")).map(String::from),
        ),
        "ask_question" => (
            "Ask",
            call.get("args")
                .and_then(|args| args.get("questions")?.get(0)?.get("question")?.as_str())
                .map(String::from),
        ),
        "send_message" => ("Message", field("Message").map(String::from)),
        other => (other, None),
    };
    tool_line(label, subject.as_deref())
}

/// How a step changes the turn's reply: what the user's side adds (a
/// prompt, a wake-up) or a model step that calls tools starts it over, and a
/// model step's text adds to it.
pub(super) fn reply_step(entry: &Value) -> Step {
    match kind(entry) {
        Some("USER_INPUT" | "SYSTEM_MESSAGE") => Step::Reset,
        Some("PLANNER_RESPONSE") if !calls(entry).is_empty() => Step::Reset,
        Some("PLANNER_RESPONSE") => match (block(entry, "content"), key(entry)) {
            (Some(text), Some(key)) => Step::Text { key, text },
            _ => Step::Keep,
        },
        _ => Step::Keep,
    }
}

/// A step's key, for a reply: its index and when it was written.
fn key(entry: &Value) -> Option<String> {
    let index = entry.get("step_index")?.as_u64()?;
    let at = entry
        .get("created_at")
        .and_then(Value::as_str)
        .unwrap_or("");
    Some(format!("{index}@{at}"))
}

/// The step's index in its conversation.
pub(crate) fn step_index(entry: &Value) -> Option<u64> {
    entry.get("step_index")?.as_u64()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// The steps of a real conversation (1.5.19), cut short.
    fn steps() -> Vec<Value> {
        include_str!("fixtures/transcript_full.jsonl")
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    #[test]
    fn what_was_typed_is_its_request_and_the_rest_are_lines() {
        let steps = steps();
        assert_eq!(
            typed(&steps[0]).as_deref(),
            Some("Read notes.txt, then write a file hi.txt containing hi, then run the shell command `sleep 10; echo finished`, then reply with the single word DONE.")
        );
        assert!(prompt(&steps[0])
            .unwrap()
            .starts_with("Read notes.txt, then write"));
        assert_eq!(typed(&steps[1]), None);
        // A wake-up isn't typed.
        let woken = steps
            .iter()
            .find(|s| s["type"] == "SYSTEM_MESSAGE")
            .unwrap();
        assert_eq!(typed(woken), None);
        assert_eq!(line(&steps[1]).as_deref(), Some("Read: agytest/notes.txt"));
        assert_eq!(line(&steps[3]).as_deref(), Some("Write: agytest/hi.txt"));
        assert_eq!(
            line(&steps[5]).as_deref(),
            Some("Run: Sleep and echo finished")
        );
        // A tool's result says nothing of its own.
        assert_eq!(line(&steps[2]), None);
        let messages = messages(&steps[1]);
        assert!(messages[0].starts_with("Task sequence dictates"));
        assert_eq!(timestamp(&steps[0]), Some(1_795_908_970_000));
        for (n, step) in steps.iter().enumerate() {
            assert!(
                may_be_typed(serde_json::to_string(step).unwrap().as_bytes())
                    == (step["type"] == "USER_INPUT"),
                "{n}"
            );
        }
    }

    #[test]
    fn the_reply_is_what_it_said_after_its_last_tool_call_or_wake_up() {
        let steps = steps();
        let mut reply: Option<String> = None;
        // Its first turn: a background command woke it to say DONE.
        for step in &steps[..10] {
            match reply_step(step) {
                Step::Reset => reply = None,
                Step::Text { text, key } => {
                    assert!(key.contains('@'));
                    reply = Some(reply.map_or(text.clone(), |r| format!("{r}\n\n{text}")));
                }
                _ => {}
            }
        }
        assert_eq!(reply.as_deref(), Some("DONE"));
        let said = json!({"step_index": 3, "type": "PLANNER_RESPONSE", "content": "  ", "created_at": "2026-11-28T23:36:15Z"});
        assert_eq!(reply_step(&said), Step::Keep);
        let asked = json!({"step_index": 3, "type": "PLANNER_RESPONSE", "content": "Let me ask.",
            "tool_calls": [{"name": "ask_question", "args": {"questions": [{"question": "Which colour?", "options": ["red"]}]}}]});
        assert_eq!(reply_step(&asked), Step::Reset);
        assert_eq!(line(&asked).as_deref(), Some("Ask: Which colour?"));
        assert_eq!(
            line(
                &json!({"type": "PLANNER_RESPONSE", "tool_calls": [{"name": "swarm", "args": {}}]})
            )
            .as_deref(),
            Some("swarm")
        );
    }
}
