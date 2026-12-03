//! The agent feed (`app/feed`) in the left column ([`draw_feed`]): the replies
//! newest first, each a card a row apart (its session, then its agent,
//! folder, repository and branch, on the left of its top border; its age and
//! where it's up to on the right; the start of the reply inside, or all of
//! it once expanded: Space, or the `▾ more` on its bottom border), or what
//! the feed is waiting for (a
//! sign-in, the switch, the first read). The reply read whole (Enter) takes
//! the cards' place, the band over it going back; the Tabs layout's wide one shows it
//! beside them. It's its whole turn in order once it's read (the prompt,
//! the agent's reasoning, its tool calls with the start of their output, its
//! text), else the reply alone, then its thread when someone wrote back
//! (`r`): the entry that started it, each reply with where it's up to, and
//! the entries that answer them. Text is stripped of anything a terminal
//! would act on before it's drawn.

use rakumux_sensagent::feed::{FeedEntry, FeedReply, FeedStatus, ReplyFailure, ReplyStatus};
use ratatui::{
    layout::Rect,
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Paragraph, Wrap},
    Frame,
};
use session_core::api::{TranscriptMessage, TranscriptPart, TranscriptRole};

use super::format::{now_secs, read_period_style, relative_time, truncate};
use super::markdown;
use super::utils::get_spinner_char;
use crate::app::feed::{agent_name, plain, Card, EntryStatus, ThreadItem, TurnState};
use crate::app::grouping::ReadPeriod;
use crate::app::types::AccountStatus;
use crate::app::{App, Hit};
use crate::layout::str_width;
use crate::theme;

/// Columns left of the content, as in the session list.
const INDENT: usize = 3;
/// Rows of the table's sticky column header and its bottom rule.
const TABLE_HEADER_ROWS: u16 = 2;
/// Rows of a time period's header over its rows.
const PERIOD_ROWS: u16 = 1;
/// Minimum width at which the Inbox table adds an AGENT/SOURCE column.
const WIDE_TABLE_FROM: u16 = 76;
/// The fewest lines of the answer an expanded row taller than the feed
/// keeps under its prompt.
const ANSWER_MIN_LINES: usize = 3;
/// A prompt bar's columns before and after its text.
const BAR_INSET: usize = 2;
/// Lines of a tool's output shown in a turn.
const RESULT_LINES: usize = 6;

/// Where the feed is up to, as shown: the service's word, else signed out
/// (known before it answers) or loading.
fn status(app: &App) -> FeedStatus {
    match app.feed.status() {
        Some(status) => status,
        None if matches!(app.account, AccountStatus::SignedOut) => FeedStatus::SignedOut,
        None => FeedStatus::Loading,
    }
}

/// The feed in `area` (the left column's, under its band): the cards, or the
/// reply read in their place; the Tabs layout's wide
/// one, the cards with the selected reply beside them.
pub fn draw_feed(f: &mut Frame, app: &App, area: Rect, hits: &mut Vec<(Rect, Hit)>) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let focused = app.feed_has_keys();
    if let Some((cards, line, reply)) = app.feed_columns() {
        let p = theme::palette();
        let lines: Vec<Line> = (0..line.height).map(|_| Line::from("│")).collect();
        f.render_widget(
            Paragraph::new(lines).style(Style::default().fg(p.border_dim).bg(p.background)),
            line,
        );
        draw_feed_list(f, app, cards, focused, hits);
        draw_feed_reply(f, app, reply, hits);
    } else if app.feed.reading {
        draw_feed_reply(f, app, area, hits);
    } else {
        draw_feed_list(f, app, area, focused, hits);
    }
}

/// The feed's cards (or its state) in `area`, recording a target per card;
/// the selected card's border is the accent's while the feed has the keys.
fn draw_feed_list(
    f: &mut Frame,
    app: &App,
    area: Rect,
    focused: bool,
    hits: &mut Vec<(Rect, Hit)>,
) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let p = theme::palette();
    let muted = Style::default().fg(p.text_muted);
    let strong = Style::default()
        .fg(p.text_primary)
        .add_modifier(Modifier::BOLD);
    let key = Style::default()
        .fg(p.accent_primary)
        .add_modifier(Modifier::BOLD);
    // What the feed waits for, a row down, wrapped at the indent so a
    // narrow pane keeps all of it.
    let message = |f: &mut Frame, area: Rect, lines: Vec<Line<'static>>| {
        let inner = Rect {
            x: area.x + INDENT as u16,
            y: area.y + 1,
            width: area.width.saturating_sub(INDENT as u16 + 1),
            height: area.height.saturating_sub(1),
        };
        f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: true }), inner);
    };
    let mut area = area;
    match status(app) {
        FeedStatus::SignedOut => {
            let lines = vec![
                Line::from(Span::styled("Sign in to see your inbox:", strong)),
                Line::from(vec![
                    Span::styled(",", key),
                    Span::styled(" Settings → Account", muted),
                ]),
            ];
            message(f, area, lines);
            return;
        }
        FeedStatus::Off => {
            let line = Line::from(Span::styled(
                "The inbox isn't on for your account yet.",
                strong,
            ));
            message(f, area, vec![line]);
            return;
        }
        FeedStatus::Loading if app.feed.cards().is_empty() => {
            let line = Line::from(Span::styled(
                format!("{} Loading the inbox…", get_spinner_char()),
                muted,
            ));
            message(f, area, vec![line]);
            return;
        }
        FeedStatus::Unavailable | FeedStatus::Unknown => {
            // Kept entries stay; a quiet line says they may be old.
            let line = Line::from(Span::styled("can't reach rakumux.com", muted));
            message(f, area, vec![line]);
            area.y += 2;
            area.height = area.height.saturating_sub(2);
        }
        FeedStatus::Loading | FeedStatus::Ready => {}
    }
    let cards = app.feed.cards();
    if cards.is_empty() {
        if status(app) == FeedStatus::Ready {
            message(
                f,
                area,
                vec![Line::from(Span::styled("No replies yet", strong))],
            );
        }
        return;
    }
    let selected = app.feed.selected_index().unwrap_or(0).min(cards.len() - 1);
    let now = now_secs();
    let cols = TableCols::compute(area.width);
    let body_area = if area.height >= TABLE_HEADER_ROWS + 2 {
        draw_table_header(
            f,
            cols,
            Rect {
                height: TABLE_HEADER_ROWS,
                ..area
            },
        );
        Rect {
            y: area.y + TABLE_HEADER_ROWS,
            height: area.height - TABLE_HEADER_ROWS,
            ..area
        }
    } else {
        area
    };
    let period = |index: usize| ReadPeriod::of(now, card_time(cards[index], now));
    let max = body_area.height.saturating_sub(PERIOD_ROWS).max(1);
    let rows_of = |index: usize| table_row_height(app, cards[index], cols, max);
    // As many rows before the selected one as fit, the first shown under
    // its period's header.
    let mut first = selected;
    let mut used = PERIOD_ROWS + rows_of(selected);
    while let Some(before) = first.checked_sub(1) {
        let header = if period(before) == period(first) {
            0
        } else {
            PERIOD_ROWS
        };
        let rows = rows_of(before) + header;
        if used + rows > body_area.height {
            break;
        }
        used += rows;
        first = before;
    }
    let mut y = body_area.y;
    let mut shown = 0;
    for (index, card) in cards.iter().enumerate().skip(first) {
        let headed = index == first || period(index) != period(index - 1);
        let header = if headed { PERIOD_ROWS } else { 0 };
        let rows = rows_of(index);
        if y + header + rows > body_area.bottom() {
            break;
        }
        shown += 1;
        if headed {
            let count = (0..cards.len())
                .filter(|other| period(*other) == period(index))
                .count();
            let line = Rect {
                y,
                height: PERIOD_ROWS,
                ..body_area
            };
            draw_period(f, app, period(index), count, line);
            y += PERIOD_ROWS;
        }
        let cell = Rect {
            y,
            height: rows,
            ..body_area
        };
        let chosen = index == selected;
        // The toggle's target goes first: the first target a click is in wins.
        if let Some(toggle) = draw_table_row(f, app, *card, cols, cell, chosen, focused, now) {
            hits.push((toggle, Hit::FeedExpand(index)));
        }
        hits.push((cell, Hit::FeedEntry(index)));
        y += rows;
    }
    if app.feed.older_busy && first + shown >= cards.len() && y < body_area.bottom() {
        f.render_widget(
            Paragraph::new(Line::from(Span::styled(
                format!(
                    "{}{} Loading older…",
                    " ".repeat(INDENT),
                    get_spinner_char()
                ),
                muted,
            ))),
            Rect {
                y,
                height: 1,
                ..body_area
            },
        );
    }
    // Where the rows shown sit among them all, in the column right of the table.
    draw_scrollbar(f, body_area, first, shown.max(1), cards.len(), focused);
}

