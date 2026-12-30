use session_core::usage::report::report;
use session_core::usage::{UsageEvent, UsageQuery, UsageReport};

fn sample_event(
    id: &str,
    source: &str,
    machine: &str,
    at_ms: i64,
    session_id: Option<&str>,
    model: Option<&str>,
    harness: &str,
) -> UsageEvent {
    UsageEvent {
        id: id.to_string(),
        source: source.to_string(),
        machine: machine.to_string(),
        harness: harness.to_string(),
        run_id: format!("run-{id}"),
        status: "succeeded".to_string(),
        at_ms,
        session_id: session_id.map(|value| value.to_string()),
        model: model.map(|value| value.to_string()),
        provider: Some("provider-x".to_string()),
        requests: Some(1),
        input: Some(100),
        output: Some(20),
        ..Default::default()
    }
}

fn dataset() -> Vec<UsageEvent> {
    let duplicate = {
        let mut event = sample_event(
            "dup",
            "cli",
            "m1",
            1_000,
            Some("s-alpha"),
            Some("model-b"),
            "codex",
        );
        event.reported_usd_micros = Some(2_000_000);
        event
    };

    let mut events = vec![duplicate.clone(), duplicate];

    let mut same_id_other_machine = sample_event(
        "dup",
        "cli",
        "m2",
        1_500,
        Some("s-alpha"),
        Some("model-a"),
        "codex",
    );
    same_id_other_machine.reported_usd_micros = Some(1_000_000);
    events.push(same_id_other_machine);

    let mut same_id_other_source = sample_event("dup", "api", "m1", 1_200, None, None, "codex");
    same_id_other_source.subscription = Some(true);
    same_id_other_source.input = Some(30);
    events.push(same_id_other_source);

    let mut delegated = sample_event(
        "alpha-2",
        "cli",
        "m1",
        3_000,
        Some("s-alpha"),
        Some("model-a"),
        "codex",
    );
    delegated.estimated_usd_micros = Some(500_000);
    delegated.delegated = true;
    events.push(delegated);

    let mut unknown_subscription =
        sample_event("unknown-1", "cli", "m2", 4_000, None, None, "opencode");
    unknown_subscription.subscription = Some(true);
    events.push(unknown_subscription);

    let mut failed = sample_event(
        "reported-1",
        "cli",
        "m1",
        5_000,
        Some("s-beta"),
        Some("model-b"),
        "opencode",
    );
    failed.reported_usd_micros = Some(4_000_000);
    failed.status = "failed".to_string();
    failed.retry = 1;
    events.push(failed);

    let mut before = sample_event(
        "before",
        "cli",
        "m1",
        999,
        Some("s-alpha"),
        Some("model-a"),
        "codex",
    );
    before.reported_usd_micros = Some(99_000_000);
    events.push(before);

    let mut at_to = sample_event(
        "at-to",
        "cli",
        "m1",
        6_000,
        Some("s-alpha"),
        Some("model-a"),
        "codex",
    );
    at_to.reported_usd_micros = Some(99_000_000);
    events.push(at_to);
    events
}

fn base_query() -> UsageQuery {
    UsageQuery {
        from_ms: 1_000,
        to_ms: 6_000,
        group_by: "status".to_string(),
        limit: 50,
        ..Default::default()
    }
}

fn assert_breakdown_contract(events: &[UsageEvent], query: &UsageQuery) -> Result<(), String> {
    let mut opt_in = query.clone();
    opt_in.breakdowns = true;
    let got = report(events, &opt_in)?;
    let breakdowns = got
        .breakdowns
        .as_ref()
        .ok_or_else(|| "expected breakdowns when requested".to_string())?;

    for dimension in ["model", "harness", "session"] {
        let mut normal_query = query.clone();
        normal_query.group_by = dimension.to_string();
        normal_query.breakdowns = false;
        let normal = report(events, &normal_query)?;
        assert!(normal.breakdowns.is_none(), "breakdowns must remain opt-in");

        let breakdown_groups = match dimension {
            "model" => &breakdowns.model,
            "harness" => &breakdowns.harness,
            "session" => &breakdowns.session,
            _ => unreachable!(),
        };
        assert_eq!(
            breakdown_groups, &normal.groups,
            "breakdowns.{dimension} must equal normal groups for {dimension}"
        );
    }
    Ok(())
}

