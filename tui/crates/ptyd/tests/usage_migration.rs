use ptyd::usage::ledger::Ledger;
use rusqlite::{params, Connection};
use std::os::unix::fs::PermissionsExt;

#[test]
fn open_initializes_schema_and_refuses_future_versions() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("usage.db");
    drop(Ledger::open(&path).unwrap());
    assert_eq!(
        std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let conn = Connection::open(&path).unwrap();
    conn.execute(
        "INSERT INTO cursors(key, value) VALUES (?1, ?2)",
        params!["cursor", "value"],
    )
    .unwrap();
    let (count, enabled, retention): (i64, i64, i64) = conn
        .query_row(
            "SELECT (SELECT COUNT(*) FROM settings), enabled, retention_days FROM settings",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    assert_eq!((count, enabled, retention), (1, 1, 90));
    drop(conn);
    drop(Ledger::open(&path).unwrap());
    let conn = Connection::open(&path).unwrap();
    let value: String = conn
        .query_row(
            "SELECT value FROM cursors WHERE key = 'cursor'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(value, "value");
    conn.pragma_update(None, "user_version", 999).unwrap();
    assert!(Ledger::open(&path).is_err());
}
