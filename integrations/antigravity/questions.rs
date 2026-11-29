//! Antigravity CLI's questions (`ask_question`, captured 1.5.19), read from
//! its conversation's log, and its dialog, worked from its screen
//! (`numbered.rs`).
//!
//! The log has the call in a model step's `tool_calls` (`args.questions`,
//! each a `question` with `options`, plain labels, and `is_multi_select`)
//! and its result as the `GENERIC` step written after it (`A1: green`); its
//! log names no calls, so each is named by its result's step
//! (`transcript.rs`). The dialog replaces the input box, under `Question`
//! and a rule: `Question 1/3: <question>`, its options numbered (`> ` marks
//! the cursor; `[ ]`/`[x]` boxes for a question that takes several), then
//! `Write-in...`, the free answer (`✓ text` once given), and a hint line.
//! Keys, as checked against the real Antigravity CLI:
//! - **One choice:** its digit picks it and moves on.
//! - **Several:** each digit ticks or unticks its box; Right moves on, and
//!   on the last question Enter submits.
//! - **Free answer:** the number after the options opens `Your answer:`,
//!   the text is typed, and Enter saves it and moves on.
//! - It has no review: the last question's answer submits them all.

use super::numbered::{Free, Mark, Page, Row, Style, View};
use super::{squash, Logged, OpenQuestion, Question};
use serde_json::Value;

/// The tool Antigravity asks the user with.
const TOOL: &str = "ask_question";

/// What `entry` of Antigravity's log says about questions: an
/// `ask_question` call, or a tool's result. A call whose input isn't the
/// tool's shape is still the newest question, with none to answer.
pub(super) fn logged(entry: &Value) -> Vec<Logged> {
    let index = super::super::antigravity::step_index(entry);
    match entry.get("type").and_then(Value::as_str) {
        Some("PLANNER_RESPONSE") => {
            let Some(first) = index.map(|step| step + 1) else {
                return Vec::new();
            };
            super::super::antigravity::calls(entry)
                .iter()
                .enumerate()
                .filter(|(_, call)| call.get("name").and_then(Value::as_str) == Some(TOOL))
                .map(|(n, call)| {
                    Logged::Asked(OpenQuestion {
                        call_id: (first + n as u64).to_string(),
                        questions: call
                            .get("args")
                            .and_then(|args| args.get("questions"))
                            .and_then(listed)
                            .unwrap_or_default(),
                    })
                })
                .collect()
        }
        Some("GENERIC") => index
            .map(|step| Logged::Answered(step.to_string()))
            .into_iter()
            .collect(),
        _ => Vec::new(),
    }
}

/// `ask_question`'s `questions`: each a `question` with `options` of plain
/// labels and `is_multi_select`.
fn listed(value: &Value) -> Option<Vec<Question>> {
    let text = |value: Option<&Value>| {
        value
            .and_then(Value::as_str)
            .filter(|text| !squash(text).is_empty())
            .map(str::to_owned)
    };
    let questions: Option<Vec<Question>> = value
        .as_array()?
        .iter()
        .map(|item| {
            let options: Option<Vec<String>> = item
                .get("options")?
                .as_array()?
                .iter()
                .map(|option| text(Some(option)))
                .collect();
            Some(Question {
                question: text(item.get("question"))?,
                header: None,
                options: options.filter(|options| !options.is_empty())?,
                multi_select: item.get("is_multi_select").and_then(Value::as_bool) == Some(true),
            })
        })
        .collect();
    questions.filter(|questions| !questions.is_empty())
}

/// How Antigravity's dialog takes keys.
pub(super) static STYLE: Style = Style {
    read,
    free_key: None,
    leave: "right",
    leave_last: Some("enter"),
    free_leaves: true,
    submit: "enter",
    back: "left",
    reviews: |_| false,
};

