//! Left pane (Sidebar layout): the tabs at the top (Status, Folders and App:
//! what the list is grouped and filtered by; the active one names its
//! filter, `▤ web ▾`, and Enter or a click on it opens its modal), then the
//! sessions shown, under a header row per folder
//! (app, status) when there are several, and "+ New session" last. The left
//! column's own tabs are under it (`left.rs`).
//! Each session is a compact cell after a blank row: its name (its AI title
//! with AI session titles on), then its age and its mark (an agent's
//! activity, else its status) at the right; then one line under it, its
//! status under the Workspaces tab, else its workspace, then the running agent
//! ([`summary_line`]). With AI
//! session titles on, a live session's name keeps two columns after it: a
//! spinner while a new title is being made, else the ↻ under the pointer,
//! which makes one. A row's text starts where its header's does, and the
//! gutter left of it, where the header's mark sits, holds the row's marks:
//! the gold `★` of a pinned session and the pin toggle under the pointer.
//! The selected item's text is white and the others' muted; nothing has a
//! background except the tabs' band. A session being dragged has a blue
//! bar on its left.

use ratatui::{
    layout::Rect,
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Paragraph},
    Frame,
};
use session_core::model::{ScopeRoot, SessionStatus, SessionView};

use super::folder_picker::{count_label, folder_branch, tab_icon, tab_picker_open};
use super::format::{
    activity_badge_at, last_activity, read_period_style, relative_time, status_glyph,
    status_group_glyph, truncate, PIN_MARK,
};
use super::section_picker::{header_section_count, sessions_label};
use super::utils::get_spinner_char;
use crate::app::grouping::{Grouping, ReadPeriod, Section, StatusGroup};
use crate::app::{App, Connection, Hit, ListRow};
use crate::layout::str_width;
use crate::theme;

/// Rows per list row below the tabs: a blank row, then the content (one
/// line for "+ New session" and headers, two for a session: its name and
/// [`summary_line`]).
fn row_height(row: &ListRow) -> u16 {
    match row {
        ListRow::Folders => 0,
        ListRow::NewSession
        | ListRow::FolderHeader(_)
        | ListRow::WorktreeHeader(..)
        | ListRow::SectionHeader(_)
        | ListRow::ReadPeriodHeader(_)
        | ListRow::StatusHeader(..) => 2,
        ListRow::Session(_) => 3,
    }
}

/// Columns kept after a session's name for its title mark: a space and the
/// ↻ (or the spinner while a title is being made).
const TITLE_SLOT: usize = 2;

/// Whether `session`'s name keeps [`TITLE_SLOT`] after it: AI session titles
/// are on and it can get one (live, not private).
fn has_title_slot(app: &App, session: &SessionView) -> bool {
    app.titles_on() && session.status == SessionStatus::Live && !session.private
}

/// Rows of the tabs' band: its line with a row of padding above and below
/// (the active tab underlined on it), when the pane has room.
pub(super) fn folder_item_height(pane: u16) -> u16 {
    if pane >= 8 {
        3
    } else {
        1
    }
}

/// Columns left of the tabs, the column every top-level
/// header's and row's text starts in.
const INDENT: usize = 3;

/// Columns a row keeps left of its text for its marks (the pin toggle: one
/// and a gap), where its header's mark sits.
const GUTTER: usize = 2;

/// How much further in a row under a worktree's header starts, as that
/// header's text does.
const NEST: usize = 2;

/// How much further in than ready's header one of its read periods' headers
/// (mark and words) and that period's rows start.
const READ_NEST: usize = 1;

/// Columns left of a row's gutter: the drag mark's, in its last one; a
/// nested row's (see [`nesting`]) `nested` further in.
fn row_indent(nested: usize) -> usize {
    INDENT - GUTTER + nested
}

/// For each of `rows`, how many columns further in than a top-level row it
/// starts: [`NEST`] under a worktree's header inside its folder,
/// [`READ_NEST`] under one of ready's read periods; headers none.
fn nesting(rows: &[ListRow]) -> Vec<usize> {
    let mut nested = 0;
    rows.iter()
        .map(|row| {
            match row {
                ListRow::WorktreeHeader(..) => nested = NEST,
                ListRow::ReadPeriodHeader(_) | ListRow::StatusHeader(..) => nested = READ_NEST,
                ListRow::Folders
                | ListRow::FolderHeader(_)
                | ListRow::SectionHeader(_)
                | ListRow::NewSession => nested = 0,
                ListRow::Session(_) => return nested,
            }
            0
        })
        .collect()
}

/// A session's right column: its age (at most four columns, `52w`) and its
/// mark, which the lines under its name stay clear of, with a few columns'
/// gap so a long line doesn't run up against them.
const RIGHT_COLUMN: usize = 10;

/// Shown left of a session while it's dragged.
const DRAG_MARK: &str = "▎";

/// First row to draw so that `selected` is fully visible in `height`, given
/// each row's height. A folder header right above the first row is kept
/// when it fits, so a group's first session isn't shown without its header.
pub fn first_visible_row(heights: &[u16], selected: usize, height: u16) -> usize {
    let selected = selected.min(heights.len().saturating_sub(1));
    let used = |first: usize| -> u16 {
        heights
            .get(first..=selected)
            .map(|rows| rows.iter().sum())
            .unwrap_or(0)
    };
    let mut first = 0;
    while first < selected && used(first) > height {
        first += 1;
    }
    first
}

/// `area`, in a row drawn `skip` rows on in `shown` (a row taller than the
/// list), cut to what shows; `None` when none of it does.
fn scrolled(area: Rect, skip: u16, shown: Rect) -> Option<Rect> {
    let top = (i32::from(area.y) - i32::from(skip)).max(i32::from(shown.y));
    let bottom = (i32::from(area.bottom()) - i32::from(skip)).min(i32::from(shown.bottom()));
    (top < bottom).then(|| Rect {
        y: top as u16,
        height: (bottom - top) as u16,
        ..area
    })
}

