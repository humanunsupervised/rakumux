//! Codex's asynchronous questions have a separate input, reached with
//! Shift+Left. Keep the signed envelope out of the user's live editor.
use super::*;
use crate::agent_output::models;
use session_core::codex_reply::{as_prompt, Selection};

const PICKER_WAIT: Duration = Duration::from_secs(3);
const POLL: Duration = Duration::from_millis(40);

/// Only the active question area counts. Earlier output can repeat the
/// exact same question. Terminal line-wrapping can split words anywhere.
fn compact(text: &str) -> String {
    text.chars().filter(|c| !c.is_whitespace()).collect()
}

/// During a tool call Codex shows a submitted item as a quoted question,
/// a blank line, then an answer (sometimes just an ellipsis). Until the
/// log has the message, use only unique titles in this live queue. Never
/// use a draft, option highlight, or the displayed answer as transcript text.
pub(super) fn queued(screen: &str, posted: &[QuestionPreview]) -> Vec<QuestionItemId> {
    if posted.is_empty() {
        return Vec::new();
    }
    let Some((before, queue)) = screen.rsplit_once("• Messages to be submitted") else {
        return Vec::new();
    };
    let mut rows = queue.split("\n  ↳ ");
    let header = rows.next().unwrap_or_default();
    if !before
        .lines()
        .rev()
        .take(6)
        .any(|line| line.contains("esc to interrupt)"))
        || compact(header) != "afternexttoolcall(pressesctointerruptandsendimmediately)"
    {
        return Vec::new();
    }
    let mut ids = Vec::new();
    for row in rows {
        let Some(quote) = row.strip_prefix("> ") else {
            continue;
        };
        // On a narrow screen the quote can fill three lines. The
        // fourth is then just an ellipsis, with no intervening blank.
        let (block, rest) = quote.split_once("\n\n").unwrap_or((quote, ""));
        let title = if let Some(title) = block.strip_suffix("\n    …") {
            title
        } else if rest
            .lines()
            .next()
            .is_some_and(|line| line.starts_with("    ") && !line.trim().is_empty())
        {
            block
        } else {
            continue;
        };
        let title = compact(title);
        let mut matching = posted.iter().filter(|q| compact(&q.question) == title);
        if let (Some(item), None) = (matching.next(), matching.next()) {
            let id = QuestionItemId::from(item);
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
    }
    ids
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

// Codex paints the heading, body and shortcuts in separate writes. A
// partial frame isn't evidence that an answer is ready or that focus moved.
fn painting_picker(screen: &str) -> bool {
    screen.trim().is_empty()
        || screen
            .rsplit_once("Queued follow-up inputs")
            .is_some_and(|(_, body)| {
                !body.contains("shift+← to answer") && !body.contains("› Ask Codex")
            })
}

fn question_number(panel: &str) -> Option<(usize, usize)> {
    let (first, _) = panel.split_once('\n')?;
    let (at, count) = first.split_once(" of ")?;
    Some((at.trim().parse().ok()?, count.trim().parse().ok()?))
}

/// A title can wrap across rows but must end on a row of its own.
fn lines_after_title<'a>(panel: &'a str, question: &str) -> Option<Vec<&'a str>> {
    let (first, rest) = panel.split_once('\n').unwrap_or((panel, ""));
    let mut lines = if question_number(panel).is_some() && first != question {
        rest.lines()
    } else {
        panel.lines()
    };
    let question = compact(question);
    let mut seen = String::new();
    while seen.len() < question.len() {
        let part = compact(lines.next()?);
        seen.push_str(&part);
    }
    (seen == question).then(|| lines.collect())
}

fn input_after_title(panel: &str, question: &str) -> Option<String> {
    lines_after_title(panel, question).map(|lines| {
        lines
            .into_iter()
            .flat_map(str::chars)
            .filter(|c| !c.is_whitespace())
            .collect()
    })
}

fn numbered_option(line: &str) -> Option<(usize, bool, &str)> {
    let trimmed = line.trim_start();
    let (highlighted, rest) = match trimmed.strip_prefix('›') {
        Some(rest) => (true, rest.trim_start()),
        None => (false, trimmed),
    };
    let digits = rest.chars().take_while(|c| c.is_ascii_digit()).count();
    if digits == 0 {
        return None;
    }
    let (number, after) = rest.split_at(digits);
    let after = after.strip_prefix('.')?;
    Some((number.parse().ok()?, highlighted, after.trim_start()))
}

