//! A shared app server's environment describes the server process. Only
//! explicit conversation IDs from the registry can identify its sessions.
use rusqlite::{Connection, OpenFlags, OptionalExtension};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashMap};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Match {
    Private,
    Unknown,
    Session(String),
}

struct Window {
    session: String,
    created_at: Option<i64>,
    deleted_at: Option<i64>,
    live: bool,
}

impl Window {
    fn valid(&self) -> bool {
        match (self.created_at, self.deleted_at) {
            (Some(_), _) if self.live => true,
            (Some(created), Some(deleted)) if !self.live => deleted > created,
            _ => false,
        }
    }

    fn active_at(&self, at_ms: i64) -> bool {
        match (self.created_at, self.deleted_at) {
            (Some(created), _) if self.live => at_ms >= created,
            (Some(created), Some(deleted)) if !self.live => created <= at_ms && at_ms < deleted,
            _ => false,
        }
    }
}

#[derive(Default)]
pub struct Links {
    by_agent: HashMap<String, HashMap<String, Match>>,
    codex_parents: HashMap<String, String>,
    windows: HashMap<String, HashMap<String, Vec<Window>>>,
}

pub fn thread_id(s: &str) -> bool {
    s.len() == 36
        && s.bytes().enumerate().all(|(i, b)| match i {
            8 | 13 | 18 | 23 => b == b'-',
            _ => b.is_ascii_hexdigit(),
        })
}

fn canonical_harness(harness: &str) -> &str {
    if harness == "claude" {
        "claude-code"
    } else {
        harness
    }
}

fn resumed_thread(json: &str) -> Option<String> {
    let value: Value = serde_json::from_str(json).ok()?;
    let argv = value.get("argv")?.as_array()?;
    let (exe, args) = argv.split_first()?;
    if std::path::Path::new(exe.as_str()?).file_name()? != "codex" {
        return None;
    }
    let (verb, args) = args.split_first()?;
    if verb.as_str()? != "resume" {
        return None;
    }
    let (id, flags) = args.split_last()?;
    if !flags.iter().all(|arg| {
        matches!(
            arg.as_str(),
            Some("--yolo" | "--dangerously-bypass-approvals-and-sandbox")
        )
    }) {
        return None;
    }
    id.as_str().filter(|s| thread_id(s)).map(str::to_owned)
}

