use chrono::{DateTime, FixedOffset, TimeZone, Utc};
use ratatui::{
    layout::{Constraint, Direction, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::Paragraph,
    Frame,
};
use session_core::usage::{UsageEvent, UsageGroup, UsageQuery, UsageReport, UsageTotals};
use std::collections::HashMap;

use super::Spend;

#[path = "dashboard.rs"]
mod dashboard;

fn amount(micros: u64) -> String {
    let whole = micros / 1_000_000;
    let frac = micros % 1_000_000;
    if frac == 0 {
        return format!("{whole}.00");
    }
    let mut digits = format!("{frac:06}");
    while digits.ends_with('0') && digits.len() > 2 {
        digits.pop();
    }
    format!("{whole}.{digits}")
}

fn money(v: u64) -> String {
    format!("${}", amount(v))
}

fn usd(v: Option<u64>) -> String {
    v.map(money).unwrap_or_else(|| "n/a".into())
}

fn credit_amount(v: Option<u64>) -> String {
    v.map(amount).unwrap_or_else(|| "n/a".into())
}

fn opt(v: Option<u64>) -> String {
    v.map(|v| v.to_string()).unwrap_or_else(|| "n/a".into())
}

fn dur(ms: Option<u64>) -> String {
    let Some(ms) = ms else {
        return "n/a".into();
    };
    if ms < 1_000 {
        format!("{ms}ms")
    } else if ms < 60_000 {
        format!("{}.{}s", ms / 1_000, (ms % 1_000) / 100)
    } else if ms < 3_600_000 {
        format!("{}m{:02}s", ms / 60_000, (ms % 60_000) / 1_000)
    } else if ms < 86_400_000 {
        format!("{}h{:02}m", ms / 3_600_000, (ms % 3_600_000) / 60_000)
    } else {
        format!("{}d{:02}h", ms / 86_400_000, (ms % 86_400_000) / 3_600_000)
    }
}

fn offset_label(m: i32) -> String {
    if m == 0 {
        return "UTC".into();
    }
    let a = (m as i64).abs();
    format!(
        "UTC{}{:02}:{:02}",
        if m < 0 { '-' } else { '+' },
        a / 60,
        a % 60
    )
}

fn local(ms: i64, offset_minutes: i32) -> Option<DateTime<FixedOffset>> {
    let offset = FixedOffset::east_opt(offset_minutes.saturating_mul(60))
        .or_else(|| FixedOffset::east_opt(0))?;
    Utc.timestamp_millis_opt(ms)
        .single()
        .map(|dt| dt.with_timezone(&offset))
}

fn stamp(ms: i64, offset: i32) -> String {
    local(ms, offset)
        .map(|dt| dt.format("%Y-%m-%d %H:%M").to_string())
        .unwrap_or_else(|| "n/a".into())
}

fn named(id: &str, names: &HashMap<String, String>) -> String {
    if id.is_empty() {
        return "(unknown)".into();
    }
    match names.get(id) {
        Some(name) if !name.is_empty() && name != id => format!("{name} ({id})"),
        _ => id.to_string(),
    }
}

fn display_name(id: &str, names: &HashMap<String, String>) -> String {
    if id.is_empty() {
        return "(unknown)".into();
    }
    match names.get(id) {
        Some(name) if !name.is_empty() => name.clone(),
        _ => id.to_string(),
    }
}

fn group_label(group_by: &str, key: &str, offset: i32, names: &HashMap<String, String>) -> String {
    match group_by {
        "day" => key
            .parse::<i64>()
            .ok()
            .and_then(|ms| local(ms, offset))
            .map(|dt| dt.format("%Y-%m-%d").to_string())
            .unwrap_or_else(|| named(key, names)),
        "hour" => key
            .parse::<i64>()
            .ok()
            .and_then(|ms| local(ms, offset))
            .map(|dt| dt.format("%Y-%m-%d %H:%M").to_string())
            .unwrap_or_else(|| named(key, names)),
        _ => named(key, names),
    }
}

fn filter_text(q: &UsageQuery, names: &HashMap<String, String>) -> String {
    let mut parts = Vec::new();
    let fields = [
        ("session", &q.session_id),
        ("workspace", &q.workspace_id),
        ("machine", &q.machine),
        ("harness", &q.harness),
        ("provider", &q.provider),
        ("model", &q.model),
        ("effort", &q.effort),
        ("status", &q.status),
        ("run", &q.run_id),
    ];
    for (key, value) in fields {
        if let Some(value) = value {
            parts.push(format!("{key}={}", display_name(value, names)));
        }
    }
    if let Some(delegated) = q.delegated {
        parts.push(format!("delegated={delegated}"));
    }
    if parts.is_empty() {
        "all".into()
    } else {
        parts.join(" ")
    }
}

fn avg_success(t: &UsageTotals) -> String {
    if t.succeeded == 0 {
        return "n/a".into();
    }
    let mut parts = Vec::new();
    if let Some(v) = t.reported_success_micros {
        parts.push(format!("reported {}", money(v / t.succeeded)));
    }
    if let Some(v) = t.estimated_success_micros {
        parts.push(format!("estimated {}", money(v / t.succeeded)));
    }
    if parts.is_empty() {
        "n/a".into()
    } else {
        parts.join(" / ")
    }
}

fn summary_lines(r: &UsageReport) -> Vec<String> {
    let t = &r.totals;
    vec![
        format!(
            "Tokens: in {} (cache r {} w {}) out {} (reason {})",
            opt(t.input),
            opt(t.cached),
            opt(t.cache_write),
            opt(t.output),
            opt(t.reasoning)
        ),
        format!(
            "Activity: {} requests | {} events | duration {}",
            opt(t.requests),
            t.events,
            dur(t.duration_ms)
        ),
        format!(
            "Tasks: {} total | {} succeeded | {} failed | {} retries",
            t.tasks, t.succeeded, t.failed, t.retries
        ),
        format!(
            "Costs (incl paid failures): reported {} | estimated {} | credits {}",
            usd(t.reported_usd_micros),
            usd(t.estimated_usd_micros),
            credit_amount(t.estimated_credit_micros)
        ),
        format!(
            "Unknowns: unknown-cost {} | subscriptions {} | reported/est events {}/{}",
            t.unknown_costs, t.subscriptions, t.reported_events, t.estimated_events
        ),
        format!(
            "Direct: rep {} est {} cr {} | {}t {}ok {}fail {}r unk {}",
            usd(r.direct.reported_usd_micros),
            usd(r.direct.estimated_usd_micros),
            credit_amount(r.direct.estimated_credit_micros),
            r.direct.tasks,
            r.direct.succeeded,
            r.direct.failed,
            r.direct.retries,
            r.direct.unknown_costs
        ),
        format!(
            "Delegated: rep {} est {} cr {} | {}t {}ok {}fail {}r unk {}",
            usd(r.delegated.reported_usd_micros),
            usd(r.delegated.estimated_usd_micros),
            credit_amount(r.delegated.estimated_credit_micros),
            r.delegated.tasks,
            r.delegated.succeeded,
            r.delegated.failed,
            r.delegated.retries,
            r.delegated.unknown_costs
        ),
        format!("Avg successful task: {}", avg_success(t)),
    ]
}

fn status_text(s: &Spend) -> String {
    let mut parts = Vec::new();
    if let Some(buf) = &s.input {
        let mode = buf
            .chars()
            .next()
            .map(|c| c.to_string())
            .unwrap_or_else(|| "?".into());
        parts.push(format!("EDIT [{mode}] {buf}█"));
    }
    if s.loading {
        parts.push("LOADING...".into());
    }
    if let Some(error) = &s.error {
        parts.push(format!("ERROR: {error}"));
    }
    if let Some(r) = &s.report {
        parts.push(if r.enabled {
            "collection on".into()
        } else {
            "collection disabled".into()
        });
        if r.partial {
            parts.push("PARTIAL".into());
        }
        if r.more {
            parts.push("more".into());
        }
        parts.push(format!(
            "updated {}",
            if r.updated_ms > 0 {
                stamp(r.updated_ms, s.query.offset_minutes)
            } else {
                "n/a".into()
            }
        ));
        parts.push(format!("retention {}d", r.retention_days));
        if !r.coverage.is_empty() {
            parts.push(format!("coverage {}", r.coverage.join(",")));
        }
    } else if !s.loading && s.error.is_none() {
        parts.push("OFFLINE / no report".into());
    }
    parts.join(" | ")
}

fn selected_style(selected: bool) -> Style {
    if selected {
        Style::default()
            .fg(Color::Black)
            .bg(Color::Cyan)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default()
    }
}

fn fit(text: &str, width: usize) -> String {
    if width == 0 {
        return String::new();
    }
    if text.chars().count() <= width {
        return text.to_string();
    }
    if width == 1 {
        return "…".into();
    }
    let mut out: String = text.chars().take(width - 1).collect();
    out.push('…');
    out
}

fn wrap_text(text: &str, width: usize) -> Vec<String> {
    if width == 0 {
        return vec![String::new()];
    }
    let mut lines = Vec::new();
    let mut current = String::new();
    for word in text.split_whitespace() {
        let word_len = word.chars().count();
        if word_len > width {
            if !current.is_empty() {
                lines.push(std::mem::take(&mut current));
            }
            let mut chunk = String::new();
            for ch in word.chars() {
                if chunk.chars().count() == width {
                    lines.push(std::mem::take(&mut chunk));
                }
                chunk.push(ch);
            }
            current = chunk;
            continue;
        }
        let current_len = current.chars().count();
        if current.is_empty() {
            current.push_str(word);
        } else if current_len + 1 + word_len <= width {
            current.push(' ');
            current.push_str(word);
        } else {
            lines.push(std::mem::take(&mut current));
            current.push_str(word);
        }
    }
    if !current.is_empty() || lines.is_empty() {
        lines.push(current);
    }
    lines
}

fn trend_cost(t: &UsageTotals) -> u64 {
    t.reported_usd_micros
        .or(t.estimated_usd_micros)
        .unwrap_or(0)
}

fn bar(value: u64, max: u64, width: usize) -> String {
    if width == 0 {
        return String::new();
    }
    let filled = if max == 0 || value == 0 {
        0
    } else {
        ((value as u128 * width as u128) / max as u128).max(1) as usize
    };
    let filled = filled.min(width);
    format!("{}{}", "█".repeat(filled), "░".repeat(width - filled))
}

fn group_suffix(t: &UsageTotals) -> String {
    format!(
        "rep {} est {} cr {} | {}t {}f {}r unk {}",
        usd(t.reported_usd_micros),
        usd(t.estimated_usd_micros),
        credit_amount(t.estimated_credit_micros),
        t.tasks,
        t.failed,
        t.retries,
        t.unknown_costs
    )
}

fn group_row_lines(
    group: &UsageGroup,
    selected: bool,
    width: usize,
    group_by: &str,
    offset: i32,
    names: &HashMap<String, String>,
    max_trend: u64,
) -> Vec<Line<'static>> {
    let label = group_label(group_by, &group.key, offset, names);
    let suffix = group_suffix(&group.totals);
    let trend = group_by == "day";
    let bar_text = if trend {
        bar(trend_cost(&group.totals), max_trend, 8)
    } else {
        String::new()
    };
    let mark = if selected { "▶" } else { " " };
    let style = selected_style(selected);
    let bar_part_len = if trend {
        1 + bar_text.chars().count()
    } else {
        0
    };
    let fixed = 2 + bar_part_len + 1 + suffix.chars().count();
    let budget = width.saturating_sub(fixed);
    let label_len = label.chars().count();
    let required = if matches!(group_by, "day" | "hour") {
        label_len
    } else {
        8.min(label_len)
    };
    if budget >= required {
        let label = fit(&label, budget);
        let bar_part = if trend {
            format!(" {bar_text}")
        } else {
            String::new()
        };
        let text = format!("{mark} {label}{bar_part} {suffix}");
        vec![Line::from(Span::styled(fit(&text, width), style))]
    } else {
        let first = if trend {
            fit(&format!("{mark} {label} {bar_text}"), width)
        } else {
            fit(&format!("{mark} {label}"), width)
        };
        let second = fit(&format!("  {suffix}"), width);
        vec![
            Line::from(Span::styled(first, style)),
            Line::from(Span::styled(second, style)),
        ]
    }
}