/// A row's start: `> 1. vim`, `2. [x] cat`, `4. Write-in...`, `3. ✓ helix`;
/// its number and the rest.
fn row(line: &str) -> Option<(usize, &str)> {
    let line = line.trim_start();
    let line = line.strip_prefix("> ").unwrap_or(line);
    let (number, rest) = line.split_once(". ")?;
    let number = number.parse().ok().filter(|n| *n > 0)?;
    Some((number, rest))
}

/// Antigravity's question dialog as its screen shows it: the last
/// `Question i/n: …` line, its rows, and the hint under them.
pub(super) fn read(screen: &str) -> View {
    let lines: Vec<&str> = screen.lines().map(str::trim_end).collect();
    let Some(asks) = lines.iter().rposition(|line| question_text(line).is_some()) else {
        return View::Gone;
    };
    page(&lines[asks..]).map_or(View::Gone, View::Question)
}

/// `Question 1/3: Which editor?`'s question.
fn question_text(line: &str) -> Option<&str> {
    let rest = line.trim_start().strip_prefix("Question ")?;
    let (count, question) = rest.split_once(": ")?;
    let (at, of) = count.split_once('/')?;
    (at.parse::<usize>().is_ok() && of.parse::<usize>().is_ok()).then_some(question)
}

/// A question's page, from its `Question i/n:` line on.
fn page(body: &[&str]) -> Option<Page> {
    let hint = body
        .iter()
        .position(|line| line.trim_start().starts_with("↑/↓ Navigate") || is_typing_hint(line))?;
    let typing = is_typing_hint(body[hint]);
    let mut lines = body[..hint].iter();
    let mut question = squash(question_text(lines.next()?)?);
    // The question's wrapped lines, up to the blank line over the rows.
    for line in lines.by_ref() {
        if line.trim().is_empty() {
            break;
        }
        question.push_str(&squash(line));
    }
    let mut rows: Vec<(Mark, String, String)> = Vec::new();
    let mut answer: Option<String> = None;
    for line in lines {
        let text = line.trim();
        if text.is_empty() {
            continue;
        }
        if let Some(typed) = answer.as_mut() {
            typed.push_str(text);
            continue;
        }
        if text == "Your answer:" && typing {
            answer = Some(String::new());
            continue;
        }
        match row(line) {
            Some((number, rest)) => {
                if number != rows.len() + 1 {
                    return None;
                }
                let (mark, label) = if let Some(label) = rest.strip_prefix("[ ] ") {
                    (Mark::Box(false), label)
                } else if let Some(label) = rest.strip_prefix("[x] ") {
                    (Mark::Box(true), label)
                } else {
                    (Mark::None, rest)
                };
                rows.push((mark, label.trim().to_owned(), String::new()));
            }
            None => rows.last_mut()?.2.push_str(&squash(text)),
        }
    }
    // The free answer, last: `Write-in...`, or `✓ text` once given.
    let (_, label, wrapped) = rows.pop()?;
    let given = match label.as_str() {
        "Write-in..." => None,
        label => Some(format!("{}{wrapped}", label.strip_prefix("✓ ")?)),
    };
    let free = match (answer, given) {
        (Some(typed), _) => Free::Editing(typed),
        (None, Some(text)) if !text.is_empty() => Free::Given(text),
        (None, _) => Free::Idle { ticked: false },
    };
    let options: Vec<Row> = rows
        .into_iter()
        .map(|(mark, label, rest)| {
            let first = squash(&label);
            Row {
                words: format!("{first}{rest}"),
                first,
                cut: false,
                mark,
            }
        })
        .collect();
    (!question.is_empty() && !options.is_empty()).then_some(Page {
        question,
        options,
        free,
        leaves: !typing,
    })
}

/// The hint while a free answer is typed: `enter Submit · esc Back`,
/// `enter Submit All · esc Back`.
fn is_typing_hint(line: &str) -> bool {
    let line = line.trim();
    line.starts_with("enter Submit") && line.ends_with("· esc Back")
}

#[cfg(test)]
mod tests {
    use super::super::numbered::Dialog;
    use super::super::{Answer, Next};
    use super::*;
    use serde_json::json;

