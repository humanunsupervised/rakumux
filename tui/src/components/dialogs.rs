//! Modal dialogs: confirmations, rename, daemon restart consent, the
//! Settings modal's dialogs (AI provider keys and models), upgrade, account
//! sign-in.

use ratatui::{
    layout::{Alignment, Constraint, Direction, Layout, Rect},
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Clear, List, ListItem, Paragraph, Wrap},
    Frame,
};

use crate::app::types::{
    AuthCodeDialog, AuthEmailDialog, ConfirmAction, ConfirmDialog, DaemonRestartDialog,
    FeedReplyDialog, RenameDialog, UpgradeDialog,
};
use crate::components::utils::{
    draw_text_input, get_spinner_char, popup_area_fixed_height, popup_width, wrapped_rows,
};
use crate::theme;

fn palette() -> &'static theme::Palette {
    theme::palette()
}

/// A cleared popup with a titled border; returns the inner area.
pub(crate) fn dialog_frame(
    f: &mut Frame,
    popup: Rect,
    title: &str,
    accent: ratatui::style::Color,
) -> Rect {
    f.render_widget(Clear, popup);
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(accent))
        .title(Span::styled(
            format!(" {title} "),
            Style::default().fg(accent).add_modifier(Modifier::BOLD),
        ))
        .style(palette().base());
    let inner = block.inner(popup);
    f.render_widget(block, popup);
    inner
}

/// A dialog's padding inside its border on a screen of `area`: two columns
/// on either side and a row above and below, without the columns on a
/// phone (under [`crate::layout::PHONE_BELOW`] columns) or the rows on a
/// screen under 20 rows, where they'd cost content.
pub(crate) fn padding(area: Rect) -> (u16, u16) {
    let x = if area.width >= crate::layout::PHONE_BELOW {
        2
    } else {
        0
    };
    let y = u16::from(area.height >= 20);
    (x, y)
}

/// `inner` less `x` columns on either side and `y` rows above and below, when
/// it has room for that and a few rows and columns of its own; else `inner`.
pub(crate) fn padded(inner: Rect, x: u16, y: u16) -> Rect {
    if inner.width < 2 * x + 10 || inner.height < 2 * y + 2 {
        return inner;
    }
    Rect {
        x: inner.x + x,
        y: inner.y + y,
        width: inner.width - 2 * x,
        height: inner.height - 2 * y,
    }
}

/// `[key] action • [key] action` help line.
fn key_help(pairs: &[(&str, &str)]) -> Line<'static> {
    let mut spans = Vec::new();
    for (i, (key, action)) in pairs.iter().enumerate() {
        if i > 0 {
            spans.push(Span::styled(
                " • ",
                Style::default().fg(palette().text_muted),
            ));
        }
        spans.push(Span::styled(
            format!("[{key}]"),
            Style::default()
                .fg(palette().accent_primary)
                .add_modifier(Modifier::BOLD),
        ));
        spans.push(Span::styled(
            format!(" {action}"),
            Style::default().fg(palette().text_muted),
        ));
    }
    Line::from(spans)
}

/// [`key_help`] on as many lines as it needs to fit `width` columns (a
/// phone), never splitting a key from its action.
fn key_help_lines(pairs: &[(&str, &str)], width: u16) -> Vec<Line<'static>> {
    let mut lines: Vec<Line<'static>> = Vec::new();
    let mut current: Vec<(&str, &str)> = Vec::new();
    for pair in pairs {
        current.push(*pair);
        if current.len() > 1 && key_help(&current).width() > usize::from(width) {
            current.pop();
            lines.push(key_help(&current));
            current = vec![*pair];
        }
    }
    if !current.is_empty() || lines.is_empty() {
        lines.push(key_help(&current));
    }
    lines
}

/// Rows [`key_help_lines`] takes in a dialog `popup_width` columns wide.
pub(crate) fn key_rows(pairs: &[(&str, &str)], popup_width: u16) -> u16 {
    let lines = key_help_lines(pairs, popup_width.saturating_sub(2)).len();
    u16::try_from(lines).unwrap_or(1)
}