fn draw_overview(f: &mut Frame, area: Rect, s: &Spend, r: &UsageReport) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let width = area.width as usize;
    let t = &r.totals;
    if t.events == 0 && r.groups.is_empty() && r.events.is_empty() {
        f.render_widget(
            Paragraph::new("No usage records in this range.")
                .style(Style::default().fg(Color::Yellow)),
            area,
        );
        return;
    }

    let mut summary = Vec::new();
    for text in summary_lines(r) {
        for line in wrap_text(&text, width) {
            summary.push(Line::from(line));
        }
    }
    let body_h = area.height as usize;
    let max_summary = body_h.saturating_sub(3).max(1).min(body_h);
    let summary_h = summary.len().min(max_summary);
    let summary_area = Rect {
        x: area.x,
        y: area.y,
        width: area.width,
        height: summary_h as u16,
    };
    f.render_widget(Paragraph::new(summary), summary_area);

    let rest = Rect {
        x: area.x,
        y: area.y + summary_h as u16,
        width: area.width,
        height: area.height - summary_h as u16,
    };
    if rest.height == 0 {
        return;
    }
    let day = s.query.group_by == "day";
    let heading_text = if day {
        format!(
            "Groups ({}) · bars: reported/est · ↑↓ Enter",
            r.groups.len()
        )
    } else {
        format!("Groups ({}) · ↑↓ select · Enter open", r.groups.len())
    };
    f.render_widget(
        Paragraph::new(Line::from(Span::styled(
            fit(&heading_text, width),
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        ))),
        Rect {
            x: rest.x,
            y: rest.y,
            width: rest.width,
            height: 1,
        },
    );
    let list_area = Rect {
        x: rest.x,
        y: rest.y + 1,
        width: rest.width,
        height: rest.height.saturating_sub(1),
    };
    if list_area.height == 0 {
        return;
    }

    let max_trend = if day {
        r.groups
            .iter()
            .map(|group| trend_cost(&group.totals))
            .max()
            .unwrap_or(0)
    } else {
        0
    };
    let selected = if r.groups.is_empty() {
        0
    } else {
        s.selected.min(r.groups.len() - 1)
    };
    let mut lines = Vec::new();
    let mut sel_start = 0usize;
    let mut sel_end = 0usize;
    for (i, group) in r.groups.iter().enumerate() {
        let start = lines.len();
        let mut row = group_row_lines(
            group,
            i == selected,
            width,
            &s.query.group_by,
            s.query.offset_minutes,
            &s.names,
            max_trend,
        );
        if i == selected {
            sel_start = start;
            sel_end = start + row.len();
        }
        lines.append(&mut row);
    }
    if lines.is_empty() {
        lines.push(Line::from("  (no groups)"));
    }
    let height = list_area.height as usize;
    let scroll = if !r.groups.is_empty() && sel_end > height {
        sel_end.saturating_sub(height).min(sel_start)
    } else {
        0
    };
    f.render_widget(
        Paragraph::new(lines).scroll((scroll.min(u16::MAX as usize) as u16, 0)),
        list_area,
    );
}

