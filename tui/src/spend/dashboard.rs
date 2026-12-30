use ratatui::{
    layout::Rect,
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::Paragraph,
    Frame,
};
use session_core::usage::{UsageGroup, UsageReport, UsageTotals};
use std::cmp::Ordering;
use std::collections::HashMap;

use super::{bar, fit, money, Spend};

const TOP: usize = 3;
const DASH: &str = "—";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Metric {
    Tokens,
    ReportedUsd,
}

impl Metric {
    fn for_spend(reported: bool) -> Self {
        if reported {
            Self::ReportedUsd
        } else {
            Self::Tokens
        }
    }

    fn title(self) -> &'static str {
        match self {
            Self::Tokens => "Tokens",
            Self::ReportedUsd => "Reported USD",
        }
    }

    fn color(self) -> Color {
        match self {
            Self::Tokens => Color::Cyan,
            Self::ReportedUsd => Color::Green,
        }
    }

    fn value(self, totals: &UsageTotals) -> Option<u64> {
        match self {
            Self::Tokens => match (totals.input, totals.output) {
                (Some(input), Some(output)) => input.checked_add(output),
                _ => None,
            },
            Self::ReportedUsd => totals.reported_usd_micros,
        }
    }

    fn text(self, value: Option<u64>) -> String {
        match value {
            Some(value) => match self {
                Self::Tokens => compact_tokens(value),
                Self::ReportedUsd => money(value),
            },
            None => DASH.into(),
        }
    }
}

fn compact_tokens(value: u64) -> String {
    if value < 1_000 {
        return value.to_string();
    }
    let (divisor, suffix): (u64, &str) = if value < 1_000_000 {
        (1_000, "K")
    } else if value < 1_000_000_000 {
        (1_000_000, "M")
    } else if value < 1_000_000_000_000 {
        (1_000_000_000, "B")
    } else {
        (1_000_000_000_000, "T")
    };
    let whole = value / divisor;
    let remainder = value % divisor;
    if whole >= 100 || remainder == 0 {
        format!("{whole}{suffix}")
    } else {
        let tenth = remainder * 10 / divisor;
        if tenth == 0 {
            format!("{whole}{suffix}")
        } else {
            format!("{whole}.{tenth}{suffix}")
        }
    }
}

#[derive(Clone, Copy)]
enum Kind {
    Model,
    Agent,
    Session,
}

impl Kind {
    fn title(self) -> &'static str {
        match self {
            Self::Model => "By model",
            Self::Agent => "By agent",
            Self::Session => "By session",
        }
    }

    fn label(self, key: &str, names: &HashMap<String, String>) -> String {
        match self {
            Self::Model => model_label(key),
            Self::Agent => agent_label(key, names),
            Self::Session => session_label(key, names),
        }
    }
}

fn normalized_label(value: &str) -> String {
    value
        .trim()
        .chars()
        .map(|ch| match ch {
            '_' | ' ' => '-',
            _ => ch.to_ascii_lowercase(),
        })
        .collect()
}

fn model_label(key: &str) -> String {
    let raw = key.trim();
    if raw.is_empty() || raw == "(unknown)" {
        return "Unknown model".into();
    }
    key.to_string()
}

fn agent_label(key: &str, names: &HashMap<String, String>) -> String {
    let raw = key.trim();
    if raw.is_empty() || raw == "(unknown)" {
        return "Unknown agent".into();
    }
    if let Some(name) = names.get(key).filter(|name| !name.is_empty()) {
        return name.clone();
    }
    match normalized_label(raw).as_str() {
        "codex" | "codex-cli" | "openai-codex" => "Codex".into(),
        "claude" | "claude-code" | "claude-cli" => "Claude Code".into(),
        "opencode" | "open-code" => "OpenCode".into(),
        "gemini" | "gemini-cli" => "Gemini".into(),
        "cursor" | "cursor-cli" => "Cursor".into(),
        _ => raw.to_string(),
    }
}

fn session_label(key: &str, names: &HashMap<String, String>) -> String {
    let raw = key.trim();
    if raw.is_empty() || raw == "(unknown)" {
        return "Unknown session".into();
    }
    if let Some(name) = names
        .get(key)
        .or_else(|| names.get(raw))
        .filter(|name| !name.is_empty())
    {
        return name.clone();
    }
    raw.to_string()
}

