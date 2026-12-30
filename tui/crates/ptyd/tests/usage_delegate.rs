use ptyd::usage::delegate::parse;
use serde_json::{json, Value};

const MACHINE: &str = "synthetic-machine";
const FALLBACK_REQUEST: &str = "opencode/deepseek-v4.1-flash#high";
const FALLBACK_MODEL: &str = "deepseek-v4.1-flash";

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

fn console_fallback_row() -> Value {
    let mut row = synthetic_row();
    row["status"] = json!("failed");
    row["attempted"] = json!(true);
    row["actual"] = Value::Null;
    row["cost_source"] = json!("OpenCode Console");
    row["request"] = json!(FALLBACK_REQUEST);
    row["response_model"] = json!(FALLBACK_MODEL);
    row
}

fn requests_for(turns: Option<Value>, attempted: Value) -> Option<u64> {
    let mut row = synthetic_row();
    row["attempted"] = attempted;
    if let Some(turns) = turns {
        row["turns"] = turns;
    }
    parse(&row, MACHINE)
        .expect("synthetic row should parse")
        .requests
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
    assert_eq!(event.provider.as_deref(), Some("synthetic-provider"));
    assert_eq!(event.model.as_deref(), Some("synthetic/model"));
    assert_eq!(event.effort.as_deref(), Some("high"));
    assert_eq!(event.requests, Some(1));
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

    let mut zero = synthetic_row();
    zero["usd"] = json!(0.0);
    zero["cost_source"] = json!("OpenCode Console");
    let event = parse(&zero, MACHINE).expect("zero-cost row should parse");
    assert_eq!(event.reported_usd_micros, Some(0));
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

#[test]
fn uses_canonical_model_only_for_exact_console_failure_fallback() {
    let mut absent_actual = console_fallback_row();
    absent_actual
        .as_object_mut()
        .expect("row is an object")
        .remove("actual");

    for row in [absent_actual, console_fallback_row()] {
        let event = parse(&row, MACHINE).expect("synthetic failure should parse");
        assert_eq!(event.status, "failed");
        assert_eq!(event.provider.as_deref(), Some("opencode"));
        assert_eq!(event.model.as_deref(), Some(FALLBACK_MODEL));
    }
}

#[test]
fn rejects_fallback_on_mismatches_and_keeps_private_strings_out() {
    let mut private_metadata = console_fallback_row();
    private_metadata["request"] = json!("opencode/private-request-sentinel#high");
    private_metadata["response_model"] = json!("private-response-sentinel");
    let event = parse(&private_metadata, MACHINE).expect("private row should parse");
    assert_eq!(event.provider, None);
    assert_eq!(event.model, None);
    let serialized = serde_json::to_string(&event).expect("event should serialize");
    assert!(!serialized.contains("private-request-sentinel"));
    assert!(!serialized.contains("private-response-sentinel"));

    let mut attempted_false = console_fallback_row();
    attempted_false["attempted"] = json!(false);

    let mut non_console_source = console_fallback_row();
    non_console_source["cost_source"] = json!("OpenCode");

    let mut estimated_source = console_fallback_row();
    estimated_source["cost_source"] = json!("estimate 2026-12-30");

    let mut suffixed_request = console_fallback_row();
    suffixed_request["request"] = json!("opencode/deepseek-v4.1-flash#high ");

    let mut different_effort = console_fallback_row();
    different_effort["request"] = json!("opencode/deepseek-v4.1-flash#medium");

    let mut suffixed_response = console_fallback_row();
    suffixed_response["response_model"] = json!("deepseek-v4.1-flash-extra");

    let mut empty_actual = console_fallback_row();
    empty_actual["actual"] = json!({});

    let rows = [
        attempted_false,
        non_console_source,
        estimated_source,
        suffixed_request,
        different_effort,
        suffixed_response,
        empty_actual,
    ];
    for row in rows {
        let event = parse(&row, MACHINE).expect("mismatched row should parse");
        assert_eq!(event.provider, None);
        assert_eq!(event.model, None);
    }

    let mut partial_actual = console_fallback_row();
    partial_actual["actual"] = json!({"providerID": "synthetic-provider"});
    let event = parse(&partial_actual, MACHINE).expect("partial actual should parse");
    assert_eq!(event.provider.as_deref(), Some("synthetic-provider"));
    assert_eq!(event.model, None);
}

#[test]
fn actual_model_takes_precedence_over_fallback_metadata() {
    let mut row = console_fallback_row();
    row["actual"] = json!({
        "providerID": "synthetic-provider",
        "id": "synthetic/model",
        "variant": "high",
    });
    let event = parse(&row, MACHINE).expect("actual row should parse");
    assert_eq!(event.provider.as_deref(), Some("synthetic-provider"));
    assert_eq!(event.model.as_deref(), Some("synthetic/model"));
    assert_eq!(event.effort.as_deref(), Some("high"));
}

#[test]
fn counts_attempted_turns_without_copying_turn_totals() {
    let mut row = synthetic_row();
    row["attempted"] = json!(false);
    row["usd"] = json!(0.00125);
    row["cost_source"] = json!("OpenCode Console");
    row["turns"] = json!([
        {
            "attempted": true,
            "input": 9999,
            "output": 8888,
            "cached": 7777,
            "cache_write": 6666,
            "reasoning": 5555,
            "usd": 99.0,
            "cost_source": "estimate 2026-12-30",
        },
        {"attempted": false, "input": 4444},
        {"attempted": true},
    ]);
    let event = parse(&row, MACHINE).expect("multi-turn row should parse");

    assert_eq!(event.requests, Some(2));
    assert_eq!(event.input, Some(150));
    assert_eq!(event.output, Some(50));
    assert_eq!(event.cached, Some(20));
    assert_eq!(event.cache_write, Some(10));
    assert_eq!(event.reasoning, Some(5));
    assert_eq!(event.reported_usd_micros, Some(1250));
    assert_eq!(event.estimated_usd_micros, None);
    assert_eq!(event.cost_source.as_deref(), Some("OpenCode Console"));
}

#[test]
fn valid_turn_metadata_can_count_zero_requests() {
    let mut row = synthetic_row();
    row["attempted"] = json!(true);
    row["turns"] = json!([{"attempted": false}, {"attempted": false}]);
    let event = parse(&row, MACHINE).expect("zero-attempt row should parse");
    assert_eq!(event.requests, Some(0));
}

#[test]
fn falls_back_to_top_level_attempted_for_legacy_and_malformed_turns() {
    assert_eq!(requests_for(None, json!(true)), Some(1));
    assert_eq!(requests_for(None, json!(false)), Some(0));
    assert_eq!(requests_for(Some(json!([])), json!(true)), Some(1));
    assert_eq!(requests_for(Some(Value::Null), json!(true)), Some(1));

    let not_array = json!({"attempted": true});
    assert_eq!(requests_for(Some(not_array), json!(true)), Some(1));

    let bad_type = json!([
        {"attempted": true},
        {"attempted": true},
        {"attempted": "yes"}
    ]);
    assert_eq!(requests_for(Some(bad_type), json!(false)), Some(0));

    let missing = json!([
        {"attempted": true},
        {"note": "missing attempted flag"}
    ]);
    assert_eq!(requests_for(Some(missing), json!(true)), Some(1));

    let non_object = json!([{"attempted": true}, null]);
    assert_eq!(requests_for(Some(non_object), json!(false)), Some(0));
}
