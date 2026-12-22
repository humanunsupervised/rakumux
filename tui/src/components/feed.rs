//! Catchup (`app/feed`) in the left column ([`draw_feed`]): one card per
//! session (the newest turn or open prompt), partitioned into `Unread` and
//! `Read` decks with inline reply (`r`), `Keep unread` (`u`), and `Read` (`d`)
//! actions, plus a horizontally and vertically centered empty state when all
//! caught up. Text is stripped of anything a terminal would act on before it's
//! drawn.

use rakumux_sensagent::feed::{
    FeedEntry, FeedReply, FeedStatus, OpenSubagent, ReplyFailure, ReplyStatus, SubagentState,
};
use ratatui::{
    layout::Rect,
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Block, BorderType, Borders, Paragraph, Wrap},
    Frame,
};
use session_core::api::{TranscriptMessage, TranscriptPart, TranscriptRole};

use super::format::{now_secs, relative_time, truncate};
use super::markdown;
use super::utils::get_spinner_char;
use crate::app::feed::{
    agent_name, plain, Card, CatchupFilter, EntryStatus, ThreadItem, TurnState,
};
use crate::app::types::AccountStatus;
use crate::app::{App, Hit};
use crate::layout::str_width;
use crate::theme;

/// Maximum width of a Catchup card on wide screens (centered in the pane).
const CARD_MAX_WIDTH: u16 = 96;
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

/// Center `text` inside `width` columns with spaces on both sides.
fn center_text(text: &str, width: usize) -> String {
    let trimmed = truncate(text, width);
    let w = str_width(&trimmed);
    let pad = width.saturating_sub(w);
    let left = pad / 2;
    let right = pad - left;
    format!("{}{trimmed}{}", " ".repeat(left), " ".repeat(right))
}

/// Draw a horizontally and vertically centered block of lines in `area`.
fn draw_centered_message(f: &mut Frame, area: Rect, lines: Vec<Line<'static>>) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let height = (lines.len() as u16).min(area.height);
    let y = area.y + area.height.saturating_sub(height) / 2;
    let rect = Rect {
        x: area.x,
        y,
        width: area.width,
        height,
    };
    f.render_widget(
        Paragraph::new(lines)
            .alignment(ratatui::layout::Alignment::Center)
            .wrap(Wrap { trim: true }),
        rect,
    );
}

