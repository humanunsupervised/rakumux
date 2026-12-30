//! Questions an agent asks the user in a dialog of its own, and answering
//! one from elsewhere (`session_answer`, for the feed): never a prompt for
//! permission.
//!
//! The conversation the daemon follows says which question is open: the
//! newest question tool call without a result ([`OpenQuestion`]), read as
//! the log grows ([`logged`]). Answering works the agent's dialog key by key
//! from what its screen shows ([`Dialog`]): every step is planned from the
//! screen read just before, and an agent's driver stops as soon as the
//! screen shows anything but the dialog it expects.
//!
//! Provider implementations live beside their hooks in `integrations/<agent>`:
//! - **Claude Code**: `AskUserQuestion` (one to four questions, each with two
//!   to four options, several of them for a `multiSelect` one, and a free
//!   answer, "Type something."), see `claude-code/questions.rs`.
//! - **GitHub Copilot**: `ask_user`, a form (`requestedSchema`) of one or
//!   more fields, each a choice, several choices, yes or no, or text, every
//!   choice with a free answer ("Other"), see `copilot/questions.rs`.
//! - **Droid**: `AskUser`, a questionnaire of one to four questions, each
//!   with two to four options, several of them for a `(multi)` one, and a
//!   free answer ("Or type your own answer..."), see `droid/questions.rs`.
//!   Its cursor is only drawn bold: its driver reads the screen with its
//!   styles ([`Dialog::styled`], [`StyledLine`]).
//! - **OpenCode** (1.x and 2): `question` (questions with options, several
//!   for a `multiple` one, and "Type your own answer"), read from its
//!   database, see `open-code/questions.rs`.
//! - **Grok Build**: `ask_user_question` (`multi_select`; "Type your answer
//!   here"), see `grok/questions.rs`.
//! - **Kimi Code**: `AskUserQuestion` (`multi_select`; "Other"), see
//!   `kimi/questions.rs`.
//! - **Antigravity CLI**: `ask_question` (`is_multi_select`; "Write-in..."),
//!   see `antigravity/questions.rs`.
//!
//! OpenCode's, Grok's, Kimi's and Antigravity's dialogs pick an option by its
//! number, and share one driver (`numbered.rs`) with a reader of each one's
//! screen.
//!
//! Another agent is added with its log's question calls and results in
//! [`logged`] and a driver for its dialog in [`Dialog`].

use super::LogAgent;
use serde_json::Value;
use session_core::api::{QuestionAnswer, MAX_ANSWER_TEXT_CHARS};
use session_core::model::{QuestionItemId, QuestionPreview};
use std::collections::VecDeque;

#[path = "antigravity/questions.rs"]
mod antigravity;
#[path = "claude-code/questions.rs"]
mod claude;
#[path = "codex/questions.rs"]
mod codex;
#[path = "copilot/questions.rs"]
mod copilot;
#[path = "droid/questions.rs"]
mod droid;
#[path = "grok/questions.rs"]
mod grok;
#[path = "kimi/questions.rs"]
mod kimi;
#[path = "numbered.rs"]
mod numbered;
#[path = "open-code/questions.rs"]
pub(crate) mod opencode;

/// One question of an agent's dialog, as its conversation logged the call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Question {
    pub question: String,
    /// Its short label (Claude Code's chip), if any.
    pub header: Option<String>,
    /// The options' labels, in order.
    pub options: Vec<String>,
    /// Several options may be chosen.
    pub multi_select: bool,
}

/// The newest question a conversation asked without a result yet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpenQuestion {
    /// The tool call that asked it.
    pub call_id: String,
    pub questions: Vec<Question>,
}

/// What a log entry says about the conversation's questions.
#[derive(Debug, PartialEq, Eq)]
pub enum Logged {
    /// A question was asked.
    Asked(OpenQuestion),
    /// A tool call got its result: a question asked by it is no longer open.
    Answered(String),
}

/// What `entry` of `agent`'s log says about questions, in order.
pub fn logged(agent: LogAgent, entry: &Value) -> Vec<Logged> {
    match agent {
        LogAgent::Claude => claude::logged(entry),
        LogAgent::Copilot => copilot::logged(entry),
        LogAgent::Droid => droid::logged(entry),
        LogAgent::Grok => grok::logged(entry),
        LogAgent::Kimi => kimi::logged(entry),
        LogAgent::Antigravity => antigravity::logged(entry),
        _ => Vec::new(),
    }
}