/// `content` at the bottom of a cell of `height` rows (the blank rows
/// above it separate it from the previous cell), `indent` columns in.
fn cell_lines(content: Vec<Vec<Span<'_>>>, height: u16, indent: usize) -> Vec<Line<'_>> {
    let mut lines = vec![Line::default(); (height as usize).saturating_sub(content.len())];
    for spans in content {
        let mut line = vec![Span::raw(" ".repeat(indent))];
        line.extend(spans);
        lines.push(Line::from(line));
    }
    lines
}

/// Opens the new session picker with Sprite preselected (`N`).
pub const SPRITE_CHIP: &str = "☁ Sprite";

/// Before the name of a session that runs on another machine.
pub const MACHINE_MARK: &str = "☁";

/// Shown in the gutter of a hovered unpinned session's first line: a tap
/// pins it.
const PIN_TOGGLE: &str = "☆";

/// A session's pin toggle, in the gutter just left of its name (`indent`
/// columns in), the column of its header's mark: under the pointer, or
/// always for a pinned one (in the list). `☆` to pin it, the gold `★` to
/// unpin it. Returns where it is: the mark and the space after it.
fn mark_pin(lines: &mut [Line<'_>], pinned: bool, area: Rect, indent: usize) -> Option<Rect> {
    let p = theme::palette();
    let first = lines.iter().position(|line| !line.spans.is_empty())?;
    let (mark, style) = if pinned {
        (PIN_MARK, Style::default().fg(p.accent_gold))
    } else {
        (PIN_TOGGLE, Style::default().fg(p.text_muted))
    };
    // After the indent, the gutter's mark (see `session_content`).
    let slot = lines[first].spans.get_mut(1)?;
    *slot = Span::styled(mark, style);
    let x = area.x + u16::try_from(indent).ok()?;
    Some(Rect {
        x,
        y: area.y + u16::try_from(first).ok()?,
        width: 2.min(area.right().saturating_sub(x)),
        height: 1,
    })
}

/// The session being dragged: a bar in the last column of the `indent`
/// of its content lines, just left of its gutter.
fn mark_dragged(lines: &mut [Line<'_>], indent: usize) {
    let bar = Span::styled(
        format!("{}{DRAG_MARK}", " ".repeat(indent.saturating_sub(1))),
        Style::default().fg(theme::palette().accent_primary),
    );
    for line in lines.iter_mut().filter(|l| !l.spans.is_empty()) {
        line.spans[0] = bar.clone();
    }
}

/// A folder header: name, branch, a rule, then `live/total`, in `width`
/// columns (the branch goes first when there's no room). Its name starts
/// where its sessions' text does, a status's after its mark. Selected, the
/// name is white and the rule blue.
pub fn folder_header_line(
    app: &App,
    folder: &ScopeRoot,
    width: usize,
    selected: bool,
) -> Line<'static> {
    let p = theme::palette();
    let name = app.folders.name_of(folder);
    let branch = folder_branch(app, folder).unwrap_or_default();
    let (live, total) = app.list.counts(folder);
    let count = count_label(live, total);
    // "   name  branch ─── count": the indent, two spaces, and at least two
    // rule columns.
    let fixed = INDENT + 2 + str_width(&count);
    let name = truncate(&name, width.saturating_sub(fixed + 2));
    let room = width.saturating_sub(fixed + str_width(&name) + 2);
    let branch_part = if !branch.is_empty() && room >= 6 {
        format!("  {}", truncate(&branch, room - 2))
    } else {
        String::new()
    };
    let rule = width.saturating_sub(fixed + str_width(&name) + str_width(&branch_part));
    let (name_color, rule_color) = if selected {
        (p.text_bright, p.accent_primary)
    } else {
        (p.accent_purple, p.border_dim)
    };
    Line::from(vec![
        Span::raw(" ".repeat(INDENT)),
        Span::styled(
            name,
            Style::default().fg(name_color).add_modifier(Modifier::BOLD),
        ),
        Span::styled(branch_part, Style::default().fg(p.text_muted)),
        Span::raw(" "),
        Span::styled("─".repeat(rule), Style::default().fg(rule_color)),
        Span::raw(" "),
        Span::styled(count, Style::default().fg(p.text_muted)),
    ])
}

/// A linked worktree's header inside a folder, indented under the folder's
/// own: the branch mark, its path in the folder (`worktrees/feature`), its
/// branch when that says more, a rule, then `live/total`. Selected, the
/// label is white and the rule blue.
pub fn worktree_header_line(
    app: &App,
    folder: &ScopeRoot,
    root: &std::path::Path,
    width: usize,
    selected: bool,
) -> Line<'static> {
    let p = theme::palette();
    let label = format!(
        "{} {}",
        app.icons().branch(),
        crate::app::grouping::worktree_label(folder, root)
    );
    let branch = app
        .list
        .worktree_branch(folder, root)
        .filter(|branch| !label.ends_with(branch))
        .unwrap_or_default()
        .to_string();
    let (live, total) = app.list.worktree_counts(folder, root);
    let count = count_label(live, total);
    // "   label  branch ─── count": the indent, then as for a folder.
    let fixed = 5 + str_width(&count);
    let label = truncate(&label, width.saturating_sub(fixed + 2));
    let room = width.saturating_sub(fixed + str_width(&label) + 2);
    let branch_part = if !branch.is_empty() && room >= 6 {
        format!("  {}", truncate(&branch, room - 2))
    } else {
        String::new()
    };
    let rule = width.saturating_sub(fixed + str_width(&label) + str_width(&branch_part));
    let (label_color, rule_color) = if selected {
        (p.text_bright, p.accent_primary)
    } else {
        (p.label_blue, p.border_dim)
    };
    Line::from(vec![
        Span::raw("   "),
        Span::styled(
            label,
            Style::default()
                .fg(label_color)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(branch_part, Style::default().fg(p.text_muted)),
        Span::raw(" "),
        Span::styled("─".repeat(rule), Style::default().fg(rule_color)),
        Span::raw(" "),
        Span::styled(count, Style::default().fg(p.text_muted)),
    ])
}

/// The header of one of ready's sub-sections, [`READ_NEST`] further in than
/// ready's: a clock one column right of ready's mark and when its sessions
/// were last read one right of its name, a rule, then how many it has, in
/// `width` columns.
pub fn read_period_header_line(
    app: &App,
    period: ReadPeriod,
    width: usize,
    selected: bool,
) -> Line<'static> {
    let count = sessions_label(app.list.read_period_count(period));
    let clock = format!("{} ", app.icons().clock());
    // The clock in the amber its sessions' marks have.
    subgroup_bar_line(
        clock,
        read_period_style(period),
        period.label(),
        count,
        width,
        selected,
    )
}

/// The header of a status's sessions inside a repository or an app: its
/// mark and name, then at the right how many it has, in `width` columns.
pub fn status_header_line(
    app: &App,
    section: &Section,
    status: StatusGroup,
    width: usize,
    selected: bool,
) -> Line<'static> {
    let (glyph, glyph_style) = status_group_glyph(status);
    let count = sessions_label(app.list.status_count(section, status));
    subgroup_bar_line(
        format!("{glyph} "),
        glyph_style,
        status.label(),
        count,
        width,
        selected,
    )
}

/// A sub-group's header as a bar across the list, quieter than its
/// section's: [`READ_NEST`] further in, `mark`, `label`, then `count` where
/// the section's count ends. Selected, the bar takes the selection's colour.
fn subgroup_bar_line(
    mark: String,
    mark_style: Style,
    label: &str,
    count: String,
    width: usize,
    selected: bool,
) -> Line<'static> {
    let p = theme::palette();
    let bar = if selected {
        p.selection
    } else {
        p.subgroup_bar
    };
    let on_bar = |style: Style| style.bg(bar);
    let lead = 1 + READ_NEST;
    // After the count: the columns of the section's " ▾ ".
    let tail = 3;
    let fixed = lead + str_width(&mark) + str_width(&count) + tail;
    let label = truncate(label, width.saturating_sub(fixed + 1));
    let gap = width.saturating_sub(fixed + str_width(&label));
    let label_color = if selected {
        p.text_bright
    } else {
        p.label_blue
    };
    Line::from(vec![
        Span::styled(" ".repeat(lead), on_bar(Style::default())),
        Span::styled(mark, on_bar(mark_style)),
        Span::styled(label, on_bar(Style::default().fg(label_color))),
        Span::styled(" ".repeat(gap), on_bar(Style::default())),
        Span::styled(count, on_bar(Style::default().fg(p.text_muted))),
        Span::styled(" ".repeat(tail), on_bar(Style::default())),
    ])
}