#[test]
fn breakdowns_are_opt_in_and_match_each_dimension_with_filters() -> Result<(), String> {
    let events = dataset();
    let query = base_query();

    let without = report(&events, &query)?;
    assert!(without.breakdowns.is_none(), "breakdowns are opt-in");
    assert_eq!(without.totals.events, 6);
    assert_eq!(without.totals.subscriptions, 2);
    assert_eq!(without.totals.reported_usd_micros, Some(7_000_000));
    assert_eq!(without.totals.estimated_usd_micros, Some(500_000));
    assert_eq!(without.totals.reported_events, 3);
    assert_eq!(without.totals.estimated_events, 1);

    assert_breakdown_contract(&events, &query)?;

    let filtered_queries = [
        UsageQuery {
            session_id: Some("(unknown)".to_string()),
            ..query.clone()
        },
        UsageQuery {
            model: Some("(unknown)".to_string()),
            ..query.clone()
        },
        UsageQuery {
            delegated: Some(true),
            ..query.clone()
        },
        UsageQuery {
            status: Some("failed".to_string()),
            ..query.clone()
        },
        UsageQuery {
            status: Some("(unknown)".to_string()),
            ..query.clone()
        },
    ];
    for filtered in &filtered_queries {
        assert_breakdown_contract(&events, filtered)?;
    }
    Ok(())
}

#[test]
fn breakdowns_group_unknowns_and_keep_subscriptions_separate_from_cost() -> Result<(), String> {
    let events = dataset();
    let mut query = base_query();
    query.group_by = "model".to_string();
    query.breakdowns = true;
    let got = report(&events, &query)?;
    let breakdowns = got
        .breakdowns
        .as_ref()
        .ok_or_else(|| "expected breakdowns when requested".to_string())?;

    let unknown_model = breakdowns
        .model
        .iter()
        .find(|group| group.key == "(unknown)")
        .ok_or_else(|| "missing unknown model group".to_string())?;
    assert_eq!(unknown_model.totals.events, 2);
    assert_eq!(unknown_model.totals.subscriptions, 2);
    assert_eq!(unknown_model.totals.reported_usd_micros, None);
    assert_eq!(unknown_model.totals.estimated_usd_micros, None);
    assert_eq!(unknown_model.totals.reported_events, 0);
    assert_eq!(unknown_model.totals.estimated_events, 0);

    let model_b = breakdowns
        .model
        .iter()
        .find(|group| group.key == "model-b")
        .ok_or_else(|| "missing model-b group".to_string())?;
    assert_eq!(model_b.totals.events, 2);
    assert_eq!(model_b.totals.reported_usd_micros, Some(6_000_000));
    assert_eq!(model_b.totals.subscriptions, 0);
    assert_eq!(model_b.totals.reported_events, 2);

    let model_a = breakdowns
        .model
        .iter()
        .find(|group| group.key == "model-a")
        .ok_or_else(|| "missing model-a group".to_string())?;
    assert_eq!(model_a.totals.events, 2);
    assert_eq!(model_a.totals.reported_usd_micros, Some(1_000_000));
    assert_eq!(model_a.totals.estimated_usd_micros, Some(500_000));
    assert_eq!(model_a.totals.subscriptions, 0);

    let unknown_session = breakdowns
        .session
        .iter()
        .find(|group| group.key == "(unknown)")
        .ok_or_else(|| "missing unknown session group".to_string())?;
    assert_eq!(unknown_session.totals.events, 2);
    assert_eq!(unknown_session.totals.subscriptions, 2);
    Ok(())
}

#[test]
fn breakdowns_are_stable_across_page_sizes_and_offsets() -> Result<(), String> {
    let events = dataset();
    let mut baseline_query = base_query();
    baseline_query.group_by = "model".to_string();
    baseline_query.breakdowns = true;
    let baseline = report(&events, &baseline_query)?;
    let baseline_breakdowns = baseline
        .breakdowns
        .clone()
        .ok_or_else(|| "expected breakdowns when requested".to_string())?;
    assert_eq!(baseline.events.len(), 6);

    let cases: [(u32, u32, usize, bool); 9] = [
        (0, 1, 1, true),
        (1, 1, 1, true),
        (0, 2, 2, true),
        (2, 2, 2, true),
        (4, 2, 2, false),
        (5, 1, 1, false),
        (6, 1, 0, false),
        (100, 1, 0, false),
        (0, 0, 6, false),
    ];

    for (offset, limit, expected_len, expected_more) in cases {
        let mut query = baseline_query.clone();
        query.offset = offset;
        query.limit = limit;
        let page = report(&events, &query)?;
        assert_eq!(
            page.events.len(),
            expected_len,
            "unexpected page length for offset={offset}, limit={limit}"
        );
        assert_eq!(
            page.more, expected_more,
            "unexpected more flag for offset={offset}, limit={limit}"
        );
        assert_eq!(page.totals, baseline.totals);
        assert_eq!(page.direct, baseline.direct);
        assert_eq!(page.delegated, baseline.delegated);
        assert_eq!(page.groups, baseline.groups);
        assert_eq!(
            page.breakdowns.as_ref(),
            Some(&baseline_breakdowns),
            "breakdowns must not depend on offset={offset}, limit={limit}"
        );
    }
    Ok(())
}

