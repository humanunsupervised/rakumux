use rusqlite::Connection;

fn history(conn: &Connection, session: &str) -> Vec<Option<String>> {
    let mut statement = conn
        .prepare(
            "SELECT workspace_id FROM session_workspace_history \
             WHERE session_id = ?1 ORDER BY at_ms, seq",
        )
        .unwrap();
    statement
        .query_map([session], |row| row.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect()
}

#[test]
fn workspace_history_tracks_real_changes_per_session() {
    let source = include_str!("../src/control/registry/workspaces.rs");
    let marker = "pub(super) const SCHEMA: &str = \"";
    let start = source.find(marker).unwrap() + marker.len();
    let rest = &source[start..];
    let schema = &rest[..rest.find("\";").unwrap()];

    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(
        "CREATE TABLE session_workspaces (
           session_id TEXT PRIMARY KEY,
           workspace_id TEXT NOT NULL
         );
         INSERT INTO session_workspaces VALUES ('session-a', 'ws-a');
         INSERT INTO session_workspaces VALUES ('session-b', 'ws-c');",
    )
    .unwrap();

    conn.execute_batch(schema).unwrap();
    conn.execute_batch(schema).unwrap();

    let seeded: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM session_workspace_history",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(seeded, 2);
    assert_eq!(history(&conn, "session-a"), [Some("ws-a".to_owned())]);
    assert_eq!(history(&conn, "session-b"), [Some("ws-c".to_owned())]);

    conn.execute_batch(
        "UPDATE session_workspaces SET workspace_id = 'ws-a'
         WHERE session_id = 'session-a';",
    )
    .unwrap();
    assert_eq!(history(&conn, "session-a"), [Some("ws-a".to_owned())]);

    conn.execute_batch(
        "UPDATE session_workspaces SET workspace_id = 'ws-b'
         WHERE session_id = 'session-a';
         DELETE FROM session_workspaces WHERE session_id = 'session-a';",
    )
    .unwrap();

    assert_eq!(
        history(&conn, "session-a"),
        [Some("ws-a".to_owned()), Some("ws-b".to_owned()), None,]
    );
    assert_eq!(history(&conn, "session-b"), [Some("ws-c".to_owned())]);
    let remaining: Option<String> = conn
        .query_row(
            "SELECT workspace_id FROM session_workspaces WHERE session_id = 'session-b'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(remaining.as_deref(), Some("ws-c"));
}
