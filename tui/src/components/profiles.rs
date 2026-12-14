//! First-run profile and Settings editor.

use ratatui::{
    layout::Rect,
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Paragraph, Wrap},
    Frame,
};

use super::dialogs::{dialog_frame, draw_keys, error_line, key_rows, text_rows};
use super::utils::{draw_text_input, get_spinner_char};
use crate::app::{
    profiles::{Page, Wizard},
    TextInput,
};
use crate::sprites::provision::Kind;
use crate::theme::palette;

fn width(area: Rect) -> u16 {
    area.width.saturating_sub(2).min(74)
}

/// Editor movement and drawing use the same wrapped line width.
pub(crate) fn columns(area: Rect) -> usize {
    usize::from(width(area).saturating_sub(4).max(1))
}

/// Keep the cursor visible as long lists, reviews and YAML drafts scroll.
fn start(at: usize, total: usize, height: u16) -> usize {
    at.saturating_sub(usize::from(height) / 2)
        .min(total.saturating_sub(usize::from(height)))
}

pub fn draw(f: &mut Frame, area: Rect, wizard: &Wizard) {
    if area.width < 8 || area.height < 5 {
        return;
    }
    let p = palette();
    let width = width(area);
    let draft = &wizard.draft;
    let next = format!("Approve v{}", draft.next_revision());
    let file = format!("profiles/{}.yaml", draft.file);
    let mut title = String::new();
    let mut lines = Vec::<String>::new();
    let mut menu = false;
    let mut keys: Vec<(&str, &str)> = match &wizard.page {
        Page::Invite => {
            title.push_str("Set up your first Sprite");
            menu = true;
            lines.push(if draft.exists() {
                "Resume profile draft".into()
            } else {
                "Create a dev machine profile".into()
            });
            lines.push("Continue without a profile".into());
            vec![("↑↓", "Choose"), ("Enter", "Continue"), ("Esc", "Back")]
        }
        Page::Source => {
            title.push_str(if wizard.blank_option() {
                "Choose a starting point"
            } else {
                "Compare with machine"
            });
            menu = true;
            lines.push("This machine".into());
            if let Some(name) = &wizard.sprite {
                lines.push(format!("Sprite · {name}"));
            }
            if wizard.blank_option() {
                lines.push("Start blank".into());
                vec![("Enter", "Select"), ("p", "Profiles"), ("Esc", "Back")]
            } else {
                vec![("Enter", "Select"), ("Esc", "Back")]
            }
        }
        Page::Scanning(_) => {
            title.push_str("Compare with machine");
            lines.push(format!("{} Checking installed tools…", get_spinner_char()));
            vec![("Esc", "Back")]
        }
        Page::Suggestions(rows) => {
            title.push_str("Suggested changes");
            menu = true;
            for (item, checked) in rows {
                let kind = match item.kind {
                    Kind::Agent => "Agent",
                    Kind::Tool => "Tool",
                    Kind::Runtime => "Runtime",
                };
                lines.push(format!(
                    "[{}] {kind:<8} {} {}",
                    if *checked { "x" } else { " " },
                    item.name,
                    item.version.as_deref().unwrap_or_default()
                ));
            }
            vec![
                ("Space", "Select"),
                ("Enter", "Add to draft"),
                ("Esc", "Back"),
            ]
        }
        Page::Customize => {
            title.push_str("Customize profile");
            if let Some(active) = &draft.active {
                title.push_str(&format!(
                    " · Active {} v{}",
                    active.profile.name, active.revision
                ));
            }
            lines.extend(draft.text.lines().map(str::to_owned));
            vec![
                ("Enter", "Review"),
                ("e", "Edit YAML"),
                ("a", "Add"),
                ("c", "Compare"),
                ("p", "Save & switch"),
                ("s", "Save draft"),
                ("Esc", "Back"),
            ]
        }
        Page::Add(_) => {
            title.push_str("Add manually");
            lines.push("tool gh  ·  agent codex  ·  runtime node 24".into());
            vec![("Enter", "Add to draft"), ("Esc", "Back")]
        }
        Page::Edit(_) => {
            title.push_str(&format!("Edit YAML · {file}"));
            vec![("Ctrl-s", "Save draft"), ("Esc", "Cancel edits")]
        }
        Page::Review(rows) => {
            title.push_str("Review profile");
            lines.clone_from(rows);
            vec![("y", &next), ("s", "Save draft"), ("Esc", "Back")]
        }
        Page::Files(files) => {
            title.push_str("Dev machine profiles");
            menu = true;
            lines.extend(files.iter().map(|name| format!("{name}.yaml")));
            lines.push("+ New profile".into());
            vec![("Enter", "Select draft"), ("Esc", "Back")]
        }
        Page::New(_) => {
            title.push_str("New profile");
            vec![("Enter", "Create draft"), ("Esc", "Back")]
        }
    };
    let error = wizard.error.as_ref().map(|e| error_line(e));
    let error_height = error
        .as_ref()
        .map_or(0, |l| text_rows(std::slice::from_ref(l), width - 4).min(3));
    let cols = columns(area).saturating_sub(if menu { 2 } else { 0 });
    let rows = lines
        .iter()
        .map(|line| TextInput::new(line).rows(cols).len())
        .sum::<usize>();
    let body_height = match wizard.page {
        Page::Edit(_) => 14,
        Page::Add(_) => rows.min(3) as u16 + 3,
        Page::New(_) => 3,
        Page::Customize => (rows + 1).clamp(4, 14) as u16,
        _ => rows.clamp(2, 14) as u16,
    };
    if rows > 14 && matches!(wizard.page, Page::Customize | Page::Review(_)) {
        keys.push(("↑↓", "Scroll"));
    }
    let height = (body_height + key_rows(&keys, width) + error_height + 4).min(area.height);
    let popup = Rect::new(
        area.x + (area.width - width) / 2,
        area.y + (area.height - height) / 2,
        width,
        height,
    );
    let inner = dialog_frame(f, popup, &title, p.accent_primary);
    let mut body = draw_keys(f, inner, &keys);
    if body.height == 0 {
        return;
    }
    body.x += 1;
    body.width -= 2;
    if body.height > body_height + error_height {
        body.y += 1;
        body.height -= 1;
    }
    if let Some(line) = error {
        let rows = error_height.min(body.height);
        body.height -= rows;
        f.render_widget(
            Paragraph::new(line).wrap(Wrap { trim: true }),
            Rect {
                y: body.bottom(),
                height: rows,
                ..body
            },
        );
    }
    if body.height == 0 {
        return;
    }
    if body.height > body_height {
        body.height -= 1;
    }
    if matches!(wizard.page, Page::Customize) && body.height > 2 {
        f.render_widget(
            Paragraph::new(file).style(Style::default().fg(p.text_muted)),
            body,
        );
        body.y += 1;
        body.height -= 1;
    }
    match &wizard.page {
        Page::Add(input) | Page::New(input) => {
            let add = matches!(wizard.page, Page::Add(_));
            if add && body.height > 3 {
                let hints = Line::from(lines.remove(0));
                let count =
                    text_rows(std::slice::from_ref(&hints), body.width).min(body.height - 3);
                f.render_widget(
                    Paragraph::new(hints)
                        .wrap(Wrap { trim: true })
                        .style(Style::default().fg(p.text_muted)),
                    body,
                );
                body.y += count;
                body.height -= count;
            }
            body.height = body.height.min(3);
            draw_text_input(
                f,
                body,
                if add { "Requirement" } else { "Name" },
                input,
                "",
                true,
                false,
            );
        }
        Page::Edit(input) => {
            let cols = columns(area);
            let rows = input.rows(cols);
            let (row, col) = input.cursor_at(cols);
            let first = start(row, rows.len(), body.height);
            let shown = rows
                .into_iter()
                .skip(first)
                .take(usize::from(body.height))
                .map(|r| Line::from(&input.value()[r]))
                .collect::<Vec<_>>();
            f.render_widget(
                Paragraph::new(shown).style(Style::default().fg(p.text_primary)),
                body,
            );
            f.set_cursor(body.x + col as u16, body.y + (row - first) as u16);
        }
        _ => {
            let mut output = Vec::new();
            let mut at = 0;
            for (i, text) in lines.into_iter().enumerate() {
                if i == wizard.row {
                    at = output.len();
                }
                let selected = menu && i == wizard.row;
                let style = if selected {
                    Style::default()
                        .fg(p.text_bright)
                        .bg(p.selection)
                        .add_modifier(Modifier::BOLD)
                } else if matches!(wizard.page, Page::Review(_)) && text.starts_with('+') {
                    Style::default().fg(p.accent_green)
                } else if matches!(wizard.page, Page::Review(_)) && text.starts_with('−') {
                    Style::default().fg(p.accent_pink)
                } else {
                    Style::default().fg(p.text_primary)
                };
                let row = TextInput::new(text);
                for (line, r) in row.rows(cols).into_iter().enumerate() {
                    let mark = if !menu {
                        ""
                    } else if selected && line == 0 {
                        "› "
                    } else {
                        "  "
                    };
                    output.push(Line::from(Span::styled(
                        format!("{mark}{}", &row.value()[r]),
                        style,
                    )));
                }
            }
            let first = start(at, output.len(), body.height);
            f.render_widget(
                Paragraph::new(output).scroll((first.min(usize::from(u16::MAX)) as u16, 0)),
                body,
            );
        }
    }
}
