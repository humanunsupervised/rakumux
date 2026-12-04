//! Ask-once opt-in dialog for anonymous usage statistics (`AppMode::UsageOffer`).

use ratatui::{
    layout::Rect,
    style::Style,
    text::{Line, Span},
    widgets::{Paragraph, Wrap},
    Frame,
};

use crate::components::dialogs::{dialog_frame, draw_keys, key_rows, text_rows};
use crate::components::utils::{popup_area_fixed_height, popup_width};
use crate::theme;

pub fn draw_usage_offer(f: &mut Frame, area: Rect) {
    let p = theme::palette();
    let muted = Style::default().fg(p.text_muted);
    let lines = vec![
        Line::from(
            "Sent: Rakumux version, OS/arch, install method, layout/screens, feature & action \
             names, daily session/folder/agent counts, and CLI subcommand counts (with a random \
             install id).",
        ),
        Line::from(""),
        Line::from(Span::styled(
            "Never sent: terminal output, prompts, commands, session names, folder names, file \
             paths, hostnames, or API keys.",
            muted,
        )),
        Line::from(""),
        Line::from(Span::styled(
            "Off until you say yes. Change any time in Settings or with `rakumux usage-stats \
             on|off|show`. Respects DO_NOT_TRACK=1.",
            muted,
        )),
    ];
    let keys = [("y/Enter", "Share anonymous stats"), ("n/Esc", "No thanks")];
    let width = popup_width(area.width, 58);
    let height = (text_rows(&lines, width.saturating_sub(2)) + key_rows(&keys, width) + 3).max(11);
    let popup = popup_area_fixed_height(area, 58, height);
    let inner = dialog_frame(
        f,
        popup,
        "Share anonymous usage statistics to help improve Rakumux?",
        p.accent_primary,
    );
    let above = draw_keys(f, inner, &keys);
    f.render_widget(
        Paragraph::new(lines)
            .wrap(Wrap { trim: true })
            .style(Style::default().fg(p.text_primary)),
        above,
    );
}