/// The rows of a `rows`-tall track the thumb covers, `(start, end)`, when
/// only `shown` of `total` items from `first` are on screen: their share of
/// it, at least a row, at the top only when the first item shows and at
/// the bottom only when the last does. None while everything shows.
pub(crate) fn scroll_thumb(
    rows: u16,
    first: usize,
    shown: usize,
    total: usize,
) -> Option<(u16, u16)> {
    if rows == 0 || total == 0 || (first == 0 && first + shown >= total) {
        return None;
    }
    let last = (first + shown).min(total);
    let rows_of = |items: usize| (items * rows as usize) as f64 / total as f64;
    let mut start = rows_of(first).floor() as u16;
    if first > 0 && rows > 2 {
        start = start.max(1);
    }
    let mut end = if last == total {
        rows
    } else {
        (rows_of(last).ceil() as u16).max(start + 1)
    };
    if last < total && rows > 2 {
        end = end.min(rows - 1);
    }
    end = end.min(rows);
    start = start.min(end - 1);
    Some((start, end))
}

/// A scrollbar down the last column of `area` while only `shown` of `total`
/// items from `first` are on screen: its thumb (`▐`) where they sit, in the
/// accent while the feed has the keys; nothing while everything shows.
fn draw_scrollbar(
    f: &mut Frame,
    area: Rect,
    first: usize,
    shown: usize,
    total: usize,
    focused: bool,
) {
    if area.width < 3 {
        return;
    }
    let Some((start, end)) = scroll_thumb(area.height, first, shown, total) else {
        return;
    };
    let p = theme::palette();
    let style = Style::default().fg(if focused {
        p.accent_primary
    } else {
        p.text_muted
    });
    let lines: Vec<Line> = (0..area.height)
        .map(|row| {
            if (start..end).contains(&row) {
                Line::from(Span::styled("▐", style))
            } else {
                Line::from(" ")
            }
        })
        .collect();
    f.render_widget(
        Paragraph::new(lines),
        Rect {
            x: area.right() - 1,
            width: 1,
            ..area
        },
    );
}

/// When `card` last changed, in Unix seconds (a prompt of unknown time
/// counts as `now`).
fn card_time(card: Card, now: i64) -> i64 {
    match card {
        Card::Entry(entry) => entry.finished_at / 1000,
        Card::Open(open) => open.prompt.at.map_or(now, |at| at / 1000),
    }
}

/// A time period's header over its cards, as ready's in the session list: a
/// bar across, its clock, name and how many it has.
fn draw_period(f: &mut Frame, app: &App, period: ReadPeriod, count: usize, area: Rect) {
    let p = theme::palette();
    let mark = format!("{} ", app.icons().clock());
    let count = count.to_string();
    let used = INDENT + str_width(&mark) + str_width(period.label()) + str_width(&count) + 2;
    let gap = usize::from(area.width).saturating_sub(used);
    let line = Line::from(vec![
        Span::raw(" ".repeat(INDENT)),
        Span::styled(mark, read_period_style(period)),
        Span::styled(period.label(), Style::default().fg(p.label_blue)),
        Span::raw(" ".repeat(gap)),
        Span::styled(count, Style::default().fg(p.text_muted)),
    ]);
    f.render_widget(
        Paragraph::new(line).style(Style::default().bg(p.subgroup_bar)),
        area,
    );
}

/// Fixed column widths for the tabular Inbox at a given pane width.
/// Narrow panes show 3 columns (`SESSION │ MESSAGE │ TIME`); wide panes
/// (`>= WIDE_TABLE_FROM`) add an `AGENT` column before `TIME`.
#[derive(Clone, Copy)]
struct TableCols {
    total: usize,
    session: usize,
    message: usize,
    agent: usize,
    time: usize,
}

impl TableCols {
    /// Prefix width (`"▎● "` or `" ● "`).
    const PREFIX: usize = 3;
    /// Separator between cells (`" │ "`).
    const SEP: usize = 3;

    fn compute(width: u16) -> Self {
        let total = usize::from(width);
        let usable = total.saturating_sub(1); // leave 1 col on the right for the scrollbar
        if width >= WIDE_TABLE_FROM {
            let time = 12;
            let agent = (usable * 22 / 100).clamp(16, 28);
            let session = (usable * 22 / 100).clamp(16, 26);
            let fixed = Self::PREFIX + session + Self::SEP + Self::SEP + agent + Self::SEP + time;
            let message = usable.saturating_sub(fixed).max(8);
            Self {
                total,
                session,
                message,
                agent,
                time,
            }
        } else {
            let time = if usable >= 32 { 6 } else { 5 };
            let session = (usable * 32 / 100).clamp(9, 16);
            let fixed = Self::PREFIX + session + Self::SEP + Self::SEP + time;
            let message = usable.saturating_sub(fixed).max(4);
            Self {
                total,
                session,
                message,
                agent: 0,
                time,
            }
        }
    }
}

/// Sticky table column header and bottom rule (`SESSION │ MESSAGE │ [AGENT │] TIME`).
fn draw_table_header(f: &mut Frame, cols: TableCols, area: Rect) {
    let p = theme::palette();
    let bg = Style::default().bg(p.surface);
    let label = bg.fg(p.text_muted).add_modifier(Modifier::BOLD);
    let sep = bg.fg(p.border_dim);
    let mut spans = vec![
        Span::styled(" ".repeat(TableCols::PREFIX), bg),
        Span::styled(pad_right("SESSION", cols.session), label),
        Span::styled(" │ ", sep),
        Span::styled(pad_right("MESSAGE", cols.message), label),
    ];
    if cols.agent > 0 {
        spans.push(Span::styled(" │ ", sep));
        spans.push(Span::styled(pad_right("AGENT", cols.agent), label));
    }
    spans.push(Span::styled(" │ ", sep));
    spans.push(Span::styled(pad_left("TIME", cols.time), label));
    let used = spans_width(&spans);
    if cols.total > used {
        spans.push(Span::styled(" ".repeat(cols.total - used), bg));
    }
    f.render_widget(
        Paragraph::new(Line::from(spans)),
        Rect { height: 1, ..area },
    );

    if area.height >= 2 {
        let mut rule = String::new();
        rule.push_str(&"─".repeat(TableCols::PREFIX + cols.session + 1));
        rule.push('┼');
        rule.push_str(&"─".repeat(cols.message + 2));
        if cols.agent > 0 {
            rule.push('┼');
            rule.push_str(&"─".repeat(cols.agent + 2));
        }
        rule.push('┼');
        let rest = cols.total.saturating_sub(str_width(&rule));
        rule.push_str(&"─".repeat(rest));
        f.render_widget(
            Paragraph::new(Line::from(Span::styled(
                rule,
                Style::default().fg(p.border_dim),
            ))),
            Rect {
                y: area.y + 1,
                height: 1,
                ..area
            },
        );
    }
}

