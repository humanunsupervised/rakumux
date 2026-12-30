use std::collections::BTreeMap;
use std::fs;

use ptyd::usage::import;
use ptyd::usage::ledger::Ledger;
use ptyd::usage::links::{Links, Match};
use rusqlite::{params, Connection};
use session_core::paths::Layout;
use session_core::usage::{UsageEvent, UsageSettings};
use tempfile::tempdir;

const THREAD: &str = "11111111-1111-4111-8111-111111111111";
const AMBIGUOUS_THREAD: &str = "22222222-2222-4222-8222-222222222222";
const PRIVATE_THREAD: &str = "33333333-3333-4333-8333-333333333333";
const CLAUDE_THREAD: &str = "44444444-4444-4444-8444-444444444444";
const UNKNOWN_THREAD: &str = "55555555-5555-4555-8555-555555555555";

const MACHINE: &str = "01ARZ3NDEKTSV4RRFFQ69G5FAV";
const BASE_MS: i64 = 1_700_000_000_000;
const NOW_MS: i64 = BASE_MS + 10_000;
const ELIGIBLE: usize = 1_005;
const REVIEW_LIMIT: usize = 1_000;
const MAX_TICKS: usize = 8;

fn codex_resume(thread: &str) -> String {
    format!(r#"{{"argv":["codex","resume","--yolo","{thread}"]}}"#)
}

fn create_schema(db: &Connection) {
    db.execute_batch(
        "CREATE TABLE sessions_v2 (
            id TEXT PRIMARY KEY,
            private INTEGER NOT NULL,
            agent_kind TEXT,
            agent_session_id TEXT,
            resume_json TEXT,
            created_at INTEGER NOT NULL
        );
        CREATE TABLE deleted_sessions (
            id TEXT PRIMARY KEY,
            private INTEGER NOT NULL,
            agent_kind TEXT,
            agent_session_id TEXT,
            resume_json TEXT,
            created_at INTEGER NOT NULL,
            deleted_at INTEGER NOT NULL
        );
        CREATE TABLE session_workspace_history (
            session_id TEXT NOT NULL,
            workspace_id TEXT,
            at_ms INTEGER NOT NULL,
            seq INTEGER NOT NULL
        );",
    )
    .unwrap();
}

fn registry() -> Connection {
    let db = Connection::open_in_memory().unwrap();
    create_schema(&db);
    db
}

