//! Antigravity CLI's conversation, from its `transcript_full.jsonl`: one
//! message per step, at its byte offset. What the user typed is the `user`
//! role's, a model step's thinking, reply and tool calls the `assistant`
//! role's, and each call's result (the `GENERIC` step after it) the `tool`
//! role's. What wakes it (`SYSTEM_MESSAGE`: a background task done, a
//! subagent's message) is left out. Its log names no tool calls, so each is
//! named by the step its result is written as: call `n` of step `p` is
//! `p + 1 + n`, the result step's own index.
use super::super::antigravity::{calls, step_index, timestamp, typed};
use super::{assemble, call, compact, reasoning, result, text};
use serde_json::Value;
use session_core::api::{TranscriptMessage, TranscriptRole};

/// The message of the log line at `position`, if it is one.
pub(super) fn message(entry: &Value, position: u64) -> Option<TranscriptMessage> {
    let (role, parts) = match entry.get("type")?.as_str()? {
        "USER_INPUT" => {
            let typed = typed(entry)?;
            let typed = super::super::typed_text(&typed)?;
            (TranscriptRole::User, text(&typed).into_iter().collect())
        }
        "PLANNER_RESPONSE" => {
            let said = |key: &str| entry.get(key).and_then(Value::as_str);
            let mut parts: Vec<_> = said("thinking").and_then(reasoning).into_iter().collect();
            parts.extend(said("content").and_then(text));
            let first = step_index(entry).map(|step| step + 1);
            for (n, made) in calls(entry).iter().enumerate() {
                let id = first.map(|first| (first + n as u64).to_string());
                let input = compact(made.get("args").unwrap_or(&Value::Null));
                let name = made.get("name").and_then(Value::as_str).unwrap_or("");
                parts.extend(call(id.as_deref(), name, &input));
            }
            (TranscriptRole::Assistant, parts)
        }
        "GENERIC" => {
            let id = step_index(entry).map(|step| step.to_string());
            let failed = entry.get("status").and_then(Value::as_str) == Some("ERROR");
            (
                TranscriptRole::Tool,
                vec![result(id.as_deref(), &output(entry), failed)],
            )
        }
        _ => return None,
    };
    assemble(None, position, role, timestamp(entry), parts)
}

/// What a tool gave back, without the times Antigravity writes above it
/// (`Created At: …`, `Completed At: …`); its error when it says nothing else.
pub(crate) fn output(entry: &Value) -> String {
    let content = entry.get("content").and_then(Value::as_str).unwrap_or("");
    let mut lines = content.lines().peekable();
    while lines
        .next_if(|line| line.starts_with("Created At: ") || line.starts_with("Completed At: "))
        .is_some()
    {}
    let said = lines.collect::<Vec<_>>().join("\n");
    if said.trim().is_empty() {
        entry
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned()
    } else {
        said
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use session_core::api::TranscriptPart;

    fn steps() -> Vec<Value> {
        include_str!("fixtures/transcript_full.jsonl")
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    #[test]
    fn prompts_replies_calls_and_results_are_messages_in_their_roles() {
        let steps = steps();
        let typed = message(&steps[0], 0).unwrap();
        assert_eq!(typed.role, TranscriptRole::User);
        assert_eq!(typed.at, Some(1_795_908_970_000));
        let TranscriptPart::Text { text, .. } = &typed.parts[0] else {
            panic!("{:?}", typed.parts);
        };
        assert!(text.starts_with("Read notes.txt") && !text.contains("USER_REQUEST"));
        assert!(!text.contains("current local time"));

        let asked = message(&steps[21], 9).unwrap();
        assert_eq!((asked.role, asked.position), (TranscriptRole::Assistant, 9));
        let TranscriptPart::ToolCall {
            call_id,
            name,
            input,
            ..
        } = &asked.parts[0]
        else {
            panic!("{:?}", asked.parts);
        };
        assert_eq!(
            (call_id.as_deref(), name.as_str()),
            (Some("22"), "ask_question")
        );
        assert!(input.contains("Which colour do you prefer?"));
        let answered = message(&steps[22], 10).unwrap();
        assert_eq!(answered.role, TranscriptRole::Tool);
        assert_eq!(
            answered.parts,
            vec![TranscriptPart::ToolResult {
                call_id: Some("22".into()),
                output: "A1: green".into(),
                error: false,
                truncated: false,
            }]
        );
        // Thinking, then the text.
        let thought = message(&steps[1], 1).unwrap();
        assert!(matches!(thought.parts[0], TranscriptPart::Reasoning { .. }));
        let replied = message(&steps[9], 2).unwrap();
        assert_eq!(
            replied.parts,
            vec![TranscriptPart::Text {
                text: "DONE".into(),
                truncated: false
            }]
        );
        // A wake-up is Antigravity's own.
        assert!(steps
            .iter()
            .filter(|s| s["type"] == "SYSTEM_MESSAGE")
            .all(|s| message(s, 0).is_none()));
    }

    #[test]
    fn a_refused_call_is_a_failed_result_with_its_error() {
        let denied = serde_json::json!({"step_index": 6, "source": "MODEL", "type": "GENERIC",
            "status": "ERROR", "error": "tool call denied by pre-tool hook: ",
            "created_at": "2026-11-28T23:43:57Z",
            "content": "Created At: 2026-11-28T23:43:57Z\nCompleted At: 2026-11-28T23:43:57Z\nEncountered error in step execution: tool call denied by pre-tool hook: "});
        let message = message(&denied, 0).unwrap();
        let TranscriptPart::ToolResult {
            call_id,
            output,
            error,
            ..
        } = &message.parts[0]
        else {
            panic!();
        };
        assert_eq!(call_id.as_deref(), Some("6"));
        assert!(*error && output.starts_with("Encountered error"));
    }
}