/// A section's header (an app's, a repository's, a status's) as a bar
/// across the list, on a background of its own so sections stand out from
/// their sessions: its mark (a status's; a repository's or an app's name
/// where a status's is, in line with its sessions' text), its name, then at
/// the right how many sessions it has (`2/3 live`, `3 sessions`) and `▾`
/// (open) or `▸` (collapsed: a click, or Space, opens it), in `width`
/// columns. Selected, the bar takes the selection's colour.
pub fn section_header_line(
    app: &App,
    section: &Section,
    width: usize,
    selected: bool,
) -> Line<'static> {
    let p = theme::palette();
    let count = header_section_count(app, section);
    let collapsed = app.list.is_collapsed(section);
    let toggle = if collapsed {
        SECTION_CLOSED
    } else {
        SECTION_OPEN
    };
    let bar = if selected { p.selection } else { p.surface };
    let on_bar = |style: Style| style.bg(bar);
    let (mark, mark_style) = match section {
        Section::Pin => (format!("{PIN_MARK} "), Style::default().fg(p.accent_gold)),
        Section::Status(status) => {
            let (glyph, style) = status_group_glyph(*status);
            (format!("{glyph} "), style)
        }
        Section::Workspace(_) | Section::App(_) | Section::Machine(_) => {
            (" ".repeat(GUTTER), Style::default())
        }
    };
    // " mark name … count ▾ ": the name gets what's left, at least a column
    // before the count.
    let tail = format!("{count} {toggle} ");
    let fixed = 1 + str_width(&mark) + str_width(&tail) + 1;
    let name = truncate(section.label(), width.saturating_sub(fixed));
    let gap = width.saturating_sub(fixed - 1 + str_width(&name));
    let name_color = if selected {
        p.text_bright
    } else {
        match section {
            Section::Workspace(ws) => match ws.name() {
                Some(name) => {
                    let colors = p.repo_labels();
                    colors[app.workspace_colors.of(name, colors.len())]
                }
                None => p.text_muted,
            },
            _ => p.accent_purple,
        }
    };
    Line::from(vec![
        Span::styled(" ", on_bar(Style::default())),
        Span::styled(mark, on_bar(mark_style)),
        Span::styled(
            name,
            on_bar(Style::default().fg(name_color).add_modifier(Modifier::BOLD)),
        ),
        Span::styled(" ".repeat(gap), on_bar(Style::default())),
        Span::styled(count, on_bar(Style::default().fg(p.neutral_gray))),
        Span::styled(" ", on_bar(Style::default())),
        Span::styled(toggle, on_bar(Style::default().fg(p.accent_primary))),
        Span::styled(" ", on_bar(Style::default())),
    ])
}

/// At the right of a section's bar: its sessions shown (`▾`) or collapsed
/// under it (`▸`).
const SECTION_OPEN: &str = "▾";
const SECTION_CLOSED: &str = "▸";

/// The content lines of a session cell: two, each after its gutter (two
/// columns). The first is its gutter's mark, a space, its name, its title
/// slot (empty without one; see [`mark_title`]), then the age and mark at
/// the right.
fn session_content(
    app: &App,
    session: &SessionView,
    width: usize,
    selected: bool,
    now: i64,
) -> Vec<Vec<Span<'static>>> {
    let p = theme::palette();
    // On the right after the age: an agent's activity, else the status (a
    // program like nvim). The slot left of the name is the pin's.
    let badge = activity_badge_at(session, now)
        .map(|(mark, style)| Span::styled(mark, style.add_modifier(Modifier::BOLD)))
        .or_else(|| {
            let (glyph, style) = status_glyph(session);
            (!glyph.trim().is_empty()).then(|| Span::styled(glyph, style))
        });
    let (glyph, glyph_style) = (" ", Style::default());
    let badge_width = badge.as_ref().map_or(0, |span| span.width() + 1);
    let age = truncate(
        &relative_time(now, last_activity(session)),
        width.saturating_sub(3 + badge_width),
    );
    let right_width = badge_width + str_width(&age);
    let mut name = if session.machine.is_some()
        && (app.list.grouping() != Grouping::Machine || session.pinned)
    {
        format!("{MACHINE_MARK} {}", session.name)
    } else {
        session.name.clone()
    };
    // A heartbeat's run, or a session it started.
    if session.run_session().is_some() {
        name = format!("{} {name}", app.icons().beats());
    }
    if app.is_self_session(&session.id) {
        name.push_str(" (this)");
    }
    // Leading marker slot, name, its title slot, at least one space, age +
    // badge. The pin shows left of the row for a pinned session, and under
    // the pointer (`mark_pin`); the ↻ under the pointer, in the title slot
    // (`mark_title`).
    let slot = if has_title_slot(app, session) {
        TITLE_SLOT
    } else {
        0
    };
    let name = truncate(&name, width.saturating_sub(right_width + 3 + slot));
    let pad = width.saturating_sub(2 + str_width(&name) + slot + right_width);
    let (name_style, age_color) = if selected {
        (
            Style::default()
                .fg(p.text_bright)
                .add_modifier(Modifier::BOLD),
            p.neutral_gray,
        )
    } else {
        (
            Style::default()
                .fg(p.text_unselected)
                .add_modifier(Modifier::BOLD),
            p.text_muted,
        )
    };
    let mut first = vec![
        Span::styled(glyph, glyph_style),
        Span::raw(" "),
        Span::styled(name, name_style),
        Span::raw(" ".repeat(slot)),
    ];
    first.push(Span::raw(" ".repeat(pad)));
    first.push(Span::styled(age, Style::default().fg(age_color)));
    if let Some(badge) = badge {
        first.push(Span::raw(" "));
        first.push(badge);
    }
    vec![first]
}

/// What a session's row says under its name under the Workspaces tab (whose
/// sections already name its workspace): its status in its mark's colour,
/// an ended session's with its way back, cut to `room` columns.
fn status_label(session: &SessionView, room: usize) -> Span<'static> {
    let status = StatusGroup::of(session);
    let (_, style) = status_group_glyph(status);
    let text = match status {
        StatusGroup::Exited => format!("{} · ⏎ restart", status.label()),
        StatusGroup::Dead => format!("{} · ⏎ revive", status.label()),
        status => status.label().to_string(),
    };
    Span::styled(truncate(&text, room), style)
}

/// The session's workspace name in its assigned colour (or `No workspace` in
/// `muted` when unassigned), truncated to `room` columns.
fn workspace_label(app: &App, session: &SessionView, room: usize, muted: Style) -> Span<'static> {
    let p = theme::palette();
    let workspace = session
        .workspace
        .as_ref()
        .and_then(|id| app.workspaces.iter().find(|w| w.id == *id))
        .map(|w| w.name.as_str());
    match workspace {
        Some(name) => {
            let colors = p.repo_labels();
            let color = colors[app.workspace_colors.of(name, colors.len())];
            Span::styled(truncate(name, room), Style::default().fg(color))
        }
        None => Span::styled(truncate(crate::app::workspaces::NO_WORKSPACE, room), muted),
    }
}

/// The running agent, using the same names as the web and mobile apps.
fn running_agent(session: &SessionView) -> Option<&str> {
    if session.status != SessionStatus::Live {
        return None;
    }
    Some(match session.agent.as_ref()?.kind.trim() {
        "" => return None,
        "claude" | "claude-code" => "Claude Code",
        "codex" => "Codex",
        "opencode" | "opencode2" => "OpenCode",
        "copilot" => "GitHub Copilot",
        "cursor-agent" => "Cursor",
        "pi" => "Pi",
        "grok" => "Grok",
        "kimi" => "Kimi Code",
        "droid" => "Droid",
        "amp" => "Amp",
        "antigravity" => "Antigravity",
        other => other,
    })
}