/// Pad `text` on the right to exact `width` display columns (truncating if wider).
fn pad_right(text: &str, width: usize) -> String {
    let shown = truncate(text, width);
    let w = str_width(&shown);
    if w >= width {
        shown
    } else {
        format!("{shown}{}", " ".repeat(width - w))
    }
}

/// Right-align `text` inside `width` display columns (truncating if wider).
fn pad_left(text: &str, width: usize) -> String {
    let shown = truncate(text, width);
    let w = str_width(&shown);
    if w >= width {
        shown
    } else {
        format!("{}{shown}", " ".repeat(width - w))
    }
}

/// Compact timestamp for the TIME cell: full stamp (`14:32 · 5m` / `Nov 22 14:32`)
/// when wide, else compact age (`now`, `5m`, `2h`) or short date (`Nov 22`).
fn table_stamp(at: i64, now: i64, width: usize) -> String {
    if width >= 12 {
        card_stamp(at, now, false)
    } else if now.saturating_sub(at) < 24 * 3_600 {
        relative_time(now, at)
    } else {
        card_stamp(at, now, true)
    }
}

/// One-line plain preview for a table row's MESSAGE cell.
fn row_snippet(card: Card) -> String {
    match card {
        Card::Entry(entry) => {
            let p = theme::palette();
            let lines = markdown::render(&entry.text, 240, Style::default().fg(p.text_primary));
            let text: String = lines
                .into_iter()
                .map(|line| {
                    line.spans
                        .into_iter()
                        .map(|s| s.content.into_owned())
                        .collect::<String>()
                })
                .map(|line| line.split_whitespace().collect::<Vec<_>>().join(" "))
                .filter(|line| !line.is_empty())
                .collect::<Vec<_>>()
                .join(" ");
            if !text.is_empty() {
                return text;
            }
            entry
                .prompt
                .as_ref()
                .map(|prompt| {
                    plain(&prompt.text)
                        .split_whitespace()
                        .collect::<Vec<_>>()
                        .join(" ")
                })
                .unwrap_or_default()
        }
        Card::Open(open) => {
            let prompt = plain(&open.prompt.text)
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            if prompt.is_empty() {
                "working…".into()
            } else {
                format!("working… {prompt}")
            }
        }
    }
}

/// Expanded inline detail content beneath a table row when toggled with Space.
struct ExpandedBody {
    meta: Option<String>,
    bar: Vec<Line<'static>>,
    answer: Vec<Line<'static>>,
}

impl ExpandedBody {
    fn rows(&self) -> u16 {
        let meta = u16::from(self.meta.is_some());
        // +1 for the bottom `▴ less` row.
        meta + (self.bar.len() + self.answer.len()) as u16 + 1
    }
}

fn expanded_body(app: &App, card: Card, cols: TableCols, chosen: bool, max: u16) -> ExpandedBody {
    let p = theme::palette();
    let drawer_width = cols.total.saturating_sub(5).max(8);
    let inner_rows = usize::from(max.saturating_sub(2)); // summary row + footer row
    let meta = if cols.agent == 0 {
        let m = card_meta(app, card);
        if m.is_empty() {
            None
        } else {
            Some(m)
        }
    } else {
        None
    };
    let after_meta = inner_rows.saturating_sub(usize::from(meta.is_some()));
    let text_style = Style::default().fg(p.text_primary);
    let bar = match card.prompt() {
        Some(prompt) => {
            let whole = prompt_bar(&prompt.text, drawer_width, None, chosen).len() - 2;
            let under = match card {
                Card::Open(_) => 1,
                Card::Entry(_) => ANSWER_MIN_LINES,
            };
            let rows = after_meta
                .saturating_sub(under + 2)
                .max(1)
                .min(whole.max(1));
            if whole <= rows {
                prompt_bar(&prompt.text, drawer_width, None, chosen)
            } else {
                prompt_bar(&prompt.text, drawer_width, Some(rows), chosen)
            }
        }
        None => Vec::new(),
    };
    let room = after_meta.saturating_sub(bar.len());
    let answer = match card {
        Card::Entry(entry) => {
            preview(
                &entry.text,
                drawer_width.saturating_sub(2).max(1),
                room,
                text_style,
                true,
            )
            .0
        }
        Card::Open(_) => vec![working_line()],
    };
    ExpandedBody { meta, bar, answer }
}

/// Rows taken by one Inbox table entry: 1 row when collapsed, or 1 + inline
/// detail drawer when expanded with Space (capped at `max`).
fn table_row_height(app: &App, card: Card, cols: TableCols, max: u16) -> u16 {
    if !app.feed.is_expanded(card) {
        return 1;
    }
    let body = expanded_body(app, card, cols, false, max);
    (1 + body.rows()).min(max).max(1)
}

/// What stands for the answer of a prompt still waiting for it.
fn working_line() -> Line<'static> {
    let p = theme::palette();
    Line::from(vec![
        Span::styled(
            format!("{} ", get_spinner_char()),
            Style::default().fg(p.accent_primary),
        ),
        Span::styled(
            "agent is working on a reply",
            Style::default().fg(p.text_primary),
        ),
    ])
}

/// `at` (Unix seconds) as a card shows it: within a day the time of day and
/// how long ago (`14:32 · 3m`), else the date and time (`Nov 22 14:32`);
/// `short`, the time or the date alone.
pub(crate) fn card_stamp(at: i64, now: i64, short: bool) -> String {
    let age = relative_time(now, at);
    let Some(time) = chrono::DateTime::from_timestamp(at, 0) else {
        return age;
    };
    let time = time.with_timezone(&chrono::Local);
    let recent = now.saturating_sub(at) < 24 * 3_600;
    match (recent, short) {
        (true, true) => time.format("%H:%M").to_string(),
        (true, false) => format!("{} · {age}", time.format("%H:%M")),
        (false, true) => time.format("%b %-d").to_string(),
        (false, false) => time.format("%b %-d %H:%M").to_string(),
    }
}

