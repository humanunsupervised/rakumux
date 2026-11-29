//! What Claude Code is doing right now, read off its screen for the live
//! card under its conversation on rakumux.com and in the app (`contracts/feed/`
//! "Live screens"). Its log gets a message only once an API message is whole,
//! so the text it's writing, the tool running and that tool's output are on
//! screen only (captured 2.1.332, `fixtures/card/`).
//!
//! The card is the newest block above the input box: from its last `●` (a
//! message or a tool call; `⏺` in older releases) or, when that scrolled away, the top of the screen,
//! down to the box's upper rule, without the spinner's line, which is its
//! status. Claude Code wraps its text itself, as lines no wider than the
//! terminal, so lines that ran to the edge are joined again with the line
//! carrying on at the same indent, and the card reflows to any width.
//!
//! Pure: rows of the screen in, the card out. Mounted in the account service
//! (`rakumux_sensagent::feed::screens`), which reads the screen as an observer.

/// What the agent is doing now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Card {
    /// Paragraphs and rows, their indent kept; an empty one is a blank line.
    pub lines: Vec<String>,
    /// Its spinner's line (`✢ Gesticulating… (28s · ↓ 2.0k tokens)`), while
    /// one shows.
    pub status: Option<String>,
}

/// What starts a message or a tool call: `●` (`⏺` before 2.1.300).
const MARKERS: [char; 2] = ['●', '⏺'];
/// The glyphs Claude Code's spinner turns through (`detection.rs`).
const SPINNER_GLYPHS: &[char] = &['·', '✢', '✳', '✶', '✻', '✽', '*'];
/// A rule shorter than this isn't the input box's.
const RULE_MIN: usize = 10;
/// A line within this many columns of the edge ran to it (Claude Code breaks
/// at a word, so the last few columns stay blank).
const EDGE_SLACK: usize = 1;

/// The card `rows` show (the screen's rows, top first, `cols` wide), or
/// `None` without an input box on screen (another program, a dialog) or with
/// nothing above it but the prompt the user typed.
pub fn card(rows: &[String], cols: usize) -> Option<Card> {
    let top_rule = input_box(rows)?;
    let mut region: Vec<&str> = rows[..top_rule].iter().map(|row| row.trim_end()).collect();
    // The effort or mode marker right-aligned over the box.
    while region
        .last()
        .is_some_and(|row| row.is_empty() || is_right_aligned_marker(row, cols))
    {
        region.pop();
    }
    let status = region
        .last()
        .filter(|row| is_spinner(row))
        .map(|row| row.trim().to_owned());
    if status.is_some() {
        region.pop();
        while region.last().is_some_and(|row| row.is_empty()) {
            region.pop();
        }
    }
    // The block: from the newest message or tool call, or the user's prompt
    // (already in the log, so after it), else the top of the screen.
    let mut start = 0;
    for (at, row) in region.iter().enumerate().rev() {
        if row.starts_with(MARKERS) {
            start = at;
            break;
        }
        if row.starts_with('❯') || is_turn_end(row) {
            start = at + 1;
            while region.get(start).is_some_and(|row| row.starts_with("  ")) {
                start += 1;
            }
            break;
        }
    }
    let block = &region[start.min(region.len())..];
    let first = block.iter().position(|row| !row.is_empty());
    let lines = match first {
        Some(first) => reflow(&block[first..], cols),
        None => Vec::new(),
    };
    (!lines.is_empty() || status.is_some()).then_some(Card { lines, status })
}

/// The row of the input box's upper rule: the last rule with the prompt `❯`
/// under it and another rule under that.
fn input_box(rows: &[String]) -> Option<usize> {
    (0..rows.len()).rev().find(|&at| {
        is_rule(&rows[at])
            && rows.get(at + 1).is_some_and(|row| row.starts_with('❯'))
            && rows[at + 2..].iter().any(|row| is_rule(row))
    })
}

fn is_rule(row: &str) -> bool {
    let row = row.trim_end();
    row.chars().count() >= RULE_MIN && row.chars().all(|c| c == '─')
}

/// A short marker drawn at the right edge (`◉ xhigh · /effort`).
fn is_right_aligned_marker(row: &str, cols: usize) -> bool {
    let indent = row.len() - row.trim_start().len();
    indent > cols / 3
}

fn is_spinner(row: &str) -> bool {
    let mut chars = row.chars();
    let glyph = chars.next();
    glyph.is_some_and(|glyph| SPINNER_GLYPHS.contains(&glyph))
        && chars.next() == Some(' ')
        && row.contains('…')
}

/// The line that ends a turn (`✻ Cooked for 37s · done 10:25 am`).
fn is_turn_end(row: &str) -> bool {
    row.chars()
        .next()
        .is_some_and(|glyph| SPINNER_GLYPHS.contains(&glyph))
        && !row.contains('…')
}

/// Columns `text` takes (wide characters count two).
fn width(text: &str) -> usize {
    text.chars().map(|c| if is_wide(c) { 2 } else { 1 }).sum()
}

fn is_wide(c: char) -> bool {
    matches!(c as u32,
        0x1100..=0x115F | 0x2E80..=0x303E | 0x3041..=0x33FF | 0x3400..=0x4DBF
        | 0x4E00..=0x9FFF | 0xA000..=0xA4CF | 0xAC00..=0xD7A3 | 0xF900..=0xFAFF
        | 0xFE30..=0xFE4F | 0xFF00..=0xFF60 | 0xFFE0..=0xFFE6 | 0x1F300..=0x1F64F
        | 0x1F900..=0x1F9FF | 0x20000..=0x3FFFD)
}

