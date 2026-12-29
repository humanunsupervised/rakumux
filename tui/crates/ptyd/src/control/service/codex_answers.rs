//! Codex's asynchronous questions have a separate input, reached with
//! Shift+Left. Keep the signed envelope out of the user's live editor.
use super::*;
use crate::agent_output::models;
use session_core::codex_reply::{as_prompt, Selection};
use session_core::model::QuestionPreview;

const PICKER_WAIT: Duration = Duration::from_secs(3);
const POLL: Duration = Duration::from_millis(40);

/// Only the active question area counts. Earlier output can repeat the
/// exact same question. Terminal line-wrapping can split words anywhere.
fn compact(text: &str) -> String {
    text.chars().filter(|c| !c.is_whitespace()).collect()
}

fn picker(screen: &str) -> Option<&str> {
    let (_, panel) = screen.rsplit_once("Queued follow-up inputs")?;
    let (items, footer) = panel.rsplit_once("enter submit")?;
    let footer = compact(footer);
    (footer.starts_with("^]skipshift+→")
        && (footer.ends_with("mainprompt")
            || footer.ends_with("prevquestion")
            || footer.ends_with("nextquestion")))
    .then_some(items.trim())
}

fn question_number(panel: &str) -> Option<(usize, usize)> {
    let (first, _) = panel.split_once('\n')?;
    let (at, count) = first.split_once(" of ")?;
    Some((at.trim().parse().ok()?, count.trim().parse().ok()?))
}

/// A title can wrap across rows but must end on a row of its own.
fn input_after_title(panel: &str, question: &str) -> Option<String> {
    let (first, rest) = panel.split_once('\n').unwrap_or((panel, ""));
    let mut lines = if question_number(panel).is_some() && first != question {
        rest.lines()
    } else {
        panel.lines()
    };
    let question = compact(question);
    let mut seen = String::new();
    while seen.len() < question.len() {
        seen.push_str(&compact(lines.next()?));
    }
    (seen == question).then(|| {
        lines
            .flat_map(str::chars)
            .filter(|c| !c.is_whitespace())
            .collect()
    })
}

fn empty_question(panel: &str, question: &str) -> bool {
    input_after_title(panel, question).is_some_and(|input| {
        input == "Typeyouranswer" || (input.starts_with("›1.") && input.ends_with(".Other"))
    })
}

fn ready(panel: &str, item: &Selection) -> bool {
    let Some(input) = input_after_title(panel, &item.question) else {
        return false;
    };
    let answer = compact(&item.answer);
    // Pasting in a multiple-choice picker puts exactly that answer in
    // the numbered Other field. Codex itself supplies the call and index.
    input == answer
        || input.split_once('›').is_some_and(|(_, selected)| {
            selected
                .split_once('.')
                .is_some_and(|(number, value)| number.parse::<usize>().is_ok() && value == answer)
        })
}

fn active_picker_available(screen: &str) -> bool {
    // Codex briefly retains the shortcut after completing a turn. In
    // that state the picker can turn a selection into an unsent draft.
    screen
        .lines()
        .rev()
        .take(12)
        .any(|line| line.trim().ends_with("shift+← to answer"))
        && screen
            .lines()
            .rev()
            .take(20)
            .any(|line| line.contains("esc to interrupt)"))
}

fn matches(item: &Selection, open: &QuestionPreview) -> bool {
    open.asynchronous
        && open.call_id == item.call_id
        && open.index == item.index
        && open.question == item.question.trim()
}