/// Draw the keys centred at the bottom of `inner`, on as many lines as
/// they need; returns the rows above them.
pub(crate) fn draw_keys(f: &mut Frame, inner: Rect, pairs: &[(&str, &str)]) -> Rect {
    let lines = key_help_lines(pairs, inner.width);
    let rows = u16::try_from(lines.len()).unwrap_or(1).min(inner.height);
    f.render_widget(
        Paragraph::new(lines).alignment(Alignment::Center),
        Rect {
            y: inner.bottom() - rows,
            height: rows,
            ..inner
        },
    );
    Rect {
        height: inner.height - rows,
        ..inner
    }
}

/// The default is local even after a session on a Sprite.
pub fn draw_destination(
    f: &mut Frame,
    area: Rect,
    dialog: &crate::app::types::NewSessionDialog,
    hits: &mut Vec<(Rect, crate::app::Hit)>,
) {
    use crate::app::{types::Destination, Hit};
    let p = palette();
    let keys = [("↑↓", "Choose"), ("Enter", "Start"), ("Esc", "Cancel")];
    let width = area.width.saturating_sub(2).min(46);
    let height = (7 + key_rows(&keys, width)).min(area.height);
    let popup = Rect {
        x: area.x + (area.width - width) / 2,
        y: area.y + (area.height - height) / 2,
        width,
        height,
    };
    let inner = dialog_frame(f, popup, "New session", p.accent_primary);
    let body = if inner.height >= 2 + key_rows(&keys, width) {
        draw_keys(f, inner, &keys)
    } else {
        inner
    };
    let start = body.y + body.height.saturating_sub(2) / 2;
    for (index, (place, label)) in [
        (Destination::Local, "This machine"),
        (Destination::Sprite, "Sprite"),
    ]
    .into_iter()
    .enumerate()
    {
        let y = start + index as u16;
        if y >= body.bottom() {
            break;
        }
        let row = Rect {
            y,
            height: 1,
            ..body
        };
        let (prefix, style) = if place == dialog.destination {
            (
                " › ",
                Style::default()
                    .fg(p.text_bright)
                    .bg(p.selection)
                    .add_modifier(Modifier::BOLD),
            )
        } else {
            ("   ", Style::default().fg(p.text_unselected))
        };
        f.render_widget(Paragraph::new(format!("{prefix}{label}")).style(style), row);
        hits.push((row, Hit::Destination(place)));
    }
    hits.push((popup, Hit::DestinationMenu));
}

/// Rows `lines` take word-wrapped to `width` columns.
pub(crate) fn text_rows(lines: &[Line], width: u16) -> u16 {
    let rows: usize = lines
        .iter()
        .map(|line| {
            let text: String = line.spans.iter().map(|s| s.content.as_ref()).collect();
            wrapped_rows(&text, usize::from(width))
        })
        .sum();
    u16::try_from(rows).unwrap_or(u16::MAX)
}

pub(crate) fn error_line(message: &str) -> Line<'static> {
    Line::from(Span::styled(
        format!("✕ {message}"),
        Style::default().fg(palette().accent_pink),
    ))
}

pub fn draw_confirm_dialog(f: &mut Frame, dialog: &ConfirmDialog, area: Rect) {
    let keys = match &dialog.action {
        ConfirmAction::RestartUi => [("y/Enter", "Restart"), ("n/Esc", "Cancel")],
        _ => [("y/Enter", "Yes"), ("n/Esc", "No")],
    };
    let width = popup_width(area.width, 60);
    let message = [Line::from(dialog.message.clone())];
    // The message, a blank row and the keys: 8 rows unless the message
    // wraps further on a narrow screen.
    let height =
        (text_rows(&message, width.saturating_sub(2)) + 1 + key_rows(&keys, width) + 2).max(8);
    let popup = popup_area_fixed_height(area, 60, height);
    let inner = dialog_frame(f, popup, &dialog.title, palette().accent_gold);
    let above = draw_keys(f, inner, &keys);
    f.render_widget(
        Paragraph::new(dialog.message.clone())
            .alignment(Alignment::Center)
            .wrap(Wrap { trim: true })
            .style(Style::default().fg(palette().text_primary)),
        above,
    );
}