fn event_list_line(event: &UsageEvent, idx: usize, selected: bool, width: usize) -> Line<'static> {
    let status = if event.status.is_empty() {
        "?"
    } else {
        event.status.as_str()
    };
    let model = event
        .model
        .as_deref()
        .filter(|value| !value.is_empty())
        .unwrap_or("(unknown)");
    let effort = event
        .effort
        .as_deref()
        .filter(|value| !value.is_empty())
        .unwrap_or("-");
    let cost = match (event.reported_usd_micros, event.estimated_usd_micros) {
        (Some(r), Some(e)) => format!("rep {} est {}", money(r), money(e)),
        (Some(r), None) => format!("rep {}", money(r)),
        (None, Some(e)) => format!("est {}", money(e)),
        _ => "cost n/a".into(),
    };
    let mark = if selected { "▶" } else { " " };
    let head = format!("{mark} {idx:>3} {status} ");
    let tail = format!(" {cost}");
    let fixed = head.chars().count() + tail.chars().count();
    let mid = format!("model={model} effort={effort}");
    let mid = fit(&mid, width.saturating_sub(fixed));
    let text = format!("{head}{mid}{tail}");
    Line::from(Span::styled(fit(&text, width), selected_style(selected)))
}

fn event_detail_lines(
    event: &UsageEvent,
    idx: usize,
    offset: i32,
    names: &HashMap<String, String>,
    width: usize,
) -> Vec<Line<'static>> {
    let status = if event.status.is_empty() {
        "?"
    } else {
        event.status.as_str()
    };
    let parent = event
        .parent_run_id
        .as_deref()
        .filter(|value| !value.is_empty())
        .map(|id| named(id, names))
        .unwrap_or_else(|| "-".into());
    let subscription = match event.subscription {
        Some(true) => "yes",
        Some(false) => "no",
        None => "n/a",
    };
    let basis = event
        .cost_source
        .as_deref()
        .filter(|value| !value.is_empty())
        .unwrap_or("-");
    let texts = [
        format!(
            "Selected #{idx}  at {}  status {status}  retry {}",
            stamp(event.at_ms, offset),
            event.retry
        ),
        format!(
            "event {}  run {}  task {}",
            named(&event.id, names),
            named(&event.run_id, names),
            event
                .task_id
                .as_deref()
                .map(|id| named(id, names))
                .unwrap_or_else(|| "-".into())
        ),
        format!(
            "parent {parent}  delegated {}  subscription {subscription}  basis {basis}",
            event.delegated
        ),
        format!(
            "source {}  machine {}  harness {}",
            named(&event.source, names),
            named(&event.machine, names),
            named(&event.harness, names)
        ),
        format!(
            "session {}  workspace {}",
            event
                .session_id
                .as_deref()
                .map(|id| named(id, names))
                .unwrap_or_else(|| "-".into()),
            event
                .workspace_id
                .as_deref()
                .map(|id| named(id, names))
                .unwrap_or_else(|| "-".into())
        ),
        format!(
            "provider {}  model {}  effort {}",
            event
                .provider
                .as_deref()
                .filter(|v| !v.is_empty())
                .unwrap_or("-"),
            event
                .model
                .as_deref()
                .filter(|v| !v.is_empty())
                .unwrap_or("-"),
            event
                .effort
                .as_deref()
                .filter(|v| !v.is_empty())
                .unwrap_or("-")
        ),
        format!(
            "tokens in {} (cache r {} w {}) out {} (reason {})",
            opt(event.input),
            opt(event.cached),
            opt(event.cache_write),
            opt(event.output),
            opt(event.reasoning)
        ),
        format!(
            "requests {}  duration {}",
            opt(event.requests),
            dur(event.duration_ms)
        ),
        format!(
            "cost reported {}  estimated {}  credits {}",
            usd(event.reported_usd_micros),
            usd(event.estimated_usd_micros),
            credit_amount(event.estimated_credit_micros)
        ),
    ];
    let mut lines = Vec::new();
    for text in texts {
        for line in wrap_text(&text, width) {
            lines.push(Line::from(line));
        }
    }
    lines
}

