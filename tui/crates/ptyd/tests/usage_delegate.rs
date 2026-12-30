use ptyd::usage::delegate::parse;
use serde_json::{json, Value};

const MACHINE: &str = "synthetic-machine";

fn synthetic_row() -> Value {
    json!({
        "id": "20260102-030405-a1b2c3d4e5",
        "status": "completed",
        "input": 120,
        "cached": 20,
        "cache_write": 10,
        "output": 45,
        "reasoning": 5,
        "started": 1_767_225_600,
        "seconds": 2.5,
        "attempted": true,
        "retry_count": 0,
        "actual": {
            "providerID": "synthetic-provider",
            "id": "synthetic/model",
            "variant": "high",
        },
    })
}

#[test]
fn aggregates_disjoint_buckets_and_reported_cost() {
    let mut row = synthetic_row();
    row["usd"] = json!(0.00125);
    row["cost_source"] = json!("OpenCode Console");
    let event = parse(&row, MACHINE).expect("synthetic row should parse");

    assert_eq!(event.input, Some(150));
    assert_eq!(event.output, Some(50));
    assert_eq!(event.cached, Some(20));
    assert_eq!(event.cache_write, Some(10));
    assert_eq!(event.reasoning, Some(5));
    assert_eq!(event.reported_usd_micros, Some(1250));
    assert_eq!(event.estimated_usd_micros, None);
    assert_eq!(event.cost_source.as_deref(), Some("OpenCode Console"));
    assert_eq!(event.at_ms, 1_767_225_600_000);
    assert_eq!(event.duration_ms, Some(2500));
}

#[test]
fn separates_estimated_and_missing_costs() {
    let mut estimated = synthetic_row();
    estimated["usd"] = json!(0.002);
    estimated["cost_source"] = json!("estimate 2026-12-30");
    let event = parse(&estimated, MACHINE).expect("estimated row should parse");
    assert_eq!(event.reported_usd_micros, None);
    assert_eq!(event.estimated_usd_micros, Some(2000));

    let mut missing = synthetic_row();
    missing["cost_source"] = json!("OpenCode Console");
    let event = parse(&missing, MACHINE).expect("missing-cost row should parse");
    assert_eq!(event.reported_usd_micros, None);
    assert_eq!(event.estimated_usd_micros, None);
}

#[test]
fn maps_failed_retry_to_task_and_ignores_note() {
    let id = "20260102-030405-a1b2c3d4e5";
    let retry_of = "20260101-010203-f0e1d2c3b4";
    let mut row = synthetic_row();
    row["id"] = json!(id);
    row["retry_of"] = json!(retry_of);
    row["status"] = json!("failed");
    row["retry_count"] = json!(1);
    row["usd"] = json!(0.00125);
    row["cost_source"] = json!("OpenCode Console");
    row["note"] = json!("private-note-must-not-cross-boundary");
    let event = parse(&row, MACHINE).expect("failed retry should parse");

    assert_eq!(event.id, id);
    assert_eq!(event.run_id, id);
    assert_eq!(event.task_id.as_deref(), Some(retry_of));
    assert_eq!(event.status, "failed");
    assert_eq!(event.retry, 1);
    assert_eq!(event.reported_usd_micros, Some(1250));
    let serialized = serde_json::to_string(&event).expect("event should serialize");
    assert!(!serialized.contains("private-note-must-not-cross-boundary"));
}