pub fn draw_rename_dialog(f: &mut Frame, dialog: &RenameDialog, area: Rect) {
    let keys = [("Enter", "Rename"), ("Esc", "Cancel")];
    let height = 8 + key_rows(&keys, popup_width(area.width, 60));
    let popup = popup_area_fixed_height(area, 60, height);
    let inner = dialog_frame(f, popup, "Rename session", palette().accent_primary);
    let above = draw_keys(f, inner, &keys);
    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),
            Constraint::Length(3),
            Constraint::Length(1),
            Constraint::Min(0),
        ])
        .split(above);
    f.render_widget(
        Paragraph::new(Span::styled(
            format!(" Current: {}", dialog.current_name),
            Style::default().fg(palette().text_muted),
        )),
        rows[0],
    );
    draw_text_input(
        f,
        rows[1],
        "New name",
        &dialog.input,
        "Enter a new name",
        !dialog.busy,
        false,
    );
    let message = if dialog.busy {
        Line::from(Span::styled(
            format!(" {} Renaming…", get_spinner_char()),
            Style::default().fg(palette().accent_primary),
        ))
    } else if let Some(error) = &dialog.error_message {
        error_line(error)
    } else {
        Line::from("")
    };
    f.render_widget(Paragraph::new(message), rows[2]);
}

/// The reply box: what's answered and where the reply goes, then the field.
pub fn draw_feed_reply_dialog(f: &mut Frame, dialog: &FeedReplyDialog, area: Rect) {
    let keys = [("Enter", "Send"), ("Esc", "Cancel")];
    let width = popup_width(area.width, 72);
    let suggestion =
        if !dialog.busy && dialog.error_message.is_none() && dialog.input.value().is_empty() {
            dialog
                .suggestion
                .as_deref()
                .filter(|suggestion| !suggestion.is_empty())
        } else {
            None
        };
    let input_width = width.saturating_sub(4).max(1);
    let suggestion_rows = suggestion
        .map(|suggestion| wrapped_rows(suggestion, usize::from(input_width)))
        .unwrap_or(0);
    let input_height = u16::try_from(suggestion_rows)
        .unwrap_or(u16::MAX)
        .saturating_add(2)
        .max(3);
    let height = 6u16
        .saturating_add(input_height)
        .saturating_add(key_rows(&keys, width));
    let popup = popup_area_fixed_height(area, 72, height);
    let inner = dialog_frame(f, popup, "Reply", palette().accent_primary);
    let above = draw_keys(f, inner, &keys);
    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Length(input_height),
            Constraint::Length(1),
            Constraint::Min(0),
        ])
        .split(above);
    let room = rows[0].width.saturating_sub(1) as usize;
    let muted = Style::default().fg(palette().text_muted);
    let target = match &dialog.machine {
        None => format!(" Typed into {}", dialog.session_name),
        Some(machine) => format!(" Typed into {} on {machine}", dialog.session_name),
    };
    f.render_widget(
        Paragraph::new(Span::styled(
            crate::components::format::truncate(&target, room),
            muted,
        )),
        rows[0],
    );
    f.render_widget(
        Paragraph::new(Span::styled(
            crate::components::format::truncate(&format!(" ↳ {}", dialog.answering), room),
            muted,
        )),
        rows[1],
    );
    draw_text_input(
        f,
        rows[2],
        "Your reply",
        &dialog.input,
        if suggestion.is_some() {
            ""
        } else {
            "Write back to the agent"
        },
        !dialog.busy,
        false,
    );
    if let Some(suggestion) = suggestion {
        let suggestion_area = Rect {
            x: rows[2].x.saturating_add(1),
            y: rows[2].y.saturating_add(1),
            width: rows[2].width.saturating_sub(2),
            height: rows[2].height.saturating_sub(2),
        };
        f.render_widget(
            Paragraph::new(suggestion)
                .wrap(Wrap { trim: true })
                .style(muted),
            suggestion_area,
        );
    }
    let message = if dialog.busy {
        Line::from(Span::styled(
            format!(" {} Sending…", get_spinner_char()),
            Style::default().fg(palette().accent_primary),
        ))
    } else if let Some(error) = &dialog.error_message {
        error_line(error)
    } else if suggestion.is_some() {
        Line::from(Span::styled(
            "Press Space to accept this suggestion.",
            muted,
        ))
    } else {
        Line::from("")
    };
    f.render_widget(Paragraph::new(message), rows[3]);
}