/// Draw Catchup in `area`: segmented `Unread` / `Read` switcher and card counter
/// at the top, followed by either the centered empty state or the active Catchup
/// card (header, scrollable prompt + AI response, reply bar, Keep unread & Read CTAs).
pub fn draw_feed(f: &mut Frame, app: &App, area: Rect, hits: &mut Vec<(Rect, Hit)>) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let p = theme::palette();
    f.render_widget(
        Block::default().style(Style::default().bg(p.background)),
        area,
    );
    let focused = app.feed_has_keys();
    let muted = Style::default().fg(p.text_muted);
    let strong = Style::default()
        .fg(p.text_bright)
        .add_modifier(Modifier::BOLD);
    let key = Style::default()
        .fg(p.accent_primary)
        .add_modifier(Modifier::BOLD);

    let mut area = area;
    match status(app) {
        FeedStatus::SignedOut => {
            let lines = vec![
                Line::from(Span::styled("Sign in to see your catchup:", strong)),
                Line::from(vec![
                    Span::styled(",", key),
                    Span::styled(" Settings → Account", muted),
                ]),
            ];
            draw_centered_message(f, area, lines);
            return;
        }
        FeedStatus::Off => {
            draw_centered_message(
                f,
                area,
                vec![Line::from(Span::styled(
                    "Catchup isn't on for your account yet.",
                    strong,
                ))],
            );
            return;
        }
        FeedStatus::Loading if app.feed.total_latest_count() == 0 => {
            draw_centered_message(
                f,
                area,
                vec![Line::from(Span::styled(
                    format!("{} Loading catchup…", get_spinner_char()),
                    muted,
                ))],
            );
            return;
        }
        FeedStatus::Unavailable | FeedStatus::Unknown => {
            let notice = Rect { height: 1, ..area };
            f.render_widget(
                Paragraph::new(Line::from(Span::styled("can't reach rakumux.com", muted)))
                    .alignment(ratatui::layout::Alignment::Center),
                notice,
            );
            area.y = area.y.saturating_add(1);
            area.height = area.height.saturating_sub(1);
            if area.height == 0 {
                return;
            }
        }
        FeedStatus::Loading | FeedStatus::Ready => {}
    }

    // Center the deck column horizontally on very wide screens.
    let deck_w = area.width.min(CARD_MAX_WIDTH);
    let deck_x = area.x + area.width.saturating_sub(deck_w) / 2;
    let pad_x: u16 = if deck_w >= 24 { 2 } else { 1 };
    let content_x = deck_x + pad_x;
    let content_w = deck_w.saturating_sub(pad_x * 2);
    if content_w < 8 || area.height < 3 {
        return;
    }

    let filter = app.feed.filter();
    let unread_count = app.feed.unread_count();
    let read_count = app.feed.read_count();
    let cards = app.feed.cards();
    let selected = app
        .feed
        .selected_index()
        .unwrap_or(0)
        .min(cards.len().saturating_sub(1));

    // Top bar: [ Unread N ] [ Read M ] on left, < 1 / N > on right.
    let topbar = Rect {
        x: content_x,
        y: area.y,
        width: content_w,
        height: 1,
    };
    draw_catchup_topbar(
        f,
        topbar,
        filter,
        unread_count,
        read_count,
        selected,
        cards.len(),
        hits,
    );

    let gap = u16::from(area.height >= 8);
    let body_y = area.y + 1 + gap;
    let bottom_pad = u16::from(area.height >= 10);
    let body_h = area.bottom().saturating_sub(body_y + bottom_pad);
    if body_h == 0 {
        return;
    }
    let card_area = Rect {
        x: content_x,
        y: body_y,
        width: content_w,
        height: body_h,
    };

    if cards.is_empty() {
        draw_catchup_empty(
            f,
            card_area,
            filter,
            unread_count,
            read_count,
            app.feed.total_latest_count(),
            hits,
        );
        return;
    }

    draw_catchup_card(f, app, cards[selected], card_area, focused, hits);
}