    /// Screens captured from Antigravity CLI 1.5.19 in a Rakumux session, in
    /// `integrations/antigravity/fixtures/questions/`.
    fn screen(name: &str) -> String {
        let path = format!(
            "{}/../../../integrations/antigravity/fixtures/questions/{name}.txt",
            env!("CARGO_MANIFEST_DIR")
        );
        std::fs::read_to_string(&path).unwrap_or_else(|error| panic!("{path}: {error}"))
    }

    fn question(text: &str, options: &[&str], multi_select: bool) -> Question {
        Question {
            question: text.into(),
            header: None,
            options: options.iter().map(|o| o.to_string()).collect(),
            multi_select,
        }
    }

    fn three() -> Vec<Question> {
        vec![
            question("Which editor do you use?", &["vim", "emacs"], false),
            question("Which pets do you have?", &["cat", "dog", "fish"], true),
            question("Which OS do you run?", &["linux", "mac"], false),
        ]
    }

    fn answer(choices: &[usize], text: Option<&str>) -> Answer {
        Answer {
            choices: choices.to_vec(),
            text: text.map(String::from),
        }
    }

    #[test]
    fn the_log_says_which_question_is_asked_and_when_it_has_its_result() {
        let asked = json!({"step_index": 5, "type": "PLANNER_RESPONSE", "tool_calls": [
            {"name": "run_command", "args": {"CommandLine": "ls"}},
            {"name": "ask_question", "args": {"questions": [
                {"is_multi_select": true, "options": ["apple", "pear"], "question": "Which fruits?"},
                {"is_multi_select": false, "options": ["rust", "go"], "question": "Which language?"}]}}]});
        assert_eq!(
            logged(&asked),
            vec![Logged::Asked(OpenQuestion {
                call_id: "7".into(),
                questions: vec![
                    question("Which fruits?", &["apple", "pear"], true),
                    question("Which language?", &["rust", "go"], false),
                ],
            })]
        );
        let result = json!({"step_index": 7, "type": "GENERIC", "content": "A1: apple"});
        assert_eq!(logged(&result), vec![Logged::Answered("7".into())]);
        let odd = json!({"step_index": 1, "type": "PLANNER_RESPONSE",
            "tool_calls": [{"name": "ask_question", "args": {"questions": "?"}}]});
        assert_eq!(
            logged(&odd),
            vec![Logged::Asked(OpenQuestion {
                call_id: "2".into(),
                questions: vec![]
            })]
        );
        assert!(logged(&json!({"step_index": 0, "type": "USER_INPUT"})).is_empty());
    }

    #[test]
    fn its_pages_are_read_with_their_options_and_free_answer() {
        let View::Question(page) = read(&screen("three_boxes_ticked")) else {
            panic!();
        };
        assert_eq!(page.question, "whichpetsdoyouhave");
        assert_eq!(
            page.options.iter().map(|row| row.mark).collect::<Vec<_>>(),
            [Mark::Box(true), Mark::Box(false), Mark::Box(true)]
        );
        assert_eq!(page.free, Free::Idle { ticked: false });
        let View::Question(page) = read(&screen("three_boxes_given")) else {
            panic!();
        };
        assert_eq!(page.free, Free::Given("newt".into()));
        let View::Question(page) = read(&screen("write_in_typed")) else {
            panic!();
        };
        assert_eq!(
            (page.free, page.leaves),
            (Free::Editing("zig".into()), false)
        );
        let View::Question(page) = read(&screen("three_first_write_in")) else {
            panic!();
        };
        assert_eq!(page.free, Free::Editing(String::new()));
        for gone in ["no_dialog", "permission", "three_answered"] {
            assert_eq!(read(&screen(gone)), View::Gone, "{gone}");
        }
    }