/// `a`, `a or b`, `a, b or c`.
fn or_list(items: &[String]) -> String {
    match items {
        [] => String::new(),
        [only] => only.clone(),
        [rest @ .., last] => format!("{} or {last}", rest.join(", ")),
    }
}

pub fn draw_daemon_restart_dialog(f: &mut Frame, dialog: &DaemonRestartDialog, area: Rect) {
    let version = dialog
        .daemon_version
        .as_deref()
        .map(|v| format!(" (version {v})"))
        .unwrap_or_default();
    let outdated = !dialog.missing.is_empty();
    let mut lines = if dialog.requested {
        let consequence = if dialog.in_place {
            Span::styled(
                "Your sessions and their programs keep running, and every window reconnects.",
                Style::default().fg(palette().text_muted),
            )
        } else {
            Span::styled(
                "This server can't hand its sessions over, so restarting it ends every running \
                 session; Enter brings one back.",
                Style::default().fg(palette().accent_gold),
            )
        };
        vec![
            Line::from(format!(
                "Restart the Rakumux server{version} and its services with this build ({})?",
                crate::app::app_version()
            )),
            Line::from(""),
            Line::from(consequence),
        ]
    } else if outdated {
        let consequence = if dialog.in_place {
            Span::styled(
                "Your sessions keep running: the new server takes them over.",
                Style::default().fg(palette().text_muted),
            )
        } else {
            Span::styled(
                "This server can't hand its sessions over, so restarting it ends every running \
                 session; Enter brings one back. Not now keeps the server and your sessions as \
                 they are.",
                Style::default().fg(palette().accent_gold),
            )
        };
        vec![
            Line::from(format!(
                "The running Rakumux server{version} is from an older Rakumux, so it can't \
                 show {}. Restart it to get them.",
                or_list(&dialog.missing)
            )),
            Line::from(""),
            Line::from(consequence),
        ]
    } else {
        vec![
            Line::from(format!(
                "The running Rakumux server{version} speaks a different protocol than this \
                 version of Rakumux ({}).",
                crate::app::app_version()
            )),
            Line::from(""),
            Line::from(Span::styled(
                "Restarting it ends every running session; they show as dead and can be \
                 revived.",
                Style::default().fg(palette().accent_gold),
            )),
            Line::from(Span::styled(
                dialog.detail.clone(),
                Style::default().fg(palette().text_muted),
            )),
        ]
    };
    if dialog.restarting {
        let doing = if dialog.in_place {
            "Restarting the server…"
        } else {
            "Stopping the old server…"
        };
        lines.push(Line::from(Span::styled(
            format!("{} {doing}", get_spinner_char()),
            Style::default().fg(palette().accent_primary),
        )));
    } else if let Some(error) = &dialog.error {
        lines.push(error_line(error));
    }
    // Enter never ends sessions by accident; asked for, there's nothing to
    // quit over.
    let restart = if (outdated || dialog.requested) && !dialog.in_place {
        "y"
    } else {
        "y/Enter"
    };
    let mut keys = vec![(restart, "Restart"), ("n/Esc", "Not now")];
    if !dialog.requested {
        keys.push(("q", "Quit"));
    }
    // 12 rows, or what the text needs on a narrow screen.
    let width = popup_width(area.width, 70);
    let height = (text_rows(&lines, width.saturating_sub(2)) + key_rows(&keys, width) + 3).max(12);
    let popup = popup_area_fixed_height(area, 70, height);
    let inner = dialog_frame(
        f,
        popup,
        "Restart the Rakumux daemon?",
        palette().accent_gold,
    );
    let above = draw_keys(f, inner, &keys);
    f.render_widget(
        Paragraph::new(lines)
            .wrap(Wrap { trim: true })
            .style(Style::default().fg(palette().text_primary)),
        above,
    );
}