fn insert_live(
    db: &Connection,
    id: &str,
    private: bool,
    agent: Option<&str>,
    conversation: Option<&str>,
    resume: Option<&str>,
    created_at: i64,
) {
    db.execute(
        "INSERT INTO sessions_v2
            (id, private, agent_kind, agent_session_id, resume_json, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![id, private, agent, conversation, resume, created_at],
    )
    .unwrap();
}

fn insert_deleted(
    db: &Connection,
    id: &str,
    private: bool,
    agent: Option<&str>,
    conversation: Option<&str>,
    resume: Option<&str>,
    created_at: i64,
    deleted_at: i64,
) {
    db.execute(
        "INSERT INTO deleted_sessions
            (id, private, agent_kind, agent_session_id, resume_json, created_at,
             deleted_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![
            id,
            private,
            agent,
            conversation,
            resume,
            created_at,
            deleted_at
        ],
    )
    .unwrap();
}

#[test]
fn resolve_at_uses_half_open_session_lifetimes() {
    let db = registry();
    insert_deleted(
        &db,
        "deleted-old",
        false,
        None,
        None,
        Some(&codex_resume(THREAD)),
        1_000,
        4_000,
    );
    insert_live(
        &db,
        "active-exact",
        false,
        Some("codex"),
        Some(THREAD),
        None,
        3_000,
    );
    let links = Links::load(&db).unwrap();

    assert_eq!(links.resolve_at("codex", THREAD, 999), Match::Unknown);
    assert_eq!(
        links.resolve_at("codex", THREAD, 1_000),
        Match::Session("deleted-old".to_owned())
    );
    assert_eq!(
        links.resolve_at("codex", THREAD, 2_999),
        Match::Session("deleted-old".to_owned())
    );
    assert_eq!(links.resolve_at("codex", THREAD, 3_000), Match::Unknown);
    assert_eq!(links.resolve_at("codex", THREAD, 3_999), Match::Unknown);
    assert_eq!(
        links.resolve_at("codex", THREAD, 4_000),
        Match::Session("active-exact".to_owned())
    );
    assert_eq!(
        links.resolve_at("codex", THREAD, 4_001),
        Match::Session("active-exact".to_owned())
    );
}

#[test]
fn private_candidate_dominates_overlapping_public_session() {
    let db = registry();
    insert_deleted(
        &db,
        "private-old",
        true,
        None,
        None,
        Some(&codex_resume(PRIVATE_THREAD)),
        1_000,
        4_000,
    );
    insert_live(
        &db,
        "public-active",
        false,
        Some("codex"),
        Some(PRIVATE_THREAD),
        None,
        3_000,
    );
    let links = Links::load(&db).unwrap();

    assert_eq!(
        links.resolve_at("codex", PRIVATE_THREAD, 999),
        Match::Private
    );
    assert_eq!(
        links.resolve_at("codex", PRIVATE_THREAD, 1_000),
        Match::Private
    );
    assert_eq!(
        links.resolve_at("codex", PRIVATE_THREAD, 3_500),
        Match::Private
    );
    assert_eq!(
        links.resolve_at("codex", PRIVATE_THREAD, 4_000),
        Match::Private
    );
    assert_eq!(
        links.resolve_at("codex", PRIVATE_THREAD, 4_001),
        Match::Private
    );
}

#[test]
fn claude_registry_kind_is_normalized_and_unrelated_is_unknown() {
    let db = registry();
    insert_live(
        &db,
        "codex-session",
        false,
        Some("codex"),
        Some(THREAD),
        None,
        1_000,
    );
    insert_live(
        &db,
        "claude-session",
        false,
        Some("claude"),
        Some(CLAUDE_THREAD),
        None,
        1_000,
    );
    let links = Links::load(&db).unwrap();

    assert_eq!(
        links.resolve_at("claude-code", CLAUDE_THREAD, 1_000),
        Match::Session("claude-session".to_owned())
    );
    assert_eq!(
        links.resolve_at("claude-code", CLAUDE_THREAD, 999),
        Match::Session("claude-session".to_owned())
    );
    assert_eq!(
        links.resolve_at("codex", CLAUDE_THREAD, 1_000),
        Match::Unknown
    );
    assert_eq!(
        links.resolve_at("claude-code", THREAD, 1_000),
        Match::Unknown
    );
    assert_eq!(
        links.resolve_at("codex", UNKNOWN_THREAD, 1_000),
        Match::Unknown
    );
    assert_eq!(
        links.resolve_at("claude-code", UNKNOWN_THREAD, 1_000),
        Match::Unknown
    );
}

fn event(
    id: &str,
    source: &str,
    harness: &str,
    run_id: &str,
    at_ms: i64,
    status: &str,
) -> UsageEvent {
    UsageEvent {
        id: id.to_owned(),
        source: source.to_owned(),
        machine: MACHINE.to_owned(),
        harness: harness.to_owned(),
        run_id: run_id.to_owned(),
        status: status.to_owned(),
        at_ms,
        ..UsageEvent::default()
    }
}

#[test]
fn tick_repairs_unassigned_codex_events_in_bounded_restartable_batches() {
    let temp = tempdir().unwrap();
    let home = temp.path();
    fs::create_dir_all(home.join(".rakumux/sensagent")).unwrap();
    fs::create_dir_all(home.join(".codex/sessions")).unwrap();
    fs::write(
        home.join(".rakumux/sensagent/machine.json"),
        format!(r#"{{"id":"{MACHINE}"}}"#),
    )
    .unwrap();
    let layout = Layout::with_home(home.join(".rakumux"));
    let registry_path = layout.registry_db();
    if let Some(parent) = registry_path.parent() {
        fs::create_dir_all(parent).unwrap();
    }

    {
        let db = Connection::open(&registry_path).unwrap();
        create_schema(&db);
        insert_live(
            &db,
            "session-active",
            false,
            Some("codex"),
            Some(THREAD),
            None,
            BASE_MS + 1_000,
        );
        db.execute(
            "INSERT INTO session_workspace_history (session_id, workspace_id, at_ms, seq)
             VALUES (?1, ?2, ?3, ?4)",
            params!["session-active", "ws-old", BASE_MS + 1_000, 0_i64],
        )
        .unwrap();
        db.execute(
            "INSERT INTO session_workspace_history (session_id, workspace_id, at_ms, seq)
             VALUES (?1, ?2, ?3, ?4)",
            params!["session-active", "ws-new", BASE_MS + 2_500, 0_i64],
        )
        .unwrap();
        insert_deleted(
            &db,
            "deleted-conflict",
            false,
            None,
            None,
            Some(&codex_resume(AMBIGUOUS_THREAD)),
            BASE_MS + 1_000,
            BASE_MS + 4_000,
        );
        insert_live(
            &db,
            "active-conflict",
            false,
            Some("codex"),
            Some(AMBIGUOUS_THREAD),
            None,
            BASE_MS + 3_000,
        );
    }

    let ledger_path = home.join("usage-ledger.db");
    let statuses = ["succeeded", "failed", "cancelled"];
    let mut seeded = Vec::new();
    for i in 0..ELIGIBLE {
        let at_ms = BASE_MS
            + match i % 4 {
                0 => 1_500,
                1 => 2_499,
                2 => 2_500,
                _ => 3_500,
            };
        let mut event = event(
            &format!("eligible-{i:04}"),
            "codex",
            "codex",
            &format!("{THREAD}:turn-{i}"),
            at_ms,
            statuses[i % statuses.len()],
        );
        event.input = Some(i as u64 + 1);
        event.output = Some((i as u64 + 1) * 2);
        seeded.push(event);
    }

    let mut preassigned = event(
        "already-assigned",
        "codex",
        "codex",
        &format!("{THREAD}:turn-assigned"),
        BASE_MS + 3_500,
        "succeeded",
    );
    preassigned.session_id = Some("preexisting-session".to_owned());
    preassigned.workspace_id = Some("preexisting-workspace".to_owned());
    seeded.push(preassigned);
    seeded.push(event(
        "ambiguous",
        "codex",
        "codex",
        &format!("{AMBIGUOUS_THREAD}:turn-ambiguous"),
        BASE_MS + 3_500,
        "failed",
    ));
    seeded.push(event(
        "unrelated",
        "codex",
        "codex",
        &format!("{UNKNOWN_THREAD}:turn-unrelated"),
        BASE_MS + 3_500,
        "failed",
    ));

    let expected_total = seeded.len();
    let seeded_by_id: BTreeMap<String, UsageEvent> = seeded
        .iter()
        .cloned()
        .map(|event| (event.id.clone(), event))
        .collect();
    {
        let mut ledger = Ledger::open(&ledger_path).unwrap();
        ledger
            .configure(
                &UsageSettings {
                    enabled: true,
                    retention_days: 365,
                },
                NOW_MS,
            )
            .unwrap();
        ledger
            .commit("test:reconcile-seed", "1", &seeded, NOW_MS)
            .unwrap();
    }

    let mut previous_assigned = 0usize;
    let mut first_batch = None;
    let mut finished = false;
    let mut final_events: Option<BTreeMap<String, UsageEvent>> = None;
    for _ in 0..MAX_TICKS {
        let mut ledger = Ledger::open(&ledger_path).unwrap();
        let pending = import::tick(&layout, &mut ledger, NOW_MS).unwrap();
        let rows = ledger.events(0, i64::MAX, 100_000).unwrap();
        assert_eq!(
            rows.len(),
            expected_total,
            "repair duplicated stored events"
        );
        let events: BTreeMap<String, UsageEvent> = rows
            .into_iter()
            .map(|event| (event.id.clone(), event))
            .collect();
        assert_eq!(events.len(), expected_total, "duplicate event identifiers");
        let assigned_now = events
            .values()
            .filter(|event| {
                event.id.starts_with("eligible-")
                    && event.session_id.as_deref() == Some("session-active")
            })
            .count();
        let newly_assigned = assigned_now.saturating_sub(previous_assigned);
        assert!(
            newly_assigned <= REVIEW_LIMIT,
            "reviewed {newly_assigned} events in one tick"
        );
        if first_batch.is_none() {
            first_batch = Some(newly_assigned);
        }
        previous_assigned = assigned_now;
        drop(ledger);
        if !pending {
            finished = true;
            final_events = Some(events);
            break;
        }
    }

    assert!(finished, "repair did not finish within {MAX_TICKS} ticks");
    assert_eq!(previous_assigned, ELIGIBLE);
    let first_batch = first_batch.unwrap();
    assert!(first_batch > 0, "first tick did not repair any event");
    assert!(
        first_batch < ELIGIBLE,
        "repair was not bounded across multiple ticks"
    );
    let final_events = final_events.unwrap();

    for (id, original) in &seeded_by_id {
        let repaired = final_events.get(id).unwrap();
        assert_eq!(repaired.status, original.status, "status changed for {id}");
        assert_eq!(repaired.at_ms, original.at_ms);
        assert_eq!(repaired.input, original.input);
        assert_eq!(repaired.output, original.output);
    }
    for i in 0..ELIGIBLE {
        let id = format!("eligible-{i:04}");
        let repaired = final_events.get(&id).unwrap();
        assert_eq!(
            repaired.session_id.as_deref(),
            Some("session-active"),
            "missing session attribution for {id}"
        );
        let expected_workspace = if repaired.at_ms < BASE_MS + 2_500 {
            "ws-old"
        } else {
            "ws-new"
        };
        assert_eq!(
            repaired.workspace_id.as_deref(),
            Some(expected_workspace),
            "wrong workspace attribution for {id}"
        );
    }

    let preassigned = final_events.get("already-assigned").unwrap();
    assert_eq!(
        preassigned.session_id.as_deref(),
        Some("preexisting-session")
    );
    assert_eq!(
        preassigned.workspace_id.as_deref(),
        Some("preexisting-workspace")
    );
    let ambiguous = final_events.get("ambiguous").unwrap();
    assert_eq!(ambiguous.session_id, None);
    assert_eq!(ambiguous.workspace_id, None);
    let unrelated = final_events.get("unrelated").unwrap();
    assert_eq!(unrelated.session_id, None);
    assert_eq!(unrelated.workspace_id, None);

    let mut ledger = Ledger::open(&ledger_path).unwrap();
    assert!(!import::tick(&layout, &mut ledger, NOW_MS).unwrap());
    assert_eq!(
        ledger.events(0, i64::MAX, 100_000).unwrap().len(),
        expected_total
    );
}
