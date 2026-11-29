//! Antigravity CLI (`agy`, captured 1.5.19, full screen): one native binary,
//! `~/.local/bin/agy`, which names its process `agy` and sets no title.
//!
//! Its input box sits between two rules, the footer under it (`? for
//! shortcuts` at rest, the mode, model and effort at its right). A turn shows
//! a braille spinner frame and what it's doing above the box (`⡿
//! Generating...`, `⣷  Running command... 3s`), and the footer says `esc to
//! cancel`, which the slash menu says too. Waiting for the user: the folder
//! trust question, a tool's permission prompt (`Requesting permission for:`,
//! `↑/↓ Navigate · tab Amend`), a subagent's (`<agent> needs approval for
//! <tool>`, `ctrl+k approve`) and its question dialog (`Question 1/2: …`,
//! `esc Skip`, `enter Submit All`, a write-in's `esc Back`). Background
//! subagents keep the footer at rest with `· 1 subagent(s)` after it.
use super::*;

/// A turn's status line: a spinner frame, then what it's doing with an
/// ellipsis (`⡿  Generating...`, `⣷  Running command... 3s`).
fn is_antigravity_busy_line(line: &str) -> bool {
    split_glyph(line).is_some_and(|(glyph, rest)| {
        is_braille(glyph) && glyph != '\u{2800}' && rest.contains("...")
    })
}

/// The input box's line (`> `, `> draft`), drawn between two rules.
fn is_antigravity_prompt_line(line: &str) -> bool {
    line == ">" || line.starts_with("> ")
}

pub(super) const PROFILE: Profile = Profile {
    label: "antigravity",
    names: &["agy"],
    packages: &[],
    title_hint: |_| false,
    blocked: &[
        marker(
            Region::Bottom(3),
            Test::Any(&[
                // A tool's permission prompt.
                "navigate · tab amend",
                // Its question dialog: a page of options, of boxes, the last
                // page, a write-in answer.
                "enter select · esc skip",
                "space toggle · enter submit",
                "enter submit all",
                "· esc back",
                // A subagent's permission prompt, above the input box.
                "ctrl+k approve",
            ]),
        ),
        marker(
            Region::Bottom(20),
            Test::Any(&["requesting permission for:", " needs approval for "]),
        ),
        marker(
            Region::Screen,
            Test::All(&[
                "do you trust the contents of this project?",
                "yes, i trust this folder",
            ]),
        ),
    ],
    working: &[
        marker(Region::Bottom(10), Test::Line(is_antigravity_busy_line)),
        marker(
            Region::Bottom(1),
            Test::Any(&["subagent(s)", "press up to edit queued messages"]),
        ),
    ],
    idle: &[marker(
        Region::PromptBox,
        Test::Line(is_antigravity_prompt_line),
    )],
    quiet: Lifecycle::Unknown,
    output_means_working: false,
    // Its hooks report nothing of permission prompts or questions: Rakumux
    // leaves PreToolUse alone, since Antigravity reads its `{}` as a denial.
    approvals_on_screen: true,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn busy_and_prompt_lines() {
        assert!(is_antigravity_busy_line("⡿  Generating..."));
        assert!(is_antigravity_busy_line("⣷  Running command... 3s"));
        assert!(is_antigravity_busy_line(
            "⣾  Execution backgrounded prior to completion. Halting further tool invoca... 1s"
        ));
        assert!(!is_antigravity_busy_line(
            "● Ran (ls -la) (ctrl+o to expand)"
        ));
        assert!(!is_antigravity_busy_line(
            "○ Thought for 5.0s (Task sequence...)"
        ));
        assert!(is_antigravity_prompt_line(">"));
        assert!(is_antigravity_prompt_line("> draft text here"));
        assert!(!is_antigravity_prompt_line(">> quoted"));
    }

    #[test]
    fn antigravity_is_named_by_its_binary() {
        let agent = |name: &str, cmdline: &[&str]| {
            let process = ProcessInfo {
                pid: 1,
                name: name.into(),
                cmdline: cmdline.iter().map(|word| word.to_string()).collect(),
                ..Default::default()
            };
            identify(Some(&process), "").map(|profile| profile.label)
        };
        assert_eq!(agent("agy", &["agy"]), Some("antigravity"));
        assert_eq!(
            agent("agy", &["/home/me/.local/bin/agy", "--mode", "plan"]),
            Some("antigravity")
        );
        assert_eq!(
            agent("agy", &["agy", "-r", "d612e4f2"]),
            Some("antigravity")
        );
        assert_eq!(agent("agya", &["agya"]), None);
        assert!(approvals_on_screen("antigravity"));
        assert!(knows_its_prompt("antigravity"));
    }
}
