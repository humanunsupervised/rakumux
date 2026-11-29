//! Antigravity CLI's command hooks, reduced to activity metadata.
//!
//! Its input is camelCase (`hookEventName`, `conversationId`, `cwd`,
//! `lastUserInput`, `transcriptPath`). `SessionStart` fires with a
//! conversation's first prompt, then each model call is a `PreInvocation`
//! and a `PostInvocation`, and the loop's end a `Stop`
//! (`terminationReason`, and `fullyIdle: false` while background work, a
//! subagent or a shell command, will wake it again). `PreToolUse` isn't
//! hooked: Antigravity takes its `{}` as a denial of the tool, so prompts
//! for permission and questions come from the screen. A subagent runs in a
//! conversation of its own whose hooks never name its parent; its input has
//! no `lastUserInput` (nobody typed to it), and it reports nothing, so the
//! session's conversation stays the one on screen.
use super::*;

/// `~/.gemini/config/plugins/rakumux/hooks.json`: a plugin of Rakumux's own,
/// which Antigravity loads from its global customization folder, so nothing
/// is merged. Its `plugin.json` ([`PLUGIN_MANIFEST`]) goes beside it.
pub(super) fn install_path(var: impl Fn(&str) -> Option<String>) -> Option<std::path::PathBuf> {
    let home = var("HOME").filter(|home| !home.is_empty())?;
    Some(
        std::path::Path::new(&home)
            .join(".gemini/config/plugins/rakumux")
            .join("hooks.json"),
    )
}

/// The plugin's manifest, which makes its folder a plugin.
pub(super) const PLUGIN_MANIFEST: &str = include_str!("rakumux-plugin/plugin.json");

pub(super) fn normalize(input: &Value) -> Result<Option<ActivityUpdate>, String> {
    if is_subagent(input) {
        return Ok(None);
    }
    let event = match input.get(EVENT).and_then(Value::as_str).unwrap_or("") {
        "SessionStart" => phase(ActivityPhase::Idle),
        "PreInvocation" => phase(ActivityPhase::WaitingForResponse),
        "PostInvocation" => phase(ActivityPhase::Working),
        "Stop" => match input.get("terminationReason").and_then(Value::as_str) {
            // Interrupted, or failed: the turn ended without its reply.
            Some("USER_CANCELED" | "ERROR") => phase(ActivityPhase::Idle),
            // Background work (a subagent, a command) wakes it again.
            _ if input.get("fullyIdle") == Some(&Value::Bool(false)) => {
                phase(ActivityPhase::WaitingForAgents)
            }
            _ => phase(ActivityPhase::Done),
        },
        _ => return Ok(None),
    };
    Ok(Some(ActivityUpdate {
        version: ACTIVITY_VERSION,
        agent: "antigravity".into(),
        conversation_id: conversation(input)?.into(),
        completion_id: None,
        event,
    }))
}

/// The conversation a hook is for.
pub(super) fn conversation(input: &Value) -> Result<&str, String> {
    input
        .get("conversationId")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
        .ok_or_else(|| "hook is missing conversationId".into())
}

/// A subagent's own conversation: nobody typed to it.
pub(super) fn is_subagent(input: &Value) -> bool {
    input
        .get("lastUserInput")
        .and_then(Value::as_str)
        .is_none_or(str::is_empty)
}