fn draw_detail(f: &mut Frame, area: Rect, s: &Spend, r: &UsageReport) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let width = area.width as usize;
    let events = &r.events;
    let total = r.totals.events;
    let page = if s.query.limit > 0 {
        s.query.offset as u64 / s.query.limit as u64 + 1
    } else {
        1
    };
    let start = if events.is_empty() {
        0
    } else {
        s.query.offset.saturating_add(1)
    };
    let end = if events.is_empty() {
        0
    } else {
        s.query.offset.saturating_add(events.len() as u32)
    };
    let limit = if s.query.limit == 0 {
        "n/a".to_string()
    } else {
        s.query.limit.to_string()
    };
    let header = fit(
        &format!(
            "Events: page {} | showing {}-{} of {}{} | limit {}{}",
            page,
            start,
            end,
            total,
            if r.more { "+" } else { "" },
            limit,
            if events.is_empty() {
                " | no events on this page"
            } else {
                ""
            }
        ),
        width,
    );
    if events.is_empty() {
        f.render_widget(
            Paragraph::new(Line::from(Span::styled(
                header,
                Style::default().fg(Color::Cyan),
            ))),
            area,
        );
        return;
    }

    let selected = s.selected.min(events.len() - 1);
    let detail = event_detail_lines(
        &events[selected],
        s.query.offset as usize + selected + 1,
        s.query.offset_minutes,
        &s.names,
        width,
    );
    let body_h = area.height as usize;
    let max_list = events.len().saturating_add(1).min(7).max(1);
    let min_list = body_h.min(2);
    let detail_h = detail.len().min(body_h.saturating_sub(min_list).max(1));
    let list_h = max_list.min(body_h.saturating_sub(detail_h)).max(1);
    let list_h = list_h.min(body_h);
    let detail_area_h = body_h
        .saturating_sub(list_h)
        .max(1)
        .min(body_h.saturating_sub(list_h).max(0));

    let list_header = Rect {
        x: area.x,
        y: area.y,
        width: area.width,
        height: 1,
    };
    f.render_widget(
        Paragraph::new(Line::from(Span::styled(
            header,
            Style::default().fg(Color::Cyan),
        ))),
        list_header,
    );
    let rows_h = list_h.saturating_sub(1);
    if rows_h > 0 {
        let row_start = selected.saturating_sub(rows_h - 1);
        let mut rows = Vec::new();
        for (i, event) in events.iter().enumerate().skip(row_start).take(rows_h) {
            let idx = s.query.offset as usize + i + 1;
            rows.push(event_list_line(event, idx, i == selected, width));
        }
        f.render_widget(
            Paragraph::new(rows),
            Rect {
                x: area.x,
                y: area.y + 1,
                width: area.width,
                height: rows_h as u16,
            },
        );
    }
    if detail_area_h > 0 {
        let detail_y = area.y + list_h as u16;
        let detail_h = area.height.saturating_sub(list_h as u16);
        if detail_h > 0 {
            f.render_widget(
                Paragraph::new(detail).style(Style::default().fg(Color::White)),
                Rect {
                    x: area.x,
                    y: detail_y,
                    width: area.width,
                    height: detail_h,
                },
            );
        }
    }
}

