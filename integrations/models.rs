//! Read only the coding agents' own composers, model pickers and status
//! lines. Unknown screens never supply keys or become chat messages.
use crate::detect::codex_composer;
use session_core::model::SessionModel;

pub(crate) fn matches_agent(agent: &str, detected: &str) -> bool {
    matches!(
        (agent, detected),
        ("codex", "codex")
            | ("claude-code", "claude" | "claude-code")
            | ("opencode", "opencode" | "opencode2")
    )
}

/// Only the last composer row counts. A pasted slash command has to be
/// there on its own before the daemon may press Enter.
pub(crate) fn composer<'a>(agent: &str, screen: &'a str) -> Option<&'a str> {
    let mut lines = screen
        .lines()
        .rev()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .take(8);
    match agent {
        "codex" => lines.find_map(codex_composer),
        "claude-code" => {
            lines.find(|s| s.starts_with("────"))?;
            let input = lines.next()?.strip_prefix('❯')?.trim();
            lines.next()?.starts_with("────").then_some(input)
        }
        "opencode" => {
            lines.find(|s| s.contains("ctrl+p commands"))?;
            lines.find(|s| s.starts_with('┃') && s.contains(" · "))?;
            if lines.next()? != "┃" {
                return None;
            }
            let input = lines.next()?.strip_prefix('┃')?.trim();
            (lines.next()? == "┃").then_some(input)
        }
        _ => None,
    }
}

pub(crate) fn empty(agent: &str, screen: &str) -> bool {
    match (agent, composer(agent, screen)) {
        (_, Some("")) | ("codex", Some("Ask Codex to do anything")) => true,
        ("opencode", Some(text)) => text.starts_with("Ask anything…"),
        _ => false,
    }
}

fn claude_alias(label: &str) -> Option<&'static str> {
    let word = label.split_whitespace().next()?;
    ["sonnet", "opus", "fable", "haiku"]
        .into_iter()
        .find(|name| word.eq_ignore_ascii_case(name))
}

/// Recognise just a model identifier, not the rest of the status line
/// (e.g. working directory, token counts and account information).
pub(crate) fn current(agent: &str, screen: &str) -> Option<String> {
    match agent {
        "codex" => {
            for line in screen
                .lines()
                .rev()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .take(10)
            {
                if codex_composer(line).is_some() {
                    break;
                }
                let Some((left, _)) = line.split_once(" · ") else {
                    continue;
                };
                let mut words = left.split_whitespace();
                let Some(head) = words.next() else { continue };
                let mut name = head.to_ascii_lowercase();
                if !name.starts_with("gpt-")
                    || !name.as_bytes().get(4).is_some_and(u8::is_ascii_digit)
                {
                    continue;
                }
                if let Some(word) = words.next() {
                    let suffix = word.to_ascii_lowercase();
                    if matches!(
                        suffix.as_str(),
                        "astra" | "terra" | "luna" | "sol" | "codex" | "mini"
                    ) {
                        name.push('-');
                        name.push_str(&suffix);
                    }
                }
                if SessionModel::valid_name("codex", &name) {
                    return Some(name);
                }
            }
            None
        }
        "claude" | "claude-code" => screen.lines().rev().find_map(|line| {
            let label = line
                .trim()
                .strip_prefix('⎿')
                .and_then(|s| s.trim().strip_prefix("Set model to "))
                .or_else(|| line.trim().strip_prefix("▝▜██████▀"))?;
            claude_alias(label).map(String::from)
        }),
        "opencode" | "opencode2" => {
            // Only return a status-bar label, never arbitrary user input.
            let label = open_label(screen)?;
            let name = open_name(label);
            SessionModel::valid_name("opencode", name).then(|| name.to_owned())
        }
        _ => None,
    }
}

/// Only read a level from a known status line or the agent's own confirmation.
pub(crate) fn reasoning(agent: &str, screen: &str) -> Option<String> {
    match agent {
        "codex" => {
            let before = screen
                .lines()
                .rev()
                .map(str::trim)
                .take(10)
                .take_while(|line| codex_composer(line).is_none())
                .filter_map(|line| line.split_once(" · ").map(|v| v.0))
                .find(|left| left.to_ascii_lowercase().starts_with("gpt-"))?;
            before
                .split_whitespace()
                .find(|word| SessionModel::levels("codex").contains(word))
                .map(String::from)
        }
        "claude" | "claude-code" => screen.lines().rev().find_map(|line| {
            let line = line.trim();
            let level = if let Some(left) = line.strip_suffix(" · /effort") {
                left.split_whitespace().last()?
            } else if let Some(info) = line.strip_prefix('⎿') {
                info.trim()
                    .strip_prefix("Set effort level to ")?
                    .split_whitespace()
                    .next()?
            } else {
                let (_, info) = line.strip_prefix("▝▜██████▀")?.split_once(" with ")?;
                info.split_once(" effort")?.0
            };
            SessionModel::levels("claude-code")
                .contains(&level)
                .then(|| level.to_owned())
        }),
        "opencode" | "opencode2" => {
            let line = open_status(screen)?;
            let variant = line.split(" · ").nth(1).unwrap_or("default").trim();
            SessionModel::levels("opencode")
                .contains(&variant)
                .then(|| variant.to_owned())
        }
        _ => None,
    }
}