struct Row {
    key: String,
    label: String,
    value: Option<u64>,
}

fn ranked(
    groups: &[UsageGroup],
    kind: Kind,
    metric: Metric,
    names: &HashMap<String, String>,
) -> Vec<Row> {
    let mut rows: Vec<Row> = groups
        .iter()
        .map(|group| Row {
            key: group.key.clone(),
            label: kind.label(&group.key, names),
            value: metric.value(&group.totals),
        })
        .collect();
    rows.sort_by(|left, right| {
        let order = match (left.value, right.value) {
            (Some(a), Some(b)) => b.cmp(&a),
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
            (None, None) => Ordering::Equal,
        };
        order.then_with(|| left.key.cmp(&right.key))
    });
    rows
}

fn pad_right(text: &str, width: usize) -> String {
    let len = text.chars().count();
    if len >= width {
        text.to_string()
    } else {
        format!("{text}{}", " ".repeat(width - len))
    }
}

fn pad_left(text: &str, width: usize) -> String {
    let len = text.chars().count();
    if len >= width {
        text.to_string()
    } else {
        format!("{}{text}", " ".repeat(width - len))
    }
}

fn row_line(
    rank: usize,
    row: &Row,
    max: u64,
    metric: Metric,
    label_width: usize,
    bar_width: usize,
    value_width: usize,
) -> Line<'static> {
    let label = pad_right(&fit(&row.label, label_width), label_width);
    let value = pad_left(&fit(&metric.text(row.value), value_width), value_width);
    let mut spans = vec![
        Span::styled(format!("{rank} "), Style::default().fg(Color::DarkGray)),
        Span::styled(label, Style::default().add_modifier(Modifier::BOLD)),
        Span::raw(" "),
    ];
    match row.value {
        Some(value) => spans.push(Span::styled(
            bar(value, max, bar_width),
            Style::default().fg(metric.color()),
        )),
        None => spans.push(Span::raw(" ".repeat(bar_width))),
    }
    spans.push(Span::raw(" "));
    spans.push(Span::styled(
        value,
        if row.value.is_some() {
            Style::default()
                .fg(metric.color())
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(Color::DarkGray)
        },
    ));
    Line::from(spans)
}

fn section_lines(
    kind: Kind,
    groups: &[UsageGroup],
    metric: Metric,
    names: &HashMap<String, String>,
    width: usize,
    max_rows: usize,
) -> Vec<Line<'static>> {
    let rows = ranked(groups, kind, metric, names);
    let total = rows.len();
    let limit = max_rows.min(TOP);
    let shown = total.min(limit);
    let heading = if shown > 0 && total > shown {
        format!(
            "{}  (top {} of {} · {} omitted)",
            kind.title(),
            shown,
            total,
            total - shown
        )
    } else {
        format!("{}  ({})", kind.title(), total)
    };
    let mut lines = vec![Line::from(Span::styled(
        fit(&heading, width),
        Style::default()
            .fg(metric.color())
            .add_modifier(Modifier::BOLD),
    ))];
    if rows.is_empty() {
        if limit > 0 {
            lines.push(Line::from(Span::styled(
                fit("  no breakdown records", width),
                Style::default().fg(Color::DarkGray),
            )));
        }
        return lines;
    }
    if shown == 0 {
        return lines;
    }

    let max = rows.iter().filter_map(|row| row.value).max().unwrap_or(0);
    let value_width = rows
        .iter()
        .take(shown)
        .map(|row| metric.text(row.value).chars().count())
        .max()
        .unwrap_or(1)
        .max(1);
    let usable = width.saturating_sub(2 + 2 + value_width);
    let preferred_label = if width >= 72 {
        20
    } else if width >= 54 {
        15
    } else if width >= 40 {
        10
    } else {
        6
    };
    let min_bar = if width >= 36 { 8 } else { 0 };
    let label_width = preferred_label.min(usable.saturating_sub(min_bar));
    let bar_width = usable.saturating_sub(label_width);

    for (index, row) in rows.iter().take(shown).enumerate() {
        lines.push(row_line(
            index + 1,
            row,
            max,
            metric,
            label_width,
            bar_width,
            value_width,
        ));
    }
    lines
}