#[allow(clippy::too_many_arguments)]
fn draw_catchup_topbar(
    f: &mut Frame,
    area: Rect,
    filter: CatchupFilter,
    unread_count: usize,
    read_count: usize,
    selected: usize,
    deck_len: usize,
    hits: &mut Vec<(Rect, Hit)>,
) {
    let p = theme::palette();
    let active_style = Style::default()
        .fg(p.text_bright)
        .bg(p.selection)
        .add_modifier(Modifier::BOLD);
    let inactive_style = Style::default().fg(p.text_muted).bg(p.surface);

    let unread_label = if unread_count > 0 {
        format!(" Unread {unread_count} ")
    } else {
        " Unread ".to_owned()
    };
    let read_label = if read_count > 0 {
        format!(" Read {read_count} ")
    } else {
        " Read ".to_owned()
    };

    let unread_w = str_width(&unread_label) as u16;
    let read_w = str_width(&read_label) as u16;

    let unread_rect = Rect {
        x: area.x,
        y: area.y,
        width: unread_w.min(area.width),
        height: 1,
    };
    if unread_rect.width > 0 {
        hits.push((unread_rect, Hit::FeedFilter(CatchupFilter::Unread)));
    }
    let read_x = area.x.saturating_add(unread_w + 1);
    let read_rect = Rect {
        x: read_x,
        y: area.y,
        width: read_w.min(area.right().saturating_sub(read_x)),
        height: 1,
    };
    if read_rect.width > 0 {
        hits.push((read_rect, Hit::FeedFilter(CatchupFilter::Read)));
    }

    let mut spans = vec![
        Span::styled(
            unread_label,
            if filter == CatchupFilter::Unread {
                active_style
            } else {
                inactive_style
            },
        ),
        Span::raw(" "),
        Span::styled(
            read_label,
            if filter == CatchupFilter::Read {
                active_style
            } else {
                inactive_style
            },
        ),
    ];

    let left_used = (unread_w + 1 + read_w) as usize;
    if deck_len > 0 {
        let counter = format!("{} / {}", selected + 1, deck_len);
        let nav_w = if deck_len > 1 {
            str_width(&counter) + 6 // "‹ " + counter + " ›"
        } else {
            str_width(&counter)
        };
        let room = (area.width as usize).saturating_sub(left_used);
        if room > nav_w {
            let pad = room - nav_w;
            spans.push(Span::raw(" ".repeat(pad)));
            let nav_x = area.x + (left_used + pad) as u16;
            if deck_len > 1 {
                let prev_style = if selected > 0 {
                    Style::default()
                        .fg(p.text_primary)
                        .add_modifier(Modifier::BOLD)
                } else {
                    Style::default().fg(p.text_muted)
                };
                let next_style = if selected + 1 < deck_len {
                    Style::default()
                        .fg(p.text_primary)
                        .add_modifier(Modifier::BOLD)
                } else {
                    Style::default().fg(p.text_muted)
                };
                hits.push((
                    Rect {
                        x: nav_x,
                        y: area.y,
                        width: 2,
                        height: 1,
                    },
                    Hit::FeedPrev,
                ));
                let next_x = nav_x + (nav_w - 2) as u16;
                hits.push((
                    Rect {
                        x: next_x,
                        y: area.y,
                        width: 2,
                        height: 1,
                    },
                    Hit::FeedNext,
                ));
                spans.push(Span::styled("‹ ", prev_style));
                spans.push(Span::styled(counter, Style::default().fg(p.text_muted)));
                spans.push(Span::styled(" ›", next_style));
            } else {
                spans.push(Span::styled(counter, Style::default().fg(p.text_muted)));
            }
        }
    }

    f.render_widget(Paragraph::new(Line::from(spans)), area);
}