/// Where the text after a row's marker starts: its indent, then `● `, `⎿  `,
/// `- `, `* `, `1. ` or `[x] ` (a list item's own text carries on under it).
fn hanging_indent(row: &str) -> usize {
    let indent = row.len() - row.trim_start().len();
    let rest = &row[indent..];
    let marker = ["● ", "⏺ ", "⎿  ", "- [x] ", "- [ ] ", "- ", "* ", "• "]
        .iter()
        .find(|marker| rest.starts_with(**marker))
        .map(|marker| width(marker))
        .or_else(|| {
            let digits = rest.chars().take_while(|c| c.is_ascii_digit()).count();
            (digits > 0 && rest[digits..].starts_with(". ")).then_some(digits + 2)
        })
        .unwrap_or(0);
    width(&row[..indent]) + marker
}

/// Whether `row` starts something of its own (a marker), so it never carries
/// on the line above.
fn starts_item(row: &str) -> bool {
    let rest = row.trim_start();
    hanging_indent(row) > row.len() - rest.len() || rest.starts_with('⎿')
}

/// `rows` with each line Claude Code wrapped joined to the line it carries
/// on in: one that ran to within [`EDGE_SLACK`] of the edge (or would have,
/// with the next line's first word), followed by a line at its hanging
/// indent that starts no item of its own. A tool's output (under `⎿`) is
/// laid out by the tool, so it stays row by row.
fn reflow(rows: &[&str], cols: usize) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    // The paragraph being built: its text, its hanging indent, and the width
    // of the last row joined to it.
    let mut open: Option<(String, usize, usize)> = None;
    for row in rows {
        if let Some((text, hang, last)) = open.as_mut() {
            let indent = row.len() - row.trim_start().len();
            let next_word = row.trim_start().split(' ').next().map(width).unwrap_or(0);
            let ran_to_edge = *last + EDGE_SLACK >= cols || *last + 1 + next_word > cols;
            let prose = !text.trim_start().starts_with('⎿');
            if prose
                && !row.trim().is_empty()
                && ran_to_edge
                && indent == *hang
                && !starts_item(row)
            {
                text.push(' ');
                text.push_str(row.trim_start());
                *last = width(row);
                continue;
            }
            lines.push(std::mem::take(text));
            open = None;
        }
        if row.trim().is_empty() {
            lines.push(String::new());
        } else {
            open = Some(((*row).to_owned(), hanging_indent(row), width(row)));
        }
    }
    if let Some((text, ..)) = open {
        lines.push(text);
    }
    while lines.last().is_some_and(|line| line.is_empty()) {
        lines.pop();
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    fn screen(name: &str) -> Vec<String> {
        let path = format!(
            "{}/../../../integrations/claude-code/fixtures/card/{name}.txt",
            env!("CARGO_MANIFEST_DIR")
        );
        std::fs::read_to_string(&path)
            .unwrap_or_else(|error| panic!("{path}: {error}"))
            .lines()
            .map(str::to_owned)
            .collect()
    }

    #[test]
    fn a_running_tool_is_its_call_and_output_under_the_spinner() {
        let card = card(&screen("tool"), 80).expect("a card");
        assert_eq!(
            card.status.as_deref(),
            Some("✢ Gesticulating… (28s · ↓ 2.0k tokens)")
        );
        assert_eq!(
            card.lines,
            [
                "● Printing ten ticks, one second apart · 3s",
                "  ⎿  $ for i in $(seq 1 10); do echo tick $i; sleep 1; done (3s · 4 lines)",
                "     (ctrl+b to run in background)",
            ]
        );
    }

    #[test]
    fn text_being_written_is_joined_into_paragraphs_and_list_items() {
        let card = card(&screen("streaming"), 80).expect("a card");
        assert_eq!(card.status, None);
        assert!(
            card.lines.iter().any(|line| line.starts_with(
                "  - Offshore construction: Engineers learned to build towers on wave-swept rocks, most famously"
            )),
            "{:#?}",
            card.lines
        );
        let item = card
            .lines
            .iter()
            .find(|line| line.starts_with("  - Better fuels"))
            .expect("the item");
        assert!(item.ends_with("brighter than the last."), "{item}");
        // Each item stays its own line; no row is left wrapped.
        assert!(card.lines.iter().all(|line| !line.starts_with("    ")));
        assert!(card.lines.last().is_some_and(
            |line| line.contains("A Fresnel lens could make a modest lamp visible more than")
        ));
    }

    #[test]
    fn thinking_is_the_spinner_alone() {
        let card = card(&screen("thinking"), 80).expect("a card");
        assert_eq!(
            card.status.as_deref(),
            Some("· Gesticulating… (10s · ↓ 175 tokens · thinking with high effort)")
        );
        assert!(card.lines.is_empty(), "{:#?}", card.lines);
    }

    #[test]
    fn a_finished_turn_has_no_card() {
        assert_eq!(card(&screen("done"), 80), None);
    }

    #[test]
    fn a_screen_without_the_input_box_has_none() {
        let rows: Vec<String> = ["$ ls", "a b c", "$ "].map(String::from).to_vec();
        assert_eq!(card(&rows, 80), None);
    }

    #[test]
    fn a_short_line_ends_its_paragraph() {
        let rows = ["  one two three", "  four"];
        assert_eq!(reflow(&rows, 80), ["  one two three", "  four"]);
        let rows = ["  aaaa bbbb", "  cccc"];
        assert_eq!(reflow(&rows, 12), ["  aaaa bbbb cccc"]);
    }
}