impl Links {
    pub fn load(db: &Connection) -> rusqlite::Result<Self> {
        let mut links = Self::default();
        let live_created = if has_column(db, "sessions_v2", "created_at")? {
            "created_at"
        } else {
            "NULL"
        };
        let deleted_created = if has_column(db, "deleted_sessions", "created_at")? {
            "created_at"
        } else {
            "NULL"
        };
        let deleted_deleted = if has_column(db, "deleted_sessions", "deleted_at")? {
            "deleted_at"
        } else {
            "NULL"
        };
        let sql = format!(
            "SELECT id,private,agent_kind,agent_session_id,resume_json,{live_created},NULL,1
             FROM sessions_v2
             UNION ALL
             SELECT id,private,agent_kind,agent_session_id,resume_json,{deleted_created},{deleted_deleted},0
             FROM deleted_sessions"
        );
        let mut stmt = db.prepare(&sql)?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let session: String = row.get(0)?;
            let private: bool = row.get(1)?;
            let agent: Option<String> = row.get(2)?;
            let conversation: Option<String> = row.get(3)?;
            let key = match (agent, conversation) {
                (Some(a), Some(c)) if !c.is_empty() => (canonical_harness(&a).to_owned(), c),
                _ => {
                    let resume: Option<String> = row.get(4)?;
                    let Some(id) = resume.as_deref().and_then(resumed_thread) else {
                        continue;
                    };
                    ("codex".into(), id)
                }
            };
            links
                .windows
                .entry(key.0.clone())
                .or_default()
                .entry(key.1.clone())
                .or_default()
                .push(Window {
                    session: session.clone(),
                    created_at: timestamp_at(row, 5),
                    deleted_at: timestamp_at(row, 6),
                    live: row.get_ref(7).ok().and_then(|v| v.as_i64().ok()) == Some(1),
                });
            let found = if private {
                Match::Private
            } else {
                Match::Session(session)
            };
            links
                .by_agent
                .entry(key.0)
                .or_default()
                .entry(key.1)
                .and_modify(|prior| {
                    if private {
                        *prior = Match::Private;
                    } else if *prior != Match::Private && *prior != found {
                        *prior = Match::Unknown;
                    }
                })
                .or_insert(found);
        }
        Ok(links)
    }

    pub fn with_codex_children(mut self, home: &std::path::Path) -> Result<Self, String> {
        let path = home.join(".codex").join("state_5.sqlite");
        if !path.exists() {
            return Ok(self);
        }
        let db = Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY)
            .map_err(|err| format!("open {}: {err}", path.display()))?;
        let mut stmt =
            match db.prepare("SELECT parent_thread_id, child_thread_id FROM thread_spawn_edges") {
                Ok(stmt) => stmt,
                Err(err) if missing_table(&err) => return Ok(self),
                Err(err) => return Err(format!("read thread_spawn_edges: {err}")),
            };
        let mut rows = stmt
            .query([])
            .map_err(|err| format!("read thread_spawn_edges: {err}"))?;
        let mut edges = BTreeSet::new();
        loop {
            let row = match rows.next() {
                Ok(Some(row)) => row,
                Ok(None) => break,
                Err(err) if missing_table(&err) => return Ok(self),
                Err(err) => return Err(format!("read thread_spawn_edges: {err}")),
            };
            let parent = row
                .get_ref(0)
                .ok()
                .and_then(|value| value.as_str().ok())
                .filter(|id| thread_id(id))
                .map(str::to_owned);
            let child = row
                .get_ref(1)
                .ok()
                .and_then(|value| value.as_str().ok())
                .filter(|id| thread_id(id))
                .map(str::to_owned);
            if let (Some(parent), Some(child)) = (parent, child) {
                if parent != child {
                    edges.insert((parent, child));
                }
            }
        }
        if edges.is_empty() {
            return Ok(self);
        }
        let edges = acyclic_edges(edges);
        if edges.is_empty() {
            return Ok(self);
        }

        let mut parents: BTreeMap<String, Vec<String>> = BTreeMap::new();
        let mut children: BTreeMap<String, Vec<String>> = BTreeMap::new();
        let mut nodes = BTreeSet::new();
        for (parent, child) in edges {
            parents
                .entry(child.clone())
                .or_default()
                .push(parent.clone());
            children
                .entry(parent.clone())
                .or_default()
                .push(child.clone());
            nodes.insert(parent);
            nodes.insert(child);
        }
        for (child, ps) in &parents {
            if ps.len() == 1 {
                self.codex_parents.insert(child.clone(), ps[0].clone());
            }
        }

        let mut indegree: BTreeMap<String, usize> = nodes
            .iter()
            .map(|node| (node.clone(), parents.get(node).map_or(0, Vec::len)))
            .collect();
        let mut ready: BTreeSet<String> = indegree
            .iter()
            .filter(|(_, count)| **count == 0)
            .map(|(node, _)| node.clone())
            .collect();
        let mut order = Vec::with_capacity(nodes.len());
        while let Some(node) = ready.iter().next().cloned() {
            ready.remove(&node);
            order.push(node.clone());
            if let Some(next) = children.get(&node) {
                for child in next {
                    if let Some(count) = indegree.get_mut(child) {
                        *count -= 1;
                        if *count == 0 {
                            ready.insert(child.clone());
                        }
                    }
                }
            }
        }

        let mut mapped = self.by_agent.get("codex").cloned().unwrap_or_default();
        for node in order {
            if mapped.contains_key(&node) {
                continue;
            }
            let Some(ps) = parents.get(&node) else {
                continue;
            };
            let mut inherited: Option<Match> = None;
            for parent in ps {
                let next = mapped.get(parent).cloned().unwrap_or(Match::Unknown);
                inherited = Some(match inherited {
                    Some(current) => merge_inherited(current, next),
                    None => next,
                });
            }
            if let Some(found) = inherited {
                mapped.insert(node, found);
            }
        }
        if !mapped.is_empty() {
            self.by_agent.insert("codex".to_owned(), mapped);
        }
        Ok(self)
    }

    pub fn codex_parent(&self, thread: &str) -> Option<&str> {
        self.codex_parents.get(thread).map(String::as_str)
    }

    pub fn resolve(&self, harness: &str, conversation: &str) -> Match {
        self.by_agent
            .get(canonical_harness(harness))
            .and_then(|map| map.get(conversation))
            .cloned()
            .unwrap_or(Match::Unknown)
    }

    pub fn resolve_at(&self, harness: &str, conversation: &str, at_ms: i64) -> Match {
        match self.resolve(harness, conversation) {
            Match::Unknown => {}
            found => return found,
        }
        let Some(candidates) = self
            .windows
            .get(canonical_harness(harness))
            .and_then(|map| map.get(conversation))
        else {
            return Match::Unknown;
        };
        let mut active: Option<&str> = None;
        for window in candidates {
            if !window.valid() {
                return Match::Unknown;
            }
            if window.active_at(at_ms) {
                match active {
                    None => active = Some(window.session.as_str()),
                    Some(id) if id == window.session.as_str() => {}
                    Some(_) => return Match::Unknown,
                }
            }
        }
        match active {
            Some(id) => Match::Session(id.to_owned()),
            None => Match::Unknown,
        }
    }
}