fn draw_catchup_empty(
    f: &mut Frame,
    area: Rect,
    filter: CatchupFilter,
    unread_count: usize,
    read_count: usize,
    total_latest: usize,
    hits: &mut Vec<(Rect, Hit)>,
) {
    let p = theme::palette();
    let title = if total_latest == 0 {
        "No catchup items yet."
    } else if filter == CatchupFilter::Unread {
        "You're all caught up."
    } else {
        "No read items yet."
    };

    // All caught up: back to the list's Status tab (Enter), and the read cards.
    let mut buttons: Vec<(String, Hit, bool)> = Vec::new();
    if filter == CatchupFilter::Unread && total_latest > 0 {
        buttons.push((
            " Back to Status (⏎) ".to_string(),
            Hit::FeedBackToStatus,
            true,
        ));
    }
    if filter == CatchupFilter::Unread && read_count > 0 {
        buttons.push((
            format!(" View read ({read_count}) "),
            Hit::FeedFilter(CatchupFilter::Read),
            false,
        ));
    } else if filter == CatchupFilter::Read && unread_count > 0 {
        buttons.push((
            format!(" Back to unread ({unread_count}) "),
            Hit::FeedFilter(CatchupFilter::Unread),
            false,
        ));
    }
    // Side by side when they fit, else a row each.
    let side_by_side = buttons
        .iter()
        .map(|(label, ..)| str_width(label))
        .sum::<usize>()
        + 2 * buttons.len().saturating_sub(1)
        <= area.width as usize;
    let button_rows: u16 = match (buttons.len(), side_by_side) {
        (0, _) => 0,
        (_, true) => 1,
        (n, false) => n as u16,
    };

    let block_height: u16 = if button_rows > 0 { 2 + button_rows } else { 1 };
    let top_y = area.y + area.height.saturating_sub(block_height) / 2;

    let title_rect = Rect {
        x: area.x,
        y: top_y,
        width: area.width,
        height: 1,
    };
    f.render_widget(
        Paragraph::new(Line::from(Span::styled(
            truncate(title, area.width as usize),
            Style::default()
                .fg(p.text_bright)
                .add_modifier(Modifier::BOLD),
        )))
        .alignment(ratatui::layout::Alignment::Center),
        title_rect,
    );

    let draw_button = |f: &mut Frame,
                       hits: &mut Vec<(Rect, Hit)>,
                       rect: Rect,
                       label: &str,
                       hit: Hit,
                       primary: bool| {
        hits.push((rect, hit));
        let style = if primary {
            Style::default()
                .fg(p.background)
                .bg(p.accent_orange)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default()
                .fg(p.text_primary)
                .bg(p.surface)
                .add_modifier(Modifier::BOLD)
        };
        f.render_widget(
            Paragraph::new(Line::from(Span::styled(
                truncate(label, rect.width as usize),
                style,
            ))),
            rect,
        );
    };
    let first_y = top_y + 2;
    if side_by_side {
        if first_y < area.bottom() {
            let total = buttons
                .iter()
                .map(|(label, ..)| str_width(label))
                .sum::<usize>()
                + 2 * buttons.len().saturating_sub(1);
            let mut x = area.x + area.width.saturating_sub(total as u16) / 2;
            for (label, hit, primary) in buttons {
                let w = str_width(&label) as u16;
                let rect = Rect {
                    x,
                    y: first_y,
                    width: w,
                    height: 1,
                };
                draw_button(f, hits, rect, &label, hit, primary);
                x += w + 2;
            }
        }
    } else {
        for (row, (label, hit, primary)) in buttons.into_iter().enumerate() {
            let y = first_y + row as u16;
            if y >= area.bottom() {
                break;
            }
            let w = (str_width(&label) as u16).min(area.width);
            let rect = Rect {
                x: area.x + area.width.saturating_sub(w) / 2,
                y,
                width: w,
                height: 1,
            };
            draw_button(f, hits, rect, &label, hit, primary);
        }
    }
}

fn status_word(status: EntryStatus) -> &'static str {
    match status {
        EntryStatus::Working => "working…",
        EntryStatus::Sending => "sending…",
        EntryStatus::Done => "done",
        EntryStatus::ReplyWaiting => "sent",
        EntryStatus::ReplyTypedIn => "delivered",
        EntryStatus::Answered => "answered",
        EntryStatus::ReplyNotSent => "reply not sent",
    }
}

