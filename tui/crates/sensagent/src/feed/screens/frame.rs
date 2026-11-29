//! A watched session's screen as the frames of `contracts/feed/` `screen`:
//! read off a passive emulator as text, each row and card line masked as
//! chat text is and cleaned of anything that isn't text, then whole or only
//! the rows that changed since the frame before.

use serde::Serialize;
use session_core::ids::SessionId;

/// Claude Code's card reader (`integrations/claude-code/card.rs`).
#[path = "../../../../../../integrations/claude-code/card.rs"]
mod card;

/// The contract's bounds.
const MAX_COLS: u16 = 1000;
const MAX_ROWS: u16 = 500;
const ROW_CHARS: usize = 2000;
const ROW_BYTES: usize = 8192;
const CARD_LINES: usize = 200;
const CARD_LINE_CHARS: usize = 8000;
const CARD_LINE_BYTES: usize = 32768;
const STATUS_CHARS: usize = 300;
const STATUS_BYTES: usize = 1200;
/// Never before 2020 or after 2100 on the wire.
const EARLIEST_MS: i64 = 1_577_836_800_000;
const LATEST_MS: i64 = 4_102_444_800_000;

/// What a screen showed, masked, as the frames carry it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Screen {
    cols: u16,
    rows: u16,
    lines: Vec<String>,
    cursor: Option<(u16, u16)>,
    card: Option<CardOut>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
struct CardOut {
    lines: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    status: Option<String>,
}

impl Screen {
    /// What `screen` shows; with `card`, the agent's card (Claude Code's,
    /// the only agent whose screen is read so) when it has one.
    pub fn read(screen: &vt::vt100::Screen, card: bool) -> Self {
        let (rows, cols) = screen.size();
        let raw: Vec<String> = screen
            .rows(0, cols)
            .take(usize::from(MAX_ROWS))
            .map(|row| row.trim_end().to_owned())
            .collect();
        let card = card
            .then(|| card::card(&raw, usize::from(cols)))
            .flatten()
            .map(|card| CardOut {
                lines: card
                    .lines
                    .iter()
                    .take(CARD_LINES)
                    .map(|line| masked(line, CARD_LINE_CHARS, CARD_LINE_BYTES))
                    .collect(),
                status: card
                    .status
                    .map(|status| masked(&status, STATUS_CHARS, STATUS_BYTES))
                    .filter(|status| !status.is_empty()),
            });
        let cursor = (!screen.hide_cursor()).then(|| {
            let (row, col) = screen.cursor_position();
            (row.min(MAX_ROWS - 1), col.min(MAX_COLS - 1))
        });
        Self {
            cols: cols.clamp(1, MAX_COLS),
            rows: rows.clamp(1, MAX_ROWS),
            lines: raw
                .iter()
                .map(|row| masked(row, ROW_CHARS, ROW_BYTES))
                .collect(),
            cursor,
            card,
        }
    }
}

/// `text` masked as chat text is, on one line, without controls, format or
/// ignorable characters, at most `chars` characters and `bytes` bytes.
fn masked(text: &str, chars: usize, bytes: usize) -> String {
    let clean = crate::cloud::chat_text(text).unwrap_or_default();
    let mut out = String::with_capacity(clean.len().min(bytes));
    for c in clean
        .chars()
        .map(|c| {
            if matches!(c, '\t' | '\n' | '\r') {
                ' '
            } else {
                c
            }
        })
        .filter(|c| !matches!(c, '\u{2028}' | '\u{2029}') && !c.is_control())
        .take(chars)
    {
        if out.len() + c.len_utf8() > bytes {
            break;
        }
        out.push(c);
    }
    out.trim_end().to_owned()
}

/// One row of a frame.
#[derive(Debug, Serialize)]
struct Line<'a> {
    row: usize,
    text: &'a str,
}

#[derive(Debug, Serialize)]
struct Cursor {
    row: u16,
    col: u16,
}

/// `contracts/feed/` `screen`.
#[derive(Debug, Serialize)]
struct Frame<'a> {
    version: u8,
    r#type: &'static str,
    session: &'a str,
    seq: u64,
    at: i64,
    cols: u16,
    rows: u16,
    full: bool,
    lines: Vec<Line<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cursor: Option<Cursor>,
    #[serde(skip_serializing_if = "Option::is_none")]
    card: Option<&'a CardOut>,
}

/// The frame `now` makes for `session`: whole without `before` (or when the
/// size changed), else the rows that changed since. `None` when nothing did.
pub(crate) fn frame(
    session: &SessionId,
    seq: u64,
    at_ms: i64,
    now: &Screen,
    before: Option<&Screen>,
) -> Option<String> {
    let before = before.filter(|before| before.cols == now.cols && before.rows == now.rows);
    if before == Some(now) {
        return None;
    }
    let full = before.is_none();
    let lines = now
        .lines
        .iter()
        .enumerate()
        .filter(|(row, text)| match before {
            None => !text.is_empty(),
            Some(before) => before.lines.get(*row) != Some(*text),
        })
        .map(|(row, text)| Line { row, text })
        .collect();
    serde_json::to_string(&Frame {
        version: 1,
        r#type: "screen",
        session: session.as_str(),
        seq,
        at: at_ms.clamp(EARLIEST_MS, LATEST_MS),
        cols: now.cols,
        rows: now.rows,
        full,
        lines,
        cursor: now.cursor.map(|(row, col)| Cursor { row, col }),
        card: now.card.as_ref(),
    })
    .ok()
}

