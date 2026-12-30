use session_core::usage::report::report;
use session_core::usage::{UsageEvent, UsageQuery};

fn make_event(id: &str, run_id: &str, task_id: &str, status: &str, at_ms: i64) -> UsageEvent {
    UsageEvent {
        id: id.into(),
        source: "cli".into(),
        machine: "m1".into(),
        run_id: run_id.into(),
        task_id: Some(task_id.into()),
        status: status.into(),
        at_ms,
        requests: Some(1),
        ..Default::default()
    }
}

#[test]
fn report_filters_deduplicates_and_pages() -> Result<(), String> {
    let duplicate = UsageEvent {
        id: "dup".into(),
        source: "cli".into(),
        machine: "m1".into(),
        session_id: Some("s1".into()),
        at_ms: 1_000,
        requests: Some(1),
        ..Default::default()
    };
    let events = vec![
        duplicate.clone(),
        duplicate,
        UsageEvent {
            id: "dup".into(),
            source: "cli".into(),
            machine: "m2".into(),
            session_id: Some("s1".into()),
            at_ms: 1_500,
            requests: Some(10),
            ..Default::default()
        },
        UsageEvent {
            id: "a2".into(),
            source: "cli".into(),
            machine: "m1".into(),
            session_id: Some("s1".into()),
            at_ms: 3_000,
            requests: Some(2),
            ..Default::default()
        },
        UsageEvent {
            id: "a3".into(),
            source: "cli".into(),
            machine: "m1".into(),
            session_id: Some("s1".into()),
            at_ms: 4_000,
            requests: Some(4),
            delegated: true,
            ..Default::default()
        },
        UsageEvent {
            id: "before".into(),
            source: "cli".into(),
            machine: "m1".into(),
            session_id: Some("s1".into()),
            at_ms: 999,
            requests: Some(100),
            ..Default::default()
        },
        UsageEvent {
            id: "at-to".into(),
            source: "cli".into(),
            machine: "m1".into(),
            session_id: Some("s1".into()),
            at_ms: 5_000,
            requests: Some(100),
            ..Default::default()
        },
        UsageEvent {
            id: "other-session".into(),
            source: "cli".into(),
            machine: "m1".into(),
            session_id: Some("s2".into()),
            at_ms: 2_000,
            requests: Some(100),
            ..Default::default()
        },
    ];
    let query = UsageQuery {
        from_ms: 1_000,
        to_ms: 5_000,
        session_id: Some("s1".into()),
        limit: 2,
        ..Default::default()
    };
    let got = report(&events, &query)?;
    assert_eq!(got.totals.events, 4);
    assert_eq!(got.totals.requests, Some(17));
    assert_eq!(got.direct.events, 3);
    assert_eq!(got.direct.requests, Some(13));
    assert_eq!(got.delegated.events, 1);
    assert_eq!(got.delegated.requests, Some(4));
    assert_eq!(got.events.len(), 2);
    assert!(got.more);

    let mut page_query = query.clone();
    page_query.offset = 3;
    page_query.limit = 2;
    let page = report(&events, &page_query)?;
    assert_eq!(page.events.len(), 1);
    assert!(!page.more);
    Ok(())
}

#[test]
fn report_totals_costs_tasks_and_delegation() -> Result<(), String> {
    let events = vec![
        UsageEvent {
            input: Some(100),
            output: Some(20),
            reported_usd_micros: Some(2_000_000),
            ..make_event("a1", "r-a1", "task-a", "failed", 1_000)
        },
        UsageEvent {
            input: Some(200),
            output: Some(50),
            reported_usd_micros: Some(3_000_000),
            estimated_usd_micros: Some(99_000_000),
            retry: 1,
            ..make_event("a2", "r-a2", "task-a", "succeeded", 2_000)
        },
        UsageEvent {
            input: Some(300),
            output: Some(80),
            reported_usd_micros: Some(5_000_000),
            ..make_event("b1", "r-b1", "task-b", "failed", 3_000)
        },
        UsageEvent {
            input: Some(400),
            output: Some(90),
            estimated_usd_micros: Some(7_000_000),
            delegated: true,
            ..make_event("c1", "r-c1", "task-c", "succeeded", 4_000)
        },
        UsageEvent {
            input: Some(50),
            output: Some(10),
            subscription: Some(true),
            ..make_event("s1", "r-s1", "task-sub", "succeeded", 5_000)
        },
        UsageEvent {
            input: Some(10),
            output: Some(5),
            ..make_event("m1", "r-m1", "task-missing", "succeeded", 6_000)
        },
    ];
    let query = UsageQuery {
        to_ms: 10_000,
        limit: 10,
        ..Default::default()
    };
    let got = report(&events, &query)?;
    assert_eq!(got.totals.events, 6);
    assert_eq!(got.totals.tasks, 5);
    assert_eq!(got.totals.succeeded, 4);
    assert_eq!(got.totals.failed, 1);
    assert_eq!(got.totals.retries, 1);
    assert_eq!(got.totals.input, Some(1_060));
    assert_eq!(got.totals.output, Some(255));
    assert_eq!(got.totals.requests, Some(6));
    assert_eq!(got.totals.reported_usd_micros, Some(10_000_000));
    assert_eq!(got.totals.estimated_usd_micros, Some(7_000_000));
    assert_eq!(got.totals.reported_success_micros, Some(5_000_000));
    assert_eq!(got.totals.estimated_success_micros, Some(7_000_000));
    assert_eq!(got.totals.unknown_costs, 1);
    assert_eq!(got.totals.subscriptions, 1);
    assert_eq!(got.totals.reported_events, 3);
    assert_eq!(got.totals.estimated_events, 1);
    assert_eq!(got.direct.events, 5);
    assert_eq!(got.direct.tasks, 4);
    assert_eq!(got.direct.succeeded, 3);
    assert_eq!(got.direct.failed, 1);
    assert_eq!(got.direct.retries, 1);
    assert_eq!(got.direct.input, Some(660));
    assert_eq!(got.direct.output, Some(165));
    assert_eq!(got.direct.reported_usd_micros, Some(10_000_000));
    assert_eq!(got.direct.estimated_usd_micros, None);
    assert_eq!(got.direct.reported_success_micros, Some(5_000_000));
    assert_eq!(got.direct.estimated_success_micros, None);
    assert_eq!(got.direct.subscriptions, 1);
    assert_eq!(got.direct.unknown_costs, 1);
    assert_eq!(got.direct.reported_events, 3);
    assert_eq!(got.direct.estimated_events, 0);
    assert_eq!(got.delegated.events, 1);
    assert_eq!(got.delegated.tasks, 1);
    assert_eq!(got.delegated.succeeded, 1);
    assert_eq!(got.delegated.failed, 0);
    assert_eq!(got.delegated.input, Some(400));
    assert_eq!(got.delegated.output, Some(90));
    assert_eq!(got.delegated.reported_usd_micros, None);
    assert_eq!(got.delegated.estimated_usd_micros, Some(7_000_000));
    assert_eq!(got.delegated.reported_success_micros, None);
    assert_eq!(got.delegated.estimated_success_micros, Some(7_000_000));
    Ok(())
}