/// A question tool's `questions`, each a `question` with `options` of
/// `label`s (and `header`, and a flag for several choices as the agent
/// spells it: `multiSelect`, `multi_select`, `multiple`); none when one
/// isn't.
pub(crate) fn listed(value: &Value) -> Option<Vec<Question>> {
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
                .map(|option| text(option.get("label")))
                .collect();
            let multi_select = ["multiSelect", "multi_select", "multiple"]
                .iter()
                .any(|flag| item.get(flag).and_then(Value::as_bool) == Some(true));
            Some(Question {
                question: text(item.get("question"))?,
                header: text(item.get("header")),
                options: options.filter(|options| !options.is_empty())?,
                multi_select,
            })
        })
        .collect();
    questions.filter(|questions| !questions.is_empty())
}

/// The most question calls whose results are remembered.
const MAX_ANSWERED: usize = 8;

/// What a conversation's log showed of its questions as it was read: the
/// newest one asked without a result yet, and the question calls whose
/// results were read lately (other tools' results aren't kept).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Asked {
    open: Option<OpenQuestion>,
    answered: VecDeque<String>,
    codex: codex::Pending,
}

impl Asked {
    /// Note what `entry` of `agent`'s log says.
    pub fn note(&mut self, agent: LogAgent, entry: &Value) {
        if matches!(agent, LogAgent::Codex) {
            self.codex.note(entry);
        } else {
            self.apply(logged(agent, entry));
        }
    }

    /// Note what a conversation's log (or OpenCode's database) says, in order.
    pub fn apply(&mut self, said: Vec<Logged>) {
        for logged in said {
            match logged {
                Logged::Asked(open) => self.open = Some(open),
                Logged::Answered(call_id)
                    if self
                        .open
                        .as_ref()
                        .is_some_and(|open| open.call_id == call_id) =>
                {
                    self.open = None;
                    if self.answered.contains(&call_id) {
                        continue;
                    }
                    if self.answered.len() == MAX_ANSWERED {
                        self.answered.pop_front();
                    }
                    self.answered.push_back(call_id);
                }
                Logged::Answered(_) => {}
            }
        }
    }

    /// The log followed is another conversation's now: no question of it is open.
    pub fn switched(&mut self) {
        self.open = None;
        self.codex = codex::Pending::default();
    }

    /// The outstanding asynchronous items in this Codex conversation.
    pub fn codex_posted(&self) -> &[QuestionPreview] {
        &self.codex.posted
    }

    /// Recently recorded answers in this Codex conversation.
    pub fn codex_answers(&self) -> &[QuestionItemId] {
        &self.codex.answered
    }

    /// The offered option labels for an accepted asynchronous item.
    pub fn codex_options(&self, call_id: &str, index: usize) -> &[String] {
        self.codex.options(call_id, index)
    }

    /// Preview a blocking dialog only while it is on screen. Codex also
    /// has independent questions it can leave open while working.
    pub fn previews(&self, blocked: bool) -> Vec<QuestionPreview> {
        if let Some(open) = self.open().filter(|_| blocked) {
            return open
                .questions
                .iter()
                .enumerate()
                .map(|(index, q)| preview(&open.call_id, index, &q.question, false))
                .collect();
        }
        self.codex.previews(blocked)
    }

    /// The newest question asked without a result yet.
    pub fn open(&self) -> Option<&OpenQuestion> {
        self.open.as_ref()
    }

    /// Whether the log showed the result of question call `call_id` lately.
    pub fn answered(&self, call_id: &str) -> bool {
        self.answered.iter().any(|answered| answered == call_id)
    }
}

fn preview(call_id: &str, index: usize, question: &str, asynchronous: bool) -> QuestionPreview {
    QuestionPreview {
        asynchronous,
        call_id: call_id.to_owned(),
        index,
        question: question
            .trim()
            .chars()
            .filter(|c| !c.is_control() || *c == '\n')
            .take(session_core::model::MAX_CHOICE_DETAIL_CHARS)
            .collect(),
    }
}

/// The answer to one question, checked against it: the options chosen (by
/// index, increasing) and what's typed as the dialog's free answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Answer {
    pub choices: Vec<usize>,
    pub text: Option<String>,
}