pub fn draw_upgrade_dialog(f: &mut Frame, dialog: &UpgradeDialog, area: Rect) {
    let p = palette();
    let keys: &[(&str, &str)] = if dialog.installing {
        &[]
    } else if dialog.checking {
        &[("Esc", "Cancel")]
    } else if dialog.update_available {
        &[("↑/↓", "Select"), ("Enter", "Confirm"), ("Esc", "Later")]
    } else {
        &[("Enter/Esc", "Close")]
    };
    let width = popup_width(area.width, 64);
    let content_width = usize::from(width.saturating_sub(2));
    let latest = dialog.latest_version.as_deref().unwrap_or("");
    // The modal a newer release opens: what it is and what's new.
    let headline = match (dialog.update_available, dialog.installed) {
        (true, true) => format!("Updated to {latest}"),
        (true, false) => format!("Rakumux {latest} is out"),
        _ => format!("Current version: {}", dialog.current_version),
    };
    let status_text = dialog
        .error_message
        .as_deref()
        .or(dialog.info_message.as_deref())
        .unwrap_or(if dialog.update_available {
            ""
        } else {
            "Checking for updates…"
        });
    let status_rows = if dialog.update_available && status_text.is_empty() && !dialog.installing {
        0
    } else {
        wrapped_rows(status_text, content_width).max(2) as u16
    };
    let policy = if dialog.installed {
        "Restarts Rakumux (this window, the server and its services) in place: your sessions keep running."
    } else {
        "Installs it, then restarts Rakumux in place: your sessions keep running."
    };
    let policy_rows = wrapped_rows(policy, content_width) as u16;
    let action_rows = if dialog.update_available { 3 } else { 0 };
    let notes: Vec<Line<'static>> = dialog
        .notes
        .as_deref()
        .filter(|_| dialog.update_available)
        .map(|notes| {
            crate::components::markdown::render(
                notes,
                content_width,
                Style::default().fg(p.text_primary),
            )
        })
        .unwrap_or_default();
    let fixed = 5 + key_rows(keys, width) + status_rows + policy_rows + action_rows;
    // What's new takes what the screen leaves, cut at its end.
    let room = area.height.saturating_sub(fixed + 3);
    let notes_rows = (notes.len() as u16).min(room);
    let height = fixed + notes_rows + u16::from(notes_rows > 0);
    let popup = popup_area_fixed_height(area, 64, height);
    let inner = dialog_frame(f, popup, "Update Rakumux", p.accent_primary);
    let above = draw_keys(f, inner, keys);
    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(2),
            Constraint::Length(notes_rows + u16::from(notes_rows > 0)),
            Constraint::Length(status_rows),
            Constraint::Length(policy_rows + 1),
            Constraint::Length(action_rows),
        ])
        .split(above);
    f.render_widget(
        Paragraph::new(headline).alignment(Alignment::Center).style(
            Style::default()
                .fg(p.text_primary)
                .add_modifier(if dialog.update_available {
                    Modifier::BOLD
                } else {
                    Modifier::empty()
                }),
        ),
        rows[0],
    );
    if notes_rows > 0 {
        f.render_widget(
            Paragraph::new(
                notes
                    .into_iter()
                    .take(notes_rows as usize)
                    .collect::<Vec<_>>(),
            ),
            rows[1],
        );
    }
    let rows = [rows[0], rows[2], rows[3], rows[4]];
    let status = if dialog.checking {
        Line::from(Span::styled(
            format!("{} Checking for updates...", get_spinner_char()),
            Style::default().fg(p.accent_primary),
        ))
    } else if dialog.installing {
        Line::from(Span::styled(
            format!("{} Installing update...", get_spinner_char()),
            Style::default().fg(p.accent_green),
        ))
    } else if let Some(error) = &dialog.error_message {
        error_line(error)
    } else if let Some(info) = &dialog.info_message {
        Line::from(Span::styled(
            format!("ℹ {info}"),
            Style::default().fg(p.accent_primary),
        ))
    } else {
        Line::from("")
    };
    f.render_widget(
        Paragraph::new(status)
            .alignment(Alignment::Center)
            .wrap(Wrap { trim: true }),
        rows[1],
    );
    f.render_widget(
        Paragraph::new(policy)
            .alignment(Alignment::Center)
            .wrap(Wrap { trim: true })
            .style(Style::default().fg(p.text_muted)),
        rows[2],
    );
    if dialog.update_available {
        let enabled = !(dialog.checking || dialog.installing);
        let choices = if dialog.installed {
            ["Restart now", "Later"]
        } else {
            ["Update now", "Later"]
        };
        let items: Vec<ListItem> = choices
            .iter()
            .enumerate()
            .map(|(i, label)| {
                let style = if !enabled {
                    Style::default().fg(p.text_muted)
                } else if i == dialog.selection {
                    Style::default()
                        .fg(p.accent_green)
                        .add_modifier(Modifier::BOLD)
                } else {
                    Style::default().fg(p.text_primary)
                };
                let marker = if enabled && i == dialog.selection {
                    "➤ "
                } else {
                    "  "
                };
                ListItem::new(Line::from(vec![
                    Span::raw(marker),
                    Span::styled(*label, style),
                ]))
            })
            .collect();
        f.render_widget(List::new(items), rows[3]);
    }
}

