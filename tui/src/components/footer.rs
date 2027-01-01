//! One-line footer, the last row of every screen (zoom too): a full-width
//! bar, orange while keys drive Rakumux and a muted blue while they go to a
//! program. At the left `session: ● <name>` (in Rakumux mode the selected
//! session, else the one kept in view, or the selected card's while the feed
//! has the keys; in session mode the one taking the keys; with the status
//! mark its list row has, since the detail has no title row), then the
//! connection state and a message (a status message, why the daemon is
//! unreachable, zoom, a pending upgrade); the name of the workspace shown in
//! the centre (`TERMINAL MODE` while the terminal panel has the keys); and
//! buttons on the right. In Rakumux mode: the Inbox (`f ≡ Inbox`, with `●N` for the entries
//! that arrived since it was last on screen) while the left column, whose
//! own tab shows it, isn't on screen, Help (`?`), Settings
//! (`,`), then the Rakumux account: Sign in while signed out, `✓ Signed in`
//! (the account dialog) while signed in, then two links coloured apart
//! from the buttons: `Upgrade plan` (Pro on rakumux.com) and `GitHub`, each
//! a dialog with its URL to copy. In session mode the Rakumux key
//! alone, the way out. Settings lists every key. Last, at the far right, quieter, this Rakumux's version
//! (`v0.1.37`; a local build's says `v0.1.0`). In Rakumux mode, just left of
//! the buttons, the day's tip (`app::tips`): a click on it shows the next
//! one.
//!
//! The footer never wraps or grows: when the row is short the tip goes
//! first (it shows only while the version does), then the version, then the
//! links (before the session or the message is cut; each shows
//! only while every button, the session and the message keep their place
//! whole; it and the tip may take the label off centre), then the session
//! gives way next (to its mark and name, then nothing), then the message is
//! cut (down to [`MIN_MESSAGE`] columns), then buttons are dropped from the
//! right (the links, the account, Settings, Help, then the Feed's: it carries the
//! count and is the one tap that shows the feed). The label always shows:
//! centred on the row while it clears the left and what's on the right (the
//! tip, the buttons, the version), else between them, a long name cut.
//!
//! The label, the buttons and the tip are tap targets, for phones and the mouse:
//! in a session the label switches to Rakumux mode, in Rakumux mode it does
//! what Esc does (back to the session you came from; while the feed has the
//! keys, the feed's Esc), and a button does what its keys do.

use ratatui::{
    layout::Rect,
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::Paragraph,
    Frame,
};
use session_core::model::SessionView;

use super::format::{activity_badge, status_glyph};
use super::utils::get_spinner_char;
use crate::app::types::{AccountStatus, AppMode, Focus};
use crate::app::workspaces::ALL_SHORT;
use crate::app::{App, Connection, FooterKey, Hit, WorkspaceView};
use crate::layout::{str_width, truncate, SessionLayout};
use crate::theme;

/// Columns a message keeps before buttons make way for it.
const MIN_MESSAGE: usize = 30;

/// What the workspace tabs are, before them, while there's room.
const TABS_LABEL: &str = "workspaces";
/// How much the label's ink on the orange bar is faded from the bar's colour
/// towards dark: lighter than everything else there.
const LABEL_INK: f32 = 0.6;

/// Columns a workspace's name gets on its tab.
const WORKSPACE_NAME_COLS: usize = 16;
/// Columns between two buttons.
const GAP: usize = 1;

/// Columns kept clear on either side of the label.
const CLEAR: usize = 1;

/// Columns before the left's text, as after the buttons.
const MARGIN: usize = 1;

/// Between the session and the message.
const SEPARATOR: &str = "  ";

/// Columns kept clear on either side of the tip.
const TIP_SPACE: usize = 2;

/// How much darker than the orange bar its buttons are (see
/// [`theme::Palette::faded`]).
const BUTTON_SHADE: f32 = 0.2;

/// The `F6 Edit` hint before a live suggestion.
const SUGGESTION_HINT: &str = " F6 Edit ";

/// The footer while a live session has a suggestion: the `F6 Edit` hint and
/// as much of the suggestion as fits (cut with an ellipsis), then the
/// Rakumux key on the right while there is room for it too. F6 edits the
/// suggestion in full.
fn suggestion_footer(app: &App, width: usize) -> Option<(Line<'static>, Vec<FooterTarget>)> {
    let suggestion = app.live_suggestion()?;
    let p = theme::palette();
    let hint = Span::styled(
        SUGGESTION_HINT,
        Style::default()
            .fg(p.accent_primary)
            .bg(p.background)
            .add_modifier(Modifier::BOLD),
    );
    let text = Span::styled(suggestion.to_owned(), Style::default().fg(p.text_bright));
    let key = Button::new(app.rakumux_key.label(), "", FooterKey::Rakumux);
    // The key's chip and the space after it, as the footer ends its buttons.
    let key_zone = key.width() + 1;
    let prefix = str_width(SUGGESTION_HINT);
    // Keep the way back while at least one column of the suggestion shows.
    let show_key = width >= prefix + GAP + key_zone + 1;
    let (left_room, key_at) = if show_key {
        let at = width - key_zone;
        (at.saturating_sub(GAP), Some(at))
    } else {
        (width, None)
    };
    let mut spans = fit(vec![hint, text], left_room);
    let mut targets = Vec::new();
    if let Some(at) = key_at {
        let used = spans_width(&spans);
        spans.push(Span::raw(" ".repeat(at.saturating_sub(used))));
        let x = spans_width(&spans);
        targets.extend(push_buttons(&mut spans, &[key], x, app.focus));
        spans.push(Span::raw(" "));
    }
    Some((Line::from(spans), targets))
}

/// A footer button: its keys, what it opens, and what a tap on it does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Button {
    pub keys: String,
    pub label: String,
    pub target: FooterKey,
}

/// The links at the right of Rakumux mode's buttons, without keys and
/// coloured apart from them: `Upgrade plan` and `GitHub`.
const UPGRADE_LABEL: &str = "Upgrade plan";
const GITHUB_LABEL: &str = "GitHub";

impl Button {
    fn new(keys: impl Into<String>, label: impl Into<String>, target: FooterKey) -> Self {
        Self {
            keys: keys.into(),
            label: label.into(),
            target,
        }
    }

    /// Whether it's a link (no keys), the first to go short of room.
    fn is_link(&self) -> bool {
        self.keys.is_empty()
    }

    /// A link: a label alone, no keys.
    fn link(label: &str, target: FooterKey) -> Self {
        Self::new("", label, target)
    }

    /// Columns it takes: ` keys label `, ` keys ` without a label, or
    /// ` label ` without keys.
    fn width(&self) -> usize {
        match (str_width(&self.keys), str_width(&self.label)) {
            (keys, 0) => keys + 2,
            (0, label) => label + 2,
            (keys, label) => keys + label + 3,
        }
    }
}

/// The most new entries the Feed button counts (`●99+` beyond).
const MAX_COUNT: usize = 99;

/// The feed's button: `≡ Feed`, `≡ Feed ●3` with entries that arrived
/// since it was last on screen.
fn feed_button(app: &App) -> Button {
    Button::new(FEED_KEY, feed_label(app), FooterKey::Feed)
}

/// A workspace tab: what it's called, its sessions' count, whether it's
/// the one shown.
struct WorkspaceTab {
    name: String,
    /// Its name where the tabs don't fit whole: `All` for every session's.
    short: Option<String>,
    count: usize,
    selected: bool,
}

impl WorkspaceTab {
    fn text(&self) -> String {
        format!("{} {}", self.name, self.count)
    }
}

/// The Tabs layout's workspace tabs: All, each workspace, No workspace.
fn workspace_tabs(app: &App) -> Vec<WorkspaceTab> {
    let shown = app.list.workspace_view();
    app.workspace_views()
        .iter()
        .map(|view| WorkspaceTab {
            name: app.view_name_within(view, WORKSPACE_NAME_COLS),
            short: (*view == WorkspaceView::All).then(|| ALL_SHORT.to_owned()),
            count: app.view_count(view),
            selected: view == shown,
        })
        .collect()
}

