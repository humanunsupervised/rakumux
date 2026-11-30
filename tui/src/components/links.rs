//! The footer's link dialogs (`crate::app::links`): Upgrade to Pro, with
//! what Pro adds, and Rakumux on GitHub; each shows its URL to copy.

use ratatui::{
    layout::Rect,
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Paragraph, Wrap},
    Frame,
};

use crate::app::links::LinkDialog;
use crate::components::dialogs::{dialog_frame, draw_keys, key_rows, padded, padding, text_rows};
use crate::components::utils::{popup_area_fixed_height, popup_width};
use crate::theme;

/// The dialog's lines: its points, then the URL.
pub fn lines(link: LinkDialog) -> Vec<Line<'static>> {
    let p = theme::palette();
    let mut lines: Vec<Line> = match link {
        LinkDialog::Upgrade => link
            .points()
            .iter()
            .map(|point| {
                Line::from(vec![
                    Span::styled("✓ ", Style::default().fg(p.accent_primary)),
                    Span::raw(*point),
                ])
            })
            .collect(),
        LinkDialog::GitHub => link
            .points()
            .iter()
            .map(|point| Line::from(*point))
            .collect(),
    };
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        link.url(),
        Style::default()
            .fg(p.accent_primary)
            .add_modifier(Modifier::BOLD | Modifier::UNDERLINED),
    )));
    lines
}

pub fn draw_link(f: &mut Frame, link: LinkDialog, area: Rect) {
    let p = theme::palette();
    let lines = lines(link);
    let keys = [("c", "Copy link"), ("Esc", "Close")];
    let (pad_x, pad_y) = padding(area);
    let width = popup_width(area.width, 50);
    let text_width = width.saturating_sub(2 + 2 * pad_x);
    let height = text_rows(&lines, text_width) + key_rows(&keys, width) + 3 + 2 * pad_y;
    let popup = popup_area_fixed_height(area, 50, height);
    let inner = padded(
        dialog_frame(f, popup, link.title(), p.accent_primary),
        pad_x,
        pad_y,
    );
    let above = draw_keys(f, inner, &keys);
    f.render_widget(
        Paragraph::new(lines)
            .wrap(Wrap { trim: false })
            .style(Style::default().fg(p.text_primary)),
        above,
    );
}