struct ChoicePanel {
    number: Option<(usize, usize)>,
    selected: usize,
}

fn option_panel(panel: &str, question: &str, options: &[String]) -> Option<ChoicePanel> {
    let mut lines = lines_after_title(panel, question)?;
    if lines.first().is_some_and(|line| line.trim().is_empty()) {
        lines.remove(0);
    }
    let mut labels: Vec<String> = Vec::new();
    let mut selected = None;
    for line in lines {
        if line.trim().is_empty() {
            return None;
        }
        if let Some((number, highlighted, label)) = numbered_option(line) {
            if number != labels.len() + 1 || (highlighted && selected.is_some()) {
                return None;
            }
            if highlighted {
                selected = Some(labels.len());
            }
            labels.push(compact(label));
            continue;
        }
        if line.trim_start().starts_with('›') {
            return None;
        }
        let current = labels.last_mut()?;
        current.push_str(&compact(line));
    }
    if labels.len() != options.len() + 1 {
        return None;
    }
    if labels
        .iter()
        .enumerate()
        .any(|(index, label)| labels[..index].contains(label))
    {
        return None;
    }
    if labels
        .iter()
        .zip(options)
        .any(|(shown, option)| shown.is_empty() || shown != &compact(option))
    {
        return None;
    }
    if labels.last()?.as_str() != "Other" {
        return None;
    }
    Some(ChoicePanel {
        number: question_number(panel),
        selected: selected?,
    })
}

fn working_indicator(line: &str) -> bool {
    let line = line.trim();
    let rest = line.strip_prefix('•').or_else(|| line.strip_prefix('◦'));
    rest.and_then(|rest| rest.strip_prefix(" Working ("))
        .and_then(|rest| rest.strip_suffix(" • esc to interrupt)"))
        .is_some_and(|elapsed| !elapsed.is_empty())
}

fn exact_option_footer(line: &str) -> bool {
    compact(line) == "entersubmit^]skipshift+→mainprompt"
}

fn clipped_option_picker(screen: &str) -> Option<String> {
    if screen.contains("Queued follow-up inputs") {
        return None;
    }
    let lines = screen.lines().collect::<Vec<_>>();
    let footer = lines.iter().rposition(|line| !line.trim().is_empty())?;
    if !exact_option_footer(lines[footer]) {
        return None;
    }
    let working = lines[..footer]
        .iter()
        .rposition(|line| working_indicator(line))?;
    let panel = lines[working + 1..footer].join("\n");
    let panel = panel.trim();
    (!panel.is_empty()).then(|| panel.to_owned())
}

fn option_picker(screen: &str) -> Option<String> {
    picker(screen)
        .map(str::to_owned)
        .or_else(|| clipped_option_picker(screen))
}

fn active_option_picker(screen: &str) -> Option<String> {
    if let Some(panel) = clipped_option_picker(screen) {
        return Some(panel);
    }
    let (before, _) = screen.rsplit_once("Queued follow-up inputs")?;
    let before_header = before.rsplit_once('\n').map_or("", |(lines, _)| lines);
    let last = before_header
        .lines()
        .rev()
        .find(|line| !line.trim().is_empty())?;
    if !working_indicator(last) {
        return None;
    }
    picker(screen).map(str::to_owned)
}

fn matching_option_panel(
    panel: &str,
    item: &Selection,
    options: &[String],
    ordinal: Option<(usize, usize)>,
) -> Option<ChoicePanel> {
    lines_after_title(panel, &item.question)?;
    if !ordinal.is_none_or(|expected| question_number(panel) == Some(expected)) {
        return None;
    }
    option_panel(panel, &item.question, options)
}