/// The tabs in at most `room` columns, each a button: `⊞` (the workspaces
/// modal), then every tab, else the one shown and as many of the others, in
/// order, as fit beside a `+N` for the rest (which opens the modal too). The
/// targets are each part's column from the left's start, its width and what
/// a click does.
fn fit_tabs(
    tabs: &[WorkspaceTab],
    icon: &'static str,
    room: usize,
    focus: Focus,
) -> (Vec<Span<'static>>, Vec<(usize, usize, Hit)>) {
    // ` text `, and a column before every button but the icon's.
    let chip = |text: &str| str_width(text) + 2;
    let width = |tab: &WorkspaceTab| GAP + chip(&tab.text());
    let all: usize = chip(icon) + tabs.iter().map(width).sum::<usize>();
    let mut kept: Vec<usize> = (0..tabs.len()).collect();
    if all > room {
        let selected = tabs.iter().position(|tab| tab.selected).unwrap_or(0);
        let mut used = chip(icon) + width(&tabs[selected]);
        kept = vec![selected];
        let more = |hidden: usize| GAP + chip(&format!("+{hidden}"));
        for index in 0..tabs.len() {
            if index == selected {
                continue;
            }
            let hidden = tabs.len() - kept.len() - 1;
            let after = used + width(&tabs[index]);
            let marker = if hidden > 0 { more(hidden) } else { 0 };
            if after + marker <= room {
                used = after;
                kept.push(index);
            }
        }
        kept.sort_unstable();
        if used + more(tabs.len() - kept.len()) > room {
            return (Vec::new(), Vec::new());
        }
    }
    let (button, button_count, shown) = tab_styles(focus);
    let mut spans = vec![Span::styled(format!(" {icon} "), button)];
    let mut targets = vec![(0, chip(icon), Hit::FooterKey(FooterKey::Workspace))];
    let mut x = chip(icon);
    for index in &kept {
        let tab = &tabs[*index];
        spans.push(Span::raw(" ".repeat(GAP)));
        x += GAP;
        let (name_style, count_style) = if tab.selected {
            (shown, shown)
        } else {
            (button, button_count)
        };
        spans.push(Span::styled(format!(" {}", tab.name), name_style));
        spans.push(Span::styled(format!(" {} ", tab.count), count_style));
        let tab_width = chip(&tab.text());
        targets.push((x, tab_width, Hit::WorkspaceTab(*index)));
        x += tab_width;
    }
    let hidden = tabs.len() - kept.len();
    if hidden > 0 {
        spans.push(Span::raw(" ".repeat(GAP)));
        x += GAP;
        let more = format!("+{hidden}");
        targets.push((x, chip(&more), Hit::FooterKey(FooterKey::Workspace)));
        spans.push(Span::styled(format!(" {more} "), button));
    }
    (spans, targets)
}

/// `tabs` (from [`fit_tabs`]) after [`TABS_LABEL`], a quiet word that opens
/// the modal as `⊞` does, when it fits in `room` beside them all; else
/// `tabs` as they are.
fn label_tabs(
    tabs: (Vec<Span<'static>>, Vec<(usize, usize, Hit)>),
    all: usize,
    room: usize,
    focus: Focus,
) -> (Vec<Span<'static>>, Vec<(usize, usize, Hit)>) {
    let (mut spans, mut targets) = tabs;
    let shift = str_width(TABS_LABEL) + GAP;
    if spans.is_empty() || spans_width(&spans) < all || all + shift > room {
        return (spans, targets);
    }
    let p = theme::palette();
    let style = match focus {
        Focus::List => Style::default()
            .fg(p.faded(p.accent_orange, LABEL_INK).unwrap_or(p.background))
            .bg(p.accent_orange),
        Focus::Session | Focus::Terminal => Style::default().fg(p.neutral_gray),
    };
    spans.insert(0, Span::raw(" ".repeat(GAP)));
    spans.insert(0, Span::styled(TABS_LABEL, style));
    for (x, _, _) in &mut targets {
        *x += shift;
    }
    targets.push((
        0,
        str_width(TABS_LABEL),
        Hit::FooterKey(FooterKey::Workspace),
    ));
    (spans, targets)
}

/// A workspace tab's styles: a button's (its name, then its count,
/// quieter), and the shown tab's, a button lit up: dark on the orange bar,
/// in the accent on the blue one.
fn tab_styles(focus: Focus) -> (Style, Style, Style) {
    let p = theme::palette();
    let (_, button) = button_styles(focus);
    let lit = |fg, bg| Style::default().fg(fg).bg(bg).add_modifier(Modifier::BOLD);
    match focus {
        Focus::List if p.faded(p.accent_orange, BUTTON_SHADE).is_some() => {
            (button, button, lit(p.accent_orange, p.background))
        }
        _ => (
            button,
            button.fg(p.text_muted),
            lit(p.background, p.accent_primary),
        ),
    }
}

/// `≡ Feed`, with `●N` for the entries that arrived since the feed was last
/// on screen.
fn feed_label(app: &App) -> String {
    let icon = app.icons().feed();
    match feed_count(app) {
        Some(count) => format!("{icon} Catchup {count}"),
        None => format!("{icon} Catchup"),
    }
}

/// `●N` (`●99+`) for the entries that arrived since the feed was last on
/// screen, none while there are none: the footer's button and the Feed tab
/// say it.
pub fn feed_count(app: &App) -> Option<String> {
    match app.feed_unseen() {
        0 => None,
        n if n > MAX_COUNT => Some(format!("●{MAX_COUNT}+")),
        n => Some(format!("●{n}")),
    }
}

/// The key that shows, focuses and hides the feed in Rakumux mode.
pub const FEED_KEY: &str = "f";

/// A tap target in the footer: `width` columns from column `x` of the row.
pub type FooterTarget = (u16, u16, Hit);

/// The most columns the label takes, its spaces included, whatever the row.
const LABEL_MAX: usize = 34;
/// The columns the label may take on a short row, its spaces included.
const LABEL_MIN: usize = 15;

/// The label, in the centre of the footer: the name of the workspace shown
/// (`All workspaces`, `All` where that doesn't fit, `No workspace`), bold and dark on the orange bar while the keys
/// drive Rakumux, quiet on the blue one while they go to a session; `TERMINAL
/// MODE` while they go to the terminal panel, which the footer names no
/// session for. A long name is cut to a quarter of the row (within
/// [`LABEL_MIN`] and [`LABEL_MAX`] columns).
pub fn centre_label(app: &App, room: usize) -> Span<'static> {
    let p = theme::palette();
    let style = match app.focus {
        Focus::List => Style::default().fg(p.background).bg(p.accent_orange),
        Focus::Session => Style::default().fg(p.neutral_gray).bg(p.selection),
        Focus::Terminal => Style::default().fg(p.text_primary).bg(p.selection),
    };
    let most = (room / 4).clamp(LABEL_MIN, LABEL_MAX).min(room);
    let cols = most.saturating_sub(2);
    let name = match app.focus {
        Focus::List | Focus::Session => app.view_name_within(app.list.workspace_view(), cols),
        Focus::Terminal if room < LABEL_MIN => "TERMINAL".to_owned(),
        Focus::Terminal => "TERMINAL MODE".to_owned(),
    };
    let content = format!(" {} ", truncate(&name, cols));
    Span::styled(content, style.add_modifier(Modifier::BOLD))
}

/// The footer's buttons: the feed, Help and Settings in Rakumux mode, and
/// the Rakumux account at the right (once it was checked): Sign in while
/// signed out, `✓ Signed in` while signed in, then the links `Upgrade plan`
/// and `GitHub` (their dialogs show the URL to copy); in session mode the Rakumux
/// key alone, the way out (the rest are a tap away from there). Nothing while typing a filter (those keys type) or
/// while a dialog is open.
pub fn buttons(app: &App) -> Vec<Button> {
    if !matches!(app.mode, AppMode::Normal) || app.list.filter_editing {
        return Vec::new();
    }
    match app.focus {
        Focus::List => {
            let mut buttons = vec![
                Button::new("?", "Help", FooterKey::Help),
                Button::new(
                    crate::help::SETTINGS_KEY_PRIMARY,
                    "Settings",
                    FooterKey::Settings,
                ),
            ];
            // The left column's own tab shows it, and the count, on screen.
            if app.left_pane().is_none() {
                buttons.insert(0, feed_button(app));
            }
            match app.account {
                AccountStatus::SignedOut => {
                    buttons.push(Button::new("a", "Sign in", FooterKey::SignIn))
                }
                AccountStatus::SignedIn(_) => {
                    buttons.push(Button::new("a", "✓ Signed in", FooterKey::Account))
                }
                AccountStatus::Unknown => {}
            }
            buttons.push(Button::link(UPGRADE_LABEL, FooterKey::Upgrade));
            buttons.push(Button::link(GITHUB_LABEL, FooterKey::GitHub));
            buttons
        }
        Focus::Session | Focus::Terminal => {
            vec![Button::new(app.rakumux_key.label(), "", FooterKey::Rakumux)]
        }
    }
}

fn buttons_width(buttons: &[Button]) -> usize {
    let items: usize = buttons.iter().map(Button::width).sum();
    items + GAP * buttons.len().saturating_sub(1)
}

/// A button's keys and label styles on the bar: a darker shade of the
/// orange bar with its dark ink (a dark chip where the palette can't
/// shade), or a dark chip on the blue one, its keys in the accent.
fn button_styles(focus: Focus) -> (Style, Style) {
    let p = theme::palette();
    let (chip, key, label) = match focus {
        Focus::List => match p.faded(p.accent_orange, BUTTON_SHADE) {
            Some(shade) => (shade, p.background, p.background),
            None => (p.background, p.accent_orange, p.text_primary),
        },
        Focus::Session | Focus::Terminal => (p.background, p.accent_primary, p.text_primary),
    };
    let chip = Style::default().bg(chip);
    (chip.fg(key).add_modifier(Modifier::BOLD), chip.fg(label))
}