/// Render one tabular Inbox row in `cell` (and its expanded inline drawer when
/// opened via Space). Returns the clickable `▴ less` rect when expanded.
#[allow(clippy::too_many_arguments)]
fn draw_table_row(
    f: &mut Frame,
    app: &App,
    card: Card,
    cols: TableCols,
    cell: Rect,
    chosen: bool,
    focused: bool,
    now: i64,
) -> Option<Rect> {
    if cell.width < 8 || cell.height == 0 {
        return None;
    }
    let p = theme::palette();
    let row_bg = if chosen { p.selection } else { p.background };
    let bg = Style::default().bg(row_bg);
    let accent = Style::default()
        .fg(if chosen && focused {
            p.accent_primary
        } else if chosen {
            p.neutral_gray
        } else {
            p.border_dim
        })
        .bg(row_bg);
    let status = match card {
        Card::Entry(entry) => app.feed.status_of(entry),
        Card::Open(_) => EntryStatus::Working,
    };
    let (mark, mark_style) = status_mark(status);
    let name_style = Style::default()
        .fg(if chosen {
            p.text_bright
        } else {
            p.text_primary
        })
        .bg(row_bg)
        .add_modifier(Modifier::BOLD);
    let msg_style = Style::default()
        .fg(match card {
            Card::Open(_) => p.accent_primary,
            Card::Entry(_) if chosen => p.text_bright,
            Card::Entry(_) => p.text_primary,
        })
        .bg(row_bg);
    let muted_style = Style::default().fg(p.text_muted).bg(row_bg);
    let time_style = Style::default()
        .fg(if chosen {
            p.text_primary
        } else {
            p.neutral_gray
        })
        .bg(row_bg);
    let sep_style = Style::default()
        .fg(if chosen { p.border } else { p.border_dim })
        .bg(row_bg);

    let mut spans = vec![
        Span::styled(if chosen { "▎" } else { " " }, accent),
        Span::styled(mark, mark_style.bg(row_bg)),
        Span::styled(" ", bg),
    ];
    let session_spans: Vec<Span<'static>> = card_name(app, card, cols.session, name_style)
        .into_iter()
        .map(|s| Span::styled(s.content, s.style.bg(row_bg)))
        .collect();
    let session_used = spans_width(&session_spans);
    spans.extend(session_spans);
    if cols.session > session_used {
        spans.push(Span::styled(" ".repeat(cols.session - session_used), bg));
    }

    spans.push(Span::styled(" │ ", sep_style));
    let snippet = row_snippet(card);
    spans.push(Span::styled(pad_right(&snippet, cols.message), msg_style));

    if cols.agent > 0 {
        spans.push(Span::styled(" │ ", sep_style));
        let meta = card_meta(app, card);
        spans.push(Span::styled(pad_right(&meta, cols.agent), muted_style));
    }

    spans.push(Span::styled(" │ ", sep_style));
    let stamp = table_stamp(card_time(card, now), now, cols.time);
    spans.push(Span::styled(pad_left(&stamp, cols.time), time_style));

    let total_used = spans_width(&spans);
    if cols.total > total_used {
        spans.push(Span::styled(" ".repeat(cols.total - total_used), bg));
    }

    f.render_widget(
        Paragraph::new(Line::from(spans)),
        Rect { height: 1, ..cell },
    );

    if !app.feed.is_expanded(card) || cell.height <= 1 {
        return None;
    }

    // Inline expanded preview drawer beneath the 1-line table row.
    let drawer = Rect {
        y: cell.y + 1,
        height: cell.height - 1,
        ..cell
    };
    let surface = Style::default().bg(p.surface);
    f.render_widget(Block::default().style(surface), drawer);
    let rail_style = Style::default()
        .fg(if chosen && focused {
            p.accent_primary
        } else {
            p.border
        })
        .bg(p.surface);
    let rail: Vec<Line<'static>> = (0..drawer.height)
        .map(|_| Line::from(Span::styled("▎", rail_style)))
        .collect();
    f.render_widget(Paragraph::new(rail), Rect { width: 1, ..drawer });

    let body = expanded_body(app, card, cols, chosen, cell.height);
    let mut y = drawer.y;
    let content_x = drawer.x + 2;
    let content_w = drawer.width.saturating_sub(4);
    let content_bottom = drawer.bottom().saturating_sub(1);

    if let Some(meta) = body.meta {
        if y < content_bottom {
            f.render_widget(
                Paragraph::new(Line::from(Span::styled(
                    truncate(&meta, usize::from(content_w)),
                    Style::default().fg(p.text_muted).bg(p.surface),
                ))),
                Rect {
                    x: content_x,
                    y,
                    width: content_w,
                    height: 1,
                },
            );
            y += 1;
        }
    }
    let bar_rows = (body.bar.len() as u16).min(content_bottom.saturating_sub(y));
    if bar_rows > 0 {
        f.render_widget(
            Paragraph::new(body.bar),
            Rect {
                x: content_x,
                y,
                width: content_w,
                height: bar_rows,
            },
        );
        y += bar_rows;
    }
    let answer_rows = content_bottom.saturating_sub(y);
    if answer_rows > 0 {
        f.render_widget(
            Paragraph::new(body.answer),
            Rect {
                x: content_x + 1,
                y,
                width: content_w.saturating_sub(2),
                height: answer_rows,
            },
        );
    }

    let label = " ▴ less ";
    let lw = str_width(label) as u16;
    if drawer.width < lw + 4 {
        return None;
    }
    let toggle = Rect {
        x: drawer.right() - 2 - lw,
        y: drawer.bottom() - 1,
        width: lw,
        height: 1,
    };
    let toggle_style = Style::default()
        .fg(if chosen && focused {
            p.accent_primary
        } else {
            p.text_muted
        })
        .bg(p.surface);
    f.render_widget(Paragraph::new(Span::styled(label, toggle_style)), toggle);
    Some(toggle)
}

/// A user's words on a bar across `width` columns (Tokyo Night's storm
/// background; the selection's on a selected card): [`BAR_INSET`] columns in
/// from each side, with half a row of the bar above and below (`▄`, `▀`), so
/// it's padded without touching the lines around it. Wrapped, or run
/// together as one paragraph and cut to `rows` with `…` when given (a
/// card's).
fn prompt_bar(text: &str, width: usize, rows: Option<usize>, chosen: bool) -> Vec<Line<'static>> {
    let p = theme::palette();
    let colour = if chosen { p.selection } else { p.surface };
    let bar = Style::default().bg(colour);
    let style = bar.fg(if chosen || rows.is_none() {
        p.text_bright
    } else {
        p.text_primary
    });
    let room = width.saturating_sub(2 * BAR_INSET).max(1);
    let text = plain(text);
    let mut lines = match rows {
        Some(_) => wrap(&text.split_whitespace().collect::<Vec<_>>().join(" "), room),
        None => wrap(&text, room),
    };
    if let Some(rows) = rows {
        let more = lines.len() > rows;
        lines.truncate(rows);
        if more {
            if let Some(last) = lines.last_mut() {
                *last = truncate(&format!("{last} …"), room);
            }
        }
    }
    if lines.is_empty() {
        lines.push(String::new());
    }
    let edge = |half: &str| {
        Line::from(Span::styled(
            half.repeat(width),
            Style::default().fg(colour),
        ))
    };
    let mut bar_lines = vec![edge("▄")];
    bar_lines.extend(lines.into_iter().map(|line| {
        let pad = width.saturating_sub(BAR_INSET + str_width(&line));
        Line::from(vec![
            Span::styled(" ".repeat(BAR_INSET), bar),
            Span::styled(line, style),
            Span::styled(" ".repeat(pad), bar),
        ])
    }));
    bar_lines.push(edge("▀"));
    bar_lines
}

/// A reply as a card shows it, its Markdown drawn: `rows` of it, `…` when
/// there's more (and whether there was). At a card's usual height its blank
/// lines are left out; expanded, only those at its ends.
fn preview(
    text: &str,
    width: usize,
    rows: usize,
    style: Style,
    expanded: bool,
) -> (Vec<Line<'static>>, bool) {
    let mut lines: Vec<Line<'static>> = markdown::render(text, width, style);
    if expanded {
        while lines.last().is_some_and(|line| line.width() == 0) {
            lines.pop();
        }
        let blank = lines.iter().take_while(|line| line.width() == 0).count();
        lines.drain(..blank);
    } else {
        lines.retain(|line| line.width() > 0);
    }
    let more = lines.len() > rows;
    lines.truncate(rows);
    if more {
        if let Some(last) = lines.last_mut() {
            let room = width.saturating_sub(2);
            while last.width() > room && !last.spans.is_empty() {
                let span = last.spans.pop().unwrap_or_default();
                let keep = room.saturating_sub(last.width());
                if keep > 0 {
                    last.spans
                        .push(Span::styled(truncate(&span.content, keep), span.style));
                    break;
                }
            }
            last.spans.push(Span::styled(" …", style));
        }
    }
    (lines, more)
}