/// Why a watched session sends no more (`contracts/feed/` `screen-end`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Ended {
    NotLive,
    Private,
    Unavailable,
}

/// The `screen_end` for `session`.
pub(crate) fn end(session: &SessionId, why: Ended) -> String {
    let reason = match why {
        Ended::NotLive => "not_live",
        Ended::Private => "private",
        Ended::Unavailable => "unavailable",
    };
    #[derive(Serialize)]
    struct End<'a> {
        version: u8,
        r#type: &'static str,
        session: &'a str,
        reason: &'static str,
    }
    serde_json::to_string(&End {
        version: 1,
        r#type: "screen_end",
        session: session.as_str(),
        reason,
    })
    .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn screen(bytes: &[u8], card: bool) -> Screen {
        let mut emulator = vt::Emulator::passive(6, 40, 0);
        emulator.feed(bytes);
        Screen::read(emulator.screen(), card)
    }

    fn id() -> SessionId {
        SessionId::from_string("01M8KDCSXRQ5GMVZHZRJ50G5X7")
    }

    fn json(frame: &str) -> serde_json::Value {
        serde_json::from_str(frame).expect("json")
    }

    #[test]
    fn the_first_frame_is_whole_then_only_rows_that_changed() {
        let first = screen(b"one\r\ntwo\r\n", false);
        let whole = json(&frame(&id(), 0, 1_764_411_900_000, &first, None).expect("a frame"));
        assert_eq!(whole["full"], true);
        assert_eq!(
            whole["lines"],
            serde_json::json!([{"row": 0, "text": "one"}, {"row": 1, "text": "two"}])
        );
        assert_eq!(whole["cols"], 40);
        assert_eq!(whole["cursor"], serde_json::json!({"row": 2, "col": 0}));

        let second = screen(b"one\r\nTWO\r\nthree", false);
        let delta =
            json(&frame(&id(), 1, 1_764_411_900_500, &second, Some(&first)).expect("a frame"));
        assert_eq!(delta["full"], false);
        assert_eq!(
            delta["lines"],
            serde_json::json!([{"row": 1, "text": "TWO"}, {"row": 2, "text": "three"}])
        );
        assert_eq!(frame(&id(), 2, 0, &second, Some(&second)), None);
    }

    #[test]
    fn rows_are_masked_and_cleaned_of_anything_but_text() {
        let shown = screen(
            b"\x1b[31mexport AWS_SECRET_ACCESS_KEY=wJalrXUtnFEMIK7MDENGbPxRfiCYEXAMPLEKEY\x1b[0m\r\nok\ttab\xe2\x80\x8bzw",
            false,
        );
        let whole = json(&frame(&id(), 0, 1_764_411_900_000, &shown, None).expect("a frame"));
        let text = whole["lines"].to_string();
        assert!(
            !text.contains("wJalrXUtnFEMIK7MDENGbPxRfiCYEXAMPLEKEY"),
            "{text}"
        );
        assert!(
            !text.contains('\u{1b}') && !text.contains('\u{200b}'),
            "{text}"
        );
    }

    #[test]
    fn a_size_change_sends_the_whole_screen() {
        let small = screen(b"one", false);
        let mut emulator = vt::Emulator::passive(8, 50, 0);
        emulator.feed(b"one");
        let large = Screen::read(emulator.screen(), false);
        let frame =
            json(&frame(&id(), 1, 1_764_411_900_000, &large, Some(&small)).expect("a frame"));
        assert_eq!(frame["full"], true);
        assert_eq!(frame["rows"], 8);
    }

    #[test]
    fn claude_codes_card_comes_with_its_status_while_asked_for() {
        let rule = "─".repeat(40);
        let shown = format!(
            "● Running the tests\r\n  ⎿  cargo test\r\n\r\n✢ Gesticulating… (5s)\r\n{rule}\r\n❯ \r\n{rule}"
        );
        let mut emulator = vt::Emulator::passive(8, 40, 0);
        emulator.feed(shown.as_bytes());
        let with = Screen::read(emulator.screen(), true);
        let frame = json(&frame(&id(), 0, 1_764_411_900_000, &with, None).expect("a frame"));
        assert_eq!(
            frame["card"],
            serde_json::json!({"lines": ["● Running the tests", "  ⎿  cargo test"], "status": "✢ Gesticulating… (5s)"})
        );
        let without = Screen::read(emulator.screen(), false);
        assert_eq!(without.card, None);
    }
}
