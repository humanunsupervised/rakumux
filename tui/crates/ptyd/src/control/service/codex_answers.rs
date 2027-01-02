//! Codex's asynchronous questions have a separate input, reached with
//! Shift+Left. Keep the signed envelope out of the user's live editor.
use super::*;
use crate::agent_output::models;
use session_core::codex_reply::{as_prompt, Selection};

mod clipped;
mod retry;

const PICKER_WAIT: Duration = Duration::from_secs(3);
const POLL: Duration = Duration::from_millis(40);
const PICKER_CHANNEL_SLACK: Duration = Duration::from_secs(1);
const CLIPPED_MIN_CHARS: usize = 49;

fn log_failure(error: &ApiError) {
    match error.message.as_str() {
        "the Codex answer contains controls or is too long" => {
            crate::log_info!("ptyd codex answer failed: invalid_answer");
        }
        "the session's agent is asking something" => {
            crate::log_info!("ptyd codex answer failed: session_blocked");
        }
        "the Codex question is no longer pending"
        | "the Codex option question is missing"
        | "the Codex option is no longer offered" => {
            crate::log_info!("ptyd codex answer failed: expired_or_missing");
        }
        "the Codex answer does not identify one distinct custom option"
        | "the Codex answer does not identify one offered option"
        | "the Codex custom answer is empty or ambiguous" => {
            crate::log_info!("ptyd codex answer failed: answer_mismatch");
        }
        "the Codex prompt is not empty" => {
            crate::log_info!("ptyd codex answer failed: empty_prompt_guard");
        }
        "the Codex option picker is not active"
        | "Codex did not open the selected question"
        | "Codex did not repaint the selected option"
        | "the Codex option picker closed" => {
            crate::log_info!("ptyd codex answer failed: picker_timeout_or_inactive");
        }
        "the Codex questions look identical"
        | "a different Codex picker is open"
        | "Codex is showing a different question or an unfinished answer"
        | "a different or drafted Codex option picker is already open"
        | "Codex is not showing the selected option question"
        | "a different Codex option picker is already open" => {
            crate::log_info!("ptyd codex answer failed: other_question");
        }
        "the Codex answer picker already has a draft"
        | "the Codex option picker is incomplete, changed, or drafts an answer"
        | "the Codex option picker is incomplete or changed"
        | "the Codex option picker changed"
        | "the Codex option selection changed"
        | "the Codex option highlight moved unexpectedly"
        | "the Codex answer picker changed before submit" => {
            crate::log_info!("ptyd codex answer failed: draft_or_changed_option");
        }
        "Codex did not confirm the answer in the selected question"
        | "Codex did not confirm the custom answer in the selected question" => {
            crate::log_info!("ptyd codex answer failed: missing_confirmation");
        }
        "Codex did not confirm the answer; clipped text needs at least 49 chars" => {
            crate::log_info!("ptyd codex answer failed: clipped_text_too_short");
        }
        _ => match &error.code {
            ErrorCode::SessionBlocked => {
                crate::log_info!("ptyd codex answer failed: session_blocked");
            }
            ErrorCode::SessionInUse => {
                crate::log_info!("ptyd codex answer failed: session_in_use");
            }
            ErrorCode::ForegroundChanged => {
                crate::log_info!("ptyd codex answer failed: foreground_changed");
            }
            ErrorCode::NotTaken => {
                crate::log_info!("ptyd codex answer failed: not_taken");
            }
            _ => {
                crate::log_info!("ptyd codex answer failed: other_error");
            }
        },
    }
}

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

fn full_footer(line: &str) -> Option<&'static str> {
    let text = compact(line);
    match text.as_str() {
        "entersubmit^]skipshift+→mainprompt" => Some("mainprompt"),
        "entersubmit^]skipshift+→prevquestion" => Some("prevquestion"),
        "entersubmit^]skipshift+→nextquestion" => Some("nextquestion"),
        _ => None,
    }
}

fn shortcut_footer(line: &str) -> Option<&'static str> {
    let text = compact(line);
    match text.as_str() {
        "shift+→mainprompt" => Some("mainprompt"),
        "shift+→prevquestion" => Some("prevquestion"),
        "shift+→nextquestion" => Some("nextquestion"),
        _ => None,
    }
}