/// Columns a workspace's name gets before its session's.
const WORKSPACE_COLS: usize = 16;
/// Columns a session's name keeps before its workspace's gives way.
const NAME_MIN_COLS: usize = 10;
/// Between a workspace's name and its session's.
const IN_WORKSPACE: &str = " › ";

/// `workspace › session` of `card` in at most `room` columns: the workspace
/// (when its session is in one known here) in its own colour, then the
/// session in `style`. Short of room the workspace's name is cut, then left
/// out, then the session's is cut.
fn card_name(app: &App, card: Card, room: usize, style: Style) -> Vec<Span<'static>> {
    let p = theme::palette();
    let name = plain(card.session_name());
    let mut spans = Vec::new();
    let mut left = room;
    if let Some(workspace) = app.feed_card_workspace(card) {
        let kept = str_width(&name).min(NAME_MIN_COLS) + str_width(IN_WORKSPACE);
        let shown = plain(workspace);
        let wanted = str_width(&shown).min(WORKSPACE_COLS);
        let cols = wanted.min(room.saturating_sub(kept));
        if cols > 0 && cols >= wanted.min(4) {
            let labels = p.repo_labels();
            let colour = labels[app.workspace_colors.of(workspace, labels.len())];
            let shown = truncate(&shown, cols);
            left = room - str_width(&shown) - str_width(IN_WORKSPACE);
            spans.push(Span::styled(
                shown,
                Style::default().fg(colour).add_modifier(Modifier::BOLD),
            ));
            spans.push(Span::styled(
                IN_WORKSPACE,
                Style::default().fg(p.text_muted),
            ));
        }
    }
    spans.push(Span::styled(truncate(&name, left), style));
    spans
}

/// Columns of `spans`.
fn spans_width(spans: &[Span]) -> usize {
    spans.iter().map(|span| str_width(&span.content)).sum()
}

/// A reply or prompt read whole: its [`card_name`], then `place`, in `width`
/// columns.
fn card_title(app: &App, card: Card, place: &str, width: usize) -> Line<'static> {
    let p = theme::palette();
    let name = Style::default()
        .fg(p.text_bright)
        .add_modifier(Modifier::BOLD);
    let mut spans = card_name(app, card, width, name);
    let rest = width.saturating_sub(spans_width(&spans));
    spans.push(Span::styled(
        truncate(&format!(" · {place}"), rest),
        Style::default().fg(p.text_muted),
    ));
    Line::from(spans)
}

/// What a card names after its session: the agent, then its folder, the
/// repository (when its session is this machine's and listed here, and not
/// named like its folder) and the branch it worked on: `claude · web ·
/// focal-md ⎇ main`.
fn card_meta(app: &App, card: Card) -> String {
    let folder = card.folder().map(plain).filter(|folder| !folder.is_empty());
    let repo = app
        .feed_card_session(card)
        .and_then(|session| session.git.as_ref())
        .and_then(|git| git.repo.as_deref())
        .map(plain)
        .filter(|repo| !repo.is_empty())
        .filter(|repo| {
            !folder
                .as_ref()
                .is_some_and(|f| f.eq_ignore_ascii_case(repo))
        });
    let mut parts = vec![plain(agent_name(card.agent()))];
    parts.extend(folder);
    parts.extend(repo);
    let mut meta = parts.join(" · ");
    if let Some(branch) = card.branch().map(plain).filter(|b| !b.is_empty()) {
        meta.push_str(&format!(" {} {branch}", app.icons().branch()));
    }
    meta
}

/// A status's mark and colour on a card, the colours rakumux.com's Feed
/// gives them.
fn status_mark(status: EntryStatus) -> (String, Style) {
    let p = theme::palette();
    let (mark, colour) = match status {
        EntryStatus::Working => (get_spinner_char().to_string(), p.accent_primary),
        EntryStatus::Sending => (get_spinner_char().to_string(), p.text_muted),
        EntryStatus::Done => ("●".into(), p.accent_green),
        EntryStatus::ReplyWaiting => ("◐".into(), p.accent_gold),
        EntryStatus::ReplyTypedIn => ("●".into(), p.accent_primary),
        EntryStatus::Answered => ("✓".into(), p.accent_purple),
        EntryStatus::ReplyNotSent => ("✕".into(), p.accent_pink),
    };
    (mark, Style::default().fg(colour))
}

/// Where a reply is from: its folder, its agent, and its machine when it
/// isn't this one.
fn origin(app: &App, entry: &FeedEntry) -> String {
    let mut parts: Vec<String> = Vec::new();
    if let Some(folder) = &entry.folder {
        parts.push(plain(folder));
    }
    parts.push(plain(agent_name(&entry.agent)));
    if entry.machine != app.feed.machine() {
        parts.push(format!("on {}", plain(&entry.machine)));
    }
    parts.join(" · ")
}

/// The selected reply whole in `area`: its session and where it's from,
/// when it finished, then its text, scrolled by the feed's scroll (stopped
/// at its end).
fn draw_feed_reply(f: &mut Frame, app: &App, area: Rect, hits: &mut Vec<(Rect, Hit)>) {
    let p = theme::palette();
    f.render_widget(
        Block::default().style(Style::default().bg(p.background)),
        area,
    );
    if area.width == 0 || area.height == 0 {
        return;
    }
    let muted = Style::default().fg(p.text_muted);
    let inner = Rect {
        x: area.x + 2,
        width: area.width.saturating_sub(4),
        y: area.y + 1,
        height: area.height.saturating_sub(1),
    };
    let entry = match app.feed.selected_card() {
        Some(Card::Entry(entry)) => entry,
        Some(Card::Open(open)) => {
            draw_open(f, app, open, inner, hits);
            return;
        }
        None => return,
    };
    let width = inner.width as usize;
    let age = relative_time(now_secs(), entry.finished_at / 1000);
    let mut about = vec![if age == "now" {
        "finished just now".to_owned()
    } else {
        format!("finished {age} ago")
    }];
    if entry.truncated {
        about.push("cut short".into());
    }
    if entry.seq.is_none() {
        about.push("sending".into());
    }
    let mut lines = vec![
        card_title(app, Card::Entry(entry), &origin(app, entry), width),
        Line::from(Span::styled(truncate(&about.join(" · "), width), muted)),
    ];
    let can_reply = app.feed.reply_to(Card::Entry(entry)).is_some();
    actions(app, can_reply, inner, &mut lines, hits);
    lines.push(Line::default());
    let head = lines.len();
    // The prompt (when known) and the answer, while the whole turn isn't read.
    let reply = || {
        let mut lines = Vec::new();
        if let Some(prompt) = &entry.prompt {
            lines.extend(prompt_bar(&prompt.text, width, None, false));
            lines.push(Line::default());
        }
        lines.extend(markdown::render(
            &entry.text,
            width,
            Style::default().fg(p.text_primary),
        ));
        lines
    };
    let body = match app.feed.turn(&entry.id) {
        Some(TurnState::Ready { messages, next }) if !messages.is_empty() => {
            let mut body = turn_lines(messages, width);
            if next.is_some() {
                body.push(Line::from(Span::styled(
                    format!("{} more of the turn…", get_spinner_char()),
                    muted,
                )));
            }
            body
        }
        Some(TurnState::Loading) => {
            let mut body = vec![
                Line::from(Span::styled(
                    format!("{} Loading the whole turn…", get_spinner_char()),
                    muted,
                )),
                Line::default(),
            ];
            body.extend(reply());
            body
        }
        _ => reply(),
    };
    let mut body = body;
    body.extend(thread_lines(app, entry, width));
    let room = (inner.height as usize).saturating_sub(head);
    let scroll = app.feed.scroll.min(body.len().saturating_sub(room));
    let total = body.len();
    lines.extend(body.into_iter().skip(scroll).take(room));
    f.render_widget(Paragraph::new(lines), inner);
    draw_body_scrollbar(f, app, inner, head, (scroll, room, total));
}