/// Fixed text of a one-field account dialog.
struct AuthInputText {
    title: &'static str,
    label: &'static str,
    placeholder: &'static str,
    hint: &'static str,
}

fn draw_auth_input(
    f: &mut Frame,
    area: Rect,
    text: AuthInputText,
    input: &crate::app::TextInput,
    error: Option<&String>,
) {
    let AuthInputText {
        title,
        label,
        placeholder,
        hint,
    } = text;
    let keys = [("Enter", "Continue"), ("Esc", "Cancel")];
    let height = 8 + key_rows(&keys, popup_width(area.width, 60));
    let popup = popup_area_fixed_height(area, 60, height);
    let inner = dialog_frame(f, popup, title, palette().accent_primary);
    let above = draw_keys(f, inner, &keys);
    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(3), Constraint::Min(1)])
        .split(above);
    draw_text_input(f, rows[0], label, input, placeholder, true, false);
    let message = match error {
        Some(error) => error_line(error),
        None => Line::from(Span::styled(
            hint.to_string(),
            Style::default().fg(palette().text_muted),
        )),
    };
    f.render_widget(Paragraph::new(message).wrap(Wrap { trim: true }), rows[1]);
}

pub fn draw_auth_email_dialog(f: &mut Frame, dialog: &AuthEmailDialog, area: Rect) {
    draw_auth_input(
        f,
        area,
        AuthInputText {
            title: "Sign in: Email",
            label: "Email",
            placeholder: "you@example.com",
            hint: "Press Enter to send a code to this email",
        },
        &dialog.input,
        dialog.error_message.as_ref(),
    );
}

pub fn draw_auth_code_dialog(f: &mut Frame, dialog: &AuthCodeDialog, area: Rect) {
    draw_auth_input(
        f,
        area,
        AuthInputText {
            title: "Enter verification code",
            label: "Code",
            placeholder: "6-digit code",
            hint: "Press Enter to verify and sign in",
        },
        &dialog.input,
        dialog.error_message.as_ref(),
    );
}