/// A link's style, apart from the buttons with keys: `Upgrade plan` bold
/// dark ink on the accent, `GitHub` light ink on a dark chip.
fn link_style(target: FooterKey) -> Style {
    let p = theme::palette();
    match target {
        FooterKey::Upgrade => Style::default()
            .bg(p.accent_primary)
            .fg(p.background)
            .add_modifier(Modifier::BOLD),
        _ => Style::default().bg(p.background).fg(p.text_primary),
    }
}

/// Add `buttons` to `spans`, the first at column `x`. Returns where each
/// one is.
fn push_buttons(
    spans: &mut Vec<Span<'static>>,
    buttons: &[Button],
    x: usize,
    focus: Focus,
) -> Vec<FooterTarget> {
    let (key_style, label_style) = button_styles(focus);
    let mut targets = Vec::with_capacity(buttons.len());
    let mut x = x;
    for (i, button) in buttons.iter().enumerate() {
        if i > 0 {
            spans.push(Span::raw(" ".repeat(GAP)));
            x += GAP;
        }
        let width = button.width();
        targets.push((
            u16::try_from(x).unwrap_or(u16::MAX),
            u16::try_from(width).unwrap_or(u16::MAX),
            Hit::FooterKey(button.target),
        ));
        x += width;
        if button.keys.is_empty() {
            spans.push(Span::styled(
                format!(" {} ", button.label),
                link_style(button.target),
            ));
        } else if button.label.is_empty() {
            spans.push(Span::styled(format!(" {} ", button.keys), key_style));
        } else {
            spans.push(Span::styled(format!(" {}", button.keys), key_style));
            spans.push(Span::styled(format!(" {} ", button.label), label_style));
        }
    }
    targets
}

/// The session the footer names at its left: in Rakumux mode the
/// selected one, else the one the detail keeps in view (the tabs, a header
/// or + New session selected), or while the feed has the keys the selected
/// card's when it runs here; the one taking the keys in session mode; none
/// for the terminal panel, which isn't a session.
fn named_session(app: &App) -> Option<&SessionView> {
    let in_view = || app.detail.session_id().and_then(|id| app.list.get(id));
    match app.focus {
        Focus::List if app.panel_has_keys() => app.panel_session(),
        Focus::List => app.list.selected_session().or_else(in_view),
        Focus::Session => in_view(),
        Focus::Terminal => None,
    }
}

/// `session: ● name`, the mark being the one its list row shows (its
/// activity, else its status), in at most `room` columns: the mark and the
/// name when that's all that fits, nothing under a few columns of it.
fn session_label(session: &SessionView, room: usize, focus: Focus) -> Vec<Span<'static>> {
    let p = theme::palette();
    let (mark, mark_style) = activity_badge(session).unwrap_or_else(|| status_glyph(session));
    // Its own colour on the blue bar, a muted one lifted to stay readable
    // there; the orange bar inks everything dark.
    let mark_style = if mark_style.fg == Some(p.text_muted) {
        mark_style.fg(p.neutral_gray)
    } else {
        mark_style
    };
    let name = match &session.machine {
        Some(_) => format!(
            "{} {}",
            crate::components::session_list::MACHINE_MARK,
            session.name
        ),
        None => session.name.clone(),
    };
    let name = name.as_str();
    let mark_width = str_width(mark) + 1;
    let (label, strong) = if focus == Focus::List {
        (
            Style::default(),
            Style::default().add_modifier(Modifier::BOLD),
        )
    } else {
        (
            Style::default().fg(p.neutral_gray),
            Style::default()
                .fg(p.text_bright)
                .add_modifier(Modifier::BOLD),
        )
    };
    if str_width("session: ") + mark_width + str_width(name) <= room {
        return vec![
            Span::styled("session: ", label),
            Span::styled(mark, mark_style),
            Span::raw(" "),
            Span::styled(name.to_string(), strong),
        ];
    }
    if room >= mark_width + 3 {
        return vec![
            Span::styled(mark, mark_style),
            Span::raw(" "),
            Span::styled(truncate(name, room - mark_width), strong),
        ];
    }
    Vec::new()
}

/// What follows the session at the left: the connection state while not
/// connected, then a status message, or why the daemon is unreachable,
/// debug details, zoom, or an update (installed and waiting to reload, or
/// available). Empty when there's nothing to say.
fn message(app: &App) -> Vec<Span<'static>> {
    let p = theme::palette();
    // Readable on the blue bar; the orange one recolours everything.
    let muted = Style::default().fg(p.neutral_gray);
    let mut spans = match &app.connection {
        Connection::Connected(_) => Vec::new(),
        Connection::Connecting => vec![Span::styled(
            format!("{} connecting", get_spinner_char()),
            Style::default().fg(p.accent_primary),
        )],
        Connection::Failed(_) => vec![Span::styled(
            "✕ daemon unavailable",
            Style::default().fg(p.accent_pink),
        )],
    };
    let detail = if let Some(message) = app.status() {
        vec![Span::styled(
            message.to_string(),
            Style::default().fg(p.text_primary),
        )]
    } else if let Connection::Failed(error) = &app.connection {
        vec![Span::styled(
            error.message.clone(),
            Style::default().fg(p.accent_pink),
        )]
    } else if app.debug {
        let attachment = app
            .detail
            .attachment
            .as_ref()
            .map(|a| format!("{:?} offset {}", a.role, a.offset))
            .unwrap_or_else(|| "none".into());
        let (cols, rows) = app.terminal_size();
        vec![Span::styled(
            format!(
                "debug: view {:?} · generation {} · attach {attachment} · pane {cols}x{rows}",
                app.detail.view, app.detail.generation
            ),
            Style::default().fg(p.accent_orange),
        )]
    } else if app.zoomed && app.focus == Focus::Session {
        // The session itself is named before it.
        vec![Span::styled("zoomed", muted)]
    } else if let Some(hint) = app.update_hint() {
        vec![Span::styled(hint, Style::default().fg(p.accent_gold))]
    } else {
        Vec::new()
    };
    if !spans.is_empty() && !detail.is_empty() {
        spans.push(Span::styled(" · ", muted));
    }
    spans.extend(detail);
    spans
}

fn spans_width(spans: &[Span]) -> usize {
    spans.iter().map(|s| str_width(&s.content)).sum()
}

/// `spans` cut to at most `max` columns, the cut one ending in `…`.
fn fit(spans: Vec<Span<'static>>, max: usize) -> Vec<Span<'static>> {
    let mut out = Vec::new();
    let mut used = 0;
    for span in spans {
        let width = str_width(&span.content);
        if used + width <= max {
            used += width;
            out.push(span);
            continue;
        }
        let cut = truncate(&span.content, max - used);
        if !cut.is_empty() {
            out.push(Span::styled(cut, span.style));
        }
        break;
    }
    out
}

/// How many of `buttons` to keep beside a label `label` columns wide:
/// as many as leave the message its room at the left (all of it, or
/// [`MIN_MESSAGE`] columns of it). Returns `(kept, room for the left's
/// text)`, the session and the message.
fn keep_buttons(width: usize, label: usize, message: usize, buttons: &[Button]) -> (usize, usize) {
    // The left's text beside `right` columns: after the margin, with a
    // column clear on either side of the label.
    let room = |right: usize| width.checked_sub(MARGIN + CLEAR + label + CLEAR + right);
    for kept in (1..=buttons.len()).rev() {
        // The buttons and a space after them.
        let right = buttons_width(&buttons[..kept]) + 1;
        match room(right) {
            Some(room) if room >= message.min(MIN_MESSAGE) => return (kept, room),
            // Nothing to say: the label and the buttons alone.
            _ if message == 0 && label + CLEAR + right <= width => return (kept, 0),
            _ => {}
        }
    }
    (0, width.saturating_sub(MARGIN + CLEAR + label))
}

/// The footer line for a row `width` columns wide: the session and the
/// message at the left, the label in the centre and the buttons on the
/// right. It always fits the row (but for a label wider than the row): the
/// session gives way first, then the message is cut, down to
/// [`MIN_MESSAGE`] columns, then the buttons go from the right.
#[cfg(test)]
pub fn footer_line(app: &App, width: usize) -> Line<'static> {
    footer(app, width).0
}

/// [`footer_line`] and where its tap targets are: the label, then each
/// button shown. The label, the buttons and a message come first; the
/// session takes what's left at the left.
fn footer(app: &App, width: usize) -> (Line<'static>, Vec<FooterTarget>) {
    footer_on(app, width, crate::app::tips::today())
}