/// The scrollbar of what's read whole, beside the `room` rows of its body
/// under the `head` rows of its heading in `inner` (in the column right of
/// it, past the margin), while not all of its `total` lines show from
/// `scroll`.
fn draw_body_scrollbar(
    f: &mut Frame,
    app: &App,
    inner: Rect,
    head: usize,
    (scroll, room, total): (usize, usize, usize),
) {
    let Ok(head) = u16::try_from(head) else {
        return;
    };
    if head >= inner.height {
        return;
    }
    let track = Rect {
        y: inner.y + head,
        height: inner.height - head,
        width: inner.width + 2,
        ..inner
    };
    draw_scrollbar(f, track, scroll, room, total, app.feed_has_keys());
}

/// What can be done with the selected card, under its heading: `Enter` goes
/// into its session when it runs here, and its `↩ Reply` button (`r`) when
/// it takes a reply; both on one line when they fit (a narrow pane puts the
/// button under).
fn actions(
    app: &App,
    can_reply: bool,
    inner: Rect,
    lines: &mut Vec<Line<'static>>,
    hits: &mut Vec<(Rect, Hit)>,
) {
    let p = theme::palette();
    let muted = Style::default().fg(p.text_muted);
    let key = Style::default()
        .fg(p.accent_primary)
        .add_modifier(Modifier::BOLD);
    let width = inner.width as usize;
    let mut action = if app.feed_session().is_some() {
        vec![
            Span::styled("Enter", key),
            Span::styled(" goes into its session", muted),
        ]
    } else {
        Vec::new()
    };
    if can_reply {
        // A button for a click or a tap, `r` from the keyboard.
        let button = " ↩ Reply  r ";
        let before: usize = action.iter().map(|span| str_width(&span.content)).sum();
        let mut x = before + 3;
        if action.is_empty() {
            x = 0;
        } else if x + str_width(button) <= width {
            action.push(Span::styled(" · ", muted));
        } else {
            lines.push(Line::from(std::mem::take(&mut action)));
            x = 0;
        }
        let at = inner.x.saturating_add(x as u16);
        let rect = Rect {
            x: at,
            y: inner.y + lines.len() as u16,
            width: (str_width(button) as u16).min(inner.right().saturating_sub(at)),
            height: 1,
        };
        if rect.width > 0 && rect.y < inner.bottom() {
            hits.push((rect, Hit::FeedReply));
        }
        action.push(Span::styled(
            button,
            Style::default()
                .fg(p.background)
                .bg(p.accent_primary)
                .add_modifier(Modifier::BOLD),
        ));
    }
    if !action.is_empty() {
        lines.push(Line::from(action));
    }
}

/// A prompt still waiting for its answer, read whole: its session and
/// where it's from, when it was sent, then (scrolled under that heading, as
/// a reply is) the prompt and that the answer comes here.
fn draw_open(
    f: &mut Frame,
    app: &App,
    open: &rakumux_sensagent::feed::OpenTurn,
    inner: Rect,
    hits: &mut Vec<(Rect, Hit)>,
) {
    let p = theme::palette();
    let muted = Style::default().fg(p.text_muted);
    let width = inner.width as usize;
    let mut place = vec![plain(agent_name(&open.agent))];
    if let Some(where_) = open.branch.as_ref().or(open.folder.as_ref()) {
        place.push(plain(where_));
    }
    if open.machine != app.feed.machine() {
        place.push(format!("on {}", plain(&open.machine)));
    }
    let sent = match open.prompt.at {
        Some(at) => match relative_time(now_secs(), at / 1000).as_str() {
            "now" => "asked just now".to_owned(),
            age => format!("asked {age} ago"),
        },
        None => "asked".to_owned(),
    };
    let mut lines = vec![
        card_title(app, Card::Open(open), &place.join(" · "), width),
        Line::from(Span::styled(
            truncate(&format!("{sent} · working"), width),
            muted,
        )),
    ];
    let can_reply = app.feed.reply_to(Card::Open(open)).is_some();
    actions(app, can_reply, inner, &mut lines, hits);
    lines.push(Line::default());
    let head = lines.len();
    let mut body = prompt_bar(&open.prompt.text, width, None, false);
    body.push(Line::default());
    body.push(working_line());
    let room = (inner.height as usize).saturating_sub(head);
    let scroll = app.feed.scroll.min(body.len().saturating_sub(room));
    let total = body.len();
    lines.extend(body.into_iter().skip(scroll).take(room));
    f.render_widget(Paragraph::new(lines), inner);
    draw_body_scrollbar(f, app, inner, head, (scroll, room, total));
}

/// The rows of a reply written back shown in a thread.
const THREAD_REPLY_LINES: usize = 4;

/// `entry`'s thread, under its turn: each step oldest first, `entry` itself
/// marked `▸`; each reply written back with who wrote it, where it's up to,
/// and its start.
fn thread_lines(app: &App, entry: &FeedEntry, width: usize) -> Vec<Line<'static>> {
    let items = app.feed.thread(entry);
    if items.is_empty() {
        return Vec::new();
    }
    let p = theme::palette();
    let muted = Style::default().fg(p.text_muted);
    let text = Style::default().fg(p.text_primary);
    let mark = Style::default()
        .fg(p.accent_primary)
        .add_modifier(Modifier::BOLD);
    let now = now_secs();
    let mut lines = vec![
        Line::default(),
        Line::from(Span::styled(
            "Thread",
            Style::default()
                .fg(p.text_bright)
                .add_modifier(Modifier::BOLD),
        )),
    ];
    for item in items {
        match item {
            ThreadItem::Entry(step) => {
                let about = format!(
                    "{} · {} · ",
                    agent_name(&step.agent),
                    relative_time(now, step.finished_at / 1000)
                );
                let first = plain(&step.text);
                let first = first
                    .lines()
                    .find(|line| !line.trim().is_empty())
                    .unwrap_or("");
                let room = width.saturating_sub(2 + str_width(&about));
                let style = if step.id == entry.id { text } else { muted };
                lines.push(Line::from(vec![
                    Span::styled(if step.id == entry.id { "▸ " } else { "● " }, mark),
                    Span::styled(about, muted),
                    Span::styled(truncate(first.trim(), room), style),
                ]));
            }
            ThreadItem::Reply(reply) => {
                let about = format!(
                    "{} · {} · {}",
                    reply_author(app, reply),
                    relative_time(now, reply.created_at / 1000),
                    reply_state(reply)
                );
                lines.push(Line::from(vec![
                    Span::styled("↩ ", mark),
                    Span::styled(truncate(&about, width.saturating_sub(2)), muted),
                ]));
                lines.extend(prompt_bar(
                    &reply.text,
                    width,
                    Some(THREAD_REPLY_LINES),
                    false,
                ));
            }
        }
    }
    lines
}

/// Who wrote a reply back: you, and where when it wasn't here.
fn reply_author(app: &App, reply: &FeedReply) -> String {
    match reply.from.as_deref() {
        None => "you on rakumux.com".into(),
        Some(machine) if machine == app.feed.machine() => "you".into(),
        Some(machine) => format!("you on {}", plain(machine)),
    }
}