fn confirmed_effort(agent: &str, level: &str, screen: &str) -> bool {
    match agent {
        "codex" => screen
            .lines()
            .rev()
            .find_map(|line| {
                let result = line.trim().strip_prefix("• Model changed to ")?;
                Some(
                    result.split_whitespace().nth(1) == Some(level)
                        && result.contains("for this session only"),
                )
            })
            .unwrap_or(false),
        "claude-code" => screen
            .lines()
            .rev()
            .find_map(|line| {
                let result = line
                    .trim()
                    .strip_prefix('⎿')?
                    .trim()
                    .strip_prefix("Set effort level to ")?;
                Some(
                    result.split_whitespace().next() == Some(level)
                        && result.contains("(this session only)"),
                )
            })
            .unwrap_or(false),
        "opencode" => reasoning(agent, screen).as_deref() == Some(level),
        _ => false,
    }
}

pub(crate) fn confirmed_change(model: &SessionModel, screen: &str) -> bool {
    let name = &model.name;
    if let Some(level) = model.reasoning.as_deref() {
        if !confirmed_effort(&model.agent, level, screen) {
            return false;
        }
        // Codex can print its confirmation before redrawing the footer.
        // Don't let a still-visible old level overwrite the new selection.
        if model.agent == "codex" && reasoning("codex", screen).is_some_and(|shown| shown != level)
        {
            return false;
        }
        if name.is_empty() {
            return true;
        }
    }
    match model.agent.as_str() {
        "codex" => screen
            .lines()
            .rev()
            .find_map(|s| {
                s.trim()
                    .strip_prefix("• Model changed to ")
                    .map(|s| s.split_whitespace().next() == Some(name))
            })
            .unwrap_or(false),
        "claude-code" => screen
            .lines()
            .rev()
            .find_map(|s| {
                let message = s
                    .trim()
                    .strip_prefix('⎿')?
                    .trim()
                    .strip_prefix("Set model to ")?;
                Some(
                    message.contains("for this session only")
                        && claude_alias(message) == Some(name),
                )
            })
            .unwrap_or(false),
        "opencode" => open_label(screen).is_some_and(|s| open_matches(name, s)),
        _ => false,
    }
}

/// Offset from the cursor (not the checkmark for the saved default).
/// No 's' on an older picker that offers only a persistent default.
pub(crate) fn claude_offset(screen: &str, name: &str) -> Option<isize> {
    let (_, menu) = screen.rsplit_once("Select model")?;
    let (rows, footer) = menu.split_once("s to use this session only")?;
    if !footer.contains("esc to cancel") {
        return None;
    }
    let (mut at, mut target) = (None, None);
    for row in rows.lines().map(str::trim) {
        let selected = row.strip_prefix('❯');
        let Some((number, label)) = selected.unwrap_or(row).trim().split_once(". ") else {
            continue;
        };
        let Ok(index) = number.parse::<u8>() else {
            continue;
        };
        if selected.is_some() {
            at = Some(isize::from(index));
        }
        if claude_alias(label) == Some(name) {
            target = Some(isize::from(index));
        }
    }
    Some(target? - at?)
}

/// Claude's slider marks a column with ▲. Read the row of labels below it
/// and only use the session-only shortcut, never Enter (the saved default).
pub(crate) fn effort_menu(screen: &str) -> bool {
    screen.lines().any(|line| line.trim() == "Effort")
        && screen.contains("←/→ to adjust")
        && screen.contains("s to use this session only")
        && screen.contains("esc to cancel")
}

pub(crate) fn effort_offset(screen: &str, level: &str) -> Option<isize> {
    if !effort_menu(screen) {
        return None;
    }
    let mut lines = screen.lines().rev();
    let labels = lines.find(|line| line.trim_start().starts_with("low "))?;
    let bar = lines.next()?;
    let selected = bar.split_once('▲')?.0.chars().count();
    let mut current = None;
    let mut target = None;
    let mut start = 0;
    for (index, label) in labels.split_whitespace().enumerate() {
        if label == "tab" {
            break;
        }
        if !SessionModel::levels("claude-code").contains(&label) {
            return None;
        }
        start += labels.get(start..)?.find(label)?;
        if (start..start + label.len()).contains(&selected) {
            current = Some(index as isize);
        }
        if label == level {
            target = Some(index as isize);
        }
        start += label.len();
    }
    Some(target? - current?)
}