fn summary_lines(r: &UsageReport, metric: Metric, width: usize) -> Vec<Line<'static>> {
    let totals = &r.totals;
    let tasks = if totals.tasks == 0 {
        format!(
            "Tasks 0 · {} events · {} retries",
            totals.events, totals.retries
        )
    } else {
        let rate = totals.succeeded as f64 * 100.0 / totals.tasks as f64;
        format!(
            "Tasks {} · {} succeeded · {} failed · {} retries · {:.0}% success",
            totals.tasks, totals.succeeded, totals.failed, totals.retries, rate
        )
    };
    let tokens = Metric::Tokens.text(Metric::Tokens.value(totals));
    let reported = Metric::ReportedUsd.text(Metric::ReportedUsd.value(totals));
    let rest = format!(
        " · tokens {tokens} · reported spend {reported} · unknown {} · subs {}",
        totals.unknown_costs, totals.subscriptions
    );
    let title = fit(&format!("Metric {}", metric.title()), width);
    let rest_budget = width.saturating_sub(title.chars().count());
    let rest = if rest.chars().count() <= rest_budget {
        rest
    } else {
        fit(&rest, rest_budget)
    };
    vec![
        Line::from(Span::styled(
            fit(&tasks, width),
            Style::default().fg(Color::White),
        )),
        Line::from(vec![
            Span::styled(
                title,
                Style::default()
                    .fg(metric.color())
                    .add_modifier(Modifier::BOLD),
            ),
            Span::raw(rest),
        ]),
    ]
}

pub(super) fn draw_dashboard(f: &mut Frame, area: Rect, s: &Spend, r: &UsageReport) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let width = area.width as usize;
    let height = area.height as usize;
    let metric = Metric::for_spend(s.reported);

    let breakdowns_empty = r.breakdowns.as_ref().map_or(true, |breakdowns| {
        breakdowns.model.is_empty()
            && breakdowns.harness.is_empty()
            && breakdowns.session.is_empty()
    });
    if r.totals.events == 0 && r.groups.is_empty() && r.events.is_empty() && breakdowns_empty {
        let lines = vec![
            Line::from(Span::styled(
                fit("No usage records in this range.", width),
                Style::default()
                    .fg(Color::Yellow)
                    .add_modifier(Modifier::BOLD),
            )),
            Line::from(Span::styled(
                fit("Try 2 for 7d, 3 for month, or / for a custom range.", width),
                Style::default().fg(Color::DarkGray),
            )),
        ];
        f.render_widget(Paragraph::new(lines), area);
        return;
    }

    let Some(breakdowns) = r.breakdowns.as_ref() else {
        let mut lines = vec![
            Line::from(Span::styled(
                fit("Breakdowns unavailable from this daemon.", width),
                Style::default()
                    .fg(Color::Yellow)
                    .add_modifier(Modifier::BOLD),
            )),
            Line::from(Span::styled(
                fit(
                    "Showing totals only. Press d for Details or r to refresh.",
                    width,
                ),
                Style::default().fg(Color::DarkGray),
            )),
        ];
        if height >= 6 {
            lines.push(Line::from(""));
            lines.extend(summary_lines(r, metric, width));
        }
        f.render_widget(Paragraph::new(lines), area);
        return;
    };

    let mut lines = Vec::new();
    let sections: [(Kind, &[UsageGroup]); 3] = [
        (Kind::Model, &breakdowns.model),
        (Kind::Agent, &breakdowns.harness),
        (Kind::Session, &breakdowns.session),
    ];
    let section_count = sections.len();
    let budget = height
        .saturating_sub(section_count)
        .min(section_count * TOP);
    let mut row_caps = [0usize; 3];
    for index in 0..budget {
        row_caps[index % section_count] += 1;
    }
    for (index, (kind, groups)) in sections.into_iter().enumerate() {
        lines.extend(section_lines(
            kind,
            groups,
            metric,
            &s.names,
            width,
            row_caps[index],
        ));
    }
    f.render_widget(Paragraph::new(lines), area);
}