fn custom_answer_visible(
    panel: &str,
    question: &str,
    options: &[String],
    ordinal: Option<(usize, usize)>,
    wanted: &str,
) -> bool {
    if ordinal.is_some_and(|expected| question_number(panel) != Some(expected)) {
        return false;
    }
    let Some(mut lines) = lines_after_title(panel, question) else {
        return false;
    };
    if lines.first().is_some_and(|line| line.trim().is_empty()) {
        lines.remove(0);
    }
    let mut labels: Vec<(String, bool)> = Vec::new();
    let mut selected = None;
    for line in lines {
        if line.trim().is_empty() {
            return false;
        }
        if labels.len() <= options.len() {
            if let Some((number, highlighted, label)) = numbered_option(line) {
                if number != labels.len() + 1 || (highlighted && selected.is_some()) {
                    return false;
                }
                if highlighted {
                    selected = Some(labels.len());
                }
                labels.push((compact(label), highlighted));
                continue;
            }
            if line.trim_start().starts_with('›') {
                return false;
            }
            let Some((current, _)) = labels.last_mut() else {
                return false;
            };
            current.push_str(&compact(line));
            continue;
        }
        if line.trim_start().starts_with('›') {
            return false;
        }
        let Some((current, _)) = labels.last_mut() else {
            return false;
        };
        current.push_str(&compact(line));
    }
    if labels.len() != options.len() + 1 || selected != Some(options.len()) {
        return false;
    }
    if options
        .iter()
        .zip(&labels)
        .any(|(option, (shown, _))| shown.is_empty() || shown != &compact(option))
    {
        return false;
    }
    wanted != "Other"
        && !wanted.is_empty()
        && labels[..options.len()]
            .iter()
            .all(|(shown, _)| shown.as_str() != wanted)
        && labels
            .last()
            .is_some_and(|(shown, _)| shown.as_str() == wanted)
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

fn session_blocked() -> ApiError {
    ApiError::new(
        ErrorCode::SessionBlocked,
        "the session's agent is asking something",
    )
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
        only_open: bool,
    ) -> Result<(), ApiError> {
        if !items.iter().all(Selection::can_type) {
            return Err(invalid("the Codex answer contains controls or is too long"));
        }
        let (pending, offered) = {
            let state = self.lock();
            let live = state
                .live
                .get(id)
                .filter(|live| live.terminal == terminal)
                .ok_or_else(|| not_live(id))?;
            let pending = live.open_questions(false);
            let offered = items
                .iter()
                .map(|item| {
                    live.questions
                        .codex_options(&item.call_id, item.index)
                        .to_vec()
                })
                .collect::<Vec<_>>();
            (pending, offered)
        };
        if !items
            .iter()
            .all(|item| pending.iter().any(|open| matches(item, open)))
        {
            return Err(question_gone("the Codex question is no longer pending"));
        }
        let mut option_target = None;
        let mut custom = false;
        for (item, options) in items.iter().zip(&offered) {
            if options.is_empty() {
                continue;
            }
            let wanted = item.answer.trim();
            let compact_wanted = compact(wanted);
            let hits = options
                .iter()
                .enumerate()
                .filter_map(|(index, option)| (option.trim() == wanted).then_some(index))
                .collect::<Vec<_>>();
            if hits.is_empty() {
                if items.len() != 1
                    || option_target.is_some()
                    || custom
                    || compact_wanted.is_empty()
                    || compact_wanted == "Other"
                    || options
                        .iter()
                        .any(|option| compact(option) == compact_wanted)
                {
                    if only_open {
                        return Err(session_blocked());
                    }
                    return Err(question_gone(
                        "the Codex answer does not identify one distinct custom option",
                    ));
                }
                custom = true;
                continue;
            }
            let compact_hits = options
                .iter()
                .filter(|option| compact(option) == compact_wanted)
                .count();
            if items.len() != 1
                || hits.len() != 1
                || compact_hits != 1
                || option_target.is_some()
                || custom
            {
                if only_open {
                    return Err(session_blocked());
                }
                return Err(question_gone(
                    "the Codex answer does not identify one offered option",
                ));
            }
            option_target = hits.into_iter().next();
        }
        if custom {
            return self.answer_codex_custom(
                terminal,
                &items[0],
                &offered[0],
                &pending,
                screen,
                quiet,
                foreground,
                only_open,
            );
        }
        if only_open && option_target.is_none() {
            return Err(session_blocked());
        }
        if let Some(target) = option_target {
            let Some(item) = items.first() else {
                return Err(question_gone("the Codex option question is missing"));
            };
            let Some(options) = offered.first() else {
                return Err(question_gone("the Codex option question is missing"));
            };
            let open = active_option_picker(screen);
            if open.is_none() {
                if only_open {
                    return Err(session_blocked());
                }
                if !models::empty("codex", screen) {
                    return Err(question_gone("the Codex prompt is not empty"));
                }
                if !active_picker_available(screen) {
                    return Err(question_gone("the Codex option picker is not active"));
                }
            }
            return self.select_codex_option(
                terminal, item, options, target, &pending, open, quiet, foreground, only_open,
            );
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
                let until = Instant::now() + PICKER_WAIT;
                let enter = Box::new(move || {
                    // A busy Codex can repaint after the normal paste delay.
                    // Wait only while the same empty picker remains visible.
                    // Never paste twice or press Enter in a different field.
                    let confirmed = loop {
                        if Instant::now() >= until {
                            break false;
                        }
                        let Some(read) = host.upgrade().and_then(|host| {
                            host.read(terminal, ReadSource::Visible, None, TextFormat::Text)
                                .ok()
                        }) else {
                            break false;
                        };
                        let Some(panel) = picker(&read.text) else {
                            if painting_picker(&read.text) {
                                std::thread::sleep(POLL);
                                continue;
                            }
                            break false;
                        };
                        if question_number(panel) != number {
                            break false;
                        }
                        if ready(panel, &expected) {
                            break Instant::now() < until;
                        }
                        if !empty_question(panel, &expected.question) {
                            break false;
                        }
                        std::thread::sleep(POLL);
                    };
                    let _ = sent.send(confirmed);
                    confirmed
                });
                self.host
                    .submit_checked(terminal, &item.answer, quiet, Some(foreground), enter)
                    .map_err(host_error)?;
                if entered.recv_timeout(PICKER_WAIT + POLL) != Ok(true) {
                    return Err(ApiError::new(
                        ErrorCode::NotTaken,
                        "Codex did not confirm the answer in the selected question",
                    ));
                }
                // With another question pending, Codex moves focus into
                // it automatically. Leave the main prompt ready for typing.
                if pending.len() > 1 {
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

    fn answer_codex_custom(
        &self,
        terminal: TerminalId,
        item: &Selection,
        options: &[String],
        pending: &[QuestionPreview],
        screen: &str,
        quiet: Option<Duration>,
        foreground: &str,
        only_open: bool,
    ) -> Result<(), ApiError> {
        let wanted = compact(&item.answer);
        if wanted.is_empty()
            || wanted == "Other"
            || options.iter().any(|option| compact(option) == wanted)
        {
            if only_open {
                return Err(session_blocked());
            }
            return Err(question_gone(
                "the Codex custom answer is empty or ambiguous",
            ));
        }
        let same_title = pending
            .iter()
            .filter(|open| compact(&open.question) == compact(&item.question))
            .count();
        let ordinal = if same_title > 1 {
            if pending.iter().any(|open| open.call_id != item.call_id) {
                if only_open {
                    return Err(session_blocked());
                }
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
        let pause = quiet.unwrap_or_default();
        let open = active_option_picker(screen);
        let mut opened = None;
        if let Some(panel) = open {
            if !self.same_codex(terminal, foreground) {
                if only_open {
                    return Err(session_blocked());
                }
                return Err(host_error(HostError::ForegroundChanged));
            }
            let choice = matching_option_panel(&panel, item, options, ordinal);
            let Some(choice) = choice else {
                if only_open {
                    return Err(session_blocked());
                }
                return Err(question_gone(
                    "a different or drafted Codex option picker is already open",
                ));
            };
            opened = Some(choice);
        }
        if opened.is_none() {
            if only_open {
                return Err(session_blocked());
            }
            if !models::empty("codex", screen) {
                return Err(question_gone("the Codex prompt is not empty"));
            }
            if !active_picker_available(screen) {
                return Err(question_gone("the Codex option picker is not active"));
            }
        }
        let deadline = Instant::now() + PICKER_WAIT;
        let mut previous = String::new();
        let attempts = if opened.is_some() { 0 } else { pending.len() };
        for _ in 0..attempts {
            if !self.same_codex(terminal, foreground) {
                return Err(host_error(HostError::ForegroundChanged));
            }
            let keys = ["shift+left".to_owned()];
            self.host
                .send_keys_when_quiet(terminal, &keys, None, pause)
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
                if let Some(panel) =
                    option_picker(&current).filter(|panel| panel.as_str() != previous.as_str())
                {
                    break (panel, current.contains("shift+← next question"));
                }
            };
            if lines_after_title(&panel, &item.question).is_some()
                && ordinal.is_none_or(|expected| question_number(&panel) == Some(expected))
            {
                let Some(choice) = option_panel(&panel, &item.question, options) else {
                    return Err(question_gone(
                        "the Codex option picker is incomplete, changed, or drafts an answer",
                    ));
                };
                opened = Some(choice);
                break;
            }
            if !next {
                break;
            }
            previous = panel;
        }
        let Some(state) = opened else {
            return Err(question_gone(
                "Codex is not showing the selected option question",
            ));
        };
        if !self.same_codex(terminal, foreground) {
            return Err(host_error(HostError::ForegroundChanged));
        }
        let number = state.number;
        let host = Arc::downgrade(&self.host);
        let expected = item.clone();
        let expected_options = options.to_vec();
        let (sent, entered) = std::sync::mpsc::channel();
        let until = Instant::now() + PICKER_WAIT;
        let enter = Box::new(move || {
            let confirmed = loop {
                if Instant::now() >= until {
                    break false;
                }
                let Some(read) = host.upgrade().and_then(|host| {
                    host.read(terminal, ReadSource::Visible, None, TextFormat::Text)
                        .ok()
                }) else {
                    break false;
                };
                let Some(panel) = option_picker(&read.text) else {
                    // A clipped picker can briefly lose both its heading and
                    // footer mid-repaint; wait within the existing deadline.
                    std::thread::sleep(POLL);
                    continue;
                };
                if question_number(&panel) != number {
                    break false;
                }
                if custom_answer_visible(
                    &panel,
                    &expected.question,
                    &expected_options,
                    ordinal,
                    &wanted,
                ) {
                    break Instant::now() < until;
                }
                // Wait for the paste to finish repainting. The positive
                // branch above is the only state that permits Enter.
                std::thread::sleep(POLL);
            };
            let _ = sent.send(confirmed);
            confirmed
        });
        self.host
            .submit_checked(terminal, &item.answer, quiet, Some(foreground), enter)
            .map_err(host_error)?;
        if entered.recv_timeout(PICKER_WAIT + POLL) != Ok(true) {
            return Err(ApiError::new(
                ErrorCode::NotTaken,
                "Codex did not confirm the custom answer in the selected question",
            ));
        }
        if pending.len() > 1 {
            self.back_to_prompt(terminal, pending, foreground, pause);
        }
        Ok(())
    }

    fn select_codex_option(
        &self,
        terminal: TerminalId,
        item: &Selection,
        options: &[String],
        target: usize,
        pending: &[QuestionPreview],
        open: Option<String>,
        quiet: Option<Duration>,
        foreground: &str,
        only_open: bool,
    ) -> Result<(), ApiError> {
        if target >= options.len() {
            return Err(question_gone("the Codex option is no longer offered"));
        }
        let same_title = pending
            .iter()
            .filter(|open| compact(&open.question) == compact(&item.question))
            .count();
        let ordinal = if same_title > 1 {
            if pending.iter().any(|open| open.call_id != item.call_id) {
                if only_open {
                    return Err(session_blocked());
                }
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
        let quiet = quiet.unwrap_or_default();
        let mut opened = None;
        if let Some(panel) = open {
            if !self.same_codex(terminal, foreground) {
                return Err(host_error(HostError::ForegroundChanged));
            }
            let Some(choice) = matching_option_panel(&panel, item, options, ordinal) else {
                if only_open {
                    return Err(session_blocked());
                }
                return Err(question_gone(
                    "a different Codex option picker is already open",
                ));
            };
            opened = Some(choice);
        }
        let deadline = Instant::now() + PICKER_WAIT;
        let mut previous = String::new();
        let attempts = if opened.is_some() { 0 } else { pending.len() };
        for _ in 0..attempts {
            if !self.same_codex(terminal, foreground) {
                return Err(host_error(HostError::ForegroundChanged));
            }
            let keys = ["shift+left".to_owned()];
            self.host
                .send_keys_when_quiet(terminal, &keys, None, quiet)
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
                if let Some(panel) =
                    option_picker(&current).filter(|panel| panel.as_str() != previous.as_str())
                {
                    let next = current.contains("shift+← next question");
                    break (panel, next);
                }
            };
            if lines_after_title(&panel, &item.question).is_some()
                && ordinal.is_none_or(|expected| question_number(&panel) == Some(expected))
            {
                let Some(choice) = option_panel(&panel, &item.question, options) else {
                    return Err(question_gone(
                        "the Codex option picker is incomplete or changed",
                    ));
                };
                opened = Some(choice);
                break;
            }
            if !next {
                break;
            }
            previous = panel;
        }
        let Some(mut state) = opened else {
            return Err(question_gone(
                "Codex is not showing the selected option question",
            ));
        };
        let expected_number = state.number;
        while state.selected != target {
            if !self.same_codex(terminal, foreground) {
                return Err(host_error(HostError::ForegroundChanged));
            }
            let (key, expected) = if state.selected > target {
                ("up", state.selected - 1)
            } else {
                ("down", state.selected + 1)
            };
            let keys = [key.to_owned()];
            self.host
                .send_keys_when_quiet(terminal, &keys, None, quiet)
                .map_err(host_error)?;
            state = self.wait_option_highlight(
                terminal,
                item,
                options,
                expected_number,
                state.selected,
                expected,
                foreground,
            )?;
        }
        if !self.same_codex(terminal, foreground) {
            return Err(host_error(HostError::ForegroundChanged));
        }
        let current = self
            .host
            .read(terminal, ReadSource::Visible, None, TextFormat::Text)
            .map_err(host_error)?
            .text;
        let Some(panel) = option_picker(&current) else {
            return Err(question_gone("the Codex option picker closed"));
        };
        let Some(confirmed) = option_panel(&panel, &item.question, options) else {
            return Err(question_gone("the Codex option picker changed"));
        };
        if confirmed.number != expected_number || confirmed.selected != target {
            return Err(question_gone("the Codex option selection changed"));
        }
        if !self.same_codex(terminal, foreground) {
            return Err(host_error(HostError::ForegroundChanged));
        }
        let keys = ["enter".to_owned()];
        self.host
            .send_keys_when_quiet(terminal, &keys, None, quiet)
            .map_err(host_error)?;
        if pending.len() > 1 {
            self.back_to_prompt(terminal, pending, foreground, quiet);
        }
        Ok(())
    }

    fn wait_option_highlight(
        &self,
        terminal: TerminalId,
        item: &Selection,
        options: &[String],
        expected_number: Option<(usize, usize)>,
        previous: usize,
        expected: usize,
        foreground: &str,
    ) -> Result<ChoicePanel, ApiError> {
        let deadline = Instant::now() + PICKER_WAIT;
        loop {
            if Instant::now() >= deadline {
                return Err(question_gone("Codex did not repaint the selected option"));
            }
            std::thread::sleep(POLL);
            if !self.same_codex(terminal, foreground) {
                return Err(host_error(HostError::ForegroundChanged));
            }
            let current = self
                .host
                .read(terminal, ReadSource::Visible, None, TextFormat::Text)
                .map_err(host_error)?
                .text;
            let Some(panel) = option_picker(&current) else {
                if painting_picker(&current) {
                    continue;
                }
                return Err(question_gone("the Codex option picker closed"));
            };
            let Some(choice) = option_panel(&panel, &item.question, options) else {
                return Err(question_gone("the Codex option picker changed"));
            };
            if choice.number != expected_number {
                return Err(question_gone("the Codex option picker changed"));
            }
            if choice.selected == expected {
                return Ok(choice);
            }
            if choice.selected == previous {
                continue;
            }
            return Err(question_gone(
                "the Codex option highlight moved unexpectedly",
            ));
        }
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
                if painting_picker(&read.text) {
                    continue;
                }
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
    fn only_submitted_unambiguous_items_in_the_codex_queue_count() {
        let screen = concat!(
            "• Working (7s • esc to interrupt)\n\n",
            "• Messages to be submitted after next tool call (press esc to interrupt and\n",
            "  send immediately)\n",
            "  ↳ > Which\n    branch?\n\n    …\n",
            "  ↳ Another message\n",
            "  ↳ > Folder?\n\n    src\n\n",
            "› > Draft?\n\n    still typing",
        );
        let mut posted = ["Which branch?", "Folder?", "Draft?"]
            .into_iter()
            .enumerate()
            .map(|(index, question)| QuestionPreview {
                call_id: "call_a".into(),
                index,
                question: question.into(),
                asynchronous: true,
            })
            .collect::<Vec<_>>();
        assert_eq!(
            queued(screen, &posted),
            [
                QuestionItemId::from(&posted[0]),
                QuestionItemId::from(&posted[1])
            ]
        );
        let narrow = screen.replace(
            "Which\n    branch?\n\n    …",
            "Wh\n    ich\n    branch?\n    …",
        );
        assert_eq!(queued(&narrow, &posted), queued(screen, &posted));
        assert!(queued(&screen.replace("esc to interrupt)", "done)"), &posted).is_empty());
        assert!(queued(
            "• Queued follow-up inputs\n  Which branch?\n  Type your answer",
            &posted
        )
        .is_empty());
        posted.push(QuestionPreview {
            call_id: "call_b".into(),
            ..posted[0].clone()
        });
        assert_eq!(queued(screen, &posted), [QuestionItemId::from(&posted[1])]);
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