/// The line under a session's name, after a blank gutter: under the
/// Workspaces tab, whose sections name the workspace, its status
/// ([`status_label`]); pinned rows (under Pin) and every other tab its
/// workspace (in its workspace colour, else `No workspace`). It ends where
/// the age and mark above it end.
fn summary_line(
    app: &App,
    session: &SessionView,
    width: usize,
    selected: bool,
) -> Vec<Span<'static>> {
    let p = theme::palette();
    let muted = Style::default().fg(if selected {
        p.text_primary
    } else {
        p.text_muted
    });
    let room = width.saturating_sub(GUTTER + RIGHT_COLUMN);
    // Keep the agent readable beside long workspace names. On very narrow
    // rows keep just the label rather than a dangling separator.
    let agent = running_agent(session)
        .map(|name| Span::styled(format!(" | {name}"), muted))
        .filter(|span| span.width() + 4 <= room);
    let room = room - agent.as_ref().map_or(0, Span::width);
    let label = if app.list.grouping() == Grouping::Workspace && !session.pinned {
        status_label(session, room)
    } else {
        workspace_label(app, session, room, muted)
    };
    let mut line = vec![Span::raw(" ".repeat(GUTTER)), label];
    line.extend(agent);
    line
}

/// After a hovered session's name: a click or tap makes a new AI title.
const TITLE_REFRESH: &str = "↻";

