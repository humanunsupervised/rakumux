use std::collections::HashSet;

use serde::Serialize;
use session_core::usage::report::report;
use session_core::usage::{UsageEvent, UsageQuery, UsageReport};

const DAY_MS: i64 = 86_400_000;
const FROM_MS: i64 = 1_704_067_200_000; // 2024-01-01T00:00:00Z
const TO_MS: i64 = FROM_MS + 2 * DAY_MS;

const MACHINE_A: &str = "01ARZ3NDEKTSV4RRFFQ69G5FAV";
const MACHINE_B: &str = "01ARZ3NDEKTSV4RRFFQ69G5FBW";
const SESSION_A: &str = "01ARZ3NDEKTSV4RRFFQ69G5FCA";
const SESSION_B: &str = "01ARZ3NDEKTSV4RRFFQ69G5FDB";
const WORKSPACE_A: &str = "01ARZ3NDEKTSV4RRFFQ69G5FEC";
const WORKSPACE_B: &str = "01ARZ3NDEKTSV4RRFFQ69G5FFD";

#[derive(Serialize)]
struct ParityFixture<'a> {
    events: &'a [UsageEvent],
    queries: &'a [UsageQuery],
    reports: &'a [UsageReport],
}

fn is_ulid(value: &str) -> bool {
    value.len() == 26
        && value.bytes().all(|b| {
            b.is_ascii_digit()
                || ((b'A'..=b'Z').contains(&b) && !matches!(b, b'I' | b'L' | b'O' | b'U'))
        })
}

fn fixture_events() -> Vec<UsageEvent> {
    vec![
        UsageEvent {
            id: "e1".into(),
            source: "fixture".into(),
            machine: MACHINE_A.into(),
            harness: "codex".into(),
            run_id: "run-1".into(),
            status: "succeeded".into(),
            at_ms: FROM_MS,
            session_id: Some(SESSION_A.into()),
            workspace_id: Some(WORKSPACE_A.into()),
            provider: Some("openai".into()),
            model: Some("gpt-5".into()),
            effort: Some("high".into()),
            task_id: Some("task-1".into()),
            cost_source: Some("provider".into()),
            input: Some(1_000),
            cached: Some(200),
            output: Some(500),
            reasoning: Some(100),
            cache_write: Some(50),
            requests: Some(1),
            duration_ms: Some(1_200),
            reported_usd_micros: Some(1_250_000),
            subscription: Some(false),
            ..UsageEvent::default()
        },
        UsageEvent {
            id: "e2".into(),
            source: "fixture".into(),
            machine: MACHINE_B.into(),
            harness: "codex".into(),
            run_id: "run-2".into(),
            status: "failed".into(),
            at_ms: FROM_MS + 3_600_000,
            session_id: Some(SESSION_A.into()),
            workspace_id: Some(WORKSPACE_A.into()),
            provider: Some("anthropic".into()),
            model: Some("claude".into()),
            effort: Some("medium".into()),
            task_id: Some("task-2".into()),
            cost_source: Some("provider".into()),
            input: Some(2_000),
            cached: Some(300),
            output: Some(800),
            reasoning: Some(200),
            cache_write: Some(100),
            requests: Some(2),
            duration_ms: Some(2_500),
            reported_usd_micros: Some(300_000),
            subscription: Some(false),
            ..UsageEvent::default()
        },
        UsageEvent {
            id: "e3".into(),
            source: "fixture".into(),
            machine: MACHINE_A.into(),
            harness: "codex".into(),
            run_id: "run-3".into(),
            status: "failed".into(),
            at_ms: FROM_MS + DAY_MS - 1,
            session_id: Some(SESSION_B.into()),
            workspace_id: Some(WORKSPACE_B.into()),
            provider: Some("openai".into()),
            model: Some("gpt-5".into()),
            effort: Some("low".into()),
            task_id: Some("task-3".into()),
            cost_source: Some("estimated".into()),
            delegated: true,
            input: Some(1_500),
            cached: Some(0),
            output: Some(300),
            reasoning: Some(50),
            cache_write: Some(0),
            requests: Some(3),
            duration_ms: Some(4_500),
            estimated_usd_micros: Some(750_000),
            estimated_credit_micros: Some(200_000),
            subscription: Some(false),
            retry: 2,
            ..UsageEvent::default()
        },
        UsageEvent {
            id: "e4".into(),
            source: "fixture".into(),
            machine: MACHINE_B.into(),
            harness: "codex".into(),
            run_id: "run-4".into(),
            status: "succeeded".into(),
            at_ms: FROM_MS + DAY_MS,
            session_id: Some(SESSION_B.into()),
            workspace_id: Some(WORKSPACE_B.into()),
            provider: Some("openai".into()),
            model: Some("gpt-5".into()),
            effort: Some("high".into()),
            task_id: Some("task-4".into()),
            cost_source: Some("subscription".into()),
            input: Some(4_000),
            cached: Some(1_000),
            output: Some(1_000),
            reasoning: Some(400),
            cache_write: Some(200),
            requests: Some(1),
            duration_ms: Some(6_000),
            subscription: Some(true),
            ..UsageEvent::default()
        },
        UsageEvent {
            id: "e5".into(),
            source: "fixture".into(),
            machine: MACHINE_A.into(),
            harness: "codex".into(),
            run_id: "run-5".into(),
            status: "unknown".into(),
            at_ms: FROM_MS + DAY_MS + 3_600_000,
            session_id: Some(SESSION_B.into()),
            workspace_id: Some(WORKSPACE_A.into()),
            task_id: Some("task-5".into()),
            cost_source: Some("unknown".into()),
            input: Some(300),
            output: Some(30),
            ..UsageEvent::default()
        },
    ]
}

