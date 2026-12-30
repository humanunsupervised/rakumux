use crate::usage::{UsageEvent, UsageTotals};
use std::collections::{HashMap, HashSet};

fn add(sum: &mut Option<u64>, value: Option<u64>) {
    if let Some(n) = value {
        *sum = Some(sum.unwrap_or_default().saturating_add(n));
    }
}

#[derive(Default)]
struct Task<'a> {
    last: Option<(i64, bool, &'a str)>,
    reported: Option<u64>,
    estimated: Option<u64>,
}

pub(super) fn summarize(rows: &[&UsageEvent]) -> UsageTotals {
    let mut totals = UsageTotals::default();
    let mut tasks = HashMap::new();
    let mut retries = HashSet::new();
    for &row in rows {
        totals.events += 1;
        let key = (
            &row.machine,
            &row.source,
            row.task_id.as_ref().unwrap_or(&row.run_id),
        );
        let task = tasks.entry(key).or_insert_with(Task::default);
        let terminal = matches!(row.status.as_str(), "succeeded" | "failed" | "cancelled");
        let stamp = (row.at_ms, terminal, row.status.as_str());
        task.last = task.last.max(Some(stamp));
        if row.retry > 0 {
            retries.insert((&row.machine, &row.source, &row.run_id));
        }
        add(&mut totals.input, row.input);
        add(&mut totals.cached, row.cached);
        add(&mut totals.cache_write, row.cache_write);
        add(&mut totals.output, row.output);
        add(&mut totals.reasoning, row.reasoning);
        add(&mut totals.duration_ms, row.duration_ms);
        add(&mut totals.requests, row.requests);
        add(
            &mut totals.estimated_credit_micros,
            row.estimated_credit_micros,
        );
        if row.subscription == Some(true) {
            totals.subscriptions += 1;
        } else if row.reported_usd_micros.is_some() {
            totals.reported_events += 1;
            add(&mut totals.reported_usd_micros, row.reported_usd_micros);
            add(&mut task.reported, row.reported_usd_micros);
        } else if row.estimated_usd_micros.is_some() {
            totals.estimated_events += 1;
            add(&mut totals.estimated_usd_micros, row.estimated_usd_micros);
            add(&mut task.estimated, row.estimated_usd_micros);
        } else if row.requests != Some(0) || row.input.is_some() || row.output.is_some() {
            // A completion marker carries no additional billable request.
            totals.unknown_costs += 1;
        }
    }
    totals.tasks = tasks.len() as u64;
    totals.retries = retries.len() as u64;
    for task in tasks.values() {
        match task.last {
            Some((_, _, "succeeded")) => {
                totals.succeeded += 1;
                add(&mut totals.reported_success_micros, task.reported);
                add(&mut totals.estimated_success_micros, task.estimated);
            }
            Some((_, _, "failed")) => totals.failed += 1,
            _ => {}
        }
    }
    totals
}