fn draw_catchup_card(
    f: &mut Frame,
    app: &App,
    card: Card,
    area: Rect,
    focused: bool,
    hits: &mut Vec<(Rect, Hit)>,
) {
    let p = theme::palette();
    let border_color = if focused {
        p.accent_primary
    } else {
        p.border_dim
    };
    let card_block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(border_color))
        .style(Style::default().bg(p.background));
    let raw_inner = card_block.inner(area);
    f.render_widget(card_block, area);

    if raw_inner.width < 4 || raw_inner.height < 4 {
        return;
    }
    let inset: u16 = if raw_inner.width >= 16 { 1 } else { 0 };
    let inner = Rect {
        x: raw_inner.x + inset,
        y: raw_inner.y,
        width: raw_inner.width.saturating_sub(inset * 2),
        height: raw_inner.height,
    };
    let width = inner.width as usize;
    let now = now_secs();
    let muted = Style::default().fg(p.text_muted);
    let rule = Line::from(Span::styled(
        "─".repeat(width),
        Style::default().fg(p.border_dim),
    ));

    // --- Header (2 lines + divider) ---
    let header_h: u16 = if inner.height >= 9 { 3 } else { 2 };
    let header_click = Rect {
        x: inner.x,
        y: inner.y,
        width: inner.width,
        height: header_h.min(2),
    };
    hits.push((header_click, Hit::FeedOpenSession));

    let stamp = card_stamp(card_time(card, now), now, width < 38);
    let stamp_w = str_width(&stamp);
    let name_room = width.saturating_sub(stamp_w + 2);
    let name_style = Style::default()
        .fg(p.text_bright)
        .add_modifier(Modifier::BOLD);
    let mut row0 = card_name(app, card, name_room, name_style);
    let used0 = spans_width(&row0);
    let gap0 = width.saturating_sub(used0 + stamp_w);
    row0.push(Span::raw(" ".repeat(gap0)));
    row0.push(Span::styled(stamp, muted));

    let status = |entry_status| {
        let (mark, style) = status_mark(entry_status);
        (format!("{mark} {}", status_word(entry_status)), style)
    };
    let (status_text, mark_style) = match card {
        Card::Entry(entry) => status(app.feed.status_of(entry)),
        Card::Open(_) => status(EntryStatus::Working),
        Card::Request(_) => (
            "Waiting for you".to_owned(),
            Style::default().fg(p.accent_orange),
        ),
    };
    let status_w = str_width(&status_text);
    let mut meta = card_meta(app, card);
    if card.machine() != app.feed.machine() && !card.machine().is_empty() {
        if !meta.is_empty() {
            meta.push_str(" · ");
        }
        meta.push_str(&plain(card.machine()));
    }
    let meta_room = width.saturating_sub(status_w + 2);
    let meta_shown = truncate(&meta, meta_room);
    let gap1 = width.saturating_sub(str_width(&meta_shown) + status_w);
    let row1 = vec![
        Span::styled(meta_shown, muted),
        Span::raw(" ".repeat(gap1)),
        Span::styled(status_text, mark_style),
    ];

    let mut header_lines = vec![Line::from(row0), Line::from(row1)];
    if header_h == 3 {
        header_lines.push(rule.clone());
    }
    f.render_widget(
        Paragraph::new(header_lines),
        Rect {
            height: header_h,
            ..inner
        },
    );

    // --- Footer (rule + reply bar + [optional spacer] + Keep unread / Read CTAs) ---
    let footer_gap: u16 = u16::from(inner.height >= 14);
    let footer_h: u16 = 3 + footer_gap; // rule (1) + reply (1) + gap (0|1) + ctas (1)
    let footer_y = inner.bottom().saturating_sub(footer_h);
    if footer_y > inner.y + header_h {
        // Rule
        f.render_widget(
            Paragraph::new(rule),
            Rect {
                x: inner.x,
                y: footer_y,
                width: inner.width,
                height: 1,
            },
        );

        // Reply input bar (clickable -> Hit::FeedReply)
        let reply_y = footer_y + 1;
        let reply_rect = Rect {
            x: inner.x,
            y: reply_y,
            width: inner.width,
            height: 1,
        };
        if matches!(card, Card::Request(_)) {
            hits.push((reply_rect, Hit::FeedOpenSession));
            let label = if width >= 20 {
                "Open session (Enter)"
            } else {
                "Open session"
            };
            f.render_widget(
                Paragraph::new(center_text(label, width)).style(
                    Style::default()
                        .fg(p.background)
                        .bg(p.accent_orange)
                        .add_modifier(Modifier::BOLD),
                ),
                reply_rect,
            );
        } else {
            let can_reply = app.feed.reply_to(card).is_some();
            hits.push((reply_rect, Hit::FeedReply));
            let send_pill = " ↑ ";
            let send_w = str_width(send_pill);
            let placeholder_room = width.saturating_sub(send_w);
            let placeholder = if placeholder_room >= 28 {
                " Reply to this message… (r)"
            } else {
                " Reply… (r)"
            };
            let shown_ph = truncate(placeholder, placeholder_room);
            let ph_pad = placeholder_room.saturating_sub(str_width(&shown_ph));
            let send_style = if can_reply {
                Style::default()
                    .fg(p.background)
                    .bg(p.accent_orange)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(p.text_muted).bg(p.surface)
            };
            f.render_widget(
                Paragraph::new(Line::from(vec![
                    Span::styled(
                        format!("{shown_ph}{}", " ".repeat(ph_pad)),
                        Style::default().fg(p.text_muted).bg(p.surface),
                    ),
                    Span::styled(send_pill, send_style),
                ])),
                reply_rect,
            );
        }

        // Two CTAs underneath: bottom-left Keep unread, bottom-right Read
        let cta_y = reply_y + 1 + footer_gap;
        let is_read = app.feed.is_read(card);
        let left_w = width.saturating_sub(1) / 2;
        let right_w = width.saturating_sub(1 + left_w);

        let keep_label = if left_w >= 17 {
            "Keep unread (u)"
        } else {
            "Keep unread"
        };
        let read_label = if is_read {
            "Read ✓"
        } else if right_w >= 10 {
            "Read (d)"
        } else {
            "Read"
        };

        let left_rect = Rect {
            x: inner.x,
            y: cta_y,
            width: left_w as u16,
            height: 1,
        };
        let right_rect = Rect {
            x: inner.x + left_w as u16 + 1,
            y: cta_y,
            width: right_w as u16,
            height: 1,
        };
        if left_rect.width > 0 {
            hits.push((left_rect, Hit::FeedKeepUnread));
            f.render_widget(
                Paragraph::new(Line::from(Span::styled(
                    center_text(keep_label, left_w),
                    Style::default()
                        .fg(p.text_primary)
                        .bg(p.surface)
                        .add_modifier(Modifier::BOLD),
                ))),
                left_rect,
            );
        }
        if right_rect.width > 0 {
            hits.push((right_rect, Hit::FeedMarkRead));
            let read_style = if is_read {
                Style::default().fg(p.text_muted).bg(p.surface)
            } else {
                Style::default()
                    .fg(p.background)
                    .bg(p.accent_orange)
                    .add_modifier(Modifier::BOLD)
            };
            f.render_widget(
                Paragraph::new(Line::from(Span::styled(
                    center_text(read_label, right_w),
                    read_style,
                ))),
                right_rect,
            );
        }
    }

    // --- Scrollable Card Body (PROMPT + AI response + thread) ---
    let body_y = inner.y + header_h;
    let body_h = footer_y.saturating_sub(body_y);
    if body_h == 0 {
        return;
    }
    let body_rect = Rect {
        x: inner.x,
        y: body_y,
        width: inner.width,
        height: body_h,
    };

    let mut body_lines: Vec<Line<'static>> = Vec::new();
    if let Some(prompt) = card.prompt() {
        let prompt_text = plain(&prompt.text);
        if !prompt_text.trim().is_empty() {
            body_lines.push(Line::from(Span::styled(
                "PROMPT",
                Style::default()
                    .fg(p.text_muted)
                    .add_modifier(Modifier::BOLD),
            )));
            body_lines.extend(prompt_bar(&prompt_text, width, None, false));
            body_lines.push(Line::default());
        }
    }

    match card {
        Card::Request(request) => {
            // Requests start with the question, even when the detail is a long plan.
            body_lines.extend(wrap(&request.question, width).into_iter().map(|line| {
                Line::from(Span::styled(
                    line,
                    Style::default()
                        .fg(p.text_bright)
                        .add_modifier(Modifier::BOLD),
                ))
            }));
            if let Some(detail) = &request.detail {
                body_lines.push(Line::default());
                body_lines.extend(
                    wrap(detail, width)
                        .into_iter()
                        .map(|line| Line::from(Span::styled(line, muted))),
                );
            }
        }
        Card::Open(open) => {
            body_lines.push(working_line());
            body_lines.extend(subagent_lines(&open.subagents, width, now_ms()));
        }
        Card::Entry(entry) => {
            let answer_lines = match app.feed.turn(&entry.id) {
                Some(TurnState::Ready { messages, next }) if !messages.is_empty() => {
                    let mut lines = turn_lines(messages, width);
                    if next.is_some() {
                        lines.push(Line::from(Span::styled(
                            format!("{} more of the turn…", get_spinner_char()),
                            muted,
                        )));
                    }
                    lines
                }
                _ => markdown::render(&entry.text, width, Style::default().fg(p.text_primary)),
            };
            body_lines.extend(answer_lines);
            body_lines.extend(thread_lines(app, entry, width));
        }
    }

    let total = body_lines.len();
    let room = body_h as usize;
    let max_scroll = total.saturating_sub(room);
    app.feed.set_max_scroll(max_scroll);
    let from_bottom = app.feed.scroll.min(max_scroll);
    let scroll = max_scroll.saturating_sub(from_bottom);
    let visible: Vec<Line<'static>> = body_lines.into_iter().skip(scroll).take(room).collect();
    f.render_widget(Paragraph::new(visible), body_rect);

    let track = Rect {
        x: raw_inner.x,
        y: body_y,
        width: raw_inner.width,
        height: body_h,
    };
    draw_scrollbar(f, track, scroll, room, total, focused);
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
        Card::Request(request) => request.at,
    }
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