/// At narrow terminal widths the composer can show through to the left
/// of OpenCode's popup. Read only the popup's cursor and exact labels.
pub(crate) fn variant_offset(screen: &str, level: &str) -> Option<isize> {
    let mut lines = screen.lines();
    let title = lines.find(|line| {
        line.trim_end()
            .strip_suffix("esc")
            .is_some_and(|text| text.trim() == "Select variant")
    })?;
    let column = title.split_once("Select variant")?.0.chars().count();
    let mut current = None;
    let mut target = None;
    for (index, line) in lines
        .skip_while(|line| line.trim().is_empty())
        .take(10)
        .enumerate()
    {
        let label: String = line.chars().skip(column).collect();
        let label = label.trim();
        if label.is_empty() {
            break;
        }
        if line.chars().nth(column.checked_sub(4)?) == Some('┃') {
            current = Some(index as isize);
        }
        if label.eq_ignore_ascii_case(level) {
            target = Some(index as isize);
        }
        if target.is_some() && current.is_some() {
            break;
        }
    }
    Some(target? - current?)
}

pub(crate) fn open_search(name: &str) -> String {
    name.replace(['-', '_'], " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn open_label(screen: &str) -> Option<&str> {
    open_status(screen)?.split(" · ").next().map(str::trim)
}

fn open_status(screen: &str) -> Option<&str> {
    screen
        .lines()
        .rev()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .take(10)
        .find_map(|s| {
            let (mode, model) = s.strip_prefix('┃')?.trim().split_once(" · ")?;
            matches!(mode, "Build" | "Plan").then_some(model.trim())
        })
}

fn open_name(label: &str) -> &str {
    match label.rsplit_once(' ') {
        Some((name, "OpenCode" | "Anthropic" | "OpenAI" | "Google" | "OpenRouter")) => name,
        _ => label,
    }
}

fn open_matches(name: &str, label: &str) -> bool {
    let search = open_search(name);
    label.eq_ignore_ascii_case(&search) || open_name(label).eq_ignore_ascii_case(&search)
}

pub(crate) fn open_menu(screen: &str) -> bool {
    screen
        .lines()
        .any(|s| s.contains("favorite ctrl+f") && s.contains("ctrl+a"))
}

/// Never choose a fuzzy match. Wait until the search itself and the
/// highlighted result both match before sending one Enter.
pub(crate) fn open_result(screen: &str, search: &str) -> bool {
    if !open_menu(screen) {
        return false;
    }
    let mut lines = screen.lines().map(str::trim);
    if !lines.any(|s| {
        s.strip_suffix("esc")
            .is_some_and(|text| text.trim() == search)
    }) {
        return false;
    }
    let mut results = lines
        .take_while(|s| !s.contains("favorite ctrl+f"))
        .filter(|s| !s.is_empty());
    let Some(selected) = results.next().and_then(|s| s.strip_prefix('┃')) else {
        return false;
    };
    let label = selected.trim().trim_start_matches('▪').trim();
    open_matches(search, label)
        && !results.any(|s| open_matches(search, s.trim_start_matches('▪').trim()))
}

pub(crate) fn open_variant(screen: &str) -> bool {
    screen.lines().any(|s| {
        s.trim()
            .strip_suffix("esc")
            .is_some_and(|title| title.trim() == "Select variant")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn composer_distinguishes_the_draft_from_the_last_prompt() {
        assert!(empty(
            "codex",
            "› first\nanswer\n› Ask Codex to do anything\n GPT-6.1 Terra low · ~"
        ));
        assert!(!empty("codex", "› Ask Codex to do anything\n› draft"));
        assert!(!empty("claude-code", "────\n❯ text\n────"));
        assert_eq!(
            composer("claude-code", "────\n❯ /model\n────"),
            Some("/model")
        );
        assert_eq!(
            composer(
                "opencode",
                "┃\n┃ /models\n┃\n┃ Build · Flint 40B Free OpenCode\nctrl+p commands"
            ),
            Some("/models")
        );
        assert!(!empty("codex", "user$"));
        assert!(empty(
            "codex",
            "» Ask Codex to do anything\n  GPT-6.3-Astra ultra · ~"
        ));
        assert!(!empty("codex", "› Ask Codex to do anything\n» unsent text"));
        assert_eq!(
            composer("codex", "» /model --reasoning=high"),
            Some("/model --reasoning=high")
        );
    }

    #[test]
    fn reasoning_is_scoped_to_confirmations_and_recognised_status_lines() {
        let mut request = SessionModel {
            agent: "codex".into(),
            name: "gpt-6.1-terra".into(),
            reasoning: Some("high".into()),
            conversation_id: None,
        };
        let status = "› Ask Codex to do anything\n  GPT-6.1 Terra high · ~/project";
        assert_eq!(reasoning("codex", status).as_deref(), Some("high"));
        assert_eq!(reasoning("codex", "GPT-5 high · output\n› text"), None);
        assert!(confirmed_change(
            &request,
            "• Model changed to gpt-6.1-terra high for this session only"
        ));
        assert!(!confirmed_change(
            &request,
            "• Model changed to gpt-6.1-terra medium for this session only"
        ));
        assert!(!confirmed_change(
            &request,
            "• Model changed to gpt-6.1-sol high for this session only"
        ));
        assert!(!confirmed_change(&request,
            "• Model changed to gpt-6.1-terra high for this session only\n› Ask Codex to do anything\nGPT-6.1 Terra low · ~"));
        request.name.clear();
        request.agent = "claude-code".into();
        assert!(confirmed_change(
            &request,
            "⎿  Set effort level to high (this session only): Test"
        ));
        assert!(!confirmed_change(&request, "⎿  Set effort level to high"));
        assert_eq!(
            reasoning("claude", "● xhigh · /effort").as_deref(),
            Some("xhigh")
        );
        assert_eq!(
            reasoning("opencode", "    ┃ Build · Demo OpenCode · high").as_deref(),
            Some("high")
        );
    }

    #[test]
    fn reasoning_navigation_uses_the_picker_cursor_and_exact_levels() {
        let slider = "  Effort\n   Faster                             Smarter\n   ──────────▲───────────────────────────────      Ultracode  off\n   low     medium     high     xhigh      max      tab to toggle\n←/→ to adjust · s to use this session only · enter to save · esc to cancel";
        assert_eq!(effort_offset(slider, "low"), Some(-1));
        assert_eq!(effort_offset(slider, "xhigh"), Some(2));
        assert_eq!(
            effort_offset(&slider.replace("s to use this session only", ""), "high"),
            None
        );
        let variants = "              Select variant                esc\n\n              Default\n              low\n              medium\n   ┃      ┃ ▪ high\n   ┃  Ask     xhigh\n   ┃          max\n   ┃  Buil";
        assert_eq!(variant_offset(variants, "low"), Some(-2));
        assert_eq!(variant_offset(variants, "xhigh"), Some(1));
        assert_eq!(variant_offset(variants, "high"), Some(0));
        assert_eq!(variant_offset(variants, "ultra"), None);
    }

    #[test]
    fn status_is_scoped_to_the_model() {
        assert_eq!(
            current("codex", "›\n GPT-6.1 Terra low · /tmp/x").as_deref(),
            Some("gpt-6.1-terra")
        );
        assert_eq!(
            current("codex", "›\n GPT-6.2-Sol high · ~").as_deref(),
            Some("gpt-6.2-sol")
        );
        assert_eq!(
            current("codex", "GPT-6.1 Terra low · /tmp/x\n› draft"),
            None
        );
        assert_eq!(
            current("claude", "⎿  Set model to Fable 5.2 for this session only").as_deref(),
            Some("fable")
        );
        assert_eq!(
            current("opencode", "┃  Plan · Flint 40B Free OpenCode").as_deref(),
            Some("Flint 40B Free")
        );
    }

    #[test]
    fn only_use_claudes_session_only_menu_and_opencodes_exact_match() {
        let menu = "Select model\n 1. Default\n❯ 2. Opus\n 3. Sonnet ✔\ns to use this session only · esc to cancel";
        assert_eq!(claude_offset(menu, "sonnet"), Some(1));
        assert_eq!(claude_offset(menu, "opus"), Some(0));
        assert_eq!(claude_offset(menu, "haiku"), None);
        assert_eq!(
            claude_offset(
                &menu.replace("s to use this session only", "enter to save"),
                "sonnet"
            ),
            None
        );
        let screen = "flint 40b free      esc\n┃   Flint 40B Free OpenCode\nconnect integration ctrl+a     favorite ctrl+f";
        assert!(open_result(screen, &open_search("flint-40b-free")));
        assert!(!open_result(screen, "flint"));
        assert!(open_matches(
            "claude-sonnet-5.5",
            "Claude Sonnet 5.5 Anthropic"
        ));
        let ambiguous = "claude sonnet 5.5     esc\n┃ Claude Sonnet 5.5 Anthropic\n  Claude Sonnet 5.5 OpenRouter\nconnect integration ctrl+a  favorite ctrl+f";
        assert!(!open_result(ambiguous, "claude sonnet 5.5"));
        assert!(!open_result(
            &screen.replace("40B", "10B"),
            "flint 40b free"
        ));
    }
}