/// The title slot after a session's name, on its first line (`line`, after
/// its indent: the gutter's mark, a space, the name, the slot; see
/// `session_content`): a spinner while a new title is being made, else the
/// ↻ when `hovered`. Returns where the ↻ is, its space included.
fn mark_title(
    lines: &mut [Line<'_>],
    line: usize,
    refreshing: bool,
    hovered: bool,
    area: Rect,
) -> Option<Rect> {
    let p = theme::palette();
    let (mark, style) = if refreshing {
        (get_spinner_char(), Style::default().fg(p.accent_primary))
    } else if hovered {
        (TITLE_REFRESH, Style::default().fg(p.accent_primary))
    } else {
        return None;
    };
    let spans = &mut lines.get_mut(line)?.spans;
    let x: usize = spans.get(..4)?.iter().map(Span::width).sum();
    *spans.get_mut(4)? = Span::styled(format!(" {mark}"), style);
    if refreshing {
        return None;
    }
    let x = area.x + u16::try_from(x).ok()?;
    Some(Rect {
        x,
        y: area.y + u16::try_from(line).ok()?,
        width: (TITLE_SLOT as u16).min(area.right().saturating_sub(x)),
        height: 1,
    })
}

/// Columns between two tabs when there's room for them (fewer otherwise),
/// after the two every tab keeps for the active one's ` ▾` (while it fits).
const TAB_GAP: usize = 2;

/// Columns every tab with a filter keeps after its label for the ` ▾` the
/// active one ends in, so switching tabs moves nothing.
const ARROW_SLOT: usize = 2;

/// [`ARROW_SLOT`] while the tabs show the ` ▾` (`arrows`).
fn arrow_slot(arrows: bool) -> usize {
    if arrows {
        ARROW_SLOT
    } else {
        0
    }
}

/// Columns the text filter keeps for itself at the right end of the band.
const FILTER_MAX: usize = 12;

/// How the tabs fit their room.
#[derive(Debug, Clone, PartialEq, Eq)]
struct TabLayout {
    /// Columns between two tabs.
    gap: usize,
    /// The active tab ends in ` ▾` and every tab with its name keeps room
    /// for it; without it (short of room) no tab does, so which one is
    /// active still moves nothing.
    arrows: bool,
    /// All four labels fit if the icons give way first.
    labels_only: bool,
    /// The inactive tabs show their mark alone.
    compact: bool,
    /// The active tab's label, cut when nothing else made room.
    active_label: String,
    /// Columns the tabs take.
    width: usize,
}

/// Lay the tabs (`(tab, mark, label)`) out in `room` columns: full labels
/// two columns apart, else one apart, else without the ` ▾` (two apart,
/// then one), else every inactive tab as its mark alone, else the active
/// tab's label cut. The active tab ends in ` ▾`, and every full-label tab
/// keeps room for it (or none does), so which tab is active never moves
/// the others.
fn lay_out_tabs(tabs: &[(Grouping, &str, String)], active: Grouping, room: usize) -> TabLayout {
    let width = |gap: usize, arrows: bool, compact: bool, active_label: usize| -> usize {
        let tabs_width: usize = tabs
            .iter()
            .map(|(tab, icon, label)| match (*tab == active, compact) {
                (true, _) => str_width(icon) + 1 + active_label + arrow_slot(arrows),
                (false, true) => str_width(icon),
                (false, false) => str_width(icon) + 1 + str_width(label) + arrow_slot(arrows),
            })
            .sum();
        tabs_width + gap * tabs.len().saturating_sub(1)
    };
    let active_label = tabs
        .iter()
        .find(|(tab, _, _)| *tab == active)
        .map(|(_, _, label)| label.clone())
        .unwrap_or_default();
    let label_width = str_width(&active_label);
    for (gap, arrows, compact) in [
        (TAB_GAP, true, false),
        (1, true, false),
        (TAB_GAP, false, false),
        (1, false, false),
        (TAB_GAP, true, true),
        (1, true, true),
    ] {
        if compact && tabs.len() == 4 {
            let labels = tabs
                .iter()
                .map(|(_, _, label)| str_width(label))
                .sum::<usize>();
            for spacing in [TAB_GAP, 1] {
                let used = labels + spacing * (tabs.len() - 1);
                if used <= room {
                    return TabLayout {
                        gap: spacing,
                        arrows: false,
                        labels_only: true,
                        compact: false,
                        active_label,
                        width: used,
                    };
                }
            }
        }
        let used = width(gap, arrows, compact, label_width);
        if used <= room {
            return TabLayout {
                gap,
                arrows,
                labels_only: false,
                compact,
                active_label,
                width: used,
            };
        }
    }
    let active_label = truncate(&active_label, room.saturating_sub(width(1, true, true, 0)));
    TabLayout {
        gap: 1,
        arrows: true,
        compact: true,
        labels_only: false,
        width: width(1, true, true, str_width(&active_label)),
        active_label,
    }
}

/// The grouping tabs under the left column's header: Workspaces, Status, Agent.
/// The active one is bold, names its filter (`⊞ Launch`, `◇ claude`),
/// ends in `▾` (it opens its modal) and is underlined; the text filter shows at
/// the right end while there is one. White and blue when selected, muted otherwise.
/// Records a click target per tab.
fn draw_tabs(f: &mut Frame, app: &App, area: Rect, selected: bool, hits: &mut Vec<(Rect, Hit)>) {
    let p = theme::palette();
    f.render_widget(Block::default().style(Style::default().bg(p.panel)), area);
    let line = Rect {
        y: area.y + area.height / 2,
        height: 1,
        ..area
    };
    let active = app.list.grouping();
    let open = tab_picker_open(app);
    let highlighted = selected || open;
    // The text filter at the right end, while there is one.
    let filter = (app.list.filter_editing || !app.list.filter.is_empty()).then(|| {
        let caret = if app.list.filter_editing { "▏" } else { "" };
        format!("/{}{caret}", app.list.filter.value())
    });
    let reserve = filter
        .as_ref()
        .map_or(0, |filter| str_width(filter).min(FILTER_MAX) + 2);
    let room = (area.width as usize).saturating_sub(INDENT + 1 + reserve);
    let tabs: Vec<(Grouping, &str, String)> = app
        .grouping_tabs()
        .iter()
        .map(|tab| (*tab, tab_icon(app, *tab), app.tab_label(*tab)))
        .collect();
    let mut layout = lay_out_tabs(&tabs, active, room);
    // A single folder's branch goes after its name on the Folders tab,
    // active or not (so switching tabs moves nothing), when there's room:
    // the gaps narrow for it, but the tabs keep their names and the `▾`.
    let branch = match app.list.folder_filter() {
        [only] if filter.is_none() && !layout.compact => {
            folder_branch(app, only).unwrap_or_default()
        }
        _ => String::new(),
    };
    if !branch.is_empty() && room.saturating_sub(layout.width) < 8 {
        let narrowed = lay_out_tabs(&tabs, active, room.saturating_sub(8));
        if !narrowed.compact && narrowed.arrows == layout.arrows {
            layout = narrowed;
        }
    }
    let spare = room.saturating_sub(layout.width);
    let branch = if !branch.is_empty() && spare >= 8 {
        format!("  {}", truncate(&branch, spare - 2))
    } else {
        String::new()
    };

    let (mark, label, arrow, other) = if highlighted {
        (
            p.accent_primary,
            p.text_bright,
            p.accent_primary,
            p.neutral_gray,
        )
    } else {
        (p.neutral_gray, p.neutral_gray, p.text_muted, p.text_muted)
    };
    let mut spans = vec![Span::raw(" ".repeat(INDENT))];
    let mut x = INDENT;
    let mut underline = None;
    for (index, (tab, icon, tab_label)) in tabs.iter().enumerate() {
        if index > 0 {
            spans.push(Span::raw(" ".repeat(layout.gap)));
            x += layout.gap;
        }
        let start = x;
        if layout.labels_only {
            let style = if *tab == active {
                underline = Some((x, str_width(tab_label)));
                Style::default().fg(label).add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(other)
            };
            spans.push(Span::styled(tab_label.clone(), style));
            x += str_width(tab_label);
        } else if *tab == active {
            spans.push(Span::styled(*icon, Style::default().fg(mark)));
            spans.push(Span::raw(" "));
            spans.push(Span::styled(
                layout.active_label.clone(),
                Style::default().fg(label).add_modifier(Modifier::BOLD),
            ));
            let branch = if *tab == Grouping::Folder {
                branch.as_str()
            } else {
                ""
            };
            spans.push(Span::styled(
                branch.to_string(),
                Style::default().fg(p.text_muted),
            ));
            let slot = arrow_slot(layout.arrows);
            if slot > 0 {
                spans.push(Span::raw(" "));
                spans.push(Span::styled(
                    if open { "▴" } else { "▾" },
                    Style::default().fg(arrow),
                ));
            }
            x += str_width(icon) + 1 + str_width(&layout.active_label) + str_width(branch) + slot;
            underline = Some((start, x - start));
        } else {
            spans.push(Span::styled(*icon, Style::default().fg(other)));
            if !layout.compact {
                let branch = if *tab == Grouping::Folder {
                    branch.as_str()
                } else {
                    ""
                };
                // The blank where the active tab's ` ▾` goes.
                spans.push(Span::styled(
                    format!(
                        " {tab_label}{branch}{}",
                        " ".repeat(arrow_slot(layout.arrows))
                    ),
                    Style::default().fg(other),
                ));
            }
            x += if layout.compact {
                str_width(icon)
            } else {
                let branch = if *tab == Grouping::Folder {
                    str_width(&branch)
                } else {
                    0
                };
                str_width(icon) + 1 + str_width(tab_label) + branch + arrow_slot(layout.arrows)
            };
        }
        let target = Rect {
            x: area.x.saturating_add(start as u16),
            width: (x - start) as u16,
            ..area
        }
        .intersection(area);
        hits.push((target, Hit::ListTab(*tab)));
    }
    f.render_widget(Paragraph::new(Line::from(spans)), line);
    if let Some(filter) = filter {
        let shown = truncate(&filter, reserve.saturating_sub(2).max(1));
        let width = str_width(&shown) as u16 + 1;
        f.render_widget(
            Paragraph::new(Span::styled(shown, Style::default().fg(p.accent_gold))),
            Rect {
                x: area.right().saturating_sub(width),
                width: width.min(area.width),
                ..line
            },
        );
    }
    // The active tab's underline along the band's bottom row.
    if let Some((start, width)) = underline.filter(|_| area.height >= 3) {
        let color = if highlighted {
            p.accent_primary
        } else {
            p.neutral_gray
        };
        f.render_widget(
            Paragraph::new(Span::styled("▁".repeat(width), Style::default().fg(color))),
            Rect {
                x: area.x.saturating_add(start as u16),
                y: area.bottom() - 1,
                width: width as u16,
                height: 1,
            }
            .intersection(area),
        );
    }
}

pub fn draw_session_list(f: &mut Frame, app: &App, area: Rect, hits: &mut Vec<(Rect, Hit)>) {
    let p = theme::palette();
    f.render_widget(
        Block::default().style(Style::default().fg(p.text_primary).bg(p.panel)),
        area,
    );
    if area.width == 0 || area.height == 0 {
        return;
    }
    let rows = app.list.rows();
    let selected = app.list.selected_row();
    // The tabs stay at the top; the rows below them scroll. A click on the
    // band beside the tabs opens the active tab's modal.
    let item = Rect {
        height: folder_item_height(area.height),
        ..area
    };
    draw_tabs(f, app, item, selected == 0, hits);
    hits.push((item, Hit::FolderSelector));
    let inner = Rect {
        y: item.bottom(),
        height: area.height - item.height,
        ..area
    };
    if inner.height == 0 {
        return;
    }

    // A row's content width: its gutter and text, right of its indent, less
    // a right margin.
    let nested = nesting(&rows);
    let width_of = |nested: usize| (inner.width as usize).saturating_sub(row_indent(nested) + 1);
    // The list's clock (set every tick), which ready's sub-sections are
    // measured from too.
    let now = app.list.now();
    let heights: Vec<u16> = rows
        .iter()
        .zip(&nested)
        .map(|(row, _)| row_height(row))
        .collect();
    let first = first_visible_row(&heights, selected.max(1), inner.height).max(1);
    let mut y = inner.y;
    let bottom = inner.y + inner.height;

    for (index, row) in rows.iter().enumerate().skip(first) {
        let height = heights[index];
        let is_selected = index == selected;
        // A selected session taller than the list shows as much of it as
        // fits, from its bottom.
        if y + height > bottom && !(is_selected && y == inner.y) {
            break;
        }
        let row_area = Rect {
            x: inner.x,
            y,
            width: inner.width,
            height: height.min(bottom - y),
        };
        let mut skip = 0;
        let mut row_hits = Vec::new();
        let lines = match row {
            ListRow::Folders => Vec::new(),
            ListRow::NewSession => {
                // The `+` in the gutter, its words where the sessions' names
                // start; at the right the current folder's `☁ Sprite`
                // shortcut.
                let room = width_of(0).saturating_sub(GUTTER);
                let label = truncate("New session", room);
                let mut spans = vec![
                    Span::styled(
                        format!("{:<GUTTER$}", "+"),
                        Style::default()
                            .fg(p.accent_green)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(
                        label.clone(),
                        Style::default()
                            .fg(if is_selected {
                                p.text_bright
                            } else {
                                p.accent_green
                            })
                            .add_modifier(Modifier::BOLD),
                    ),
                ];
                let chip_width = str_width(SPRITE_CHIP);
                let gap = room.saturating_sub(str_width(&label) + chip_width);
                if gap >= 2 {
                    spans.push(Span::raw(" ".repeat(gap)));
                    spans.push(Span::styled(SPRITE_CHIP, Style::default().fg(p.text_muted)));
                    let x = row_area.x as usize + row_indent(0) + GUTTER + str_width(&label) + gap;
                    if let Ok(x) = u16::try_from(x) {
                        row_hits.push((
                            Rect {
                                x,
                                y: row_area.y + height.saturating_sub(1),
                                width: u16::try_from(chip_width).unwrap_or(0),
                                height: 1,
                            },
                            Hit::NewSpriteSession,
                        ));
                    }
                }
                cell_lines(vec![spans], height, row_indent(0))
            }
            ListRow::FolderHeader(folder) => {
                let mut lines = vec![Line::default(); height as usize - 1];
                lines.push(folder_header_line(
                    app,
                    folder,
                    (inner.width as usize).saturating_sub(1),
                    is_selected,
                ));
                lines
            }
            ListRow::WorktreeHeader(folder, root) => {
                let mut lines = vec![Line::default(); height as usize - 1];
                lines.push(worktree_header_line(
                    app,
                    folder,
                    root,
                    (inner.width as usize).saturating_sub(1),
                    is_selected,
                ));
                lines
            }
            ListRow::SectionHeader(section) => {
                let mut lines = vec![Line::default(); height as usize - 1];
                lines.push(section_header_line(
                    app,
                    section,
                    (inner.width as usize).saturating_sub(1),
                    is_selected,
                ));
                lines
            }
            ListRow::ReadPeriodHeader(period) => {
                let mut lines = vec![Line::default(); height as usize - 1];
                lines.push(read_period_header_line(
                    app,
                    *period,
                    (inner.width as usize).saturating_sub(1),
                    is_selected,
                ));
                lines
            }
            ListRow::StatusHeader(section, status) => {
                let mut lines = vec![Line::default(); height as usize - 1];
                lines.push(status_header_line(
                    app,
                    section,
                    *status,
                    (inner.width as usize).saturating_sub(1),
                    is_selected,
                ));
                lines
            }
            ListRow::Session(session) => {
                // Its text in its header's text column, its marks in the
                // gutter before it.
                let indent = row_indent(nested[index]);
                let width = width_of(nested[index]);
                let mut content = session_content(app, session, width, is_selected, now);
                content.push(summary_line(app, session, width, is_selected));
                let hovered = app.hovered_row == Some(index);
                let dragged = app.dragged_session() == Some(&session.id);
                // The cell's content is at its bottom, after blank rows.
                let top = (height as usize).saturating_sub(content.len());
                let mut lines = cell_lines(content, height, indent);
                // The whole row, of which `row_area` shows `skip` rows on.
                let full = Rect { height, ..row_area };
                skip = height.saturating_sub(row_area.height);
                // After the name, with AI session titles on: the ↻ makes a
                // new title, a spinner while one is being made.
                if has_title_slot(app, session) {
                    let refreshing = app.title_refreshing(&session.id);
                    if let Some(refresh) =
                        mark_title(&mut lines, top, refreshing, hovered && !dragged, full)
                    {
                        row_hits.push((refresh, Hit::TitleRefresh(index)));
                    }
                }
                if dragged {
                    mark_dragged(&mut lines, indent);
                } else if hovered || session.pinned {
                    // Before the row's own target, which would take the tap.
                    // Only under the pointer: a phone (no hover) shows the ★
                    // but a tap there opens the session, never unpins it.
                    let pin = mark_pin(&mut lines, session.pinned, full, indent);
                    if let Some(pin) = pin.filter(|_| hovered) {
                        row_hits.push((pin, Hit::PinToggle(index)));
                    }
                }
                lines
            }
        };
        f.render_widget(Paragraph::new(lines).scroll((skip, 0)), row_area);
        hits.extend(
            row_hits
                .into_iter()
                .filter_map(|(area, hit)| Some((scrolled(area, skip, row_area)?, hit))),
        );
        hits.push((row_area, Hit::ListRow(index)));
        y += row_area.height;
    }

    if y < bottom && app.list.visible().is_empty() {
        let note = match &app.connection {
            Connection::Connecting => format!("   {} connecting…", get_spinner_char()),
            Connection::Connected(_) if !app.list.is_loaded() => {
                format!("   {} loading…", get_spinner_char())
            }
            Connection::Connected(_) if !app.list.filter.is_empty() => "   no matches".into(),
            Connection::Connected(_) => "   no sessions yet".into(),
            Connection::Failed(_) => "   daemon unavailable".into(),
        };
        f.render_widget(
            Paragraph::new(Span::styled(note, Style::default().fg(p.text_muted))),
            Rect {
                y: y + 1,
                height: 1,
                ..inner
            }
            .intersection(inner),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn under_the_name_its_status_under_workspaces_else_its_workspace() {
        use crate::app::testing::{harness, on_branch, view};

        let mut h = harness(vec![]);
        let mut session = view("A", "a", 0);
        session.git = on_branch("main");
        session.agent = Some(session_core::model::AgentInfo {
            kind: "opencode".into(),
            ..Default::default()
        });
        // No line for the app: a row is its name, then the line below.
        assert_eq!(session_content(&h.app, &session, 40, false, 0).len(), 1);
        let under = |h: &crate::app::testing::Harness, session: &SessionView| {
            text(&[summary_line(&h.app, session, 40, false)]).remove(0)
        };
        // Under Status (and the other tabs): its workspace.
        h.app.list.set_grouping(Grouping::Status);
        assert_eq!(under(&h, &session), "  No workspace | OpenCode");
        // Under Workspaces, whose sections name it: its status, in its mark's colour.
        h.app.list.set_grouping(Grouping::Workspace);
        session.lifecycle = session_core::model::Lifecycle::Blocked;
        assert_eq!(under(&h, &session), "  waiting for you | OpenCode");
        let line = summary_line(&h.app, &session, 40, false);
        assert_eq!(line[1].style.fg, Some(theme::palette().accent_orange));
        // An ended session says how to bring it back.
        session.status = SessionStatus::Dead;
        assert_eq!(under(&h, &session), "  dead · ⏎ revive");
        session.status = SessionStatus::Exited;
        assert_eq!(under(&h, &session), "  exited · ⏎ restart");
    }

    fn text(lines: &[Vec<Span>]) -> Vec<String> {
        lines
            .iter()
            .map(|line| line.iter().map(|span| span.content.as_ref()).collect())
            .collect()
    }

    #[test]
    fn the_line_under_the_name_shows_the_workspace_name_as_a_label() {
        use crate::app::testing::harness;
        use session_core::{ids::WorkspaceId, workspace::Workspace};
        let p = theme::palette();
        let mut h = harness(vec![]);
        h.app.list.set_grouping(Grouping::Status);
        let launch = Workspace {
            id: WorkspaceId::from_string("W1"),
            name: "Launch plans".into(),
            created_at: 0,
        };
        let infra = Workspace {
            id: WorkspaceId::from_string("W2"),
            name: "Infra".into(),
            created_at: 0,
        };
        h.app.workspaces = vec![launch.clone(), infra.clone()];
        h.app.workspace_colors = crate::components::format::RepoColors::assign(
            ["Launch plans".to_string(), "Infra".to_string()],
            p.repo_labels().len(),
        );
        // Assigned to `Launch plans`, with places the list never shows.
        let mut session = crate::app::testing::view("A", "a", 0);
        session.git = crate::app::testing::on_branch("main");
        session.places = vec![session_core::model::SessionPlace {
            path: "/srv/other".into(),
            git: None,
            last_at: 700,
            edited: true,
        }];
        session.workspace = Some(launch.id.clone());
        for selected in [false, true] {
            let line = summary_line(&h.app, &session, 40, selected);
            // A blank gutter and the workspace name.
            assert_eq!(text(&[line.clone()]), ["  Launch plans"]);
            let label = &line[1];
            assert_eq!(label.style.bg, None);
            assert!(!label.style.add_modifier.contains(Modifier::BOLD));
            assert!(p.repo_labels().contains(&label.style.fg.unwrap()));
        }
        // Different workspaces get different colours.
        let mut other = crate::app::testing::view("C", "c", 0);
        other.workspace = Some(infra.id.clone());
        let line_other = summary_line(&h.app, &other, 40, false);
        let line = summary_line(&h.app, &session, 40, false);
        assert_eq!(text(&[line_other.clone()]), ["  Infra"]);
        assert_ne!(line_other[1].style.fg, line[1].style.fg);
        // Cut at its end where the right column starts.
        let line = summary_line(&h.app, &session, 18, false);
        assert_eq!(text(&[line]), ["  Launc…"]);
        session.agent = Some(session_core::model::AgentInfo {
            kind: "claude".into(),
            ..Default::default()
        });
        let line = summary_line(&h.app, &session, 32, true);
        assert_eq!(text(&[line]), ["  Launc… | Claude Code"]);
        for width in 0..50 {
            let line = summary_line(&h.app, &session, width, false);
            let room = width.saturating_sub(GUTTER + RIGHT_COLUMN);
            let used = line[1..].iter().map(Span::width).sum::<usize>();
            assert!(used <= room, "{width}: {:?}", text(&[line]));
        }
        // Unassigned: `No workspace`, not bold.
        let plain = crate::app::testing::view("B", "b", 0);
        let line = summary_line(&h.app, &plain, 40, false);
        assert_eq!(text(&[line.clone()]), ["  No workspace"]);
        assert!(!line[1].style.add_modifier.contains(Modifier::BOLD));
        assert_eq!(line[1].style.bg, None);
        // A session row is its name and that line, after a blank row.
        assert_eq!(row_height(&ListRow::Session(&session)), 3);
    }

    #[test]
    fn rows_under_a_worktree_or_a_read_period_are_nested() {
        use crate::app::grouping::{AppKey, ReadPeriod};
        let session = crate::app::testing::view("A", "a", 0);
        let folder = ScopeRoot::from_canonical("/repo".into());
        let root = std::path::PathBuf::from("/repo/worktrees/fix");
        let section = Section::App(AppKey::new("claude"));
        let rows = [
            ListRow::Folders,
            ListRow::Session(&session),
            ListRow::FolderHeader(&folder),
            ListRow::Session(&session),
            ListRow::WorktreeHeader(&folder, &root),
            ListRow::Session(&session),
            ListRow::SectionHeader(&section),
            ListRow::Session(&session),
            ListRow::ReadPeriodHeader(ReadPeriod::LastHour),
            ListRow::Session(&session),
            ListRow::NewSession,
        ];
        // A worktree's rows two columns in, a read period's one.
        assert_eq!(nesting(&rows), [0, 0, 0, 0, 0, NEST, 0, 0, 0, READ_NEST, 0]);
        // A top-level row's text in the header's text column, its gutter
        // where the header's mark is; a nested one's in the worktree
        // header's, or a column right of ready's.
        assert_eq!(row_indent(0) + GUTTER, INDENT);
        assert_eq!(row_indent(NEST) + GUTTER, INDENT + NEST);
        assert_eq!(row_indent(READ_NEST) + GUTTER, INDENT + 1);
    }

    #[test]
    fn session_titles_are_prominent_without_increasing_row_height() {
        use crate::app::testing::{harness, view};
        let h = harness(vec![]);
        let mut session = view("A", "A descriptive session title", 0);
        session.agent = Some(session_core::model::AgentInfo {
            kind: "opencode".into(),
            ..Default::default()
        });
        let p = theme::palette();
        for width in [12, 24, 40, 80] {
            for selected in [false, true] {
                let lines = session_content(&h.app, &session, width, selected, 0);
                assert_eq!(lines.len(), 1);
                let title = &lines[0][2];
                assert!(title.style.add_modifier.contains(Modifier::BOLD));
                assert_eq!(
                    title.style.fg,
                    Some(if selected {
                        p.text_bright
                    } else {
                        p.text_unselected
                    })
                );
                assert!(lines
                    .iter()
                    .all(|line| Line::from(line.clone()).width() <= width));
            }
        }
        assert_eq!(row_height(&ListRow::Session(&session)), 3);
    }

    #[test]
    fn agent_badges_follow_the_right_aligned_time_without_a_box() {
        use crate::app::testing::{harness, view};
        use session_core::model::{AgentInfo, Lifecycle};
        let h = harness(vec![]);
        let mut session = view("A", "A very long 界 session title", 0);
        session.agent = Some(AgentInfo {
            kind: "claude".into(),
            ..Default::default()
        });
        for lifecycle in [
            Lifecycle::Working,
            Lifecycle::Idle,
            Lifecycle::Done,
            Lifecycle::Blocked,
        ] {
            session.lifecycle = lifecycle;
            for width in [12, 24, 40, 80] {
                for selected in [false, true] {
                    for pinned in [false, true] {
                        session.pinned = pinned;
                        for now in [0, 45, 1_000_000_000] {
                            let lines = session_content(&h.app, &session, width, selected, now);
                            let first = &lines[0];
                            let (mark, style) = activity_badge_at(&session, now).unwrap();
                            let badge = first.last().unwrap();
                            assert_eq!(badge.content, mark);
                            assert_eq!(badge.style.fg, style.fg);
                            assert_eq!(badge.style.bg, None, "no box");
                            assert!(badge.style.add_modifier.contains(Modifier::BOLD));
                            assert_eq!(first[first.len() - 2].content, " ");
                            let age = &first[first.len() - 3];
                            assert!(!age.content.is_empty());
                            assert!(age
                                .content
                                .chars()
                                .all(|ch| ch.is_ascii_alphanumeric() || ch == '…'));
                            if now == 0 {
                                assert_eq!(age.content, "now");
                            }
                            assert_eq!(Line::from(first.clone()).width(), width);
                            assert_eq!(first[0].content, " ", "no duplicate left-side badge");
                        }
                    }
                }
            }
        }
    }

    /// The tabs with `labels` and `marks` (given for Workspaces, Agent, Status),
    /// in the tabs' order, without Pinned.
    fn tabs(marks: [&'static str; 3], labels: [&str; 3]) -> Vec<(Grouping, &'static str, String)> {
        let given = [Grouping::Workspace, Grouping::App, Grouping::Status];
        Grouping::tabs(false)
            .iter()
            .filter(|tab| given.contains(tab))
            .map(|tab| {
                let i = given.iter().position(|t| t == tab).unwrap();
                (*tab, marks[i], labels[i].to_string())
            })
            .collect()
    }

    #[test]
    fn a_subgroups_bar_is_quieter_than_its_sections_and_fills_the_row() {
        let p = theme::palette();
        let line = subgroup_bar_line(
            "◷ ".to_string(),
            Style::default(),
            "last hour",
            "2 sessions".to_string(),
            30,
            false,
        );
        assert_eq!(line.width(), 30);
        assert!(line
            .spans
            .iter()
            .all(|s| s.style.bg == Some(p.subgroup_bar)));
        assert!(!line.spans.iter().any(|s| s.content.contains('─')));
        assert_ne!(p.subgroup_bar, p.surface);
        let selected = subgroup_bar_line(
            "◷ ".to_string(),
            Style::default(),
            "last hour",
            "2 sessions".to_string(),
            30,
            true,
        );
        assert!(selected
            .spans
            .iter()
            .all(|s| s.style.bg == Some(p.selection)));
    }

    #[test]
    fn which_tab_is_active_never_moves_the_tabs() {
        let shown = tabs(["▤", "◇", "◔"], ["web", "Agent", "Status"]);
        // Two apart at 32 columns, one apart at 28; then without the arrow,
        // two apart at 24 and one at 22.
        for (room, arrows) in [(32, true), (28, true), (24, false), (22, false)] {
            let layouts: Vec<TabLayout> = Grouping::tabs(false)
                .iter()
                .map(|active| lay_out_tabs(&shown, *active, room))
                .collect();
            assert!(
                layouts.iter().all(|layout| layout.arrows == arrows),
                "{room}: {layouts:?}"
            );
            assert!(
                layouts
                    .windows(2)
                    .all(|pair| (pair[0].gap, pair[0].width) == (pair[1].gap, pair[1].width)),
                "{layouts:?}"
            );
        }
    }

    #[test]
    fn tabs_narrow_their_gaps_then_drop_the_arrow_then_show_marks_alone_then_cut_the_label() {
        let plain = ["⊞", "◇", "◔"];
        let shown = tabs(plain, ["Workspaces", "Agent", "Status"]);
        let at = |room| {
            let layout = lay_out_tabs(&shown, Grouping::App, room);
            (layout.gap, layout.arrows, layout.compact, layout.width)
        };
        // `◔ Status    ⊞ Workspaces    ◇ Agent ▾`: 10 + 14 + 9 with every
        // filter's arrow room, two apart, then one.
        assert_eq!(at(39), (2, true, false, 37));
        assert_eq!(at(35), (1, true, false, 35));
        // `◔ Status  ⊞ Workspaces  ◇ Agent`: the names stay, the arrow goes (from
        // every tab: switching still moves nothing).
        assert_eq!(at(34), (2, false, false, 31));
        assert_eq!(at(30), (1, false, false, 29));
        // `◔  ⊞  ◇ Agent ▾`.
        assert_eq!(at(28), (2, true, true, 15));
        assert_eq!(at(14), (1, true, true, 13));
        // Then the active label is cut.
        let cut = lay_out_tabs(&shown, Grouping::App, 10);
        assert_eq!((cut.active_label.as_str(), cut.width), ("A…", 10));
        // Whatever the room, marks, labels and their width, the tabs fit
        // it once there's room for the marks and the arrow.
        let emoji = ["🗂", "🤖", "🚦"];
        for marks in [plain, emoji] {
            for labels in [
                ["Workspaces", "Agent", "Status"],
                ["Launch", "Agent", "Status"],
                ["Workspaces", "Agent", "waiting for response"],
                ["12 workspaces", "opencode", "Status"],
            ] {
                let shown = tabs(marks, labels);
                for &active in Grouping::tabs(false) {
                    for room in 14..80 {
                        let layout = lay_out_tabs(&shown, active, room);
                        assert!(layout.width <= room, "{labels:?} {active:?} {room}");
                    }
                }
            }
        }
    }

    #[test]
    fn section_headers_are_bars_that_fit_their_width_and_end_in_their_count_and_toggle() {
        use crate::app::grouping::{AppKey, StatusGroup, WorkspaceKey};
        use crate::app::testing::{harness, view};
        let mut h = harness(vec![view("A", "a", 0)]);
        let p = theme::palette();
        let sections = [
            Section::App(AppKey::new("opencode")),
            Section::Workspace(WorkspaceKey::named("Launch")),
            Section::Status(StatusGroup::WaitingForResponse),
            Section::Workspace(WorkspaceKey::UNASSIGNED),
        ];
        for section in &sections {
            for width in 24..100 {
                let line = section_header_line(&h.app, section, width, false);
                assert_eq!(line.width(), width, "{section:?} {width}");
                let text: String = line.spans.iter().map(|s| s.content.as_ref()).collect();
                assert!(
                    text.ends_with(" live ▾ ") || text.ends_with("sessions ▾ "),
                    "{text}"
                );
                // A bar: every cell on the bar's background, no rule.
                assert!(
                    line.spans
                        .iter()
                        .all(|span| span.style.bg == Some(p.surface)),
                    "{text}"
                );
                assert!(!text.contains('─'), "{text}");
            }
        }
        // Named workspace header uses its workspace colour; No workspace is muted.
        let named = section_header_line(&h.app, &sections[1], 40, false);
        let ws_colors = p.repo_labels();
        let expected_color = ws_colors[h.app.workspace_colors.of("Launch", ws_colors.len())];
        assert_eq!(named.spans[2].style.fg, Some(expected_color));
        let unassigned = section_header_line(&h.app, &sections[3], 40, false);
        assert_eq!(unassigned.spans[2].style.fg, Some(p.text_muted));
        // Selected: the selection's background, the name white.
        let line = section_header_line(&h.app, &sections[2], 40, true);
        let text: String = line.spans.iter().map(|s| s.content.as_ref()).collect();
        assert!(text.starts_with(" "), "{text}");
        assert!(text.contains(" waiting for response "), "{text}");
        assert!(text.ends_with(" no sessions ▾ "), "{text}");
        assert_eq!(line.spans[2].style.fg, Some(p.text_bright));
        assert!(line
            .spans
            .iter()
            .all(|span| span.style.bg == Some(p.selection)));
        // Collapsed: `▸`.
        h.app.list.toggle_collapsed(&sections[2]);
        let line = section_header_line(&h.app, &sections[2], 40, false);
        let text: String = line.spans.iter().map(|s| s.content.as_ref()).collect();
        assert!(text.ends_with(" no sessions ▸ "), "{text}");
    }

    #[test]
    fn scrolls_to_keep_the_selection_visible() {
        let cells = |n: usize| -> Vec<u16> {
            std::iter::once(3)
                .chain(std::iter::repeat(4).take(n))
                .collect()
        };
        let heights = cells(10);
        assert_eq!(first_visible_row(&heights, 0, 10), 0);
        // Rows 0..=4 need 3 + 4*4 = 19 lines.
        assert_eq!(first_visible_row(&heights, 4, 19), 0);
        assert_eq!(first_visible_row(&heights, 5, 19), 2);
        assert_eq!(first_visible_row(&heights, 10, 4), 10);
        assert_eq!(first_visible_row(&heights, 3, 1), 3);
        // A one-row header above the selection comes along when it fits.
        let grouped = [3, 1, 4, 4, 1, 4];
        assert_eq!(first_visible_row(&grouped, 5, 5), 4);
        assert_eq!(first_visible_row(&grouped, 5, 4), 5);
    }

    #[test]
    fn cell_content_follows_a_blank_row_and_is_indented() {
        let text = |lines: Vec<Line>| -> Vec<String> {
            lines
                .iter()
                .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect())
                .collect()
        };
        let lines = cell_lines(vec![vec![Span::raw("a")], vec![Span::raw("b")]], 3, 1);
        assert_eq!(text(lines), vec!["", " a", " b"]);
        let lines = cell_lines(vec![vec![Span::raw("new")]], 2, 3);
        assert_eq!(text(lines), vec!["", "   new"]);
    }

    #[test]
    fn sessions_take_three_rows_and_the_folder_filter_three_when_it_fits() {
        let session = crate::app::testing::view("A", "a", 1);
        assert_eq!(row_height(&ListRow::Session(&session)), 3);
        assert_eq!(row_height(&ListRow::NewSession), 2);
        assert_eq!(folder_item_height(20), 3);
        assert_eq!(folder_item_height(5), 1);
    }

    #[test]
    fn four_tabs_keep_names_at_medium_width_and_icons_in_a_narrow_sidebar() {
        let tabs: Vec<_> = Grouping::tabs(true)
            .iter()
            .map(|&g| (g, "☁", g.name().to_owned()))
            .collect();
        for &active in Grouping::tabs(true) {
            for room in 14..80 {
                let layout = lay_out_tabs(&tabs, active, room);
                assert!(layout.width <= room);
                if room >= 32 {
                    assert!(!layout.compact);
                    assert_eq!(layout.active_label, active.name());
                }
                if room == 36 {
                    assert!(layout.labels_only);
                }
                if room == 24 {
                    assert!(layout.compact);
                    assert_eq!(layout.active_label, active.name());
                }
            }
        }
    }
}