pub fn workspace_at(
    db: &Connection,
    session: &str,
    at_ms: i64,
) -> rusqlite::Result<Option<String>> {
    db.query_row(
        "SELECT workspace_id FROM session_workspace_history
         WHERE session_id=?1 AND at_ms<=?2 ORDER BY at_ms DESC,seq DESC LIMIT 1",
        rusqlite::params![session, at_ms],
        |r| r.get(0),
    )
    .optional()
    .map(Option::flatten)
}

fn has_column(db: &Connection, table: &str, column: &str) -> rusqlite::Result<bool> {
    let mut stmt = db.prepare(&format!("PRAGMA table_info({table})"))?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        let name: String = row.get(1)?;
        if name.eq_ignore_ascii_case(column) {
            return Ok(true);
        }
    }
    Ok(false)
}

fn timestamp_at(row: &rusqlite::Row<'_>, index: usize) -> Option<i64> {
    row.get_ref(index).ok().and_then(|v| v.as_i64().ok())
}

fn missing_table(err: &rusqlite::Error) -> bool {
    matches!(
        err,
        rusqlite::Error::SqliteFailure(_, Some(message)) if message.contains("no such table")
    )
}

fn merge_inherited(current: Match, next: Match) -> Match {
    match (current, next) {
        (Match::Private, _) | (_, Match::Private) => Match::Private,
        (Match::Unknown, _) | (_, Match::Unknown) => Match::Unknown,
        (Match::Session(left), Match::Session(right)) if left == right => Match::Session(left),
        (Match::Session(_), Match::Session(_)) => Match::Unknown,
    }
}

fn reaches(children: &BTreeMap<String, Vec<String>>, from: &str, to: &str) -> bool {
    let mut stack = vec![from.to_owned()];
    let mut seen = BTreeSet::new();
    while let Some(node) = stack.pop() {
        if node == to {
            return true;
        }
        if !seen.insert(node.clone()) {
            continue;
        }
        if let Some(next) = children.get(&node) {
            stack.extend(next.iter().cloned());
        }
    }
    false
}