fn footer_lines(width: u16, dashboard: bool) -> Vec<&'static str> {
    if dashboard {
        if width >= 70 {
            vec![
                "1 today  2 7d  3 month  4 1h  5 2h  6 4h  7 8h  8 12h  9 24h  / custom",
                "d Details  m metric  s session  w workspace  a all  Esc back",
                "z zone  r refresh  p privacy",
            ]
        } else {
            vec![
                "1 today 2 7d 3 month 4 1h 5 2h 6 4h",
                "7 8h 8 12h 9 24h / custom",
                "d Details m metric s session w workspace a all",
                "Esc back z zone r refresh p privacy",
            ]
        }
    } else if width >= 70 {
        vec![
            "←→ group  ↑↓ select  Enter drill  Esc back  [ ] page  d Dashboard",
            "1 today  2 7d  3 month  4 1h  5 2h  6 4h  7 8h  8 12h  9 24h  / custom",
            "s session  w workspace  a all  z zone  r refresh  p privacy",
        ]
    } else {
        vec![
            "←→ group ↑↓ select Enter drill Esc back [ ] page d Dashboard",
            "1 today 2 7d 3 month 4 1h 5 2h 6 4h 7 8h",
            "8 12h 9 24h / custom s session w workspace",
            "a all z zone r refresh p privacy",
        ]
    }
}