/// `given`, one answer per question of `open` in its order, each naming the
/// question it answers and the labels of the options it chooses (one, or
/// the free answer, for a question that takes one; any, with or without a
/// free answer but at least one of them, for one that takes several); why
/// not, when they don't fit. Texts compare by their letters and digits: the
/// feed sends what its chat upload shows, cleaned of controls.
pub fn check_answers(open: &OpenQuestion, given: &[QuestionAnswer]) -> Result<Vec<Answer>, String> {
    if given.len() != open.questions.len() {
        return Err(format!(
            "{} answers for {} questions",
            given.len(),
            open.questions.len()
        ));
    }
    open.questions
        .iter()
        .zip(given)
        .enumerate()
        .map(|(index, (question, answer))| {
            if !same_text(&question.question, &answer.question) {
                return Err(format!("answer {} is for another question", index + 1));
            }
            let mut choices = Vec::new();
            for choice in &answer.choices {
                let found = question
                    .options
                    .iter()
                    .position(|label| label == choice)
                    .or_else(|| {
                        question
                            .options
                            .iter()
                            .position(|label| same_text(label, choice))
                    })
                    .ok_or_else(|| format!("question {} has no such option", index + 1))?;
                if choices.contains(&found) {
                    return Err(format!("question {} names an option twice", index + 1));
                }
                choices.push(found);
            }
            choices.sort_unstable();
            let text = match answer.text.as_deref().map(str::trim) {
                None => None,
                Some(text) if is_answer_text(text) => Some(text.to_owned()),
                Some(_) => {
                    return Err(format!(
                        "question {}'s free answer is empty, too long or not one line",
                        index + 1
                    ))
                }
            };
            let given = choices.len() + usize::from(text.is_some());
            if given == 0 || (!question.multi_select && given > 1) {
                return Err(format!(
                    "question {} takes {}",
                    index + 1,
                    if question.multi_select {
                        "at least one answer"
                    } else {
                        "one answer"
                    }
                ));
            }
            Ok(Answer { choices, text })
        })
        .collect()
}

/// A free answer a dialog can take as typed: one line that says something,
/// within [`MAX_ANSWER_TEXT_CHARS`], with no control characters (a tab or
/// an Enter would work the dialog itself).
fn is_answer_text(text: &str) -> bool {
    !squash(text).is_empty()
        && text.chars().count() <= MAX_ANSWER_TEXT_CHARS
        && !text.chars().any(char::is_control)
}

/// Whether two texts say the same, by their letters and digits.
fn same_text(a: &str, b: &str) -> bool {
    let a = squash(a);
    !a.is_empty() && a == squash(b)
}