fn option_count_footer(line: &str) -> Option<(usize, usize)> {
    let text = compact(line);
    let rest = text.strip_prefix("entersubmit^]skipoption")?;
    let (index, count) = rest.split_once('/')?;
    if index.is_empty()
        || count.is_empty()
        || !index.chars().all(|c| c.is_ascii_digit())
        || !count.chars().all(|c| c.is_ascii_digit())
    {
        return None;
    }
    let index: usize = index.parse().ok()?;
    let count: usize = count.parse().ok()?;
    (index >= 1 && count >= index).then_some((index, count))
}

fn compact_count_footer(line: &str) -> Option<(usize, usize)> {
    let text = compact(line);
    let rest = text.strip_prefix("entersubmit^]skipoption")?;
    let (index, tail) = rest.split_once('/')?;
    let digits = tail.chars().take_while(|c| c.is_ascii_digit()).count();
    if digits == 0 || index.is_empty() || !index.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let (count, suffix) = tail.split_at(digits);
    if shortcut_footer(suffix).is_none() {
        return None;
    }
    let index: usize = index.parse().ok()?;
    let count: usize = count.parse().ok()?;
    (index >= 1 && count >= index).then_some((index, count))
}

fn status_line(line: &str) -> bool {
    let trimmed = line.trim_start();
    working_indicator(line) || trimmed.starts_with("• Working") || trimmed.starts_with("◦ Working")
}

fn no_heading_picker(screen: &str) -> Option<String> {
    let lines = screen.lines().collect::<Vec<_>>();
    let nonempty = lines
        .iter()
        .enumerate()
        .filter(|(_, line)| !line.trim().is_empty())
        .map(|(index, _)| index)
        .collect::<Vec<_>>();
    let last = *nonempty.last()?;
    let footer_start = if full_footer(lines[last]).is_some() {
        last
    } else if shortcut_footer(lines[last]).is_some() {
        let previous = *nonempty.get(nonempty.len().checked_sub(2)?)?;
        if compact(lines[previous]) != "entersubmit^]skip" {
            return None;
        }
        previous
    } else {
        return None;
    };
    let mut start = 0;
    if let Some(heading) = lines
        .iter()
        .rposition(|line| line.contains("Queued follow-up inputs"))
    {
        if heading < footer_start {
            start = heading + 1;
        }
    }
    while start < footer_start && (lines[start].trim().is_empty() || status_line(lines[start])) {
        start += 1;
    }
    if start >= footer_start {
        return None;
    }
    let body = lines[start..footer_start].join("\n");
    let body = body.trim();
    if body.is_empty() {
        return None;
    }
    Some(body.to_owned())
}