pub fn draw(f: &mut Frame, s: &Spend) {
    let area = f.size();
    if area.width == 0 || area.height == 0 {
        return;
    }
    let footer = footer_lines(area.width, s.dashboard);
    let footer_h = footer.len() as u16;
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3),
            Constraint::Min(1),
            Constraint::Length(footer_h),
        ])
        .split(area);
    let width = chunks[0].width as usize;
    let mode = if s.dashboard {
        let metric = if s.reported { "Reported USD" } else { "Tokens" };
        format!("DASHBOARD · {metric}")
    } else if s.detail {
        "EVENT DETAIL".into()
    } else {
        "GROUPS".into()
    };
    let period = if s.period.is_empty() {
        "custom"
    } else {
        s.period.as_str()
    };
    let group = if s.query.group_by.trim().is_empty() {
        "none"
    } else {
        s.query.group_by.as_str()
    };
    let mut title = vec![
        Span::styled(
            "Usage & Spend",
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw(" "),
        Span::styled(format!("[{period}]"), Style::default().fg(Color::Yellow)),
        Span::raw(" "),
        Span::styled(
            mode,
            Style::default()
                .fg(Color::Magenta)
                .add_modifier(Modifier::BOLD),
        ),
    ];
    if !s.dashboard {
        title.push(Span::raw(format!("  group={group}")));
    }
    let header = vec![
        Line::from(title),
        Line::from(fit(
            &format!(
                "{} → {} | {} | scopes: {}",
                stamp(s.query.from_ms, s.query.offset_minutes),
                stamp(s.query.to_ms, s.query.offset_minutes),
                offset_label(s.query.offset_minutes),
                filter_text(&s.query, &s.names)
            ),
            width,
        )),
        Line::from(fit(&status_text(s), width)),
    ];
    if chunks[0].width > 0 && chunks[0].height > 0 {
        f.render_widget(Paragraph::new(header), chunks[0]);
    }
    let body = chunks[1];
    if body.width > 0 && body.height > 0 {
        if let Some(report) = &s.report {
            if s.dashboard {
                dashboard::draw_dashboard(f, body, s, report);
            } else if s.detail {
                draw_detail(f, body, s, report);
            } else {
                draw_overview(f, body, s, report);
            }
        } else {
            let message = if s.loading {
                "Loading usage...".to_string()
            } else if let Some(error) = &s.error {
                format!("Error: {error}")
            } else {
                "Offline / no usage report. Press r to refresh.".to_string()
            };
            let color = if s.error.is_some() {
                Color::Red
            } else {
                Color::Yellow
            };
            f.render_widget(
                Paragraph::new(fit(&message, body.width as usize))
                    .style(Style::default().fg(color)),
                body,
            );
        }
    }
    if chunks[2].width > 0 && chunks[2].height > 0 {
        let lines: Vec<Line> = footer
            .into_iter()
            .map(|line| {
                Line::from(Span::styled(
                    fit(line, width),
                    Style::default().fg(Color::DarkGray),
                ))
            })
            .collect();
        f.render_widget(Paragraph::new(lines), chunks[2]);
    }
}
