//! The Sprite dialog (`AppMode::Sprite`): sets up your own Fly Sprite the
//! first time a session should run on it.

use ratatui::{
    layout::Rect,
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Paragraph, Wrap},
    Frame,
};

use crate::app::sprite::{Target, TOKEN_PAGE};
use crate::app::types::{SpriteDialog, SpriteState};
use crate::components::dialogs::{dialog_frame, draw_keys, error_line, key_rows, text_rows};
use crate::components::phone_access::qr_lines;
use crate::components::utils::{get_spinner_char, popup_area_fixed_height, popup_width};
use crate::qr::Qr;
use crate::sprites::{FeedSetUp, Step};
use crate::theme;

const STEPS: [Step; 5] = [
    Step::Create,
    Step::Install,
    Step::Start,
    Step::Connect,
    Step::Feed,
];

/// The ready card: the Sprite, what runs there and what's left to do in its
/// first session in a folder.
fn ready_lines(
    sprite: &str,
    tools: &[String],
    feed: &FeedSetUp,
    strong: Style,
    done: Style,
) -> Vec<Line<'static>> {
    let mut there = match feed {
        FeedSetUp::On => "Rakumux runs there, and its agents' replies reach your inbox.".to_owned(),
        FeedSetUp::Failed(error) => {
            format!("Rakumux runs there; its inbox couldn't be connected: {error}.")
        }
        FeedSetUp::SignedOut | FeedSetUp::Skipped => "Rakumux runs there.".to_owned(),
    };
    if let Some(names) = listed(tools) {
        let verb = if tools.len() == 1 { "is" } else { "are" };
        there.push_str(&format!(" {names} {verb} installed."));
    }
    let agents: Vec<String> = tools.iter().filter(|t| *t != "gh").cloned().collect();
    let mut steps = vec!["Review and run any suggested checkout command".to_owned()];
    if !agents.is_empty() {
        steps.push(format!("Sign in to your agent ({})", agents.join(", ")));
    }
    let mut lines = vec![
        Line::from(vec![
            Span::styled("✓ ", done),
            Span::styled(format!("{sprite} is ready"), strong),
        ]),
        Line::from(""),
        Line::from(there),
        Line::from(""),
        Line::from("In its first session in a folder:"),
    ];
    lines.extend(
        steps
            .into_iter()
            .enumerate()
            .map(|(i, step)| Line::from(format!(" {}  {step}", i + 1))),
    );
    lines
}

/// `a`, `a and b`, `a, b and c`.
fn listed(names: &[String]) -> Option<String> {
    match names {
        [] => None,
        [one] => Some(one.clone()),
        [rest @ .., last] => Some(format!("{} and {last}", rest.join(", "))),
    }
}