fn text_picker(screen: &str) -> Option<String> {
    picker(screen)
        .map(str::to_owned)
        .or_else(|| no_heading_picker(screen))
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
    let lines = lines_after_title(panel, question)?;
    let mut labels: Vec<String> = Vec::new();
    let mut selected = None;
    for line in lines {
        if line.trim().is_empty() {
            continue;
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

#[derive(Clone, PartialEq, Eq)]
enum OptionView {
    Full(String),
    Compact {
        panel: String,
        index: usize,
        count: usize,
    },
}

fn view_panel(view: &OptionView) -> &str {
    match view {
        OptionView::Full(panel) => panel,
        OptionView::Compact { panel, .. } => panel,
    }
}

fn compact_option_view(screen: &str) -> Option<OptionView> {
    if screen.contains("Queued follow-up inputs") {
        return None;
    }
    let lines = screen.lines().collect::<Vec<_>>();
    let nonempty = lines
        .iter()
        .enumerate()
        .filter(|(_, line)| !line.trim().is_empty())
        .map(|(index, _)| index)
        .collect::<Vec<_>>();
    let last = *nonempty.last()?;
    let (footer_start, index, count) = if shortcut_footer(lines[last]).is_some() {
        let previous = *nonempty.get(nonempty.len().checked_sub(2)?)?;
        let (index, count) = option_count_footer(lines[previous])?;
        (previous, index, count)
    } else if let Some((index, count)) = compact_count_footer(lines[last]) {
        (last, index, count)
    } else {
        return None;
    };
    let mut body = lines[..footer_start].to_vec();
    while body
        .first()
        .is_some_and(|line| line.trim().is_empty() || status_line(line))
    {
        body.remove(0);
    }
    while body.last().is_some_and(|line| line.trim().is_empty()) {
        body.pop();
    }
    let panel = body.join("\n");
    if panel.trim().is_empty() {
        return None;
    }
    Some(OptionView::Compact {
        panel,
        index,
        count,
    })
}

fn compact_choices(
    panel: &str,
    question: &str,
) -> Option<(Option<(usize, usize)>, Vec<(usize, bool, String)>)> {
    let lines = lines_after_title(panel, question)?;
    let number = question_number(panel);
    let mut choices: Vec<(usize, bool, String)> = Vec::new();
    for line in lines {
        if line.trim().is_empty() {
            continue;
        }
        if let Some((number, highlighted, label)) = numbered_option(line) {
            choices.push((number, highlighted, compact(label)));
            continue;
        }
        if line.trim_start().starts_with('›') {
            return None;
        }
        let (_, _, current) = choices.last_mut()?;
        current.push_str(&compact(line));
    }
    if choices.is_empty() {
        return None;
    }
    Some((number, choices))
}

fn compact_option_panel(
    panel: &str,
    question: &str,
    options: &[String],
    index: usize,
    count: usize,
) -> Option<ChoicePanel> {
    if count != options.len() + 1 || index == 0 || index > count {
        return None;
    }
    let (number, choices) = compact_choices(panel, question)?;
    let mut seen = Vec::new();
    let mut selected = None;
    for (choice_number, highlighted, label) in &choices {
        if *choice_number == 0 || *choice_number > count || seen.contains(choice_number) {
            return None;
        }
        seen.push(*choice_number);
        if *choice_number <= options.len() {
            let option = compact(&options[*choice_number - 1]);
            if option.is_empty() || label != &option {
                return None;
            }
        } else if label != "Other" {
            return None;
        }
        if *highlighted {
            if selected.is_some() {
                return None;
            }
            selected = Some(*choice_number);
        }
    }
    if selected != Some(index) {
        return None;
    }
    Some(ChoicePanel {
        number,
        selected: index - 1,
    })
}

fn compact_custom_visible(
    panel: &str,
    question: &str,
    options: &[String],
    index: usize,
    count: usize,
    wanted: &str,
) -> bool {
    if count != options.len() + 1
        || index != count
        || wanted.is_empty()
        || wanted == "Other"
        || options.iter().any(|option| compact(option) == wanted)
    {
        return false;
    }
    let Some((_, choices)) = compact_choices(panel, question) else {
        return false;
    };
    let mut seen = Vec::new();
    let mut selected = None;
    for (choice_number, highlighted, label) in &choices {
        if *choice_number == 0 || *choice_number > count || seen.contains(choice_number) {
            return false;
        }
        seen.push(*choice_number);
        if *choice_number <= options.len() {
            let option = compact(&options[*choice_number - 1]);
            if option.is_empty() || label != &option {
                return false;
            }
        } else if *highlighted && label != wanted {
            return false;
        } else if !*highlighted && label != "Other" {
            return false;
        }
        if *highlighted {
            if selected.is_some() {
                return false;
            }
            selected = Some(*choice_number);
        }
    }
    selected == Some(index) && index == count
}

fn compact_custom_draft(
    panel: &str,
    question: &str,
    options: &[String],
    index: usize,
    count: usize,
) -> Option<String> {
    if count != options.len() + 1 || index != count {
        return None;
    }
    let (_, choices) = compact_choices(panel, question)?;
    let mut seen = Vec::new();
    let mut selected = None;
    for (choice_number, highlighted, label) in choices {
        if choice_number == 0 || choice_number > count || seen.contains(&choice_number) {
            return None;
        }
        seen.push(choice_number);
        if choice_number <= options.len() {
            let option = compact(&options[choice_number - 1]);
            if option.is_empty() || label != option {
                return None;
            }
        }
        if highlighted {
            if selected.is_some() {
                return None;
            }
            selected = Some((choice_number, label));
        }
    }
    let (choice_number, label) = selected?;
    if choice_number != count
        || label.is_empty()
        || label == "Other"
        || label == "Typeyouranswer"
        || options.iter().any(|option| compact(option) == label)
    {
        return None;
    }
    Some(label)
}

fn full_custom_draft(panel: &str, question: &str, options: &[String]) -> Option<String> {
    let lines = lines_after_title(panel, question)?;
    let mut labels: Vec<(String, bool)> = Vec::new();
    let mut selected = None;
    for line in lines {
        if line.trim().is_empty() {
            continue;
        }
        if labels.len() <= options.len() {
            if let Some((number, highlighted, label)) = numbered_option(line) {
                if number != labels.len() + 1 || (highlighted && selected.is_some()) {
                    return None;
                }
                if highlighted {
                    selected = Some(labels.len());
                }
                labels.push((compact(label), highlighted));
                continue;
            }
            if line.trim_start().starts_with('›') {
                return None;
            }
            let (current, _) = labels.last_mut()?;
            current.push_str(&compact(line));
            continue;
        }
        if line.trim_start().starts_with('›') {
            return None;
        }
        let (current, _) = labels.last_mut()?;
        current.push_str(&compact(line));
    }
    if labels.len() != options.len() + 1 || selected != Some(options.len()) {
        return None;
    }
    if options.iter().enumerate().any(|(index, option)| {
        let shown = &labels[index].0;
        shown.is_empty()
            || shown != &compact(option)
            || options[..index]
                .iter()
                .any(|earlier| compact(earlier) == compact(option))
    }) {
        return None;
    }
    let draft = labels.last()?.0.clone();
    if draft.is_empty()
        || draft == "Other"
        || draft == "Typeyouranswer"
        || options.iter().any(|option| compact(option) == draft)
    {
        return None;
    }
    Some(draft)
}

fn option_view(screen: &str) -> Option<OptionView> {
    if let Some(panel) = picker(screen) {
        return Some(OptionView::Full(panel.to_owned()));
    }
    if let Some(view) = compact_option_view(screen) {
        return Some(view);
    }
    if let Some(panel) = clipped_option_picker(screen) {
        return Some(OptionView::Full(panel));
    }
    no_heading_picker(screen).map(OptionView::Full)
}

fn view_choice(
    view: &OptionView,
    item: &Selection,
    options: &[String],
    ordinal: Option<(usize, usize)>,
) -> Option<ChoicePanel> {
    match view {
        OptionView::Full(panel) => matching_option_panel(panel, item, options, ordinal),
        OptionView::Compact {
            panel,
            index,
            count,
        } => {
            lines_after_title(panel, &item.question)?;
            if ordinal.is_some_and(|expected| question_number(panel) != Some(expected)) {
                return None;
            }
            compact_option_panel(panel, &item.question, options, *index, *count)
        }
    }
}

fn view_custom_visible(
    view: &OptionView,
    item: &Selection,
    options: &[String],
    ordinal: Option<(usize, usize)>,
    wanted: &str,
) -> bool {
    match view {
        OptionView::Full(panel) => {
            custom_answer_visible(panel, &item.question, options, ordinal, wanted)
        }
        OptionView::Compact {
            panel,
            index,
            count,
        } => {
            if lines_after_title(panel, &item.question).is_none() {
                return false;
            }
            if ordinal.is_some_and(|expected| question_number(panel) != Some(expected)) {
                return false;
            }
            compact_custom_visible(panel, &item.question, options, *index, *count, wanted)
        }
    }
}

fn view_custom_draft(
    view: &OptionView,
    item: &Selection,
    options: &[String],
    ordinal: Option<(usize, usize)>,
) -> Option<String> {
    let panel = view_panel(view);
    if ordinal.is_some_and(|expected| question_number(panel) != Some(expected)) {
        return None;
    }
    match view {
        OptionView::Full(panel) => full_custom_draft(panel, &item.question, options),
        OptionView::Compact {
            panel,
            index,
            count,
        } => compact_custom_draft(panel, &item.question, options, *index, *count),
    }
}

fn view_is_same_question(
    view: &OptionView,
    item: &Selection,
    ordinal: Option<(usize, usize)>,
) -> bool {
    let panel = view_panel(view);
    lines_after_title(panel, &item.question).is_some()
        && ordinal.is_none_or(|expected| question_number(panel) == Some(expected))
}

fn active_option_view(screen: &str) -> Option<OptionView> {
    option_view(screen)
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
    let Some(lines) = lines_after_title(panel, question) else {
        return false;
    };
    let mut labels: Vec<(String, bool)> = Vec::new();
    let mut selected = None;
    for line in lines {
        if line.trim().is_empty() {
            continue;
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

fn visible_text_draft(panel: &str, question: &str) -> Option<String> {
    let input = input_after_title(panel, question)?;
    if input.is_empty() || input == "Typeyouranswer" || input == "Other" {
        return None;
    }
    if let Some((_, selected)) = input.split_once('›') {
        let (number, value) = selected.split_once('.')?;
        if number.parse::<usize>().is_err() {
            return None;
        }
        if value.is_empty() || value == "Typeyouranswer" || value == "Other" {
            return None;
        }
        return Some(value.to_owned());
    }
    Some(input)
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
    fn submit_existing_codex_draft<F>(
        &self,
        id: &SessionId,
        terminal: TerminalId,
        item: &Selection,
        pending: &[QuestionPreview],
        foreground: &str,
        quiet: Duration,
        still_ready: F,
    ) -> Result<(), ApiError>
    where
        F: Fn(&str) -> bool,
    {
        if !self.same_codex(terminal, foreground) {
            return Err(host_error(HostError::ForegroundChanged));
        }
        let current = self
            .host
            .read(terminal, ReadSource::Visible, None, TextFormat::Text)
            .map_err(host_error)?;
        if !still_ready(&current.text) {
            return Err(question_gone(
                "the Codex answer picker changed before submit",
            ));
        }
        let keys = ["enter".to_owned()];
        self.host
            .send_keys_when_quiet(terminal, &keys, None, quiet)
            .map_err(host_error)?;
        self.confirm_picker(id, terminal, item, foreground, quiet, still_ready)?;
        if pending.len() > 1 {
            self.back_to_prompt(terminal, pending, foreground, quiet);
        }
        Ok(())
    }

    fn finish_codex_text_paste(
        &self,
        id: &SessionId,
        terminal: TerminalId,
        item: &Selection,
        number: Option<(usize, usize)>,
        pending: &[QuestionPreview],
        foreground: &str,
        quiet: Option<Duration>,
    ) -> Result<(), ApiError> {
        if !self.same_codex(terminal, foreground) {
            return Err(host_error(HostError::ForegroundChanged));
        }
        let pause = quiet.unwrap_or_default();
        let host = Arc::downgrade(&self.host);
        let expected = item.clone();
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
                if let Some(panel) = text_picker(&read.text) {
                    if lines_after_title(&panel, &expected.question).is_some()
                        && question_number(&panel) == number
                        && ready(&panel, &expected)
                    {
                        break Instant::now() < until;
                    }
                }
                std::thread::sleep(POLL);
            };
            let _ = sent.send(confirmed);
            confirmed
        });
        self.host
            .submit_checked(terminal, &item.answer, quiet, Some(foreground), enter)
            .map_err(host_error)?;
        match entered.recv_timeout(PICKER_WAIT + PICKER_CHANNEL_SLACK) {
            Ok(true) => {
                let expected = item.clone();
                self.confirm_picker(
                    id,
                    terminal,
                    item,
                    foreground,
                    pause,
                    move |screen: &str| -> bool {
                        let Some(panel) = text_picker(screen) else {
                            return false;
                        };
                        lines_after_title(&panel, &expected.question).is_some()
                            && question_number(&panel) == number
                            && ready(&panel, &expected)
                    },
                )?;
            }
            Ok(false) => {
                if compact(&item.answer).chars().count() < CLIPPED_MIN_CHARS {
                    return Err(ApiError::new(
                        ErrorCode::NotTaken,
                        "Codex did not confirm the answer; clipped text needs at least 49 chars",
                    ));
                }
                let expected = item.clone();
                self.confirm_clipped(
                    id,
                    terminal,
                    item,
                    foreground,
                    pause,
                    move |screen: &str| -> Option<String> {
                        let panel = text_picker(screen)?;
                        if lines_after_title(&panel, &expected.question).is_none() {
                            return None;
                        }
                        if question_number(&panel) != number {
                            return None;
                        }
                        visible_text_draft(&panel, &expected.question)
                    },
                )?;
            }
            Err(_) => {
                return Err(ApiError::new(
                    ErrorCode::NotTaken,
                    "Codex did not confirm the answer in the selected question",
                ));
            }
        }
        if pending.len() > 1 {
            self.back_to_prompt(terminal, pending, foreground, pause);
        }
        Ok(())
    }

    fn finish_codex_custom_paste(
        &self,
        id: &SessionId,
        terminal: TerminalId,
        item: &Selection,
        options: &[String],
        number: Option<(usize, usize)>,
        pending: &[QuestionPreview],
        foreground: &str,
        quiet: Option<Duration>,
    ) -> Result<(), ApiError> {
        if !self.same_codex(terminal, foreground) {
            return Err(host_error(HostError::ForegroundChanged));
        }
        let wanted = compact(&item.answer);
        let pause = quiet.unwrap_or_default();
        let host = Arc::downgrade(&self.host);
        let expected = item.clone();
        let expected_options = options.to_vec();
        let expected_wanted = wanted.clone();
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
                if let Some(view) = option_view(&read.text) {
                    if question_number(view_panel(&view)) == number
                        && view_custom_visible(
                            &view,
                            &expected,
                            &expected_options,
                            number,
                            &expected_wanted,
                        )
                    {
                        break Instant::now() < until;
                    }
                }
                std::thread::sleep(POLL);
            };
            let _ = sent.send(confirmed);
            confirmed
        });
        self.host
            .submit_checked(terminal, &item.answer, quiet, Some(foreground), enter)
            .map_err(host_error)?;
        match entered.recv_timeout(PICKER_WAIT + PICKER_CHANNEL_SLACK) {
            Ok(true) => {
                let expected = item.clone();
                let expected_options = options.to_vec();
                let expected_wanted = wanted.clone();
                self.confirm_picker(
                    id,
                    terminal,
                    item,
                    foreground,
                    pause,
                    move |screen: &str| -> bool {
                        let Some(view) = option_view(screen) else {
                            return false;
                        };
                        question_number(view_panel(&view)) == number
                            && view_custom_visible(
                                &view,
                                &expected,
                                &expected_options,
                                number,
                                &expected_wanted,
                            )
                    },
                )?;
            }
            Ok(false) => {
                if wanted.chars().count() < CLIPPED_MIN_CHARS {
                    return Err(ApiError::new(
                        ErrorCode::NotTaken,
                        "Codex did not confirm the answer; clipped text needs at least 49 chars",
                    ));
                }
                let expected = item.clone();
                let expected_options = options.to_vec();
                self.confirm_clipped(
                    id,
                    terminal,
                    item,
                    foreground,
                    pause,
                    move |screen: &str| -> Option<String> {
                        let view = option_view(screen)?;
                        if question_number(view_panel(&view)) != number {
                            return None;
                        }
                        view_custom_draft(&view, &expected, &expected_options, number)
                    },
                )?;
            }
            Err(_) => {
                return Err(ApiError::new(
                    ErrorCode::NotTaken,
                    "Codex did not confirm the custom answer in the selected question",
                ));
            }
        }
        if pending.len() > 1 {
            self.back_to_prompt(terminal, pending, foreground, pause);
        }
        Ok(())
    }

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
        let result =
            self.codex_answer_inner(id, terminal, items, screen, quiet, foreground, only_open);
        if let Err(error) = &result {
            log_failure(error);
        }
        result
    }

    fn codex_answer_inner(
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
                id,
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
        if let Some(target) = option_target {
            let Some(item) = items.first() else {
                return Err(question_gone("the Codex option question is missing"));
            };
            let Some(options) = offered.first() else {
                return Err(question_gone("the Codex option question is missing"));
            };
            let open = active_option_view(screen);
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
                id, terminal, item, options, target, &pending, open, quiet, foreground, only_open,
            );
        }
        if items.len() == 1 {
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
            if let Some(panel) = text_picker(screen) {
                if lines_after_title(&panel, &item.question).is_none()
                    || ordinal.is_some_and(|expected| question_number(&panel) != Some(expected))
                {
                    if only_open {
                        return Err(session_blocked());
                    }
                    return Err(question_gone("a different Codex picker is open"));
                }
                let number = question_number(&panel);
                if ready(&panel, item) {
                    let expected = item.clone();
                    return self.submit_existing_codex_draft(
                        id,
                        terminal,
                        item,
                        &pending,
                        foreground,
                        quiet.unwrap_or_default(),
                        move |screen: &str| -> bool {
                            let Some(panel) = text_picker(screen) else {
                                return false;
                            };
                            lines_after_title(&panel, &expected.question).is_some()
                                && question_number(&panel) == number
                                && ready(&panel, &expected)
                        },
                    );
                }
                if empty_question(&panel, &item.question) {
                    return self.finish_codex_text_paste(
                        id, terminal, item, number, &pending, foreground, quiet,
                    );
                }
                if only_open {
                    return Err(session_blocked());
                }
                return Err(question_gone("the Codex answer picker already has a draft"));
            }
            if only_open {
                return Err(session_blocked());
            }
            if !models::empty("codex", screen) {
                return Err(host_error(HostError::Typing));
            }
            if !active_picker_available(screen) {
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
            let mut previous: Option<String> = None;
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
                    if let Some(panel) =
                        text_picker(&current).filter(|panel| previous.as_deref() != Some(panel))
                    {
                        break (panel, current.contains("shift+← next question"));
                    }
                };
                if ordinal.is_none_or(|expected| question_number(&panel) == Some(expected))
                    && empty_question(&panel, &item.question)
                {
                    let number = question_number(&panel);
                    return self.finish_codex_text_paste(
                        id, terminal, item, number, &pending, foreground, quiet,
                    );
                }
                if !next {
                    break;
                }
                previous = Some(panel);
            }
            return Err(question_gone(
                "Codex is showing a different question or an unfinished answer",
            ));
        }
        if only_open {
            return Err(session_blocked());
        }
        if !models::empty("codex", screen) {
            return Err(host_error(HostError::Typing));
        }
        self.host
            .submit_checked(
                terminal,
                &as_prompt(items),
                quiet,
                Some(foreground),
                self.unless_asking(terminal, id),
            )
            .map_err(host_error)
    }

    fn answer_codex_custom(
        &self,
        id: &SessionId,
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
        let open = active_option_view(screen);
        let mut opened = None;
        let mut drafted = None;
        if let Some(view) = open.as_ref() {
            if !self.same_codex(terminal, foreground) {
                if only_open {
                    return Err(session_blocked());
                }
                return Err(host_error(HostError::ForegroundChanged));
            }
            if view_custom_visible(view, item, options, ordinal, &wanted) {
                drafted = Some(question_number(view_panel(view)));
            } else if let Some(choice) = view_choice(view, item, options, ordinal) {
                opened = Some(choice);
            } else {
                if only_open {
                    return Err(session_blocked());
                }
                return Err(question_gone(
                    "a different or drafted Codex option picker is already open",
                ));
            }
        }
        if let Some(number) = drafted {
            let expected = item.clone();
            let expected_options = options.to_vec();
            let expected_wanted = wanted.clone();
            return self.submit_existing_codex_draft(
                id,
                terminal,
                item,
                pending,
                foreground,
                pause,
                move |screen: &str| -> bool {
                    let Some(view) = option_view(screen) else {
                        return false;
                    };
                    question_number(view_panel(&view)) == number
                        && view_custom_visible(
                            &view,
                            &expected,
                            &expected_options,
                            number,
                            &expected_wanted,
                        )
                },
            );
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
        let mut previous: Option<OptionView> = None;
        let attempts = if opened.is_some() { 0 } else { pending.len() };
        for _ in 0..attempts {
            if !self.same_codex(terminal, foreground) {
                return Err(host_error(HostError::ForegroundChanged));
            }
            let keys = ["shift+left".to_owned()];
            self.host
                .send_keys_when_quiet(terminal, &keys, None, pause)
                .map_err(host_error)?;
            let (view, next) = loop {
                if Instant::now() >= deadline {
                    return Err(question_gone("Codex did not open the selected question"));
                }
                std::thread::sleep(POLL);
                let current = self
                    .host
                    .read(terminal, ReadSource::Visible, None, TextFormat::Text)
                    .map_err(host_error)?
                    .text;
                if let Some(view) =
                    option_view(&current).filter(|view| previous.as_ref() != Some(view))
                {
                    let next = current.contains("shift+← next question");
                    break (view, next);
                }
            };
            if view_is_same_question(&view, item, ordinal) {
                if view_custom_visible(&view, item, options, ordinal, &wanted) {
                    let number = question_number(view_panel(&view));
                    let expected = item.clone();
                    let expected_options = options.to_vec();
                    let expected_wanted = wanted.clone();
                    return self.submit_existing_codex_draft(
                        id,
                        terminal,
                        item,
                        pending,
                        foreground,
                        pause,
                        move |screen: &str| -> bool {
                            let Some(view) = option_view(screen) else {
                                return false;
                            };
                            question_number(view_panel(&view)) == number
                                && view_custom_visible(
                                    &view,
                                    &expected,
                                    &expected_options,
                                    number,
                                    &expected_wanted,
                                )
                        },
                    );
                }
                let Some(choice) = view_choice(&view, item, options, ordinal) else {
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
            previous = Some(view);
        }
        let Some(state) = opened else {
            return Err(question_gone(
                "Codex is not showing the selected option question",
            ));
        };
        let number = state.number;
        self.finish_codex_custom_paste(
            id, terminal, item, options, number, pending, foreground, quiet,
        )
    }

    fn select_codex_option(
        &self,
        id: &SessionId,
        terminal: TerminalId,
        item: &Selection,
        options: &[String],
        target: usize,
        pending: &[QuestionPreview],
        open: Option<OptionView>,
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
        if let Some(view) = open.as_ref() {
            if !self.same_codex(terminal, foreground) {
                return Err(host_error(HostError::ForegroundChanged));
            }
            let Some(choice) = view_choice(view, item, options, ordinal) else {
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
        let mut previous: Option<OptionView> = None;
        let attempts = if opened.is_some() { 0 } else { pending.len() };
        for _ in 0..attempts {
            if !self.same_codex(terminal, foreground) {
                return Err(host_error(HostError::ForegroundChanged));
            }
            let keys = ["shift+left".to_owned()];
            self.host
                .send_keys_when_quiet(terminal, &keys, None, quiet)
                .map_err(host_error)?;
            let (view, next) = loop {
                if Instant::now() >= deadline {
                    return Err(question_gone("Codex did not open the selected question"));
                }
                std::thread::sleep(POLL);
                let current = self
                    .host
                    .read(terminal, ReadSource::Visible, None, TextFormat::Text)
                    .map_err(host_error)?
                    .text;
                if let Some(view) =
                    option_view(&current).filter(|view| previous.as_ref() != Some(view))
                {
                    let next = current.contains("shift+← next question");
                    break (view, next);
                }
            };
            if view_is_same_question(&view, item, ordinal) {
                let Some(choice) = view_choice(&view, item, options, ordinal) else {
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
            previous = Some(view);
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
        let Some(view) = option_view(&current) else {
            return Err(question_gone("the Codex option picker closed"));
        };
        let Some(confirmed) = view_choice(&view, item, options, expected_number) else {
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
        let expected = item.clone();
        let expected_options = options.to_vec();
        self.confirm_picker(
            id,
            terminal,
            item,
            foreground,
            quiet,
            move |screen: &str| -> bool {
                let Some(view) = option_view(screen) else {
                    return false;
                };
                view_choice(&view, &expected, &expected_options, expected_number).is_some_and(
                    |choice| choice.number == expected_number && choice.selected == target,
                )
            },
        )?;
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
            let Some(view) = option_view(&current) else {
                continue;
            };
            let Some(choice) = view_choice(&view, item, options, expected_number) else {
                continue;
            };
            if choice.number != expected_number {
                continue;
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
            let panel = text_picker(&read.text).or_else(|| {
                option_view(&read.text).map(|view| match view {
                    OptionView::Full(panel) => panel,
                    OptionView::Compact { panel, .. } => panel,
                })
            });
            let Some(panel) = panel else {
                if painting_picker(&read.text) {
                    continue;
                }
                break;
            };
            if pending
                .iter()
                .any(|open| empty_question(&panel, &open.question))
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
