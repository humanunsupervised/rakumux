use ptyd::usage::ledger::Ledger;
use session_core::usage::{UsageEvent, UsageSettings};
use tempfile::tempdir;

fn settings(enabled: bool, retention_days: u32) -> UsageSettings {
    UsageSettings {
        enabled,
        retention_days,
    }
}

fn event(machine: &str, id: &str, at_ms: i64) -> UsageEvent {
    UsageEvent {
        id: id.to_owned(),
        source: "test".to_owned(),
        machine: machine.to_owned(),
        at_ms,
        ..UsageEvent::default()
    }
}

#[test]
fn cursor_commits_upsert_same_key_and_reopen() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("usage.db");
    let mut ledger = Ledger::open(&path).unwrap();
    ledger.configure(&settings(true, 365), 0).unwrap();

    ledger
        .commit("feed", "cursor-1", &[event("machine-a", "e1", 100)], 0)
        .unwrap();
    ledger
        .commit("feed", "cursor-2", &[event("machine-a", "e2", 200)], 0)
        .unwrap();

    assert_eq!(ledger.cursor("feed").unwrap().as_deref(), Some("cursor-2"));
    assert_eq!(ledger.events(0, 1_000, 10).unwrap().len(), 2);
    drop(ledger);

    let reopened = Ledger::open(&path).unwrap();
    assert_eq!(
        reopened.cursor("feed").unwrap().as_deref(),
        Some("cursor-2")
    );
}

#[test]
fn another_machine_same_id_is_independent() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("usage.db");
    let mut ledger = Ledger::open(&path).unwrap();
    ledger.configure(&settings(true, 365), 0).unwrap();

    let rows = [
        event("machine-a", "same", 100),
        event("machine-b", "same", 100),
    ];
    ledger.commit("feed", "cursor", &rows, 0).unwrap();

    let events = ledger.events(0, 1_000, 10).unwrap();
    assert_eq!(events.len(), 2);
    assert!(events.iter().any(|e| e.machine == "machine-a"));
    assert!(events.iter().any(|e| e.machine == "machine-b"));
}

#[test]
fn events_use_half_open_bounds() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("usage.db");
    let mut ledger = Ledger::open(&path).unwrap();
    ledger.configure(&settings(true, 365), 0).unwrap();

    let rows = [
        event("machine-a", "from", 100),
        event("machine-a", "inner", 199),
        event("machine-a", "to", 200),
    ];
    ledger.commit("feed", "cursor", &rows, 0).unwrap();

    let events = ledger.events(100, 200, 10).unwrap();
    let ids: Vec<&str> = events.iter().map(|e| e.id.as_str()).collect();
    assert_eq!(ids, vec!["inner", "from"]);
}

#[test]
fn disabling_erases_and_blocks_writes() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("usage.db");
    let mut ledger = Ledger::open(&path).unwrap();
    ledger.configure(&settings(true, 30), 0).unwrap();
    ledger
        .commit("feed", "cursor", &[event("machine-a", "e1", 100)], 0)
        .unwrap();

    ledger.configure(&settings(false, 30), 1_000).unwrap();
    assert!(ledger.events(0, 2_000, 10).unwrap().is_empty());
    assert_eq!(ledger.cursor("feed").unwrap(), None);

    assert!(ledger
        .commit("feed", "blocked", &[event("machine-a", "e2", 200)], 2_000)
        .is_ok());
    assert!(ledger.events(0, 2_000, 10).unwrap().is_empty());
    assert_eq!(ledger.cursor("feed").unwrap(), None);
}

#[test]
fn invalid_settings_are_rejected_without_changes() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("usage.db");
    let mut ledger = Ledger::open(&path).unwrap();
    ledger.configure(&settings(true, 30), 0).unwrap();
    let before = ledger.settings().unwrap();

    for days in [0, 366] {
        let err = ledger.configure(&settings(true, days), 0).unwrap_err();
        assert!(err.contains("retention"));
        assert_eq!(ledger.settings().unwrap(), before);
    }
}

#[test]
fn purge_removes_events_older_than_retention() {
    const DAY_MS: i64 = 86_400_000;
    let now = 2_000_000_000_000_i64;
    let dir = tempdir().unwrap();
    let path = dir.path().join("usage.db");
    let mut ledger = Ledger::open(&path).unwrap();
    ledger
        .configure(&settings(true, 1), now - 2 * DAY_MS)
        .unwrap();
    let rows = [
        event("machine-a", "old", now - 2 * DAY_MS),
        event("machine-a", "edge", now - DAY_MS),
        event("machine-a", "new", now),
    ];
    ledger
        .commit("feed", "cursor", &rows, now - 2 * DAY_MS)
        .unwrap();
    assert_eq!(ledger.events(0, now + 1, 10).unwrap().len(), 3);

    ledger.purge(now).unwrap();
    let events = ledger.events(0, now + 1, 10).unwrap();
    let ids: Vec<&str> = events.iter().map(|e| e.id.as_str()).collect();
    assert_eq!(ids, vec!["new", "edge"]);
}
