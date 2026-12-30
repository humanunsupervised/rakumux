use std::path::PathBuf;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use ptyd::usage::import;
use ptyd::usage::ledger::Ledger;
use session_core::paths::Layout;
use tempfile::tempdir;

const DIAGNOSTIC_HOME_ENV: &str = "RAKUMUX_DIAGNOSTIC_HOME";
const MAX_TICKS: usize = 8;
const FROM_MS: i64 = 0;
const TO_MS: i64 = i64::MAX;
const EVENT_LIMIT: usize = 1_000_000;

#[derive(Clone, Debug, Default, Eq, PartialEq)]
struct Aggregate {
    total: usize,
    assigned: usize,
    codex: usize,
    delegated: usize,
    linked_delegated: usize,
    tasks: usize,
    input: u64,
    output: u64,
}

fn read_aggregate(ledger: &mut Ledger) -> Result<Aggregate, String> {
    let events = ledger
        .events(FROM_MS, TO_MS, EVENT_LIMIT)
        .map_err(|_| "failed to read ledger events".to_string())?;
    if events.len() >= EVENT_LIMIT {
        return Err("usage ledger event limit reached".to_string());
    }

    let mut aggregate = Aggregate::default();
    for event in &events {
        aggregate.total += 1;
        if event.session_id.is_some() {
            aggregate.assigned += 1;
        }
        if event.harness.eq_ignore_ascii_case("codex") {
            aggregate.codex += 1;
        }
        if event.delegated {
            aggregate.delegated += 1;
            if event
                .parent_run_id
                .as_deref()
                .map_or(false, |parent| !parent.is_empty())
            {
                aggregate.linked_delegated += 1;
            }
        }
        if event.task_id.is_some() {
            aggregate.tasks += 1;
        }
        aggregate.input = aggregate.input.saturating_add(event.input.unwrap_or(0));
        aggregate.output = aggregate.output.saturating_add(event.output.unwrap_or(0));
    }
    Ok(aggregate)
}

#[test]
#[ignore = "requires RAKUMUX_DIAGNOSTIC_HOME pointing to synthetic read-only .rakumux staging"]
fn usage_backfill() -> Result<(), String> {
    let staging = std::env::var_os(DIAGNOSTIC_HOME_ENV)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| {
            format!("set {DIAGNOSTIC_HOME_ENV} to synthetic read-only .rakumux staging")
        })?;
    let layout = Layout::with_home(PathBuf::from(staging));

    let temp = tempdir().map_err(|_| "failed to create ledger temp directory".to_string())?;
    let ledger_path = temp.path().join("usage.db");
    let mut ledger =
        Ledger::open(&ledger_path).map_err(|_| "failed to open fresh ledger".to_string())?;

    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| "system clock is before the Unix epoch".to_string())?
        .as_millis();
    let now_ms = i64::try_from(now_ms).map_err(|_| "system clock overflow".to_string())?;

    let started = Instant::now();
    let mut completed = false;
    for _ in 0..MAX_TICKS {
        if !import::tick(&layout, &mut ledger, now_ms)
            .map_err(|_| "usage backfill tick failed".to_string())?
        {
            completed = true;
            break;
        }
    }

    let aggregate = read_aggregate(&mut ledger)?;
    drop(ledger);

    let mut reopened =
        Ledger::open(&ledger_path).map_err(|_| "failed to reopen ledger".to_string())?;
    let reopened_aggregate = read_aggregate(&mut reopened)?;
    assert_eq!(aggregate, reopened_aggregate);

    let unfinished = import::tick(&layout, &mut reopened, now_ms)
        .map_err(|_| "usage backfill recovery tick failed".to_string())?;
    if completed && unfinished {
        return Err("usage backfill recovery tick reported unfinished work".to_string());
    }
    let final_aggregate = read_aggregate(&mut reopened)?;
    if completed {
        assert_eq!(aggregate, final_aggregate);
    }

    let elapsed_ms = started.elapsed().as_millis();
    println!(
        "usage_backfill total={} assigned={} codex={} delegated={} linked_delegated={} tasks={} input={} output={} elapsed_ms={}",
        final_aggregate.total,
        final_aggregate.assigned,
        final_aggregate.codex,
        final_aggregate.delegated,
        final_aggregate.linked_delegated,
        final_aggregate.tasks,
        final_aggregate.input,
        final_aggregate.output,
        elapsed_ms,
    );
    Ok(())
}