/// `text`'s letters and digits, lower case: what a text and the screen that
/// shows it have in common, however it was wrapped, marked or quoted.
pub(crate) fn squash(text: &str) -> String {
    text.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

/// The next step answering a dialog takes, from what its screen shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Next {
    /// Send these named keys, as one write.
    Keys(Vec<&'static str>),
    /// Type this text.
    Type(String),
    /// The dialog took the answers and closed: its result is due.
    Done,
    /// The screen shows something else than the step expects: stop, why.
    Stop(&'static str),
}

/// Answering one question dialog: its agent's driver, which plans each step
/// from the screen and stops at anything it doesn't expect.
#[derive(Debug)]
pub struct Dialog(Driver);

#[derive(Debug)]
enum Driver {
    Claude(claude::Dialog),
    Copilot(copilot::Dialog),
    Droid(droid::Dialog),
    /// OpenCode's, Grok Build's, Kimi Code's or Antigravity's.
    Numbered(numbered::Dialog),
}
impl Dialog {
    /// A driver for `agent`'s dialog (`claude`, `copilot`, `droid`,
    /// `opencode`, `grok`, `kimi` or `antigravity`, as detected or named by
    /// its hooks)
    /// asking `open`, to answer it with `answers`; none for an agent Rakumux
    /// doesn't answer for.
    pub fn new(agent: &str, open: &OpenQuestion, answers: Vec<Answer>) -> Option<Self> {
        let questions = open.questions.clone();
        let numbered = |style| {
            Driver::Numbered(numbered::Dialog::new(
                style,
                questions.clone(),
                answers.clone(),
            ))
        };
        let driver = match agent {
            "claude" | "claude-code" => {
                Driver::Claude(claude::Dialog::new(questions.clone(), answers.clone()))
            }
            "copilot" => Driver::Copilot(copilot::Dialog::new(questions.clone(), answers.clone())),
            "droid" => Driver::Droid(droid::Dialog::new(questions.clone(), answers.clone())),
            "opencode" | "opencode2" => numbered(&opencode::STYLE),
            "grok" => numbered(&grok::STYLE),
            "kimi" | "kimi-code" => numbered(&kimi::STYLE),
            "antigravity" => numbered(&antigravity::STYLE),
            _ => return None,
        };
        Some(Self(driver))
    }

    /// Whether the screens this driver reads carry their styles: SGR, as a
    /// read with `TextFormat::Ansi` gives them (rows joined with `\r\n`),
    /// for a dialog whose cursor is only a style ([`StyledLine`]).
    pub fn styled(&self) -> bool {
        matches!(self.0, Driver::Droid(_))
    }

    /// Whether `screen` shows this dialog, on any of its pages.
    pub fn shown(&self, screen: &str) -> bool {
        match &self.0 {
            Driver::Claude(dialog) => dialog.shown(screen),
            Driver::Copilot(dialog) => dialog.shown(screen),
            Driver::Droid(dialog) => dialog.shown(screen),
            Driver::Numbered(dialog) => dialog.shown(screen),
        }
    }

    /// The next step from what `screen` shows now.
    pub fn next(&mut self, screen: &str) -> Next {
        match &mut self.0 {
            Driver::Claude(dialog) => dialog.next(screen),
            Driver::Copilot(dialog) => dialog.next(screen),
            Driver::Droid(dialog) => dialog.next(screen),
            Driver::Numbered(dialog) => dialog.next(screen),
        }
    }

    /// Whether `after` shows the dialog moved on from `before`: the last
    /// step was taken (a spinner or a clock changing doesn't count).
    pub fn moved(&self, before: &str, after: &str) -> bool {
        match &self.0 {
            Driver::Claude(dialog) => dialog.moved(before, after),
            Driver::Copilot(dialog) => dialog.moved(before, after),
            Driver::Droid(dialog) => dialog.moved(before, after),
            Driver::Numbered(dialog) => dialog.moved(before, after),
        }
    }
}

/// One row of a screen read with its styles (`TextFormat::Ansi`): its text,
/// and for each of its characters whether it's drawn bold.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct StyledLine {
    pub(crate) text: String,
    /// Per character of `text`: bold.
    bold: Vec<bool>,
}

impl StyledLine {
    /// Whether its first character that isn't a space is bold.
    pub(crate) fn starts_bold(&self) -> bool {
        self.text
            .chars()
            .zip(&self.bold)
            .find(|(c, _)| *c != ' ')
            .is_some_and(|(_, bold)| *bold)
    }
}

/// `screen`, read with its styles (rows of text and SGR only, as the
/// daemon's `Ansi` reads give them), as lines with each character's bold.
/// Other escape sequences are skipped; the text keeps its spaces.
pub(crate) fn styled_lines(screen: &str) -> Vec<StyledLine> {
    screen
        .split('\n')
        .map(|row| {
            let mut line = StyledLine::default();
            let mut bold = false;
            let mut chars = row.trim_end_matches('\r').chars().peekable();
            while let Some(c) = chars.next() {
                if c != '\u{1b}' {
                    if !c.is_control() {
                        line.text.push(c);
                        line.bold.push(bold);
                    }
                    continue;
                }
                if chars.peek() != Some(&'[') {
                    chars.next();
                    continue;
                }
                chars.next();
                let mut params = String::new();
                let mut last = None;
                for c in chars.by_ref() {
                    if ('\u{40}'..='\u{7e}').contains(&c) {
                        last = Some(c);
                        break;
                    }
                    params.push(c);
                }
                if last != Some('m') {
                    continue;
                }
                let mut codes = params
                    .split([';', ':'])
                    .map(|code| code.parse::<u16>().unwrap_or(0));
                while let Some(code) = codes.next() {
                    match code {
                        0 | 22 => bold = false,
                        1 => bold = true,
                        // An extended colour: its own parameters follow.
                        38 | 48 | 58 => match codes.next() {
                            Some(5) => {
                                codes.next();
                            }
                            Some(2) => {
                                codes.next();
                                codes.next();
                                codes.next();
                            }
                            _ => {}
                        },
                        _ => {}
                    }
                }
            }
            line
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn open() -> OpenQuestion {
        OpenQuestion {
            call_id: "toolu_1".into(),
            questions: vec![
                Question {
                    question: "Which colour do you prefer?".into(),
                    header: Some("Colour".into()),
                    options: vec!["Red".into(), "Green".into(), "Blue".into()],
                    multi_select: false,
                },
                Question {
                    question: "Which fruits do you like?".into(),
                    header: Some("Fruits".into()),
                    options: vec!["Apple".into(), "Banana".into(), "Cherry".into()],
                    multi_select: true,
                },
            ],
        }
    }

    fn answer(question: &str, choices: &[&str], text: Option<&str>) -> QuestionAnswer {
        QuestionAnswer {
            question: question.into(),
            choices: choices.iter().map(|c| c.to_string()).collect(),
            text: text.map(String::from),
        }
    }

    #[test]
    fn a_styled_screen_reads_as_lines_with_bold() {
        let screen = "   \u{1b}[0;1;38;2;238;238;238m1. Red\u{1b}[m\r\n   \u{1b}[0;38;2;118;118;118m2. Green\u{1b}[m\r\n   \u{1b}[0;7mO\u{1b}[0;90mr type\u{1b}[m";
        let lines = styled_lines(screen);
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[0].text, "   1. Red");
        assert!(lines[0].starts_bold());
        assert_eq!(lines[1].text, "   2. Green");
        assert!(!lines[1].starts_bold());
        assert_eq!(lines[2].text, "   Or type");
        assert!(!lines[2].starts_bold());
        // Plain text is plain.
        let plain = styled_lines("  a\nb");
        assert_eq!(plain[0].text, "  a");
        assert!(!plain[0].starts_bold() && !plain[1].starts_bold());
    }

    #[test]
    fn answers_fit_their_questions_in_order() {
        let checked = check_answers(
            &open(),
            &[
                answer("which colour do you prefer", &["Green"], None),
                answer(
                    "Which fruits do you like?",
                    &["Cherry", "apple"],
                    Some(" Mango "),
                ),
            ],
        )
        .unwrap();
        assert_eq!(
            checked,
            vec![
                Answer {
                    choices: vec![1],
                    text: None
                },
                Answer {
                    choices: vec![0, 2],
                    text: Some("Mango".into())
                },
            ]
        );
    }

    #[test]
    fn answers_that_dont_fit_are_refused() {
        let colour = |choices: &[&str], text| answer("Which colour do you prefer?", choices, text);
        let fruits = answer("Which fruits do you like?", &["Apple"], None);
        let refused = |answers: Vec<QuestionAnswer>| check_answers(&open(), &answers).is_err();
        // One question left out, or answered out of order.
        assert!(refused(vec![colour(&["Red"], None)]));
        assert!(refused(vec![fruits.clone(), colour(&["Red"], None)]));
        // A question that takes one answer, given two, or none.
        assert!(refused(vec![
            colour(&["Red", "Blue"], None),
            fruits.clone()
        ]));
        assert!(refused(vec![
            colour(&["Red"], Some("Purple")),
            fruits.clone()
        ]));
        assert!(refused(vec![colour(&[], None), fruits.clone()]));
        // No such option, an option twice, a free answer that isn't one line.
        assert!(refused(vec![colour(&["Purple"], None), fruits.clone()]));
        assert!(refused(vec![
            colour(&["Red"], None),
            answer("Which fruits do you like?", &["Apple", "Apple"], None)
        ]));
        assert!(refused(vec![
            colour(&[], Some("Purple\nplease")),
            fruits.clone()
        ]));
        assert!(refused(vec![colour(&[], Some("Pur\tple")), fruits.clone()]));
        assert!(refused(vec![colour(&[], Some(" -- ")), fruits.clone()]));
        let long = "a".repeat(MAX_ANSWER_TEXT_CHARS + 1);
        assert!(refused(vec![colour(&[], Some(&long)), fruits.clone()]));
        // A free answer alone fits.
        assert!(!refused(vec![colour(&[], Some("Purple")), fruits]));
    }
}