pub fn draw_sprite(f: &mut Frame, area: Rect, dialog: &SpriteDialog) {
    let p = theme::palette();
    let muted = Style::default().fg(p.text_muted);
    let strong = Style::default()
        .fg(p.text_bright)
        .add_modifier(Modifier::BOLD);
    let (mut lines, keys): (Vec<Line>, Vec<(&str, &str)>) = match &dialog.state {
        SpriteState::Found { source, .. } => (
            vec![
                Line::from("Set up your Fly Sprite for this session."),
                Line::from(""),
                Line::from(vec![
                    Span::raw("Set it up with the Sprites token from "),
                    Span::styled(source.to_string(), strong),
                    Span::raw("?"),
                ]),
            ],
            vec![
                ("y/Enter", "Set up"),
                ("n", "Another token"),
                ("Esc", "Cancel"),
            ],
        ),
        SpriteState::Paste { input, error } => {
            let mut lines = vec![
                Line::from("Set up your Fly Sprite for this session."),
                Line::from(""),
                Line::from(vec![
                    Span::raw("Sign up with Fly.io and make a token at "),
                    Span::styled(TOKEN_PAGE, strong),
                    Span::raw(", then paste it here."),
                ]),
                Line::from(""),
            ];
            let shown = if input.is_empty() {
                Span::styled("paste your token", muted)
            } else {
                Span::styled("•".repeat(input.value().chars().count().min(40)), strong)
            };
            lines.push(Line::from(vec![Span::raw("Token  "), shown]));
            if let Some(error) = error {
                lines.push(error_line(error));
            }
            (
                lines,
                vec![
                    ("Enter", "Set up"),
                    ("Ctrl-o", "Copy the link"),
                    ("Esc", "Cancel"),
                ],
            )
        }
        SpriteState::Working { step } => {
            let at = STEPS.iter().position(|s| s == step).unwrap_or(0);
            let lines = STEPS
                .iter()
                .enumerate()
                .map(|(i, s)| {
                    let (mark, style) = if i < at {
                        ("✓".to_string(), Style::default().fg(p.accent_green))
                    } else if i == at {
                        (get_spinner_char().to_string(), strong)
                    } else {
                        ("·".to_string(), muted)
                    };
                    Line::from(vec![
                        Span::styled(format!("{mark} "), style),
                        Span::styled(s.label(), style),
                    ])
                })
                .collect();
            (lines, Vec::new())
        }
        SpriteState::Failed { message } => (
            vec![
                Line::from(Span::styled("Setting up the Sprite failed.", strong)),
                Line::from(""),
                Line::from(message.clone()),
            ],
            vec![("r", "Try again"), ("Esc", "Close")],
        ),
        SpriteState::Ready {
            sprite,
            tools,
            feed,
        } => (
            ready_lines(
                sprite,
                tools,
                feed,
                strong,
                Style::default().fg(p.accent_green),
            ),
            vec![("Enter", "Open the session"), ("Esc", "Close")],
        ),
        SpriteState::Profile(wizard)=>return super::profiles::draw(f,area,wizard),
        SpriteState::Project(review)=>return super::project::draw(f,area,review),
        SpriteState::Target(t)=>{
            let mut lines=vec![Line::styled(t.profile.clone(),strong),Line::from("")];
            let count=usize::from(area.height.saturating_sub(13)).max(1);
            let start=t.selected.saturating_sub(count-1);
            for (i,target) in t.options.iter().enumerate().skip(start).take(count){
                let name=match target{
                    Target::Saved(name)=>format!("Saved Sprite · {name}"),
                    Target::Fresh=>"New task Sprite".into(),
                    Target::Task(task)=>task.name.clone(),
                };
                lines.push(if i==t.selected{Line::styled(format!("› {name}"),strong)}else{Line::from(format!("  {name}"))});
            }
            let mut keys=vec![("↑↓","Choose"),("Enter","Continue")];
            lines.push(Line::from(""));
            match t.options.get(t.selected){
                Some(Target::Fresh)=>{
                    lines.push(Line::from("New Fly machine. Charges may apply."));
                    lines.push(Line::from("Sleeps when idle. Remove it in Settings."));
                }
                Some(Target::Task(_))=>keys.push(("d","Remove")),
                Some(Target::Saved(_))=>lines.push(Line::from("Sessions on this Sprite share its files.")),
                None=>{keys.clear();lines.push(Line::from("No task Sprites yet."));}
            }
            keys.push(("Esc","Cancel"));
            (lines,keys)
        }
        SpriteState::RemoveTask(task)=>(
            vec![Line::styled(format!("Remove {}?",task.name),strong),Line::from(""),Line::from("This permanently deletes the machine on Fly, including files, databases and session history. Save your work elsewhere first.")],
            vec![("Shift-D","Delete permanently"),("Esc","Keep")]),
        SpriteState::Preparing(message)=>(vec![Line::from(format!("{} {message}…",get_spinner_char()))],vec![]),
        SpriteState::Problem(message)=>(vec![Line::styled("Couldn't prepare the Sprite",strong),Line::from(message.clone())],vec![("Esc","Close")]),
        SpriteState::Changes(c)=>{
            let mut lines=vec![Line::styled(c.profile.clone(),strong),Line::from(c.plan.sprite.clone())];
            let mut keys=vec![("↑↓","Scroll")];
            if c.plan.actions.is_empty(){ keys.push(("Enter","Continue")); }
            else {
                lines.push(Line::from(""));
                lines.push(Line::styled("Install on this Sprite?",strong));
                lines.extend(c.plan.actions.iter().cloned().map(Line::from));
                keys.extend([("y","Install"),("n","Skip")]);
            }
            if !c.plan.notes.is_empty(){
                lines.push(Line::from(""));
                lines.extend(c.plan.notes.iter().cloned().map(Line::from));
            }
            keys.push(("Esc","Cancel"));
            (lines,keys)
        }
    };
    let width = popup_width(area.width, 60);
    let inner_width = width.saturating_sub(2);
    let mut height = text_rows(&lines, inner_width) + key_rows(&keys, width) + 3;
    // Keep the token field and validation visible even in a 24-row terminal.
    if matches!(dialog.state, SpriteState::Paste { .. }) {
        if let Some(qr) = Qr::encode(TOKEN_PAGE) {
            let with_code = height + 1 + qr.height();
            if qr.width() <= inner_width && with_code <= area.height {
                lines.push(Line::from(""));
                lines.extend(qr_lines(&qr));
                height = with_code;
            }
        }
    }
    let popup = popup_area_fixed_height(area, 60, height.min(area.height));
    let inner = dialog_frame(f, popup, "Your Sprite", p.accent_primary);
    let above = draw_keys(f, inner, &keys);
    let scroll = match &dialog.state {
        SpriteState::Changes(c) => c
            .scroll
            .min(text_rows(&lines, above.width).saturating_sub(above.height)),
        _ => 0,
    };
    f.render_widget(
        Paragraph::new(lines)
            .scroll((scroll, 0))
            .wrap(Wrap { trim: false })
            .style(Style::default().fg(p.text_primary)),
        above,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(lines: &[Line]) -> Vec<String> {
        lines
            .iter()
            .map(|line| line.spans.iter().map(|s| s.content.as_ref()).collect())
            .collect()
    }

    #[test]
    fn the_ready_card_says_whats_there_and_whats_left() {
        let tools = ["claude", "codex", "gh"].map(String::from);
        let card = ready_lines(
            "my-sprite",
            &tools,
            &FeedSetUp::On,
            Style::default(),
            Style::default(),
        );
        assert_eq!(
            text(&card),
            [
                "✓ my-sprite is ready",
                "",
                "Rakumux runs there, and its agents' replies reach your inbox. \
                 claude, codex and gh are installed.",
                "",
                "In its first session in a folder:",
                " 1  Review and run any suggested checkout command",
                " 2  Sign in to your agent (claude, codex)",
            ]
        );
        let bare = ready_lines(
            "s",
            &[],
            &FeedSetUp::SignedOut,
            Style::default(),
            Style::default(),
        );
        assert_eq!(text(&bare)[2], "Rakumux runs there.");
        assert_eq!(text(&bare).len(), 6, "no agent to sign in to");
    }
}