/// Where the agent works: its `cwd` (where its commands run), for its
/// conversation; never a subagent's.
pub(super) fn working_directory(input: &Value) -> Option<AgentWorkingDirectory> {
    if is_subagent(input) {
        return None;
    }
    Some(AgentWorkingDirectory {
        agent: "antigravity".into(),
        conversation_id: Some(conversation(input).ok()?.to_owned()),
        path: input.get("cwd").and_then(Value::as_str)?.into(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const ROOT: &str = "eba0f14e-e8ea-4854-b9f2-52bd5348a5b3";
    const CHILD: &str = "ccb0e86c-bc2f-4737-9a6d-252f2643ac6a";

    /// A hook's input as Antigravity CLI 1.5.19 sends it.
    fn hook(event: &str, conversation: &str, typed: &str, fields: Value) -> Value {
        let brain = format!("/home/me/.gemini/antigravity-cli/brain/{conversation}");
        let mut input = json!({
            "artifactDirectoryPath": brain,
            "conversationId": conversation,
            "cwd": "/home/me/proj",
            "hookEventName": event,
            "lastUserInput": typed,
            "modelName": "gemini-4-neon-high",
            "transcriptPath": format!("{brain}/.system_generated/logs/transcript_full.jsonl"),
            "workspacePaths": ["/home/me/proj"],
        });
        for (key, value) in fields.as_object().unwrap() {
            input[key] = value.clone();
        }
        input
    }

    fn event_of(input: &Value) -> Option<ActivityEvent> {
        normalize(input).unwrap().map(|update| update.event)
    }

    #[test]
    fn its_loop_maps_to_what_the_agent_does() {
        let typed = "secret prompt";
        let stop = |fields: Value| hook("Stop", ROOT, typed, fields);
        let cases = [
            (
                hook("SessionStart", ROOT, typed, json!({})),
                Some(ActivityPhase::Idle),
            ),
            (
                hook(
                    "PreInvocation",
                    ROOT,
                    typed,
                    json!({"invocationNum": 0, "initialNumSteps": 1}),
                ),
                Some(ActivityPhase::WaitingForResponse),
            ),
            (
                hook("PostInvocation", ROOT, typed, json!({"invocationNum": 0})),
                Some(ActivityPhase::Working),
            ),
            (
                stop(
                    json!({"terminationReason": "NO_TOOL_CALL", "fullyIdle": true, "executionNum": 0}),
                ),
                Some(ActivityPhase::Done),
            ),
            (
                stop(json!({"terminationReason": "NO_TOOL_CALL", "fullyIdle": false})),
                Some(ActivityPhase::WaitingForAgents),
            ),
            (
                stop(json!({"terminationReason": "USER_CANCELED", "fullyIdle": true})),
                Some(ActivityPhase::Idle),
            ),
            (
                stop(json!({"terminationReason": "ERROR", "error": "quota", "fullyIdle": true})),
                Some(ActivityPhase::Idle),
            ),
            (
                stop(json!({"terminationReason": "MAX_INVOCATIONS", "fullyIdle": true})),
                Some(ActivityPhase::Done),
            ),
            // Never hooked; a future event says nothing.
            (
                hook(
                    "PreToolUse",
                    ROOT,
                    typed,
                    json!({"toolCall": {"name": "run_command"}}),
                ),
                None,
            ),
            (hook("FutureEvent", ROOT, typed, json!({})), None),
        ];
        for (input, expected) in cases {
            assert_eq!(
                event_of(&input),
                expected.map(phase),
                "{} {}",
                input[EVENT],
                input["terminationReason"]
            );
            if let Some(update) = normalize(&input).unwrap() {
                assert_eq!(
                    (update.agent.as_str(), update.conversation_id.as_str()),
                    ("antigravity", ROOT)
                );
                assert!(!serde_json::to_string(&update).unwrap().contains("secret"));
            }
        }
        assert!(normalize(&json!({"hookEventName": "Stop", "lastUserInput": "x"})).is_err());
    }

    #[test]
    fn a_subagents_own_hooks_say_nothing_and_name_no_folder() {
        for event in ["SessionStart", "PreInvocation", "PostInvocation", "Stop"] {
            let input = hook(event, CHILD, "", json!({"fullyIdle": true}));
            assert_eq!(normalize(&input).unwrap(), None, "{event}");
            assert!(report("antigravity", &input).unwrap().is_none(), "{event}");
        }
    }

    #[test]
    fn the_report_names_its_folder_for_its_conversation() {
        let input = hook("PostInvocation", ROOT, "fix it", json!({}));
        let report = report("antigravity", &input).unwrap().unwrap();
        let directory = report.working_directory.unwrap();
        assert_eq!(directory.agent, "antigravity");
        assert_eq!(directory.conversation_id.as_deref(), Some(ROOT));
        assert_eq!(directory.path, std::path::Path::new("/home/me/proj"));
    }

    #[test]
    fn the_configuration_installs_as_a_plugin_of_its_own() {
        let home = |name: &str| (name == "HOME").then(|| "/home/me".to_string());
        assert_eq!(
            super::super::install_path("antigravity", home),
            Some("/home/me/.gemini/config/plugins/rakumux/hooks.json".into())
        );
        assert_eq!(super::super::install_path("antigravity", |_| None), None);
        assert_eq!(
            super::super::companions("antigravity"),
            &[("plugin.json", PLUGIN_MANIFEST)]
        );
        let manifest: Value = serde_json::from_str(PLUGIN_MANIFEST).unwrap();
        assert_eq!(manifest["name"], "rakumux");
        let config: Value = serde_json::from_str(config("antigravity").unwrap()).unwrap();
        let events = config["rakumux"].as_object().unwrap();
        assert_eq!(
            events.keys().map(String::as_str).collect::<Vec<_>>(),
            ["PostInvocation", "PreInvocation", "SessionStart", "Stop"]
        );
        for (event, handlers) in events {
            let command = handlers[0]["command"].as_str().unwrap();
            assert!(
                command.ends_with("session hook --agent antigravity"),
                "{event}"
            );
            assert_eq!(handlers[0]["type"], "command");
        }
        // PreToolUse would deny every tool: Antigravity reads `{}` as a refusal.
        assert!(config["rakumux"].get("PreToolUse").is_none());
        assert!(config["rakumux"].get("PostToolUse").is_none());
        assert_eq!(stdout("antigravity"), "{}");
    }
}