/// Where a reply written back is up to.
fn reply_state(reply: &FeedReply) -> &'static str {
    match (reply.status, reply.failure) {
        (ReplyStatus::Pending, _) => "waiting for its agent",
        (ReplyStatus::Delivered, _) if reply.response.is_some() => "answered",
        (ReplyStatus::Delivered, _) => "typed in",
        (ReplyStatus::Failed, Some(ReplyFailure::SessionGone)) => "not sent: its session is gone",
        (ReplyStatus::Failed, Some(ReplyFailure::ConversationChanged)) => {
            "not sent: the session shows another chat"
        }
        (ReplyStatus::Failed, Some(ReplyFailure::Private)) => "not sent: the session is private",
        (ReplyStatus::Failed, Some(ReplyFailure::NotAccepted)) => {
            "not sent: its machine doesn't take replies from rakumux.com"
        }
        (ReplyStatus::Failed, Some(ReplyFailure::Refused)) => "not sent: the session refused it",
        (ReplyStatus::Failed, Some(ReplyFailure::AttachmentUnavailable)) => {
            "not sent: its files couldn't be fetched"
        }
        (ReplyStatus::Failed, Some(ReplyFailure::NotTaken)) => {
            "not taken: it may still be in the session's input box"
        }
        (ReplyStatus::Failed, Some(ReplyFailure::Unsigned)) => {
            "not sent: its machine takes only what a paired device signed"
        }
        (ReplyStatus::Failed, Some(ReplyFailure::UnknownDevice)) => {
            "not sent: signed by a device its machine hasn't paired"
        }
        (ReplyStatus::Failed, Some(ReplyFailure::BadSignature)) => {
            "not sent: its signature didn't hold"
        }
        (ReplyStatus::Failed, Some(ReplyFailure::Expired)) => "not sent: its signature expired",
        (ReplyStatus::Failed, _) => "not sent",
        (ReplyStatus::Expired, _) => "not sent: its agent didn't wait for an hour",
        (ReplyStatus::Unknown, _) => "",
    }
}

/// What a line of a turn shows, to put a blank line between kinds.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Prompt,
    Text,
    Reasoning,
    Tool,
}

/// A turn's messages as lines of `width` columns: the user's prompts on a
/// bar across them ([`prompt_bar`]), reasoning quiet and italic, each tool
/// call `●` with what it works on and the start of its output under it, the
/// agent's text with its Markdown drawn.
pub fn turn_lines(messages: &[TranscriptMessage], width: usize) -> Vec<Line<'static>> {
    let p = theme::palette();
    let text_style = Style::default().fg(p.text_primary);
    let muted = Style::default().fg(p.text_muted);
    let quiet = muted.add_modifier(Modifier::ITALIC);
    let mut lines: Vec<Line<'static>> = Vec::new();
    let mut last: Option<Kind> = None;
    let mut gap = |lines: &mut Vec<Line<'static>>, kind: Kind| {
        if last.is_some_and(|last| last != kind || kind == Kind::Prompt) {
            lines.push(Line::default());
        }
        last = Some(kind);
    };
    for message in messages {
        for part in &message.parts {
            match part {
                TranscriptPart::Text { text, truncated }
                    if message.role == TranscriptRole::User =>
                {
                    gap(&mut lines, Kind::Prompt);
                    let text = if *truncated {
                        format!("{} …", text.trim_end())
                    } else {
                        text.clone()
                    };
                    lines.extend(prompt_bar(&text, width, None, false));
                }
                TranscriptPart::Text { text, truncated } => {
                    gap(&mut lines, Kind::Text);
                    lines.extend(markdown::render(text, width, text_style));
                    if *truncated {
                        lines.push(Line::from(Span::styled("…", muted)));
                    }
                }
                TranscriptPart::Reasoning { text, .. } => {
                    gap(&mut lines, Kind::Reasoning);
                    lines.extend(markdown::render(text, width, quiet));
                }
                TranscriptPart::ToolCall { name, input, .. } => {
                    gap(&mut lines, Kind::Tool);
                    let name = truncate(&plain(name), width.saturating_sub(2));
                    let room = width.saturating_sub(2 + str_width(&name) + 1);
                    let subject = truncate(&tool_subject(input), room);
                    lines.push(Line::from(vec![
                        Span::styled("● ", Style::default().fg(p.accent_green)),
                        Span::styled(name, text_style.add_modifier(Modifier::BOLD)),
                        Span::styled(format!(" {subject}"), muted),
                    ]));
                }
                TranscriptPart::ToolResult {
                    output,
                    error,
                    truncated,
                    ..
                } => {
                    gap(&mut lines, Kind::Tool);
                    let style = if *error {
                        Style::default().fg(p.accent_pink)
                    } else {
                        muted
                    };
                    let output = plain(output);
                    let shown: Vec<&str> = output
                        .lines()
                        .filter(|line| !line.trim().is_empty())
                        .collect();
                    if shown.is_empty() {
                        let none = if *error {
                            "  ⎿ failed"
                        } else {
                            "  ⎿ (no output)"
                        };
                        lines.push(Line::from(Span::styled(none, style)));
                        continue;
                    }
                    for (index, line) in shown.iter().take(RESULT_LINES).enumerate() {
                        let mark = if index == 0 { "  ⎿ " } else { "    " };
                        lines.push(Line::from(Span::styled(
                            truncate(&format!("{mark}{}", line.trim_end()), width),
                            style,
                        )));
                    }
                    let hidden = shown.len().saturating_sub(RESULT_LINES);
                    if hidden > 0 || *truncated {
                        let more = match hidden {
                            0 => "    …".to_owned(),
                            1 => "    … 1 more line".to_owned(),
                            n => format!("    … {n} more lines"),
                        };
                        lines.push(Line::from(Span::styled(more, muted)));
                    }
                }
                TranscriptPart::Unknown => {}
            }
        }
    }
    lines
}

/// The fields of a tool call's JSON input that say what it works on, in
/// order: a description first (Claude Code's and Kimi Code's Bash, Grok's
/// shell, Droid's `Execute` `summary`, Antigravity's `toolSummary`), then a
/// command (Antigravity's `CommandLine`), a file or folder (Antigravity's
/// `Path`, Grok's
/// and Cursor's `target_*`, Droid's `directory_path`), a pattern (Droid's
/// `patterns`, Cursor's `glob_pattern`, Amp's `filePattern`), a URL or query,
/// and last a patch (Amp's `patchText`, Droid's `input`). rakumux.com's chats
/// (`toolSubject`) read the same fields in the same order, a blank one saying
/// nothing there too.
const SUBJECT_FIELDS: [&str; 26] = [
    "description",
    "summary",
    "toolSummary",
    "command",
    "cmd",
    "CommandLine",
    "file_path",
    "filePath",
    "path",
    "Path",
    "pattern",
    "url",
    "query",
    "prompt",
    "Prompt",
    "target_file",
    "target_notebook",
    "target_directory",
    "directory_path",
    "patterns",
    "glob_pattern",
    "filePattern",
    "search_term",
    "task",
    "patchText",
    "input",
];