/// Now, in Unix milliseconds.
fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| {
            i64::try_from(since.as_millis()).unwrap_or(i64::MAX)
        })
}

/// A span of time, short: `8s`, `1m 12s`, `2h 5m`.
fn short_duration(ms: i64) -> String {
    let seconds = ms.max(0) / 1_000;
    match seconds {
        0..60 => format!("{seconds}s"),
        60..3_600 => format!("{}m {}s", seconds / 60, seconds % 60),
        _ => format!("{}h {}m", seconds / 3_600, seconds / 60 % 60),
    }
}

/// Under "agent is working on a reply": the subagents its turn started, a
/// line each, a spinner while it runs (✓ done, ✕ failed, · gone quiet), its
/// label and how long it has taken at the right.
fn subagent_lines(subagents: &[OpenSubagent], width: usize, now_ms: i64) -> Vec<Line<'static>> {
    let p = theme::palette();
    subagents
        .iter()
        .map(|subagent| {
            let (state, took) = subagent.state(now_ms);
            let (mark, color) = match state {
                SubagentState::Running => (get_spinner_char().to_string(), p.accent_primary),
                SubagentState::Done => ("✓".to_string(), p.accent_green),
                SubagentState::Failed => ("✕".to_string(), p.accent_pink),
                SubagentState::Quiet => ("·".to_string(), p.text_muted),
            };
            let time = took.map(short_duration).unwrap_or_default();
            let label = plain(subagent.label.as_deref().unwrap_or("Subagent"));
            // `  ⠋ label … 1m 12s`: two columns in, the time at the right.
            let room = width.saturating_sub(4 + str_width(&time) + usize::from(!time.is_empty()));
            let label = truncate(&label, room);
            let gap = room.saturating_sub(str_width(&label)) + usize::from(!time.is_empty());
            let label_style = if state == SubagentState::Quiet {
                Style::default().fg(p.text_muted)
            } else {
                Style::default().fg(p.text_primary)
            };
            Line::from(vec![
                Span::raw("  "),
                Span::styled(format!("{mark} "), Style::default().fg(color)),
                Span::styled(label, label_style),
                Span::raw(" ".repeat(gap)),
                Span::styled(time, Style::default().fg(p.text_muted)),
            ])
        })
        .collect()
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