fn fixture_queries() -> Vec<UsageQuery> {
    vec![
        UsageQuery {
            from_ms: FROM_MS,
            to_ms: TO_MS,
            group_by: "day".into(),
            limit: 50,
            breakdowns: true,
            ..UsageQuery::default()
        },
        UsageQuery {
            from_ms: FROM_MS,
            to_ms: TO_MS,
            group_by: "workspace".into(),
            limit: 50,
            breakdowns: true,
            ..UsageQuery::default()
        },
        UsageQuery {
            from_ms: FROM_MS,
            to_ms: TO_MS,
            group_by: "session".into(),
            workspace_id: Some(WORKSPACE_A.into()),
            limit: 50,
            breakdowns: true,
            ..UsageQuery::default()
        },
        UsageQuery {
            from_ms: FROM_MS,
            to_ms: TO_MS,
            group_by: "model".into(),
            delegated: Some(true),
            limit: 50,
            breakdowns: true,
            ..UsageQuery::default()
        },
        UsageQuery {
            from_ms: FROM_MS,
            to_ms: FROM_MS + DAY_MS,
            group_by: "status".into(),
            limit: 50,
            breakdowns: true,
            ..UsageQuery::default()
        },
        UsageQuery {
            from_ms: FROM_MS,
            to_ms: TO_MS,
            group_by: "status".into(),
            offset: 0,
            limit: 2,
            breakdowns: true,
            ..UsageQuery::default()
        },
        UsageQuery {
            from_ms: FROM_MS,
            to_ms: TO_MS,
            group_by: "status".into(),
            offset: 2,
            limit: 3,
            breakdowns: true,
            ..UsageQuery::default()
        },
    ]
}

fn ids(report: &UsageReport) -> Vec<&str> {
    report
        .events
        .iter()
        .map(|event| event.id.as_str())
        .collect()
}

