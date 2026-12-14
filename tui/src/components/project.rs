//! Per-launch project settings. Never render a raw value or a pasted URL.

use ratatui::{
    layout::Rect,
    style::{Modifier, Style},
    text::Line,
    widgets::{Paragraph, Wrap},
    Frame,
};

use super::dialogs::{dialog_frame, draw_keys, error_line, key_rows, text_rows};
use super::utils::{popup_area_fixed_height, popup_width, wrapped_rows};
use crate::app::project::{Review, Row};
use crate::theme::palette;

fn label(review: &Review, row: Row) -> String {
    let mark = |selected| if selected { "[✓]" } else { "[ ]" };
    match row {
        Row::File(f) => {
            let file = &review.project.files[f];
            let count = file.keys.iter().filter(|key| key.selected).count();
            let check = if count == 0 || count == file.keys.len() {
                mark(count > 0)
            } else {
                "[–]"
            };
            let arrow = if file.expanded { "▾" } else { "▸" };
            format!(
                "{arrow} {check} {}  {count}/{}",
                file.path.display(),
                file.keys.len()
            )
        }
        Row::Key(f, k) => {
            let file = &review.project.files[f];
            let key = &file.keys[k];
            let path = if review.confirm {
                format!("{}  ", file.path.display())
            } else {
                String::new()
            };
            let endpoint = key
                .endpoint()
                .map(|url| format!("   {url}"))
                .unwrap_or_default();
            format!("  {} {path}{}{endpoint}", mark(key.selected), key.name)
        }
        Row::Service(i) => {
            let Some(compose) = &review.project.compose else {
                return String::new();
            };
            let service = &compose.services[i];
            format!(
                "  {} Start {} → {}   {}   {}",
                mark(service.selected),
                compose.path,
                service.name,
                service.image,
                service.ports.join(", ")
            )
        }
        Row::Warning(i) => format!("! {}", review.project.warnings[i]),
    }
}

pub(crate) fn draw(f: &mut Frame, area: Rect, review: &Review) {
    let p = palette();
    let rows = review.rows();
    let selected = rows.get(review.cursor).copied();
    let command = review.project.compose_command();
    let count = review.project.selected();
    let noun = if count == 1 { "key" } else { "keys" };
    let mut details = Vec::new();
    let title;
    let mut keys = vec![];
    if let Some(edit) = &review.edit {
        title = "Replace URL for this launch";
        let value = if edit.is_empty() {
            "Paste a full PostgreSQL or Redis URL".into()
        } else {
            format!("{} characters • hidden", edit.value().chars().count())
        };
        details.push(Line::from(value));
        keys.extend([("Enter", "Use URL"), ("Esc", "Cancel")]);
    } else if review.confirm {
        title = "Confirm Sprite setup";
        if count > 0 {
            details.push(Line::from(format!(
                "Send {count} {noun} · readable by other sessions on this Sprite."
            )));
            details.push(Line::from("Run to unpack. Existing files are kept."));
        }
        if let Some(command) = command {
            details.push(Line::from("Check the Sprite’s Compose file before running"));
            details.push(Line::styled(command, Style::default().fg(p.accent_green)));
        }
        if review.remember {
            details.push(Line::from("Save key names only. Confirm each launch."));
        }
        keys.extend([("y", "Confirm"), ("n", "Skip"), ("Esc", "Back")]);
    } else {
        title = "Project settings";
        let remember = if review.remember { "[✓]" } else { "[ ]" };
        details.push(Line::from(format!(
            "{count} {noun}   {remember} Remember selection"
        )));
        keys.extend([("↑↓", "Move"), ("←→", "Keys"), ("Space", "Toggle")]);
        if let Some(Row::Key(f, k)) = selected {
            if review.project.files[f].keys[k].editable() {
                keys.push(("e", "Edit URL"));
            }
        }
        keys.extend([
            ("r", "Remember"),
            ("Enter", "Continue"),
            ("n", "Skip"),
            ("Esc", "Cancel"),
        ]);
    }
    if let Some(Row::Key(f, k)) = selected {
        let key = &review.project.files[f].keys[k];
        if key.loopback() {
            details.push(Line::styled(
                "Loopback points to the Sprite or its container.",
                Style::default().fg(p.accent_orange),
            ));
        }
    }
    if let Some(message) = &review.error {
        details.push(error_line(message));
    }

    let width = popup_width(area.width, 75);
    let head = vec![Line::styled(
        format!(
            "This machine / {} → {} · {}",
            review.source, review.machine.name, review.profile
        ),
        Style::default()
            .fg(p.text_bright)
            .add_modifier(Modifier::BOLD),
    )];
    let inner_width = width.saturating_sub(2);
    let top = text_rows(&head, inner_width);
    let bottom = text_rows(&details, inner_width);
    let height = 4 + key_rows(&keys, width) + top + bottom + rows.len().clamp(3, 14) as u16;
    let popup = popup_area_fixed_height(area, 75, height);
    let inner = dialog_frame(f, popup, title, p.accent_primary);
    let body = draw_keys(f, inner, &keys);
    let wrap = Wrap { trim: true };
    f.render_widget(Paragraph::new(head).wrap(wrap), body);
    let footer_height = bottom.min(body.height.saturating_sub(top).saturating_sub(2));
    let footer = Rect {
        y: body.bottom() - footer_height,
        height: footer_height,
        ..body
    };
    f.render_widget(Paragraph::new(details).wrap(wrap), footer);
    // Reserve enough space for the current row's full path, endpoint or
    // image even when it wraps on a narrow screen.
    let mut y = body.y + top.min(body.height);
    let available = footer.y.saturating_sub(y);
    let focus = selected
        .map(|r| wrapped_rows(&label(review, r), usize::from(body.width)))
        .unwrap_or(1)
        .min(usize::from(available)) as u16;
    let start = review.cursor.saturating_sub(usize::from(available - focus));
    for (index, &row) in rows.iter().enumerate().skip(start) {
        if y >= footer.y {
            break;
        }
        let mut text = Paragraph::new(label(review, row));
        let height = if index == review.cursor {
            text = text
                .style(Style::default().fg(p.text_bright).bg(p.selection))
                .wrap(Wrap { trim: false });
            focus
        } else {
            let color = if matches!(row, Row::Warning(_)) {
                p.accent_orange
            } else {
                p.text_primary
            };
            text = text.style(Style::default().fg(color));
            1
        };
        f.render_widget(text, Rect { y, height, ..body });
        y += height;
    }
}
