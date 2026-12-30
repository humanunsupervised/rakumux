use ptyd::usage::links::{workspace_at, Links, Match};
use rusqlite::{params, Connection};

const THREAD_A: &str = "11111111-1111-4111-8111-111111111111";
const THREAD_B: &str = "22222222-2222-4222-8222-222222222222";
const THREAD_C: &str = "33333333-3333-4333-8333-333333333333";
const THREAD_D: &str = "44444444-4444-4444-8444-444444444444";
const BAD_THREAD: &str = "55555555-5555-4555-8555-55555555555";

fn setup() -> Connection {
    let db = Connection::open_in_memory().unwrap();
    db.execute_batch(
        "CREATE TABLE sessions_v2 (
            id TEXT NOT NULL,
            private INTEGER NOT NULL,
            agent_kind TEXT,
            agent_session_id TEXT,
            resume_json TEXT
        );
        CREATE TABLE deleted_sessions (
            id TEXT NOT NULL,
            private INTEGER NOT NULL,
            agent_kind TEXT,
            agent_session_id TEXT,
            resume_json TEXT
        );
        CREATE TABLE session_workspace_history (
            session_id TEXT NOT NULL,
            workspace_id TEXT,
            at_ms INTEGER NOT NULL,
            seq INTEGER NOT NULL
        );",
    )
    .unwrap();
    db
}

fn insert_session(
    db: &Connection,
    table: &str,
    id: &str,
    private: bool,
    agent: Option<&str>,
    conversation: Option<&str>,
    resume: Option<&str>,
) {
    let sql = format!(
        "INSERT INTO {table} (id, private, agent_kind, agent_session_id, resume_json)
         VALUES (?1, ?2, ?3, ?4, ?5)"
    );
    db.execute(&sql, params![id, private, agent, conversation, resume])
        .unwrap();
}

fn resume_json(thread: &str) -> String {
    format!(r#"{{"argv":["codex","resume","--yolo","{thread}"]}}"#)
}

#[test]
fn shared_app_server_resolves_distinct_codex_threads() {
    let db = setup();
    let first = resume_json(THREAD_A);
    let second = resume_json(THREAD_B);
    insert_session(
        &db,
        "sessions_v2",
        "session-a",
        false,
        None,
        None,
        Some(&first),
    );
    insert_session(
        &db,
        "sessions_v2",
        "session-b",
        false,
        None,
        None,
        Some(&second),
    );
    let links = Links::load(&db).unwrap();
    assert_eq!(
        links.resolve("codex", THREAD_A),
        Match::Session("session-a".to_owned())
    );
    assert_eq!(
        links.resolve("codex", THREAD_B),
        Match::Session("session-b".to_owned())
    );
    assert_eq!(links.resolve("codex", THREAD_D), Match::Unknown);
    assert_eq!(links.resolve("claude", THREAD_A), Match::Unknown);
}

#[test]
fn unknown_parent_is_never_inferred() {
    let db = setup();
    let resume =
        format!(r#"{{"argv":["codex","resume","--yolo","{THREAD_D}"],"parent":"{THREAD_C}"}}"#);
    let bad = resume_json(BAD_THREAD);
    insert_session(
        &db,
        "sessions_v2",
        THREAD_C,
        false,
        Some("codex"),
        None,
        Some(&resume),
    );
    insert_session(
        &db,
        "sessions_v2",
        "session-bad",
        false,
        None,
        None,
        Some(&bad),
    );
    let links = Links::load(&db).unwrap();
    assert_eq!(
        links.resolve("codex", THREAD_D),
        Match::Session(THREAD_C.to_owned())
    );
    assert_eq!(links.resolve("codex", THREAD_C), Match::Unknown);
    assert_eq!(links.resolve("codex", BAD_THREAD), Match::Unknown);
}

#[test]
fn conflicts_are_unknown_and_private_wins() {
    let db = setup();
    let conflict = resume_json(THREAD_A);
    let private_deleted = resume_json(THREAD_B);
    let private_live = resume_json(THREAD_C);
    insert_session(
        &db,
        "sessions_v2",
        "live-1",
        false,
        None,
        None,
        Some(&conflict),
    );
    insert_session(
        &db,
        "deleted_sessions",
        "old-1",
        false,
        None,
        None,
        Some(&conflict),
    );
    insert_session(
        &db,
        "sessions_v2",
        "live-2",
        false,
        None,
        None,
        Some(&private_deleted),
    );
    insert_session(
        &db,
        "deleted_sessions",
        "old-2",
        true,
        None,
        None,
        Some(&private_deleted),
    );
    insert_session(
        &db,
        "sessions_v2",
        "live-3",
        true,
        None,
        None,
        Some(&private_live),
    );
    insert_session(
        &db,
        "deleted_sessions",
        "old-3",
        false,
        None,
        None,
        Some(&private_live),
    );
    let links = Links::load(&db).unwrap();
    assert_eq!(links.resolve("codex", THREAD_A), Match::Unknown);
    assert_eq!(links.resolve("codex", THREAD_B), Match::Private);
    assert_eq!(links.resolve("codex", THREAD_C), Match::Private);
}

#[test]
fn workspace_history_tracks_moves_deletion_and_session_isolation() {
    let db = setup();
    insert_session(&db, "sessions_v2", "session-a", false, None, None, None);
    let history = [
        ("session-a", "ws-a-old", 100_i64, 0_i64),
        ("session-b", "ws-b", 150, 0),
        ("session-a", "ws-a-new", 200, 0),
    ];
    for (session, workspace, at_ms, seq) in history {
        db.execute(
            "INSERT INTO session_workspace_history (session_id, workspace_id, at_ms, seq)
             VALUES (?1, ?2, ?3, ?4)",
            params![session, workspace, at_ms, seq],
        )
        .unwrap();
    }
    db.execute(
        "DELETE FROM sessions_v2 WHERE id = ?1",
        params!["session-a"],
    )
    .unwrap();
    assert_eq!(workspace_at(&db, "session-a", 99).unwrap(), None);
    assert_eq!(
        workspace_at(&db, "session-a", 100).unwrap().as_deref(),
        Some("ws-a-old")
    );
    assert_eq!(
        workspace_at(&db, "session-a", 199).unwrap().as_deref(),
        Some("ws-a-old")
    );
    assert_eq!(
        workspace_at(&db, "session-a", 200).unwrap().as_deref(),
        Some("ws-a-new")
    );
    assert_eq!(workspace_at(&db, "session-b", 149).unwrap(), None);
    assert_eq!(
        workspace_at(&db, "session-b", 150).unwrap().as_deref(),
        Some("ws-b")
    );
    assert_eq!(
        workspace_at(&db, "session-b", 250).unwrap().as_deref(),
        Some("ws-b")
    );
    assert_eq!(
        workspace_at(&db, "session-a", 150).unwrap().as_deref(),
        Some("ws-a-old")
    );
    assert_eq!(workspace_at(&db, "missing", 150).unwrap(), None);
}