#[test]
fn usage_fixture_reports_are_consistent_and_exportable() {
    let ulids = [
        MACHINE_A,
        MACHINE_B,
        SESSION_A,
        SESSION_B,
        WORKSPACE_A,
        WORKSPACE_B,
    ];
    assert!(ulids.iter().all(|id| is_ulid(id)));
    let unique: HashSet<_> = ulids.iter().copied().collect();
    assert_eq!(unique.len(), ulids.len());

    let events = fixture_events();
    let queries = fixture_queries();
    let reports: Vec<UsageReport> = queries
        .iter()
        .map(|query| report(&events, query).expect("fixture query must be valid"))
        .collect();

    if std::env::var("RAKUMUX_PARITY_EXPORT").ok().as_deref() == Some("1") {
        let fixture = ParityFixture {
            events: &events,
            queries: &queries,
            reports: &reports,
        };
        let line = serde_json::to_string(&fixture).expect("fixture must serialize");
        println!("USAGE_FIXTURE={line}");
    }

    let all = &reports[0];
    assert_eq!(all.totals.events, 5);
    assert_eq!(all.totals.input, Some(8_800));
    assert_eq!(all.totals.cached, Some(1_500));
    assert_eq!(all.totals.output, Some(2_630));
    assert_eq!(all.totals.reasoning, Some(750));
    assert_eq!(all.totals.cache_write, Some(350));
    assert_eq!(all.totals.requests, Some(7));
    assert_eq!(all.totals.duration_ms, Some(14_200));
    assert_eq!(all.totals.reported_usd_micros, Some(1_550_000));
    assert_eq!(all.totals.estimated_usd_micros, Some(750_000));
    assert_eq!(all.totals.estimated_credit_micros, Some(200_000));
    assert_eq!(all.totals.subscriptions, 1);
    assert_eq!(all.totals.reported_events, 2);
    assert_eq!(all.totals.estimated_events, 1);
    assert!(all.totals.unknown_costs >= 1);
    assert_eq!(ids(all), vec!["e5", "e4", "e3", "e2", "e1"]);
    assert!(!all.more);

    assert_eq!(all.direct.events, 4);
    assert_eq!(all.direct.input, Some(7_300));
    assert_eq!(all.direct.output, Some(2_330));
    assert_eq!(all.direct.reported_usd_micros, Some(1_550_000));
    assert_eq!(all.direct.estimated_usd_micros, None);
    assert_eq!(all.direct.subscriptions, 1);
    assert_eq!(all.direct.reported_events, 2);
    assert_eq!(all.direct.estimated_events, 0);
    assert_eq!(all.delegated.events, 1);
    assert_eq!(all.delegated.input, Some(1_500));
    assert_eq!(all.delegated.output, Some(300));
    assert_eq!(all.delegated.reported_usd_micros, None);
    assert_eq!(all.delegated.estimated_usd_micros, Some(750_000));
    assert_eq!(all.delegated.estimated_credit_micros, Some(200_000));
    assert_eq!(all.delegated.subscriptions, 0);
    assert_eq!(all.delegated.reported_events, 0);
    assert_eq!(all.delegated.estimated_events, 1);

    assert_eq!(all.groups.len(), 2);
    assert_eq!(all.groups[0].key, FROM_MS.to_string());
    assert_eq!(all.groups[0].totals.events, 3);
    assert_eq!(all.groups[0].totals.input, Some(4_500));
    assert_eq!(all.groups[0].totals.output, Some(1_600));
    assert_eq!(all.groups[1].key, (FROM_MS + DAY_MS).to_string());
    assert_eq!(all.groups[1].totals.events, 2);
    assert_eq!(all.groups[1].totals.input, Some(4_300));
    assert_eq!(all.groups[1].totals.output, Some(1_030));
    assert_eq!(all.groups[1].totals.subscriptions, 1);

    let by_workspace = &reports[1];
    assert_eq!(by_workspace.groups.len(), 2);
    assert_eq!(by_workspace.groups[0].key.as_str(), WORKSPACE_A);
    assert_eq!(by_workspace.groups[0].totals.events, 3);
    assert_eq!(by_workspace.groups[0].totals.input, Some(3_300));
    assert_eq!(by_workspace.groups[0].totals.output, Some(1_330));
    assert_eq!(by_workspace.groups[1].key.as_str(), WORKSPACE_B);
    assert_eq!(by_workspace.groups[1].totals.events, 2);
    assert_eq!(by_workspace.groups[1].totals.input, Some(5_500));
    assert_eq!(by_workspace.groups[1].totals.output, Some(1_300));

    let scoped = &reports[2];
    assert_eq!(ids(scoped), vec!["e5", "e2", "e1"]);
    assert_eq!(scoped.totals.events, 3);
    assert_eq!(scoped.totals.input, Some(3_300));
    assert_eq!(scoped.delegated.events, 0);
    assert_eq!(scoped.groups.len(), 2);
    assert_eq!(scoped.groups[0].key.as_str(), SESSION_A);
    assert_eq!(scoped.groups[0].totals.events, 2);
    assert_eq!(scoped.groups[0].totals.input, Some(3_000));
    assert_eq!(scoped.groups[1].key.as_str(), SESSION_B);
    assert_eq!(scoped.groups[1].totals.events, 1);
    assert_eq!(scoped.groups[1].totals.input, Some(300));

    let delegated = &reports[3];
    assert_eq!(ids(delegated), vec!["e3"]);
    assert_eq!(delegated.totals.events, 1);
    assert_eq!(delegated.direct.events, 0);
    assert_eq!(delegated.delegated.events, 1);
    assert_eq!(delegated.delegated.input, Some(1_500));
    assert_eq!(delegated.delegated.estimated_usd_micros, Some(750_000));
    assert_eq!(delegated.delegated.reported_usd_micros, None);
    assert_eq!(delegated.groups.len(), 1);
    assert_eq!(delegated.groups[0].key.as_str(), "gpt-5");

    let first_day = &reports[4];
    assert_eq!(ids(first_day), vec!["e3", "e2", "e1"]);
    assert_eq!(first_day.totals.events, 3);
    assert_eq!(first_day.totals.input, Some(4_500));
    assert_eq!(first_day.groups.len(), 2);
    assert_eq!(first_day.groups[0].key.as_str(), "failed");
    assert_eq!(first_day.groups[0].totals.events, 2);
    assert_eq!(first_day.groups[1].key.as_str(), "succeeded");
    assert_eq!(first_day.groups[1].totals.events, 1);

    let page1 = &reports[5];
    let page2 = &reports[6];
    assert_eq!(ids(page1), vec!["e5", "e4"]);
    assert_eq!(ids(page2), vec!["e3", "e2", "e1"]);
    assert_eq!(page1.events.len(), 2);
    assert_eq!(page1.totals.events, 5);
    assert!(page1.more);
    assert!(!page2.more);
    assert_eq!(page1.totals, all.totals);
    assert_eq!(page1.totals, page2.totals);
    assert_eq!(page1.groups, page2.groups);
    assert!(page1.breakdowns.is_some());
    assert_eq!(page1.breakdowns, page2.breakdowns);
    assert_eq!(page1.breakdowns, all.breakdowns);
    assert_eq!(page1.groups.len(), 3);
    let group_keys: Vec<&str> = page1.groups.iter().map(|g| g.key.as_str()).collect();
    assert_eq!(group_keys, vec!["failed", "succeeded", "unknown"]);
    let group_counts: Vec<u64> = page1
        .groups
        .iter()
        .map(|group| group.totals.events)
        .collect();
    assert_eq!(group_counts, vec![2, 2, 1]);
    let mut paged = ids(page1);
    paged.extend(ids(page2));
    assert_eq!(paged, ids(all));
}
