//! Codex dialogs and async questions. An accepted async call is a receipt
//! for posting the question, not the user's answer. Each item stays open
//! until a tagged answer names it or an ordinary prompt replaces the queue.

use super::preview;
use serde_json::Value;
use session_core::model::{QuestionItemId, QuestionPreview};

const ASYNC: &str = "request_user_input_async";

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Pending {
    /// Waiting for a receipt, or for the result of a blocking dialog.
    calls: Vec<Call>,
    pub(super) posted: Vec<QuestionPreview>,
    /// Offered option labels for still posted asynchronous items.
    options: Vec<PostedOptions>,
    /// Recently answered items, while the separate transcript upload catches up.
    pub(super) answered: Vec<QuestionItemId>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Call {
    id: String,
    blocking: bool,
    questions: Vec<QuestionPreview>,
    options: Vec<PostedOptions>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct PostedOptions {
    call_id: String,
    index: usize,
    labels: Vec<String>,
}

impl Pending {
    pub(super) fn note(&mut self, entry: &Value) {
        if let Some(text) = super::super::codex::typed(entry) {
            self.user_message(text.trim());
            return;
        }
        if entry["type"] != "response_item" {
            return;
        }
        let payload = &entry["payload"];
        let Some(id) = payload["call_id"].as_str().filter(|id| !id.is_empty()) else {
            return;
        };
        match payload["type"].as_str() {
            Some("function_call") => {
                let blocking = match payload["name"].as_str() {
                    Some("request_user_input") => true,
                    Some(ASYNC) => false,
                    _ => return,
                };
                let Some(input) = payload["arguments"]
                    .as_str()
                    .and_then(|args| serde_json::from_str::<Value>(args).ok())
                else {
                    return;
                };
                let mut questions = Vec::new();
                let mut options = Vec::new();
                for (index, q) in input["questions"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .enumerate()
                {
                    let Some(text) = q["question"]
                        .as_str()
                        .or_else(|| q["title"].as_str())
                        .map(str::trim)
                        .filter(|text| !text.is_empty())
                    else {
                        continue;
                    };
                    questions.push(preview(id, index, text, !blocking));
                    if !blocking {
                        let labels = option_labels(q);
                        if !labels.is_empty() {
                            options.push(PostedOptions {
                                call_id: id.to_string(),
                                index,
                                labels,
                            });
                        }
                    }
                }
                if !questions.is_empty() && !self.calls.iter().any(|call| call.id == id) {
                    self.calls.push(Call {
                        id: id.to_string(),
                        blocking,
                        questions,
                        options,
                    });
                }
            }
            Some("function_call_output") => {
                let Some(index) = self.calls.iter().position(|call| call.id == id) else {
                    return;
                };
                let call = self.calls.remove(index);
                if !call.blocking && accepted(&payload["output"]) {
                    self.posted.retain(|item| item.call_id != id);
                    self.posted.splice(..0, call.questions);
                    self.options.retain(|item| item.call_id != id);
                    self.options.splice(..0, call.options);
                }
            }
            _ => {}
        }
    }

    fn user_message(&mut self, text: &str) {
        let Some(items) = text
            .strip_prefix("<send_user_message_question_reply>")
            // Codex may append typed text to the same message.
            .and_then(|s| s.rsplit_once("</send_user_message_question_reply>"))
            .map(|(json, _)| json)
            .and_then(|s| serde_json::from_str::<Vec<Value>>(s).ok())
        else {
            *self = Self::default();
            return;
        };
        for item in items {
            let raw = &item["questionItemId"];
            let parsed = raw
                .as_str()
                .and_then(|s| serde_json::from_str::<Value>(s).ok());
            let id = parsed.as_ref().unwrap_or(raw);
            if id[0] != ASYNC || !item["answer"].is_string() {
                continue;
            }
            if let Some(index) = self
                .posted
                .iter()
                .position(|q| id[1] == q.call_id && id[2] == q.index)
            {
                let answered = self.posted.remove(index);
                self.answered.insert(0, QuestionItemId::from(&answered));
                self.answered.truncate(32);
                self.options.retain(|item| {
                    item.call_id != answered.call_id || item.index != answered.index
                });
            }
        }
    }

    pub(super) fn previews(&self, blocked: bool) -> Vec<QuestionPreview> {
        let dialog = self
            .calls
            .iter()
            .rev()
            .find(|call| blocked && call.blocking);
        dialog
            .into_iter()
            .flat_map(|call| &call.questions)
            .chain(&self.posted)
            .cloned()
            .collect()
    }

    pub(super) fn options(&self, call_id: &str, index: usize) -> &[String] {
        self.options
            .iter()
            .find(|item| item.call_id == call_id && item.index == index)
            .map(|item| item.labels.as_slice())
            .unwrap_or(&[])
    }
}

fn option_labels(question: &Value) -> Vec<String> {
    question["options"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|option| {
            option
                .as_str()
                .or_else(|| option["label"].as_str())
                .map(str::trim)
                .filter(|label| !label.is_empty())
                .map(str::to_owned)
        })
        .collect()
}

fn accepted(output: &Value) -> bool {
    let text = output.as_str().or_else(|| output[0]["text"].as_str());
    text.and_then(|value| serde_json::from_str::<Value>(value).ok())
        .is_some_and(|receipt| {
            receipt["accepted"] == true && receipt.as_object().is_some_and(|o| o.len() == 1)
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent_output::{questions::Asked, LogAgent};
    use serde_json::json;

    fn call(id: &str, name: &str) -> Value {
        json!({"type":"response_item", "payload":{
            "type":"function_call", "name":name, "call_id":id,
            "arguments":json!({"questions":[{"title":"Which machine?"},{"question":"Which folder?"}]}).to_string()
        }})
    }

    fn result(id: &str, accepted: bool) -> Value {
        json!({"type":"response_item","payload":{"type":"function_call_output",
            "call_id":id,"output":json!({"accepted":accepted}).to_string()}})
    }

    fn user(text: &str) -> Value {
        json!({"type":"event_msg","payload":{"type":"user_message","message":text}})
    }

    fn options_call(id: &str) -> Value {
        json!({"type":"response_item", "payload":{
            "type":"function_call", "name":ASYNC, "call_id":id,
            "arguments":json!({"questions":[
                {"title":"Which machine?", "options":[" studio ", {"label":"  CI  "}, "", {"label":7}]},
                {"question":"Which folder?", "options":[{"label":" work "}, "docs"]}
            ]}).to_string()
        }})
    }

    #[test]
    fn pending_items_survive_other_work_and_close_individually() {
        let mut asked = Asked::default();
        let agent = LogAgent::Codex;
        asked.note(agent, &call("one", ASYNC));
        assert!(asked.previews(false).is_empty());
        asked.note(agent, &result("one", true));
        asked.note(agent, &call("other", ASYNC));
        asked.note(agent, &result("other", false));
        asked.note(agent, &call("two", ASYNC));
        asked.note(agent, &result("two", true));
        asked.note(agent, &call("tool", "exec_command"));
        assert_eq!(asked.previews(false).len(), 4);
        let selections = json!([
            {"answer":"studio","questionItemId":json!([ASYNC,"one",0]).to_string()},
            {"answer":"work","questionItemId":[ASYNC,"two",1]},
        ]);
        asked.note(agent, &user(&format!("<send_user_message_question_reply>\n{selections}\n</send_user_message_question_reply>yes")));
        assert_eq!(
            asked.codex_answers(),
            [
                QuestionItemId {
                    call_id: "two".into(),
                    index: 1
                },
                QuestionItemId {
                    call_id: "one".into(),
                    index: 0
                },
            ]
        );
        assert_eq!(
            asked.previews(false),
            [
                preview("two", 0, "Which machine?", true),
                preview("one", 1, "Which folder?", true)
            ]
        );
        asked.note(agent, &user("Continue"));
        assert!(asked.codex_answers().is_empty());
        assert!(asked.previews(false).is_empty());
        asked.note(agent, &call("three", ASYNC));
        asked.note(agent, &result("three", true));
        asked.switched();
        assert!(asked.previews(false).is_empty());
    }

    #[test]
    fn a_dialog_does_not_hide_an_independent_posted_question() {
        let mut asked = Asked::default();
        asked.note(LogAgent::Codex, &call("queue", ASYNC));
        asked.note(LogAgent::Codex, &result("queue", true));
        asked.note(LogAgent::Codex, &call("dialog", "request_user_input"));
        let all = asked.previews(true);
        assert_eq!(all.len(), 4);
        assert!(all[..2].iter().all(|item| !item.asynchronous));
        assert!(all[2..].iter().all(|item| item.asynchronous));
        asked.note(LogAgent::Codex, &result("dialog", true));
        assert_eq!(asked.previews(false), all[2..]);
    }

    #[test]
    fn a_blocking_dialog_needs_no_receipt_and_closes_on_result() {
        let mut asked = Asked::default();
        asked.note(LogAgent::Codex, &call("dialog", "request_user_input"));
        assert_eq!(asked.previews(true).len(), 2);
        assert!(asked.previews(false).is_empty());
        asked.note(LogAgent::Codex, &result("dialog", true));
        assert!(asked.previews(true).is_empty());
    }

    #[test]
    fn accepted_items_lookup_trimmed_options_by_call_and_index() {
        let mut asked = Asked::default();
        let agent = LogAgent::Codex;
        asked.note(agent, &options_call("one"));
        assert!(asked.codex_options("one", 0).is_empty());
        asked.note(agent, &result("one", false));
        assert!(asked.codex_options("one", 0).is_empty());
        asked.note(agent, &options_call("one"));
        asked.note(agent, &result("one", true));
        assert_eq!(
            asked.codex_options("one", 0),
            ["studio".to_string(), "CI".to_string()].as_slice()
        );
        assert_eq!(
            asked.codex_options("one", 1),
            ["work".to_string(), "docs".to_string()].as_slice()
        );
        assert!(asked.codex_options("one", 2).is_empty());
        assert!(asked.codex_options("other", 0).is_empty());
        asked.note(agent, &options_call("two"));
        asked.note(agent, &result("two", true));
        assert_eq!(
            asked.codex_options("two", 0),
            ["studio".to_string(), "CI".to_string()].as_slice()
        );
        assert_eq!(
            asked.codex_options("one", 1),
            ["work".to_string(), "docs".to_string()].as_slice()
        );
    }

    #[test]
    fn answering_replacing_or_switching_clears_offered_options() {
        let mut asked = Asked::default();
        let agent = LogAgent::Codex;
        asked.note(agent, &options_call("one"));
        asked.note(agent, &result("one", true));
        let selections = json!([
            {"answer":"studio","questionItemId":json!([ASYNC,"one",0]).to_string()}
        ]);
        asked.note(
            agent,
            &user(&format!(
                "<send_user_message_question_reply>\n{selections}\n</send_user_message_question_reply>"
            )),
        );
        assert!(asked.codex_options("one", 0).is_empty());
        assert_eq!(
            asked.codex_options("one", 1),
            ["work".to_string(), "docs".to_string()].as_slice()
        );
        asked.note(agent, &user("Continue"));
        assert!(asked.codex_options("one", 1).is_empty());
        asked.note(agent, &options_call("two"));
        asked.note(agent, &result("two", true));
        assert!(!asked.codex_options("two", 0).is_empty());
        asked.switched();
        assert!(asked.codex_options("two", 0).is_empty());
    }
}
