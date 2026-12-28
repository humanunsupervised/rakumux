//! Read only the coding agents' own composers, model pickers and status
//! lines. Unknown screens never supply keys or become chat messages.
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
        "codex" => lines.find_map(|s| s.strip_prefix('›').map(str::trim)),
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
                if line.starts_with('›') {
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

pub(crate) fn confirmed_change(model: &SessionModel, screen: &str) -> bool {
    let name = &model.name;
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

pub(crate) fn open_search(name: &str) -> String {
    name.replace(['-', '_'], " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn open_label(screen: &str) -> Option<&str> {
    screen
        .lines()
        .rev()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .take(10)
        .find_map(|s| {
            let (mode, model) = s.strip_prefix('┃')?.trim().split_once(" · ")?;
            matches!(mode, "Build" | "Plan").then(|| model.split(" · ").next().unwrap_or("").trim())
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