#[test]
fn breakdowns_are_some_and_empty_when_no_records_match() -> Result<(), String> {
    let events = dataset();
    let mut query = base_query();
    query.status = Some("missing-status".to_string());
    query.breakdowns = true;
    let got = report(&events, &query)?;
    assert_eq!(got.totals.events, 0);
    assert!(got.events.is_empty());
    let breakdowns = got
        .breakdowns
        .ok_or_else(|| "expected breakdowns for an empty result".to_string())?;
    assert!(breakdowns.model.is_empty());
    assert!(breakdowns.harness.is_empty());
    assert!(breakdowns.session.is_empty());

    query.breakdowns = false;
    assert!(report(&events, &query)?.breakdowns.is_none());

    let empty_events: Vec<UsageEvent> = Vec::new();
    query.breakdowns = true;
    let from_empty = report(&empty_events, &query)?;
    let empty_breakdowns = from_empty
        .breakdowns
        .ok_or_else(|| "expected breakdowns for empty input".to_string())?;
    assert!(empty_breakdowns.model.is_empty());
    assert!(empty_breakdowns.harness.is_empty());
    assert!(empty_breakdowns.session.is_empty());
    Ok(())
}

#[test]
fn older_usage_requests_and_replies_default_new_fields() -> Result<(), String> {
    let query = UsageQuery {
        from_ms: 10,
        to_ms: 20,
        breakdowns: true,
        ..Default::default()
    };
    let mut old_request = serde_json::to_value(&query).map_err(|error| error.to_string())?;
    let request_object = old_request
        .as_object_mut()
        .ok_or_else(|| "query was not a JSON object".to_string())?;
    request_object.remove("breakdowns");
    let decoded_query: UsageQuery =
        serde_json::from_value(old_request).map_err(|error| error.to_string())?;
    assert!(!decoded_query.breakdowns);
    assert_eq!(decoded_query.from_ms, 10);
    assert_eq!(decoded_query.to_ms, 20);

    let reply = UsageReport::default();
    let mut old_reply = serde_json::to_value(&reply).map_err(|error| error.to_string())?;
    let reply_object = old_reply
        .as_object_mut()
        .ok_or_else(|| "report was not a JSON object".to_string())?;
    reply_object.remove("breakdowns");
    let decoded_report: UsageReport =
        serde_json::from_value(old_reply).map_err(|error| error.to_string())?;
    assert!(decoded_report.breakdowns.is_none());
    assert_eq!(decoded_report, reply);
    Ok(())
}

#[test]
fn serde_round_trips_opt_in_breakdowns() -> Result<(), String> {
    let events = dataset();
    let mut query = base_query();
    query.group_by = "model".to_string();
    query.breakdowns = true;
    let expected = report(&events, &query)?;
    let breakdowns = expected
        .breakdowns
        .as_ref()
        .ok_or_else(|| "expected breakdowns when requested".to_string())?;
    assert!(!breakdowns.model.is_empty());
    assert!(!breakdowns.harness.is_empty());
    assert!(!breakdowns.session.is_empty());

    let encoded_report = serde_json::to_string(&expected).map_err(|error| error.to_string())?;
    let decoded_report: UsageReport =
        serde_json::from_str(&encoded_report).map_err(|error| error.to_string())?;
    assert_eq!(decoded_report, expected);

    let encoded_query = serde_json::to_string(&query).map_err(|error| error.to_string())?;
    let decoded_query: UsageQuery =
        serde_json::from_str(&encoded_query).map_err(|error| error.to_string())?;
    assert_eq!(decoded_query, query);
    Ok(())
}