fn acyclic_edges(edges: BTreeSet<(String, String)>) -> Vec<(String, String)> {
    let mut children: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (parent, child) in &edges {
        children
            .entry(parent.clone())
            .or_default()
            .push(child.clone());
    }
    let mut kept = Vec::new();
    for (parent, child) in &edges {
        if !reaches(&children, child, parent) {
            kept.push((parent.clone(), child.clone()));
        }
    }
    kept
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::params;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    const P1: &str = "00000000-0000-0000-0000-000000000001";
    const P2: &str = "00000000-0000-0000-0000-000000000002";
    const C1: &str = "00000000-0000-0000-0000-000000000011";
    const C2: &str = "00000000-0000-0000-0000-000000000012";
    const G1: &str = "00000000-0000-0000-0000-000000000021";
    const G2: &str = "00000000-0000-0000-0000-000000000022";

    struct TempHome(PathBuf);

    impl Drop for TempHome {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn temp_home(label: &str) -> TempHome {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "ptyd-links-{label}-{}-{nanos}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&path).unwrap();
        TempHome(path)
    }

    fn codex_links(entries: &[(&str, Match)]) -> Links {
        let mut links = Links::default();
        let map = links.by_agent.entry("codex".to_owned()).or_default();
        for (thread, matched) in entries {
            map.insert((*thread).to_owned(), matched.clone());
        }
        links
    }

    fn state_db(home: &Path) -> Connection {
        let dir = home.join(".codex");
        std::fs::create_dir_all(&dir).unwrap();
        let db = Connection::open(dir.join("state_5.sqlite")).unwrap();
        db.execute_batch(
            "CREATE TABLE thread_spawn_edges (
                 parent_thread_id TEXT,
                 child_thread_id TEXT
             )",
        )
        .unwrap();
        db
    }

    fn add_edge(db: &Connection, parent: &str, child: &str) {
        db.execute(
            "INSERT INTO thread_spawn_edges (parent_thread_id, child_thread_id) VALUES (?1, ?2)",
            params![parent, child],
        )
        .unwrap();
    }

    #[test]
    fn different_parents_inherit_separately() {
        let home = temp_home("different-parents");
        {
            let db = state_db(&home.0);
            add_edge(&db, P1, C1);
            add_edge(&db, P2, C2);
        }
        let links = codex_links(&[
            (P1, Match::Session("one".to_owned())),
            (P2, Match::Session("two".to_owned())),
        ])
        .with_codex_children(&home.0)
        .unwrap();

        assert_eq!(links.resolve("codex", C1), Match::Session("one".to_owned()));
        assert_eq!(links.resolve("codex", C2), Match::Session("two".to_owned()));
        assert_eq!(links.resolve("other", C1), Match::Unknown);
        assert_eq!(links.codex_parent(C1), Some(P1));
        assert_eq!(links.codex_parent(C2), Some(P2));
        assert_eq!(links.codex_parent(P1), None);
    }

    #[test]
    fn grandchildren_inherit_recursively() {
        let home = temp_home("grandchildren");
        {
            let db = state_db(&home.0);
            add_edge(&db, P1, C1);
            add_edge(&db, C1, G1);
        }
        let links = codex_links(&[(P1, Match::Session("root".to_owned()))])
            .with_codex_children(&home.0)
            .unwrap();

        assert_eq!(
            links.resolve("codex", G1),
            Match::Session("root".to_owned())
        );
        assert_eq!(links.codex_parent(C1), Some(P1));
        assert_eq!(links.codex_parent(G1), Some(C1));
    }

    #[test]
    fn missing_table_is_a_no_op() {
        let home = temp_home("missing-table");
        std::fs::create_dir_all(home.0.join(".codex")).unwrap();
        Connection::open(home.0.join(".codex/state_5.sqlite")).unwrap();

        let links = codex_links(&[(P1, Match::Session("kept".to_owned()))])
            .with_codex_children(&home.0)
            .unwrap();

        assert_eq!(
            links.resolve("codex", P1),
            Match::Session("kept".to_owned())
        );
        assert_eq!(links.resolve("codex", C1), Match::Unknown);
        assert_eq!(links.codex_parent(C1), None);
    }

    #[test]
    fn missing_database_is_a_no_op() {
        let home = temp_home("missing-database");
        let links = codex_links(&[(P1, Match::Session("kept".to_owned()))])
            .with_codex_children(&home.0)
            .unwrap();

        assert_eq!(
            links.resolve("codex", P1),
            Match::Session("kept".to_owned())
        );
        assert!(!home.0.join(".codex/state_5.sqlite").exists());
    }

    #[test]
    fn privacy_is_preserved_through_inheritance() {
        let home = temp_home("privacy");
        {
            let db = state_db(&home.0);
            add_edge(&db, P1, C1);
            add_edge(&db, C1, G1);
            add_edge(&db, P2, C2);
            add_edge(&db, C2, G2);
        }
        let links = codex_links(&[
            (P1, Match::Private),
            (P2, Match::Session("public".to_owned())),
            (C2, Match::Private),
        ])
        .with_codex_children(&home.0)
        .unwrap();

        assert_eq!(links.resolve("codex", C1), Match::Private);
        assert_eq!(links.resolve("codex", G1), Match::Private);
        assert_eq!(links.resolve("codex", C2), Match::Private);
        assert_eq!(links.resolve("codex", G2), Match::Private);
        assert_eq!(links.codex_parent(C2), Some(P2));
    }

    #[test]
    fn direct_child_mapping_wins_over_conflicting_parent() {
        let home = temp_home("direct-child");
        {
            let db = state_db(&home.0);
            add_edge(&db, P1, C1);
            add_edge(&db, C1, G1);
        }
        let links = codex_links(&[
            (P1, Match::Session("parent".to_owned())),
            (C1, Match::Session("child".to_owned())),
        ])
        .with_codex_children(&home.0)
        .unwrap();

        assert_eq!(
            links.resolve("codex", C1),
            Match::Session("child".to_owned())
        );
        assert_eq!(
            links.resolve("codex", G1),
            Match::Session("child".to_owned())
        );
        assert_eq!(links.codex_parent(C1), Some(P1));
    }

    #[test]
    fn ambiguous_parents_are_unknown() {
        let home = temp_home("ambiguous");
        {
            let db = state_db(&home.0);
            add_edge(&db, P1, C1);
            add_edge(&db, P2, C1);
        }
        let links = codex_links(&[
            (P1, Match::Session("one".to_owned())),
            (P2, Match::Session("two".to_owned())),
        ])
        .with_codex_children(&home.0)
        .unwrap();

        assert_eq!(links.resolve("codex", C1), Match::Unknown);
        assert_eq!(links.codex_parent(C1), None);
    }

    #[test]
    fn malformed_self_and_cycles_are_ignored() {
        let home = temp_home("bad-edges");
        {
            let db = state_db(&home.0);
            add_edge(&db, "not-a-thread", C1);
            add_edge(&db, P1, P1);
            add_edge(&db, P1, C1);
            add_edge(&db, C1, P1);
        }
        let links = codex_links(&[(P1, Match::Session("one".to_owned()))])
            .with_codex_children(&home.0)
            .unwrap();

        assert_eq!(links.codex_parent(C1), None);
        assert_eq!(links.resolve("codex", C1), Match::Unknown);
        assert_eq!(links.resolve("codex", P1), Match::Session("one".to_owned()));
    }
}