/// [`footer`] on `day`, whose tip it shows.
fn footer_on(app: &App, width: usize, day: i32) -> (Line<'static>, Vec<FooterTarget>) {
    if let Some(line) = suggestion_footer(app, width) {
        return line;
    }
    let label = centre_label(app, width);
    let label_width = str_width(&label.content);
    let message = message(app);
    let mut buttons = buttons(app);
    // In the Tabs layout, which has no left column for them, the workspaces'
    // tabs take the session's place at the left.
    let tabs = (app.session_layout() == SessionLayout::Tabs && app.has_workspaces())
        .then(|| workspace_tabs(app));
    // The version at the far right, while everything else keeps its place:
    // every button, the session and the message whole, and the label
    // between them, a column clear on either side (centred or not).
    let version = format!("v{}", crate::app::app_version());
    let wanted = {
        let session = match &tabs {
            Some(tabs) => {
                spans_width(&fit_tabs(tabs, app.icons().workspace(), usize::MAX, app.focus).0)
            }
            None => named_session(app).map_or(0, |session| {
                spans_width(&session_label(session, usize::MAX, app.focus))
            }),
        };
        let message = spans_width(&message);
        let separator = if session > 0 && message > 0 {
            str_width(SEPARATOR)
        } else {
            0
        };
        session + separator + message
    };
    // The links go before the session or the message would be cut.
    let (kept, room) = keep_buttons(width, label_width, spans_width(&message), &buttons);
    if kept < buttons.len() || room < wanted {
        buttons.retain(|button| !button.is_link());
    }
    // Everything keeps its place in `rest` columns with `buttons`.
    let whole = |rest: usize, buttons: &[Button]| {
        let (kept, room) = keep_buttons(rest, label_width, spans_width(&message), buttons);
        let right = match buttons_width(buttons) {
            0 => rest,
            used => rest.saturating_sub(used + 1),
        };
        let left = match wanted {
            0 => 0,
            wanted => MARGIN + wanted + CLEAR,
        };
        kept == buttons.len() && room >= wanted && left + label_width + CLEAR <= right
    };
    let with_version = width
        .checked_sub(str_width(&version) + 1)
        .filter(|&rest| whole(rest, &buttons));
    // The row but the version.
    let width_left = with_version.unwrap_or(width);
    let (kept, room) = keep_buttons(width_left, label_width, spans_width(&message), &buttons);
    let buttons = &buttons[..kept];
    let message = fit(message, room);
    let taken = match spans_width(&message) {
        0 => 0,
        used => used + str_width(SEPARATOR),
    };
    let mut tab_targets = Vec::new();
    let mut left = match (&tabs, named_session(app)) {
        (Some(tabs), _) => {
            let icon = app.icons().workspace();
            let room = room.saturating_sub(taken);
            let mut all = spans_width(&fit_tabs(tabs, icon, usize::MAX, app.focus).0);
            let mut fitted = fit_tabs(tabs, icon, room, app.focus);
            if fitted.0.is_empty() {
                // Short of room, `All` for every session's.
                let short: Vec<WorkspaceTab> = tabs
                    .iter()
                    .map(|tab| WorkspaceTab {
                        name: tab.short.clone().unwrap_or_else(|| tab.name.clone()),
                        short: None,
                        ..*tab
                    })
                    .collect();
                all = spans_width(&fit_tabs(&short, icon, usize::MAX, app.focus).0);
                fitted = fit_tabs(&short, icon, room, app.focus);
            }
            let (spans, targets) = label_tabs(fitted, all, room, app.focus);
            tab_targets = targets;
            spans
        }
        (None, Some(session)) => session_label(session, room.saturating_sub(taken), app.focus),
        (None, None) => Vec::new(),
    };
    if !left.is_empty() && !message.is_empty() {
        left.push(Span::raw(SEPARATOR));
    }
    left.extend(message);
    let mut spans = Vec::new();
    if !left.is_empty() {
        spans.push(Span::raw(" ".repeat(MARGIN)));
        spans.extend(left);
    }
    let left = spans_width(&spans);
    // Where the buttons start, or the row's end (the version's start).
    let right = match buttons_width(buttons) {
        0 => width_left,
        used => width_left.saturating_sub(used + 1),
    };
    let first = if left == 0 { 0 } else { left + CLEAR };
    // The day's tip, in Rakumux mode while the version shows (the session,
    // the message and every button whole), just left of the buttons, while
    // the label fits between it and the left: it goes before the version,
    // and a click on it shows the next one.
    let tip = app
        .tip(day)
        .filter(|_| app.focus == Focus::List && with_version.is_some() && !buttons.is_empty())
        .filter(|tip| first + label_width + TIP_SPACE + tip.width() + TIP_SPACE <= right)
        .map(|tip| (right - TIP_SPACE - tip.width(), tip));
    // The label: centred on the row, else as near it as it gets while
    // clear of the left and what's on the right (the tip, the buttons or
    // the version).
    let end = match &tip {
        Some((at, _)) => at.saturating_sub(TIP_SPACE),
        None if buttons.is_empty() && with_version.is_none() => right,
        None => right.saturating_sub(CLEAR),
    };
    let last = end.saturating_sub(label_width).max(first);
    let x = (width.saturating_sub(label_width) / 2).clamp(first, last);
    if x > left {
        spans.push(Span::raw(" ".repeat(x - left)));
    }
    let mut targets = vec![(
        u16::try_from(x).unwrap_or(u16::MAX),
        u16::try_from(label_width.min(width.saturating_sub(x))).unwrap_or(u16::MAX),
        Hit::ModeBadge,
    )];
    targets.extend(tab_targets.into_iter().map(|(x, width, hit)| {
        (
            u16::try_from(x + MARGIN).unwrap_or(u16::MAX),
            u16::try_from(width).unwrap_or(u16::MAX),
            hit,
        )
    }));
    spans.push(label);
    if app.focus == Focus::List {
        // Dark ink on the orange bar; alerts stand out in bold.
        let palette = theme::palette();
        // Buttons (the workspace tabs) keep their own colours.
        for span in spans.iter_mut().filter(|span| span.style.bg.is_none()) {
            let alert = span.style.fg == Some(palette.accent_pink);
            span.style = span.style.fg(palette.background).bg(palette.accent_orange);
            if alert {
                span.style = span.style.add_modifier(Modifier::BOLD);
            }
        }
    }
    if let Some((at, tip)) = tip {
        let used = spans_width(&spans);
        spans.push(Span::raw(" ".repeat(at.saturating_sub(used))));
        targets.push((
            u16::try_from(at).unwrap_or(u16::MAX),
            u16::try_from(tip.width()).unwrap_or(u16::MAX),
            Hit::FooterTip,
        ));
        let p = theme::palette();
        let style = Style::default().fg(p.background).bg(p.accent_orange);
        spans.push(Span::styled(tip.keys, style.add_modifier(Modifier::BOLD)));
        spans.push(Span::styled(format!(" {}", tip.text), style));
    }
    if !buttons.is_empty() {
        let used = spans_width(&spans);
        spans.push(Span::raw(" ".repeat(right.saturating_sub(used))));
        let x = spans_width(&spans);
        targets.extend(push_buttons(&mut spans, buttons, x, app.focus));
        spans.push(Span::raw(" "));
    }
    if with_version.is_some() {
        let used = spans_width(&spans);
        spans.push(Span::raw(" ".repeat(width_left.saturating_sub(used))));
        let p = theme::palette();
        let style = match app.focus {
            Focus::List => Style::default().fg(p.background).bg(p.accent_orange),
            Focus::Session | Focus::Terminal => Style::default().fg(p.neutral_gray).bg(p.selection),
        };
        spans.push(Span::styled(version, style));
        spans.push(Span::raw(" "));
    }
    (Line::from(spans), targets)
}

/// The bar: orange with dark text in Rakumux mode, muted blue (the label's
/// own) while a program takes the keys.
fn footer_style(app: &App) -> Style {
    let palette = theme::palette();
    if app.focus == Focus::List {
        Style::default()
            .fg(palette.background)
            .bg(palette.accent_orange)
    } else {
        Style::default()
            .fg(palette.text_primary)
            .bg(palette.selection)
    }
}

/// Draws the footer into the first row of `area`; it never takes more.
/// Records its tap targets (the label and the buttons) in `hits`.
pub fn draw_footer(f: &mut Frame, app: &App, area: Rect, hits: &mut Vec<(Rect, Hit)>) {
    if area.height == 0 {
        return;
    }
    let row = Rect { height: 1, ..area };
    let (line, targets) = footer(app, area.width as usize);
    f.render_widget(Paragraph::new(line).style(footer_style(app)), row);
    for (x, width, hit) in targets {
        let target = Rect {
            x: row.x.saturating_add(x),
            width,
            ..row
        }
        .intersection(row);
        if !target.is_empty() {
            hits.push((target, hit));
        }
    }
}

/// The version as the footer shows it at the far right, a space after.
#[cfg(test)]
pub(crate) fn version_text() -> String {
    format!("v{} ", crate::app::app_version())
}