/// What a tool call works on, in a few words: the first of its input's
/// [`SUBJECT_FIELDS`] that says something (a string, or strings joined),
/// else the input itself; its first line, or for a patch (`*** Begin Patch`)
/// the first file it changes.
fn tool_subject(input: &str) -> String {
    let value: Option<serde_json::Value> = serde_json::from_str(input).ok();
    let field = value.as_ref().and_then(|value| {
        SUBJECT_FIELDS.iter().find_map(|key| {
            let text = match value.get(key)? {
                serde_json::Value::String(text) => text.clone(),
                serde_json::Value::Array(parts) => parts
                    .iter()
                    .filter_map(serde_json::Value::as_str)
                    .collect::<Vec<_>>()
                    .join(" "),
                _ => return None,
            };
            (!text.trim().is_empty()).then_some(text)
        })
    });
    let text = plain(&field.unwrap_or_else(|| input.to_owned()));
    let mut lines = text.lines().map(str::trim).filter(|line| !line.is_empty());
    let first = lines.next().unwrap_or_default();
    if first == "*** Begin Patch" {
        let file = lines.find_map(|line| {
            ["*** Add File:", "*** Update File:", "*** Delete File:"]
                .iter()
                .find_map(|mark| line.strip_prefix(mark))
                .map(str::trim)
                .filter(|path| !path.is_empty())
        });
        if let Some(file) = file {
            return file.to_owned();
        }
    }
    first.to_owned()
}

/// `text` word-wrapped to `width` columns: its own line breaks kept, words
/// longer than a line broken.
pub fn wrap(text: &str, width: usize) -> Vec<String> {
    let width = width.max(1);
    let mut lines = Vec::new();
    for paragraph in text.lines() {
        let mut line = String::new();
        let mut used = 0;
        for word in paragraph.split(' ').filter(|word| !word.is_empty()) {
            let w = str_width(word);
            if used > 0 && used + 1 + w > width {
                lines.push(std::mem::take(&mut line));
                used = 0;
            }
            if used > 0 {
                line.push(' ');
                used += 1;
            }
            for c in word.chars() {
                let cw = str_width(c.encode_utf8(&mut [0; 4]));
                if used + cw > width && used > 0 {
                    lines.push(std::mem::take(&mut line));
                    used = 0;
                }
                line.push(c);
                used += cw;
            }
        }
        lines.push(line);
    }
    while lines.last().is_some_and(String::is_empty) {
        lines.pop();
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::{reply_state, tool_subject, wrap};
    use rakumux_sensagent::feed::{FeedReply, ReplyFailure, ReplyStatus};

    #[test]
    fn a_tool_call_shows_what_it_works_on_whichever_agent_made_it() {
        let cases = [
            // Claude Code: its own description before the command.
            (
                r#"{"command":"cargo test","description":"Run the tests"}"#,
                "Run the tests",
            ),
            (
                r#"{"file_path":"/repo/src/lib.rs","old_string":"a"}"#,
                "/repo/src/lib.rs",
            ),
            // Droid: Execute's summary, else its command (an empty one says nothing).
            (
                r#"{"command":"npm test","summary":"Run the login tests"}"#,
                "Run the login tests",
            ),
            (r#"{"command":"cargo test","summary":""}"#, "cargo test"),
            (r#"{"directory_path":"/repo/src"}"#, "/repo/src"),
            (r#"{"patterns":["src/*.rs","*.toml"]}"#, "src/*.rs *.toml"),
            (
                r#"{"input":"*** Begin Patch\n*** Update File: /repo/src/lib.rs\n@@\n-a\n+b\n*** End Patch"}"#,
                "/repo/src/lib.rs",
            ),
            // GitHub Copilot: view, create and edit name a path; bash a command.
            (
                r#"{"path":"/repo/README.md","view_range":[1,20]}"#,
                "/repo/README.md",
            ),
            (
                r#"{"path":"/repo/new.rs","file_text":"fn main() {}"}"#,
                "/repo/new.rs",
            ),
            (r#"{"command":"ls -la","description":""}"#, "ls -la"),
            // Cursor: a path, a file or folder to read, a glob, a search.
            (r#"{"path":"src/app.rs","contents":"…"}"#, "src/app.rs"),
            (r#"{"target_file":"src/main.rs"}"#, "src/main.rs"),
            (r#"{"target_directory":"src"}"#, "src"),
            (r#"{"glob_pattern":"**/*.ts"}"#, "**/*.ts"),
            (r#"{"search_term":"parser bug"}"#, "parser bug"),
            // Grok: read_file's target_file.
            (
                r#"{"target_file":"/repo/Cargo.toml","offset":1}"#,
                "/repo/Cargo.toml",
            ),
            // Amp: Bash's cmd, glob's filePattern, a patch's first file, the oracle's task.
            (r#"{"cmd":"make check","cwd":"/repo"}"#, "make check"),
            (r#"{"filePattern":"**/*.go"}"#, "**/*.go"),
            (
                r#"{"patchText":"*** Begin Patch\n*** Add File: docs/new.md\n+hello\n*** End Patch"}"#,
                "docs/new.md",
            ),
            (
                r#"{"task":"Review the parser","files":["a.rs"]}"#,
                "Review the parser",
            ),
            // Antigravity: run_command's summary, else its command; a file's Path.
            (
                r#"{"CommandLine":"cargo test","toolSummary":"Run the tests"}"#,
                "Run the tests",
            ),
            (
                r#"{"CommandLine":"ls -la","WaitMsBeforeAsync":5000}"#,
                "ls -la",
            ),
            (r#"{"Path":"/repo/hi.txt","Content":"hi"}"#, "/repo/hi.txt"),
            (
                r#"{"Prompt":"Run the tests","Role":"Runner"}"#,
                "Run the tests",
            ),
            // Pi and Kimi Code: a command, a path, a pattern.
            (r#"{"path":"@src/lib.rs"}"#, "@src/lib.rs"),
            (r#"{"pattern":"TODO"}"#, "TODO"),
            // A patch given whole (Codex), and input that isn't JSON.
            (
                "*** Begin Patch\n*** Delete File: old.txt\n*** End Patch",
                "old.txt",
            ),
            ("\n  ls -la\nmore", "ls -la"),
            // Strings only: a list without any says nothing.
            (r#"{"patterns":[1,2],"query":"rust"}"#, "rust"),
        ];
        for (input, subject) in cases {
            assert_eq!(tool_subject(input), subject, "{input}");
        }
    }

    #[test]
    fn replies_wrap_at_words_and_keep_their_line_breaks() {
        assert_eq!(
            wrap("The tests pass now.\n\n- fixed the parser", 12),
            ["The tests", "pass now.", "", "- fixed the", "parser"]
        );
        assert_eq!(wrap("abcdefghij", 4), ["abcd", "efgh", "ij"]);
        assert_eq!(wrap("", 10), Vec::<String>::new());
    }

    #[test]
    fn a_reply_whose_files_couldnt_be_fetched_says_so() {
        let mut reply = FeedReply {
            seq: 2,
            id: "R1".into(),
            entry: "E1".into(),
            thread: "E1".into(),
            machine: "lab-box".into(),
            session_id: "Z".into(),
            session_name: "parser".into(),
            folder: None,
            agent: "claude-code".into(),
            conversation_id: "c".into(),
            text: "See the screenshot.".into(),
            attachments: Vec::new(),
            from: None,
            status: ReplyStatus::Failed,
            failure: Some(ReplyFailure::AttachmentUnavailable),
            response: None,
            created_at: 1,
            status_at: 1,
        };
        assert_eq!(
            reply_state(&reply),
            "not sent: its files couldn't be fetched"
        );
        reply.failure = Some(ReplyFailure::NotTaken);
        assert_eq!(
            reply_state(&reply),
            "not taken: it may still be in the session's input box"
        );
        // A reason this build doesn't know is a failure without one.
        reply.failure = Some(ReplyFailure::Unknown);
        assert_eq!(reply_state(&reply), "not sent");
    }
}