    #[test]
    fn one_question_is_its_digit() {
        let mut dialog = Dialog::new(
            &STYLE,
            vec![question(
                "Which colour do you prefer?",
                &["red", "green", "blue"],
                false,
            )],
            vec![answer(&[1], None)],
        );
        let shown = screen("one_question");
        assert!(dialog.shown(&shown));
        assert_eq!(dialog.next(&shown), Next::Keys(vec!["2"]));
        assert_eq!(dialog.next(&screen("no_dialog")), Next::Done);
    }

    #[test]
    fn three_questions_go_page_by_page_as_the_real_dialog_took_them() {
        let mut dialog = Dialog::new(
            &STYLE,
            three(),
            vec![
                answer(&[], Some("helix")),
                answer(&[0, 2], Some("newt")),
                answer(&[0], None),
            ],
        );
        assert!(dialog.shown(&screen("three_first")));
        assert_eq!(dialog.next(&screen("three_first")), Next::Keys(vec!["3"]));
        assert_eq!(
            dialog.next(&screen("three_first_write_in")),
            Next::Type("helix".into())
        );
        // Typed: its box holds it, and Enter saves it and moves on.
        let typed =
            screen("three_first_write_in").replace("Your answer:\n", "Your answer:\n  helix\n");
        assert_eq!(dialog.next(&typed), Next::Keys(vec!["enter"]));
        assert_eq!(dialog.next(&screen("three_boxes")), Next::Keys(vec!["1"]));
        assert_eq!(
            dialog.next(&screen("three_boxes_ticked")),
            Next::Keys(vec!["4"])
        );
        assert_eq!(
            dialog.next(&screen("three_boxes_write_in")),
            Next::Type("newt".into())
        );
        let typed =
            screen("three_boxes_write_in").replace("Your answer:\n", "Your answer:\n  newt\n");
        assert_eq!(dialog.next(&typed), Next::Keys(vec!["enter"]));
        assert_eq!(dialog.next(&screen("three_last")), Next::Keys(vec!["1"]));
        assert_eq!(dialog.next(&screen("three_answered")), Next::Done);
    }

    #[test]
    fn a_page_of_boxes_is_left_with_right_and_the_last_with_enter() {
        let questions = vec![
            question(
                "Which fruits do you like?",
                &["apple", "pear", "plum"],
                true,
            ),
            question("Which language do you prefer?", &["rust", "go"], false),
        ];
        let mut dialog = Dialog::new(
            &STYLE,
            questions.clone(),
            vec![answer(&[0, 2], None), answer(&[], Some("zig"))],
        );
        assert_eq!(
            dialog.next(&screen("boxes_one_ticked")),
            Next::Keys(vec!["3"])
        );
        assert_eq!(
            dialog.next(&screen("boxes_two_ticked")),
            Next::Keys(vec!["right"])
        );
        assert_eq!(dialog.next(&screen("last_page")), Next::Keys(vec!["3"]));
        assert_eq!(
            dialog.next(&screen("write_in_open")),
            Next::Type("zig".into())
        );
        assert_eq!(
            dialog.next(&screen("write_in_typed")),
            Next::Keys(vec!["enter"])
        );
        assert_eq!(dialog.next(&screen("no_dialog")), Next::Done);
        // The last page of boxes is submitted with Enter.
        let mut last = Dialog::new(
            &STYLE,
            vec![questions[0].clone()],
            vec![answer(&[0, 2], None)],
        );
        let alone = screen("boxes_two_ticked").replace("Question 1/2", "Question 1/1");
        assert_eq!(last.next(&alone), Next::Keys(vec!["enter"]));
    }

    #[test]
    fn someone_elses_typing_or_another_dialog_stops_it() {
        let mut dialog = Dialog::new(&STYLE, three(), vec![answer(&[0], None); 3]);
        assert_eq!(
            dialog.next(&screen("three_first_write_in")),
            Next::Stop("someone is typing an answer")
        );
        let mut other = Dialog::new(
            &STYLE,
            vec![question("Which colour?", &["red"], false)],
            vec![answer(&[0], None)],
        );
        assert!(!other.shown(&screen("one_question")));
        assert!(matches!(other.next(&screen("one_question")), Next::Stop(_)));
    }
}
