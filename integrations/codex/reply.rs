//! An asynchronous Codex answer as signed by the device. This is a
//! transport format, never text to paste into the terminal's composer.

use serde::Deserialize;

/// One answer, bound to an item of a specific asynchronous question call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Selection {
    pub call_id: String,
    pub index: usize,
    pub question: String,
    pub answer: String,
}

impl Selection {
    /// The JSON decoder may expand escaped controls. Never let a tab,
    /// newline or escape in an answer act as a key in a live picker.
    pub fn can_type(&self) -> bool {
        !self.answer.chars().any(char::is_control)
            && self.answer.chars().count() <= crate::api::MAX_ANSWER_TEXT_CHARS
            && !self.question.chars().any(|c| c.is_control() && c != '\n')
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Item {
    #[serde(rename = "questionItemId")]
    key: String,
    question: String,
    answer: String,
}

/// Only an entire well-formed message is an answer. Pasted examples,
/// quoted XML and text that happens to mention the tag remain ordinary input.
pub fn selections(text: &str) -> Option<Vec<Selection>> {
    let body = text
        .trim()
        .strip_prefix("<send_user_message_question_reply>")?
        .strip_suffix("</send_user_message_question_reply>")?;
    let items = serde_json::from_str::<Vec<Item>>(body).ok()?;
    if items.is_empty() {
        return None;
    }
    items
        .into_iter()
        .map(|item| {
            let (tool, call_id, index): (String, String, usize) =
                serde_json::from_str(&item.key).ok()?;
            if tool != "request_user_input_async"
                || call_id.is_empty()
                || item.question.trim().is_empty()
                || item.answer.trim().is_empty()
            {
                return None;
            }
            Some(Selection {
                call_id,
                index,
                question: item.question,
                answer: item.answer,
            })
        })
        .collect()
}

/// Once Codex has closed its picker, the equivalent ordinary user message.
/// Start with the question so the answer cannot become a slash command.
pub fn as_prompt(items: &[Selection]) -> String {
    items
        .iter()
        .map(|item| format!("Re: {}\n{}", item.question, item.answer))
        .collect::<Vec<_>>()
        .join("\n\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_complete_answer_is_a_control() {
        let value = r#"<send_user_message_question_reply>
[{"question":"Branch?","answer":"Develop","questionItemId":"[\"request_user_input_async\",\"call_a\",1]"}]
</send_user_message_question_reply>"#;
        let parsed = selections(value).unwrap();
        assert_eq!(parsed[0].call_id, "call_a");
        assert_eq!(parsed[0].index, 1);
        assert_eq!(as_prompt(&parsed), "Re: Branch?\nDevelop");
        assert!(parsed[0].can_type());
        for bad in [r#"one\ntwo"#, r#"\u001b[201~"#, r#"a\tb"#] {
            let unsafe_input = selections(&value.replace("Develop", bad)).unwrap();
            assert!(!unsafe_input[0].can_type());
        }
        for ordinary in [
            format!("Example: {value}"),
            format!("{value}yes"),
            value.replace("request_user_input_async", "other"),
            value.replace("call_a", ""),
            value.replace("Branch?", ""),
        ] {
            assert!(selections(&ordinary).is_none());
        }
    }
}
