use std::collections::{BTreeMap, HashSet};

use super::*;

mod totals;

pub fn report(events: &[UsageEvent], query: &UsageQuery) -> Result<UsageReport, String> {
    if query.from_ms < 0 {
        return Err("from_ms must not be negative".to_string());
    }
    if query.from_ms >= query.to_ms {
        return Err("invalid interval: from_ms must be less than to_ms".to_string());
    }
    if !(-840..=840).contains(&query.offset_minutes) {
        return Err("offset_minutes must be between -840 and 840".to_string());
    }

    let mut matched: Vec<&UsageEvent> = events.iter().filter(|e| matches(e, query)).collect();
    matched.sort_by(|a, b| {
        b.at_ms
            .cmp(&a.at_ms)
            .then_with(|| a.machine.cmp(&b.machine))
            .then_with(|| a.source.cmp(&b.source))
            .then_with(|| a.id.cmp(&b.id))
    });
    let mut seen = HashSet::new();
    matched.retain(|e| seen.insert((e.machine.clone(), e.source.clone(), e.id.clone())));

    let direct_events: Vec<&UsageEvent> =
        matched.iter().copied().filter(|e| !e.delegated).collect();
    let delegated_events: Vec<&UsageEvent> =
        matched.iter().copied().filter(|e| e.delegated).collect();

    let groups = group_events(&matched, query);

    let breakdowns = if query.breakdowns {
        Some(build_breakdowns(&matched, query, &groups))
    } else {
        None
    };

    let offset = query.offset as usize;
    let limit = if query.limit == 0 {
        50
    } else {
        query.limit.min(200)
    };
    let limit = limit as usize;
    let start = offset.min(matched.len());
    let end = start.saturating_add(limit).min(matched.len());
    let events = matched[start..end]
        .iter()
        .map(|e| UsageEvent::clone(*e))
        .collect();
    let more = end < matched.len();

    Ok(UsageReport {
        totals: totals::summarize(&matched),
        direct: totals::summarize(&direct_events),
        delegated: totals::summarize(&delegated_events),
        groups,
        breakdowns,
        events,
        more,
        ..UsageReport::default()
    })
}

fn group_events(events: &[&UsageEvent], query: &UsageQuery) -> Vec<UsageGroup> {
    let mut buckets: BTreeMap<String, Vec<&UsageEvent>> = BTreeMap::new();
    for event in events {
        buckets
            .entry(group_key(event, query))
            .or_default()
            .push(*event);
    }
    buckets
        .into_iter()
        .map(|(key, events)| UsageGroup {
            key,
            totals: totals::summarize(&events),
        })
        .collect()
}

fn build_breakdowns(
    events: &[&UsageEvent],
    query: &UsageQuery,
    groups: &[UsageGroup],
) -> UsageBreakdowns {
    let mut breakdown_query = query.clone();
    let mut groups_for = |group_by: &str| -> Vec<UsageGroup> {
        if group_by_name(&query.group_by) == group_by {
            groups.to_vec()
        } else {
            breakdown_query.group_by = group_by.to_string();
            group_events(events, &breakdown_query)
        }
    };
    UsageBreakdowns {
        model: groups_for("model"),
        harness: groups_for("harness"),
        session: groups_for("session"),
    }
}

fn group_by_name(group_by: &str) -> &str {
    match group_by {
        "workspace" | "session" | "machine" | "provider" | "model" | "effort" | "status"
        | "run" | "delegated" | "day" | "hour" | "harness" => group_by,
        _ => "harness",
    }
}

fn matches(e: &UsageEvent, q: &UsageQuery) -> bool {
    e.at_ms >= q.from_ms
        && e.at_ms < q.to_ms
        && opt_matches(&e.session_id, &q.session_id)
        && opt_matches(&e.workspace_id, &q.workspace_id)
        && str_matches(&e.machine, &q.machine)
        && str_matches(&e.harness, &q.harness)
        && opt_matches(&e.provider, &q.provider)
        && opt_matches(&e.model, &q.model)
        && opt_matches(&e.effort, &q.effort)
        && str_matches(&e.status, &q.status)
        && str_matches(&e.run_id, &q.run_id)
        && q.delegated.map_or(true, |d| e.delegated == d)
}

fn opt_matches(value: &Option<String>, filter: &Option<String>) -> bool {
    match filter {
        None => true,
        Some(f) if f == "(unknown)" => value.is_none(),
        Some(f) => value.as_deref() == Some(f.as_str()),
    }
}

fn str_matches(value: &str, filter: &Option<String>) -> bool {
    match filter {
        None => true,
        Some(f) if f == "(unknown)" => false,
        Some(f) => value == f,
    }
}

fn opt_key(value: &Option<String>) -> String {
    value.as_deref().unwrap_or("(unknown)").to_string()
}

fn group_key(e: &UsageEvent, q: &UsageQuery) -> String {
    match group_by_name(&q.group_by) {
        "workspace" => opt_key(&e.workspace_id),
        "session" => opt_key(&e.session_id),
        "machine" => e.machine.clone(),
        "provider" => opt_key(&e.provider),
        "model" => opt_key(&e.model),
        "effort" => opt_key(&e.effort),
        "status" => e.status.clone(),
        "run" => e.run_id.clone(),
        "delegated" => e.delegated.to_string(),
        "day" => bucket_start(e.at_ms, 86_400_000, q.offset_minutes).to_string(),
        "hour" => bucket_start(e.at_ms, 3_600_000, q.offset_minutes).to_string(),
        _ => e.harness.clone(),
    }
}

fn bucket_start(at_ms: i64, size: i64, offset_minutes: i32) -> i64 {
    let offset = offset_minutes as i64 * 60_000;
    at_ms.saturating_add(offset).div_euclid(size) * size - offset
}