impl Inner {
    /// The same guarded submit handles both cases. A completed turn can
    /// retain a question in history after Codex has closed the picker.
    pub(super) fn codex_answer(
        &self,
        id: &SessionId,
        terminal: TerminalId,
        items: &[Selection],
        screen: &str,
        quiet: Option<Duration>,
        foreground: &str,
    ) -> Result<(), ApiError> {
        if !items.iter().all(Selection::can_type) {
            return Err(invalid("the Codex answer contains controls or is too long"));
        }
        let pending = {
            let state = self.lock();
            let live = state
                .live
                .get(id)
                .filter(|live| live.terminal == terminal)
                .ok_or_else(|| not_live(id))?;
            live.questions.previews(false)
        };
        if !items
            .iter()
            .all(|item| pending.iter().any(|open| matches(item, open)))
        {
            return Err(question_gone("the Codex question is no longer pending"));
        }
        if !models::empty("codex", screen) {
            return Err(host_error(HostError::Typing));
        }
        if !active_picker_available(screen) || items.len() != 1 {
            return self
                .host
                .submit_checked(
                    terminal,
                    &as_prompt(items),
                    quiet,
                    Some(foreground),
                    self.unless_asking(terminal, id),
                )
                .map_err(host_error);
        }

        let item = &items[0];
        let same_title = pending
            .iter()
            .filter(|open| compact(&open.question) == compact(&item.question))
            .count();
        // For repeated titles within one call, Codex numbers the remaining
        // items in call order. Different calls need distinct visible titles.
        let ordinal = if same_title > 1 {
            if pending.iter().any(|open| open.call_id != item.call_id) {
                return Err(question_gone("the Codex questions look identical"));
            }
            Some((
                1 + pending
                    .iter()
                    .take_while(|open| !matches(item, open))
                    .count(),
                pending.len(),
            ))
        } else {
            None
        };
        let mut previous = String::new();
        let deadline = Instant::now() + PICKER_WAIT;
        for _ in 0..pending.len() {
            if !self.same_codex(terminal, foreground) {
                return Err(host_error(HostError::ForegroundChanged));
            }
            let keys = ["shift+left".to_owned()];
            self.host
                .send_keys_when_quiet(terminal, &keys, None, quiet.unwrap_or_default())
                .map_err(host_error)?;
            let (panel, next) = loop {
                if Instant::now() >= deadline {
                    return Err(question_gone("Codex did not open the selected question"));
                }
                std::thread::sleep(POLL);
                let current = self
                    .host
                    .read(terminal, ReadSource::Visible, None, TextFormat::Text)
                    .map_err(host_error)?
                    .text;
                if let Some(panel) = picker(&current).filter(|panel| *panel != previous) {
                    break (panel.to_owned(), current.contains("shift+← next question"));
                }
            };
            if ordinal.is_none_or(|n| question_number(&panel) == Some(n))
                && empty_question(&panel, &item.question)
            {
                let host = Arc::downgrade(&self.host);
                let expected = item.clone();
                let number = question_number(&panel);
                let (sent, entered) = std::sync::mpsc::channel();
                let enter = Box::new(move || {
                    let confirmed = host
                        .upgrade()
                        .and_then(|host| {
                            host.read(terminal, ReadSource::Visible, None, TextFormat::Text)
                                .ok()
                        })
                        .is_some_and(|read| {
                            picker(&read.text).is_some_and(|panel| {
                                question_number(panel) == number && ready(panel, &expected)
                            })
                        });
                    let _ = sent.send(confirmed);
                    confirmed
                });
                self.host
                    .submit_checked(terminal, &item.answer, quiet, Some(foreground), enter)
                    .map_err(host_error)?;
                // With another question pending, Codex moves focus into
                // it automatically. Leave the main prompt ready for typing.
                if pending.len() > 1 && entered.recv_timeout(PICKER_WAIT) == Ok(true) {
                    self.back_to_prompt(terminal, &pending, foreground, quiet.unwrap_or_default());
                }
                return Ok(());
            }
            if !next {
                break;
            }
            previous = panel;
        }
        Err(question_gone(
            "Codex is showing a different question or an unfinished answer",
        ))
    }

    fn same_codex(&self, terminal: TerminalId, name: &str) -> bool {
        self.host
            .info(terminal)
            .and_then(|info| info.foreground)
            .is_some_and(|process| {
                process.name == name && crate::detect::agent_label(&process) == Some("codex")
            })
    }

    fn back_to_prompt(
        &self,
        terminal: TerminalId,
        pending: &[QuestionPreview],
        foreground: &str,
        quiet: Duration,
    ) {
        let deadline = Instant::now() + PICKER_WAIT;
        while Instant::now() < deadline {
            std::thread::sleep(POLL);
            let Ok(read) = self
                .host
                .read(terminal, ReadSource::Visible, None, TextFormat::Text)
            else {
                break;
            };
            let Some(panel) = picker(&read.text) else {
                break;
            };
            if pending
                .iter()
                .any(|open| empty_question(panel, &open.question))
                && read.text.contains("shift+→ main prompt")
                && self.same_codex(terminal, foreground)
            {
                // The answer was already sent. A new keystroke from the
                // controller takes priority over restoring focus.
                let _ =
                    self.host
                        .send_keys_when_quiet(terminal, &["shift+right".into()], None, quiet);
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn item() -> Selection {
        Selection {
            call_id: "call_a".into(),
            index: 1,
            question: "Which branch?".into(),
            answer: "Stage it".into(),
        }
    }

    #[test]
    fn follows_only_the_active_question_and_confirms_its_own_text() {
        let form = "Which branch?\n• Queued follow-up inputs\n 2 of 3\n Which\n branch?\n › 1. Develop\n 2. Other\n enter submit   ^] skip   shift+→ prev question";
        let answer = item();
        assert!(empty_question(picker(form).unwrap(), &answer.question));
        assert!(!ready(picker(form).unwrap(), &answer));
        let typed = form.replace("› 1. Develop\n 2. Other", "1. Develop\n › 2. Stage it");
        assert!(ready(picker(&typed).unwrap(), &answer));
        assert!(!empty_question(picker(&typed).unwrap(), &answer.question));
        assert!(!ready(
            picker(&typed.replace("Stage it", "Other draft")).unwrap(),
            &answer
        ));
        assert!(!ready(
            picker(&typed.replace("Which\n branch?", "Another?")).unwrap(),
            &answer
        ));
        assert!(picker("› Stage it\nAllow command?").is_none());
        assert!(empty_question(
            "Which branch?\nType your answer",
            &answer.question
        ));
        assert!(ready("Which branch?\nStage it", &answer));
    }

    #[test]
    fn an_identically_named_question_is_not_the_same_item() {
        let answer = item();
        let mut open = QuestionPreview {
            call_id: "call_a".into(),
            index: 1,
            question: "Which branch?".into(),
            asynchronous: true,
        };
        assert!(matches(&answer, &open));
        open.index = 0;
        assert!(!matches(&answer, &open));
        open.index = 1;
        open.call_id = "call_b".into();
        assert!(!matches(&answer, &open));
    }
}