/// `line` without the version at its end, when it shows.
#[cfg(test)]
pub(crate) fn without_version(line: &str) -> &str {
    line.strip_suffix(version_text().as_str()).unwrap_or(line)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::testing::{options, scope, start, view, FakeApi, Harness};

    use crossterm::event::KeyCode;
    use session_core::api::{ApiError, ErrorCode};
    use session_core::{ids::WorkspaceId, workspace::Workspace};

    /// In the Tabs layout, whose footer has every button: Master detail's
    /// left column has the Inbox's own tab.
    fn harness(sessions: Vec<SessionView>) -> Harness {
        harness_in(sessions, "Launch plans")
    }

    /// [`harness`], the list showing workspace `name`, which has `sessions`.
    fn harness_in(mut sessions: Vec<SessionView>, name: &str) -> Harness {
        let workspace = Workspace {
            id: WorkspaceId::from_string("W1"),
            name: name.to_owned(),
            created_at: 1,
        };
        for session in &mut sessions {
            session.workspace = Some(workspace.id.clone());
        }
        let fake = FakeApi::new(sessions);
        let dir = tempfile::tempdir().unwrap();
        let mut options = options(&fake, scope(), &dir);
        options.settings.sessions.layout = crate::layout::SessionLayout::Tabs;
        let mut h = start(options, fake, dir);
        h.app
            .list
            .set_workspace_view(WorkspaceView::In(workspace.id.clone()));
        h.app.workspaces = vec![workspace];
        h
    }

    #[tokio::test]
    async fn the_inboxs_button_shows_only_without_the_left_columns_tabs() {
        let mut h = crate::app::testing::harness(vec![view("A", "api", 20)]);
        let has = |h: &Harness| buttons(&h.app).iter().any(|b| b.target == FooterKey::Feed);
        assert!(!has(&h), "its tab is on screen");
        h.press(KeyCode::Char('f')).await;
        assert!(!has(&h));
        h.press(KeyCode::Char('f')).await;
        // The column hidden, or the Tabs layout, which has none.
        h.press(KeyCode::Char('b')).await;
        assert!(has(&h));
        h.press(KeyCode::Char('b')).await;
        h.app.set_layout(crate::layout::SessionLayout::Tabs);
        assert!(has(&h));
    }

    fn text(line: &Line) -> String {
        line.spans.iter().map(|s| s.content.as_ref()).collect()
    }

    /// Whether `needle` is in the middle of `line`, a row `width` columns
    /// wide (a line without buttons isn't padded to its end).
    fn centred_in(line: &str, needle: &str, width: usize) -> bool {
        let Some(at) = line.find(needle) else {
            return false;
        };
        let start = str_width(&line[..at]);
        let middle = (width - str_width(needle)) / 2;
        start.abs_diff(middle) <= 1
    }

    /// [`centred_in`] a full row.
    fn centred(line: &str, needle: &str) -> bool {
        centred_in(line, needle, str_width(line))
    }

    /// Draw the footer `width` columns wide at (2, 1) on a larger screen;
    /// returns the buffer and the button columns.
    fn draw_at(app: &App, width: u16) -> (ratatui::buffer::Buffer, Vec<Rect>) {
        use ratatui::{backend::TestBackend, widgets::Block, Terminal};
        let palette = theme::palette();
        let mut terminal = Terminal::new(TestBackend::new(width + 4, 3)).unwrap();
        let mut hits = Vec::new();
        terminal
            .draw(|frame| {
                frame.render_widget(
                    Block::default().style(Style::default().bg(palette.background)),
                    frame.size(),
                );
                draw_footer(frame, app, Rect::new(2, 1, width, 1), &mut hits);
            })
            .unwrap();
        let buttons = hits
            .iter()
            .filter(|(_, hit)| matches!(hit, Hit::FooterKey(_)))
            .map(|(area, _)| *area)
            .collect();
        (terminal.backend().buffer().clone(), buttons)
    }

    /// A footer row: each `(x, text)` from column `x`, spaces between.
    fn row(parts: &[(usize, &str)]) -> String {
        let mut row = String::new();
        for (x, text) in parts {
            let used = str_width(&row);
            assert!(*x >= used, "{x} overlaps {row:?}");
            row.push_str(&" ".repeat(x - used));
            row.push_str(text);
        }
        row
    }

    /// Rakumux mode's buttons, signed in, and the links: 74 columns with
    /// the space after.
    const ALL_BUTTONS: &str =
        " f ≡ Catchup   ? Help   , Settings   a ✓ Signed in   Upgrade plan   GitHub  ";

    /// The links after the buttons, with the space after.
    const LINKS: &str = " Upgrade plan   GitHub  ";

    /// The way out of session mode: 9 columns with the space after.
    const WAY_OUT: &str = " Ctrl-\\  ";

    /// The version at the far right, as tests build it: 7 columns with the
    /// space after.
    const VERSION: &str = "v0.1.0 ";

    #[tokio::test]
    async fn desktop_narrow_and_phone_rows_in_every_mode() {
        let mut h = harness(vec![view("A", "api", 10)]);
        let line = |h: &crate::app::testing::Harness, width| text(&footer_line(&h.app, width));
        assert_eq!(
            version_text(),
            VERSION,
            "the positions below are for its width"
        );
        // Rakumux mode: the session at the left, the label in the centre
        // until the buttons and the version reach it, then just before the
        // buttons, and the version last while it fits whole; a phone keeps
        // the mark and name, the Feed and Help, and no version.
        let session = " session: ● api";
        let label = " Launch plans ";
        assert_eq!(
            line(&h, 190),
            row(&[
                (0, session),
                (88, label),
                (107, ALL_BUTTONS),
                (183, VERSION)
            ])
        );
        // The version takes the label off centre…
        assert_eq!(
            line(&h, 125),
            row(&[(0, session), (27, label), (42, ALL_BUTTONS), (118, VERSION)])
        );
        // …and goes when it doesn't fit beside everything else whole.
        assert_eq!(
            line(&h, 113),
            row(&[(0, session), (22, label), (37, ALL_BUTTONS)])
        );
        let phone = " f ≡ Catchup   ? Help  ";
        assert_eq!(line(&h, 47), row(&[(0, " ● api"), (9, label), (24, phone)]));
        assert_eq!(line(&h, 40), row(&[(2, label), (17, phone)]));
        // Session mode: the label in the centre, the Rakumux key alone on
        // the right.
        h.press(KeyCode::Enter).await;
        let label = " Launch plans ";
        assert_eq!(
            line(&h, 160),
            row(&[(0, session), (73, label), (144, WAY_OUT), (153, VERSION)])
        );
        assert_eq!(
            line(&h, 100),
            row(&[(0, session), (43, label), (84, WAY_OUT), (93, VERSION)])
        );
        // The version would cut the session's name: it goes first.
        assert_eq!(
            line(&h, 45),
            row(&[(0, session), (16, label), (36, WAY_OUT)])
        );
        // The terminal panel names no session.
        h.app.focus = Focus::Terminal;
        let label = " TERMINAL MODE ";
        assert_eq!(
            line(&h, 160),
            row(&[(72, label), (144, WAY_OUT), (153, VERSION)])
        );
        assert_eq!(
            line(&h, 100),
            row(&[(42, label), (84, WAY_OUT), (93, VERSION)])
        );
        // Nothing at the left: the version takes the label off centre.
        assert_eq!(
            line(&h, 45),
            row(&[(13, label), (29, WAY_OUT), (38, VERSION)])
        );
    }

    #[test]
    fn rakumux_bar_fills_the_row_with_readable_ink_in_all_message_states() {
        let palette = theme::palette();
        for state in ["empty", "filter", "connecting", "error", "message"] {
            let mut h = harness(vec![view("A", "api", 10)]);
            h.app.list.filter_editing = state == "filter";
            if state == "connecting" {
                h.app.connection = Connection::Connecting;
            }
            if state == "error" {
                h.app.connection = Connection::Failed(ApiError::new(
                    ErrorCode::DaemonUnavailable,
                    "daemon failed",
                ));
            }
            if state == "message" {
                h.app.set_status("A long status message ".repeat(20));
            }
            for width in [1, 9, 40, 80, 160] {
                let (buffer, buttons) = draw_at(&h.app, width);
                for x in 2..width + 2 {
                    let cell = buffer.get(x, 1);
                    if buttons.iter().any(|b| x >= b.x && x < b.right()) {
                        // The links, coloured apart from the buttons.
                        let links = [FooterKey::Upgrade, FooterKey::GitHub].map(link_style);
                        if links
                            .iter()
                            .any(|s| s.bg == Some(cell.bg) && s.fg == Some(cell.fg))
                        {
                            continue;
                        }
                        // A darker orange, with the same dark ink.
                        let (key, _) = button_styles(Focus::List);
                        assert_eq!(Some(cell.bg), key.bg, "{state}: col {x}");
                        assert_ne!(cell.bg, palette.background, "{state}: col {x}");
                        assert_eq!(cell.fg, palette.background, "{state}: col {x}");
                        continue;
                    }
                    assert_eq!(cell.bg, palette.accent_orange, "{state}: col {x}");
                    assert_eq!(cell.fg, palette.background, "{state}: col {x}");
                }
                assert_eq!(buffer.get(2, 0).bg, palette.background);
                assert_eq!(buffer.get(0, 1).bg, palette.background);
            }
        }
    }

    #[test]
    fn session_and_terminal_modes_fill_the_row_with_muted_blue() {
        let mut h = harness(vec![view("A", "api", 10)]);
        let palette = theme::palette();
        for focus in [Focus::Session, Focus::Terminal] {
            h.app.focus = focus;
            for width in [9, 40, 160] {
                let (buffer, buttons) = draw_at(&h.app, width);
                assert_eq!(buttons.len(), usize::from(width >= 40), "{focus:?} {width}");
                for x in 2..width + 2 {
                    let on_button = buttons.iter().any(|b| x >= b.x && x < b.right());
                    let bg = if on_button {
                        palette.background
                    } else {
                        palette.selection
                    };
                    assert_eq!(buffer.get(x, 1).bg, bg, "{focus:?} {width}: col {x}");
                }
                // Only the footer's row.
                assert_eq!(buffer.get(2, 0).bg, palette.background);
                assert_eq!(buffer.get(0, 1).bg, palette.background);
            }
        }
    }

    #[tokio::test]
    async fn the_label_takes_the_centre_and_buttons_end_the_line() {
        let mut h = harness(vec![view("A", "api", 10)]);
        // The account's button has its own test.
        h.app.account = crate::app::types::AccountStatus::Unknown;
        let p = theme::palette();
        // Rakumux mode: the session, the label in the centre, then the
        // buttons.
        let line = footer_line(&h.app, 160);
        let shown = text(&line);
        assert!(shown.starts_with(" session: ● api "), "{shown:?}");
        assert!(centred(&shown, " Launch plans "), "{shown:?}");
        assert!(
            without_version(&shown).ends_with(&format!(" ? Help   , Settings  {LINKS}")),
            "{shown:?}"
        );
        assert_eq!(str_width(&shown), 160, "{shown:?}");
        let label = line
            .spans
            .iter()
            .find(|s| s.content == " Launch plans ")
            .unwrap();
        assert_eq!(label.style.bg, Some(p.accent_orange));
        assert_eq!(label.style.fg, Some(p.background));
        assert!(label.style.add_modifier.contains(Modifier::BOLD));
        let key = line.spans.iter().find(|s| s.content == " ?").unwrap();
        assert_eq!(key.style.fg, Some(p.background));
        assert_eq!(key.style.bg, p.faded(p.accent_orange, BUTTON_SHADE));
        assert!(key.style.add_modifier.contains(Modifier::BOLD));
        // Session mode: a quiet label, and the Rakumux key alone: the
        // label already says the mode.
        h.press(KeyCode::Enter).await;
        let line = footer_line(&h.app, 80);
        let shown = text(&line);
        assert!(shown.starts_with(" session: ● api "), "{shown:?}");
        assert!(centred(&shown, " Launch plans "), "{shown:?}");
        assert!(
            shown.ends_with(&format!(" Ctrl-\\  {}", version_text())),
            "{shown:?}"
        );
        for gone in ["Help", "Settings", "Rakumux"] {
            assert!(!shown.contains(gone), "{shown:?}");
        }
        let label = line
            .spans
            .iter()
            .find(|s| s.content == " Launch plans ")
            .unwrap();
        assert_eq!(label.style.bg, Some(p.selection));
        assert_eq!(label.style.fg, Some(p.neutral_gray));
        let key = line
            .spans
            .iter()
            .find(|s| s.content == " Ctrl-\\ ")
            .unwrap();
        assert_eq!(key.style.fg, Some(p.accent_primary));
        assert_eq!(key.style.bg, Some(p.background));
        // While typing a filter those keys type, so none show; the label
        // and the selected session stay.
        h.rakumux().await;
        h.press(KeyCode::Char('/')).await;
        assert!(buttons(&h.app).is_empty());
        let line = text(&footer_line(&h.app, 60));
        assert!(line.starts_with(" session: ● api "), "{line:?}");
        assert!(centred_in(&line, " Launch plans ", 60), "{line:?}");
    }

    #[tokio::test]
    async fn messages_follow_the_session_and_are_cut_before_buttons_go() {
        let mut h = harness(vec![view("A", "api", 10)]);
        // The account's button has its own test.
        h.app.account = crate::app::types::AccountStatus::Unknown;
        h.app.set_status("Layout: Tabs");
        let line = text(&footer_line(&h.app, 160));
        assert!(
            line.starts_with(" session: ● api  Layout: Tabs "),
            "{line:?}"
        );
        assert!(centred(&line, " Launch plans "), "{line:?}");
        assert!(
            without_version(&line).ends_with(&format!(" ? Help   , Settings  {LINKS}")),
            "{line:?}"
        );
        // Short of room the links go before the session or the message
        // is cut…
        let line = text(&footer_line(&h.app, 100));
        assert!(
            line.starts_with(" session: ● api  Layout: Tabs "),
            "{line:?}"
        );
        assert!(
            without_version(&line).ends_with(" ? Help   , Settings  "),
            "{line:?}"
        );
        // …the label leaves the centre, just before the buttons…
        let line = text(&footer_line(&h.app, 82));
        assert!(
            line.starts_with(" session: ● api  Layout: Tabs   Launch plans   f ≡ Catchup "),
            "{line:?}"
        );
        // …then the session gives way: its name alone, then nothing.
        let line = text(&footer_line(&h.app, 74));
        assert!(line.starts_with(" ● api  Layout: Tabs "), "{line:?}");
        assert!(line.ends_with(" ? Help   , Settings  "), "{line:?}");
        let line = text(&footer_line(&h.app, 66));
        assert!(
            line.starts_with(" Layout: Tabs   Launch plans "),
            "{line:?}"
        );
        assert!(line.ends_with(" ? Help   , Settings  "), "{line:?}");
        // Then the buttons go from the right: Settings, then Help.
        let line = text(&footer_line(&h.app, 52));
        assert!(line.starts_with(" Layout: Tabs "), "{line:?}");
        assert!(line.ends_with(" f ≡ Catchup   ? Help  "), "{line:?}");
        // A long message is cut to keep the buttons while it keeps 30
        // columns (the session has given way already)…
        let long = "A status message long enough to need the whole line here, and then some";
        h.app.set_status(long);
        let line = text(&footer_line(&h.app, 100));
        assert!(line.starts_with(" A status message"), "{line:?}");
        assert!(line.contains("…  Launch plans "), "{line:?}");
        assert!(line.ends_with(" ? Help   , Settings  "), "{line:?}");
        assert_eq!(str_width(&line), 100, "{line:?}");
        // …then the buttons go…
        let line = text(&footer_line(&h.app, 70));
        assert!(
            line.ends_with(" Launch plans   f ≡ Catchup   ? Help  "),
            "{line:?}"
        );
        // …and the message takes the row up to the label.
        let line = text(&footer_line(&h.app, 50));
        assert!(line.starts_with(" A status message"), "{line:?}");
        assert!(line.ends_with("…  Launch plans "), "{line:?}");
        assert_eq!(str_width(&line), 50, "{line:?}");
        // With room to spare the session comes back.
        let line = text(&footer_line(&h.app, 200));
        assert!(
            line.starts_with(" session: ● api  A status message"),
            "{line:?}"
        );
        assert!(centred(&line, " Launch plans "), "{line:?}");
    }

    #[tokio::test]
    async fn the_line_always_fits_and_the_label_always_shows() {
        let mut h = harness(vec![view("A", "api", 10)]);
        let expire = |h: &mut crate::app::testing::Harness| {
            h.app
                .on_tick(std::time::Instant::now() + std::time::Duration::from_secs(60));
        };
        for focus in [Focus::List, Focus::Session, Focus::Terminal] {
            if focus == Focus::Session {
                h.press(KeyCode::Enter).await;
            }
            h.app.focus = focus;
            let full = match focus {
                Focus::List | Focus::Session => " Launch plans ",
                Focus::Terminal => " TERMINAL MODE ",
            };
            for status in [
                None,
                Some("Renamed to a-much-longer-session-name-than-usual"),
            ] {
                match status {
                    Some(status) => h.app.set_status(status),
                    None => expire(&mut h),
                }
                for width in 0..=160 {
                    let (line, targets) = footer(&h.app, width);
                    let line = text(&line);
                    // The whole name wherever it fits, else its start.
                    let label = match focus {
                        _ if width >= str_width(full) => full.to_owned(),
                        Focus::Terminal if width < str_width(" TERMINAL ") => String::new(),
                        Focus::Terminal => " TERMINAL ".to_owned(),
                        _ => full.chars().take(width.saturating_sub(3)).collect(),
                    };
                    let (x, _, hit) = targets[0];
                    assert_eq!(hit, Hit::ModeBadge);
                    let at = line.chars().skip(usize::from(x)).collect::<String>();
                    assert!(
                        at.starts_with(label.trim_end()),
                        "{focus:?} {width}: {line:?}"
                    );
                    assert!(str_width(&line) <= width.max(2), "{width}: {line:?}");
                }
            }
        }
        // In a session, a message keeps its room before the way out shows.
        h.app.focus = Focus::Session;
        h.app
            .set_status("Renamed to a-much-longer-session-name-than-usual");
        let line = text(&footer_line(&h.app, 40));
        assert!(line.contains("Renamed"), "{line:?}");
        assert!(!line.contains("Ctrl-\\"), "{line:?}");
        expire(&mut h);
        let line = text(&footer_line(&h.app, 40));
        assert!(line.ends_with(" Launch plans   Ctrl-\\  "), "{line:?}");
    }

    /// The centre names the workspace the list shows, whoever has the keys,
    /// a long one cut to a quarter of the row; the bar's colour is the mode.
    #[tokio::test]
    async fn the_centre_names_the_workspace_shown() {
        let p = theme::palette();
        let long = "A workspace with a very long name for what it is";
        for (name, cut) in [
            ("Launch", "Launch"),
            (long, "A workspace with a very long na…"),
        ] {
            let mut h = harness_in(vec![view("A", "api", 10)], name);
            for (focus, ink) in [
                (Focus::List, p.background),
                (Focus::Session, p.neutral_gray),
            ] {
                h.app.focus = focus;
                let line = text(&footer_line(&h.app, 200));
                assert!(centred(&line, &format!(" {cut} ")), "{focus:?}: {line:?}");
                assert!(!line.contains("MODE"), "{focus:?}: {line:?}");
                assert_eq!(centre_label(&h.app, 200).style.fg, Some(ink));
                assert!(str_width(&centre_label(&h.app, 40).content) <= LABEL_MIN);
            }
            // The other views by what they're called.
            h.app.focus = Focus::List;
            for (view, called) in [
                (WorkspaceView::All, " All workspaces "),
                (WorkspaceView::Unassigned, " No workspace "),
            ] {
                h.app.list.set_workspace_view(view);
                assert_eq!(centre_label(&h.app, 120).content, called);
            }
            // Short of room every session's view is All, not cut.
            h.app.list.set_workspace_view(WorkspaceView::All);
            assert_eq!(centre_label(&h.app, 40).content, " All ");
        }
    }

    #[tokio::test]
    async fn a_phone_keeps_the_label_the_feed_and_help_longest() {
        let mut h = harness(vec![view("A", "api", 10)]);
        // Rakumux mode: the Feed, Help and Settings fit 60 columns (the
        // account goes first)…
        let line = text(&footer_line(&h.app, 60));
        assert!(
            line.ends_with(" Launch plans   f ≡ Catchup   ? Help   , Settings  "),
            "{line:?}"
        );
        // …then Settings, then Help: the Feed's button stays longest…
        for width in [45, 40] {
            let line = text(&footer_line(&h.app, width));
            assert!(line.ends_with(" f ≡ Catchup   ? Help  "), "{line:?}");
        }
        let line = text(&footer_line(&h.app, 29));
        assert_eq!(line, " Launch plans   f ≡ Catchup  ");
        // …and the label longer still, cut when even it doesn't fit.
        assert_eq!(text(&footer_line(&h.app, 20)), "    Launch plans ");
        assert_eq!(text(&footer_line(&h.app, 12)), " Launch pl… ");
        // Session mode: the session, the label and the way out fit a
        // phone.
        h.press(KeyCode::Enter).await;
        let line = text(&footer_line(&h.app, 40));
        assert_eq!(line, " session: ● api  Launch plans   Ctrl-\\  ");
        // The targets match what's shown.
        let (line, targets) = footer(&h.app, 40);
        let shown: Vec<char> = text(&line).chars().collect();
        let at = |(x, width, _): &FooterTarget| -> String {
            shown[usize::from(*x)..usize::from(x + width)]
                .iter()
                .collect()
        };
        assert_eq!(targets.len(), 2);
        assert_eq!(at(&targets[0]), " Launch plans ");
        assert_eq!(targets[0].2, Hit::ModeBadge);
        assert_eq!(at(&targets[1]), " Ctrl-\\ ");
        assert_eq!(targets[1].2, Hit::FooterKey(FooterKey::Rakumux));
    }

    #[test]
    fn the_feed_button_counts_new_replies_up_to_ninety_nine() {
        use rakumux_sensagent::feed::{FeedEntry, FeedPage, FeedStatus};
        let mut h = harness(vec![view("A", "api", 10)]);
        h.app.account = AccountStatus::Unknown;
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as i64;
        let machine = h.app.feed.machine().to_owned();
        let entry = |i: i64| FeedEntry {
            id: format!("E{i}"),
            seq: Some(i as u64 + 1),
            machine: machine.clone(),
            session_id: "A".into(),
            session_name: "s".into(),
            folder: None,
            branch: None,
            agent: "codex".into(),
            conversation_id: None,
            text: "Done.".into(),
            truncated: false,
            finished_at: now + 1_000 + i,
            position: None,
            reply_to: None,
            thread: None,
            prompt: None,
        };
        let page = |entries: Vec<FeedEntry>| FeedPage {
            status: FeedStatus::Ready,
            generation: 1,
            revision: entries.len() as u64,
            entries,
            replies: Vec::new(),
            more: false,
            open: None,
            machine: None,
            release: None,
            has_older: false,
        };
        h.app.feed.apply(page((0..3).map(entry).collect()));
        // Counted only while the account keeps the feed (signed in, on).
        assert_eq!(buttons(&h.app)[0].label, "≡ Catchup");
        h.app.account = AccountStatus::SignedIn(crate::account::Account {
            feed: Some(true),
            ..crate::app::testing::FakeAccount::person()
        });
        assert_eq!(buttons(&h.app)[0].label, "≡ Catchup ●3");
        h.app.feed.apply(page((0..120).map(entry).collect()));
        assert_eq!(buttons(&h.app)[0].label, "≡ Catchup ●99+");
        assert_eq!(buttons(&h.app)[0].target, FooterKey::Feed);
    }

    #[tokio::test]
    async fn connecting_and_an_unreachable_daemon_show_after_the_session() {
        let mut h = harness(vec![view("A", "api", 10)]);
        // The account's button has its own test.
        h.app.account = crate::app::types::AccountStatus::Unknown;
        h.app.connection = Connection::Connecting;
        let line = text(&footer_line(&h.app, 160));
        assert!(line.starts_with(" session: ● api  "), "{line:?}");
        assert!(line.contains(" connecting "), "{line:?}");
        assert!(centred(&line, " Launch plans "), "{line:?}");
        assert!(
            without_version(&line).ends_with(&format!(" ? Help   , Settings  {LINKS}")),
            "{line:?}"
        );
        h.app.connection = Connection::Failed(ApiError::new(
            ErrorCode::DaemonUnavailable,
            "can't start rakumux-ptyd",
        ));
        let error = " ✕ daemon unavailable · can't start rakumux-ptyd ";
        let line = text(&footer_line(&h.app, 120));
        assert!(
            line.starts_with(&format!(" session: ● api {error}")),
            "{line:?}"
        );
        // Short of room the session goes first.
        let line = text(&footer_line(&h.app, 100));
        assert!(line.starts_with(error), "{line:?}");
        // A status message takes the error's place; the state stays.
        h.app.set_status("Reconnecting…");
        let line = text(&footer_line(&h.app, 120));
        assert!(
            line.starts_with(" session: ● api  ✕ daemon unavailable · Reconnecting… "),
            "{line:?}"
        );
    }

    /// 2 November 2026, the day these tests show the tip of.
    const DAY: i32 = 739_922;

    /// A harness with tips on (the harness turns them off).
    fn tips_harness(sessions: Vec<SessionView>) -> crate::app::testing::Harness {
        let mut h = harness(sessions);
        h.app.settings.sessions.tips = true;
        h
    }

    /// [`footer_line`] on [`DAY`].
    fn footer_line_on(app: &App, width: usize) -> Line<'static> {
        footer_on(app, width, DAY).0
    }

    /// The day's tip as the footer shows it.
    fn tip_text(app: &App) -> String {
        let tip = app.tip(DAY).expect("tips are on");
        format!("{} {}", tip.keys, tip.text)
    }

    #[test]
    fn a_wide_row_shows_the_day_s_tip_just_left_of_the_buttons() {
        let h = tips_harness(vec![view("A", "api", 10)]);
        let tip = tip_text(&h.app);
        let (line, targets) = footer_on(&h.app, 240, DAY);
        let shown = text(&line);
        assert!(
            shown.ends_with(&format!("   {tip}  {ALL_BUTTONS}{VERSION}")),
            "{shown:?}"
        );
        assert!(centred(&shown, " Launch plans "), "{shown:?}");
        // Quiet ink on the bar, its keys bold as a button's are.
        let p = theme::palette();
        let keys = h.app.tip(DAY).unwrap().keys;
        let key = line.spans.iter().find(|s| s.content == keys).unwrap();
        assert!(key.style.add_modifier.contains(Modifier::BOLD));
        assert_eq!(key.style.fg, Some(p.background));
        assert_eq!(key.style.bg, Some(p.accent_orange));
        // A tap target over it.
        let chars: Vec<char> = shown.chars().collect();
        let (x, width, _) = targets
            .iter()
            .find(|(_, _, hit)| *hit == Hit::FooterTip)
            .expect("the tip is a target");
        let at: String = chars[usize::from(*x)..usize::from(x + width)]
            .iter()
            .collect();
        assert_eq!(at, tip);
    }

    #[tokio::test]
    async fn the_tip_goes_before_the_version_and_moves_only_the_label() {
        let mut h = tips_harness(vec![view("A", "api", 10)]);
        let mut tip_from = None;
        let mut version_from = None;
        let chars = |line: &str, from: usize, to: usize| -> String {
            line.chars().skip(from).take(to - from).collect()
        };
        // Every tip, signed in and out, with and without a message.
        for account in [true, false] {
            h.app.account = if account {
                AccountStatus::SignedIn(crate::app::testing::FakeAccount::person())
            } else {
                AccountStatus::SignedOut
            };
            for status in [None, Some("Layout: Tabs")] {
                match status {
                    Some(status) => h.app.set_status(status),
                    None => {
                        h.app.on_tick(
                            std::time::Instant::now() + std::time::Duration::from_secs(60),
                        );
                    }
                }
                for _ in 0..12 {
                    h.app.settings.sessions.tips = true;
                    h.app.next_tip();
                    let tip = tip_text(&h.app);
                    for width in 0..=320 {
                        h.app.settings.sessions.tips = true;
                        let (with, targets) = footer_on(&h.app, width, DAY);
                        h.app.settings.sessions.tips = false;
                        let (without, others) = footer_on(&h.app, width, DAY);
                        let (with, without) = (text(&with), text(&without));
                        let version = without.ends_with(VERSION);
                        if version && account && status.is_none() {
                            version_from.get_or_insert(width);
                        }
                        let Some(&(at, tip_width, _)) =
                            targets.iter().find(|(_, _, hit)| *hit == Hit::FooterTip)
                        else {
                            assert_eq!(with, without, "{width}");
                            continue;
                        };
                        if account && status.is_none() {
                            tip_from.get_or_insert(width);
                        }
                        let (at, tip_width) = (usize::from(at), usize::from(tip_width));
                        assert_eq!(chars(&with, at, at + tip_width), tip, "{width}");
                        // Only while the version shows.
                        assert!(version && with.ends_with(VERSION), "{width}: {with:?}");
                        // The buttons where they'd be without it, every one,
                        // and it just left of them.
                        let buttons = |targets: &[FooterTarget]| -> Vec<FooterTarget> {
                            targets
                                .iter()
                                .filter(|(_, _, hit)| matches!(hit, Hit::FooterKey(_)))
                                .copied()
                                .collect()
                        };
                        assert_eq!(buttons(&targets), buttons(&others), "{width}");
                        assert_eq!(buttons(&others).len(), super::buttons(&h.app).len());
                        let first = usize::from(buttons(&targets)[0].0);
                        assert_eq!(at + tip_width + TIP_SPACE, first, "{width}");
                        // The session and the message whole, as without it,
                        // and the label between them and the tip, clear of
                        // both.
                        let (label, label_width, _) = targets[0];
                        let (label, label_width) = (usize::from(label), usize::from(label_width));
                        let (other, _, _) = others[0];
                        assert_eq!(
                            chars(&with, 0, label).trim_end(),
                            chars(&without, 0, usize::from(other)).trim_end(),
                            "{width}"
                        );
                        let left = str_width(chars(&with, 0, label).trim_end());
                        assert!(left == 0 || left + CLEAR <= label, "{width}: {with:?}");
                        assert!(label + label_width + TIP_SPACE <= at, "{width}: {with:?}");
                        if status.is_some() {
                            assert!(with.contains("Layout: Tabs"), "{width}: {with:?}");
                        }
                    }
                }
            }
        }
        // As the row narrows the tip goes first, then the version.
        let (tip_from, version_from) = (tip_from.unwrap(), version_from.unwrap());
        assert!(tip_from > version_from, "{tip_from} {version_from}");
        // Never in session mode, where the footer holds the way out alone.
        h.press(KeyCode::Enter).await;
        for width in 0..=320 {
            let (_, targets) = footer_on(&h.app, width, DAY);
            assert!(targets.iter().all(|(_, _, hit)| *hit != Hit::FooterTip));
        }
    }

    #[test]
    fn a_tip_shows_on_a_desktop_s_usual_widths() {
        let mut h = tips_harness(vec![view("A", "api", 10)]);
        for _ in 0..12 {
            h.app.next_tip();
            let tip = tip_text(&h.app);
            let line = text(&footer_line_on(&h.app, 170));
            assert!(line.contains(&tip), "{line:?}");
        }
    }

    #[tokio::test]
    async fn the_left_names_the_selected_session_or_the_one_taking_the_keys() {
        let sessions = vec![view("A", "api", 20), view("B", "docs", 10)];
        let mut h = crate::app::testing::harness(sessions);
        // The account's button has its own test.
        h.app.account = crate::app::types::AccountStatus::Unknown;
        let p = theme::palette();
        let line = footer_line(&h.app, 80);
        assert!(
            text(&line).starts_with(" session: ● api "),
            "{:?}",
            text(&line)
        );
        let name = line.spans.iter().find(|s| s.content == "api").unwrap();
        assert!(name.style.add_modifier.contains(Modifier::BOLD));
        assert_eq!(name.style.fg, Some(p.background));
        h.press(KeyCode::Up).await;
        let shown = text(&footer_line(&h.app, 80));
        assert!(shown.starts_with(" session: ● docs "), "{shown:?}");
        // No session selected (+ New session): the one still in view.
        h.press(KeyCode::Down).await;
        h.press(KeyCode::Down).await;
        assert_eq!(h.app.list.selected_session(), None);
        let in_view = h.app.detail.session_id().cloned().expect("in view");
        let name = &h.app.list.get(&in_view).unwrap().name;
        let shown = text(&footer_line(&h.app, 80));
        assert!(
            shown.starts_with(&format!(" session: ● {name} ")),
            "{shown:?}"
        );
        // In a session: the one taking the keys, bright on the blue bar.
        h.press(KeyCode::Up).await;
        h.press(KeyCode::Up).await;
        h.press(KeyCode::Enter).await;
        let line = footer_line(&h.app, 80);
        assert!(
            text(&line).starts_with(" session: ● docs "),
            "{:?}",
            text(&line)
        );
        let name = line.spans.iter().find(|s| s.content == "docs").unwrap();
        assert_eq!(name.style.fg, Some(p.text_bright));
        // The mark keeps its own colour on the blue bar.
        let mark = line.spans.iter().find(|s| s.content == "●").unwrap();
        assert_eq!(mark.style.fg, Some(p.accent_green));
        // The terminal panel isn't a session: nothing at the left.
        h.app.focus = Focus::Terminal;
        let shown = text(&footer_line(&h.app, 80));
        assert!(!shown.contains("session:"), "{shown:?}");
        assert!(centred(&shown, " TERMINAL MODE "), "{shown:?}");
    }

    #[test]
    fn workspace_tabs_are_buttons_and_the_shown_one_is_lit() {
        let tabs = [
            ("All", 3, false),
            ("Launch", 1, true),
            ("No workspace", 2, false),
        ]
        .map(|(name, count, selected)| WorkspaceTab {
            name: name.to_owned(),
            short: None,
            count,
            selected,
        });
        for focus in [Focus::List, Focus::Session] {
            let (spans, targets) = fit_tabs(&tabs, "⊞", usize::MAX, focus);
            let line = Line::from(spans.clone());
            assert_eq!(text(&line), " ⊞   All 3   Launch 1   No workspace 2 ");
            // Every part but the gaps is on a button's background.
            let bg = |part: &str| {
                spans
                    .iter()
                    .find(|span| span.content.contains(part))
                    .and_then(|span| span.style.bg)
                    .unwrap_or_else(|| panic!("{part} has no background"))
            };
            assert_eq!(bg("⊞"), bg("All"));
            assert_eq!(bg("All"), bg("No workspace"));
            assert_ne!(bg("Launch"), bg("All"), "the shown tab stands out");
            assert!(spans
                .iter()
                .filter(|span| span.content.trim().is_empty())
                .all(|span| span.style.bg.is_none()));
            // A tap anywhere on a button, its padding too, hits it.
            assert_eq!(targets[2], (12, 10, Hit::WorkspaceTab(1)));
            // The label before them, lighter than the tabs, while they and
            // it fit; what was there moves along.
            let all = spans_width(&spans);
            let labelled = |room| label_tabs(fit_tabs(&tabs, "⊞", room, focus), all, room, focus);
            let (spans, targets) = labelled(all + 11);
            assert_eq!(
                text(&Line::from(spans.clone())),
                "workspaces  ⊞   All 3   Launch 1   No workspace 2 "
            );
            assert!(!spans[0].style.add_modifier.contains(Modifier::BOLD));
            assert_eq!(targets[2], (23, 10, Hit::WorkspaceTab(1)));
            let (spans, _) = labelled(all + 10);
            assert_eq!(
                text(&Line::from(spans)),
                " ⊞   All 3   Launch 1   No workspace 2 "
            );
            let (spans, _) = labelled(all - 1);
            assert!(!text(&Line::from(spans)).contains("workspaces"));
        }
    }
}
