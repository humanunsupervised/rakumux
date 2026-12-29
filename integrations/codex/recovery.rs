//! Codex root-thread discovery and interactive resume flags.
use super::*;

pub(super) const CODEX_SWITCHES: &[&str] = &[
    "--full-auto",
    "--no-daemon",
    "--dangerously-bypass-approvals-and-sandbox",
    "--yolo",
    "--search",
    "--oss",
    "--skip-git-repo-check",
];
pub(super) const CODEX_OPTIONS: &[&str] = &[
    "-m",
    "--model",
    "-p",
    "--profile",
    "-s",
    "--sandbox",
    "-a",
    "--ask-for-approval",
    "-c",
    "--config",
    "--add-dir",
    "--local-provider",
];

pub(crate) fn codex_home() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("CODEX_HOME").filter(|dir| !dir.is_empty()) {
        return Some(PathBuf::from(dir));
    }
    home_dir().map(|home| home.join(".codex"))
}

/// On Linux a single app server holds many terminals' logs and runs their
/// hooks with the environment of the session that started it.
pub(crate) fn codex_shared_server() -> Option<u32> {
    if !cfg!(target_os = "linux") {
        return None;
    }
    let bytes = std::fs::read(codex_home()?.join("app-server-daemon/daemon.pid")).ok()?;
    let pid = serde_json::from_slice::<serde_json::Value>(&bytes).ok()?["pid"]
        .as_u64()?
        .try_into()
        .ok()?;
    crate::procinfo::process_info(pid).map(|_| pid)
}

/// A separate Codex process can still report its own worktree and activity
/// while the app server runs. Only its open rollouts are shared.
pub(crate) fn codex_shared_thread(conversation: &str) -> bool {
    let Some(pid) = codex_shared_server() else {
        return false;
    };
    crate::procinfo::open_files(pid)
        .iter()
        .any(|path| codex_rollout_matches(path, conversation))
}

/// Codex can continue the same thread in `rollout-…-<thread>_<segment>.jsonl`.
/// The final UUIDv7 identifies that file, never another conversation.
fn rollout_parts(path: &Path) -> Option<(&str, Option<&str>)> {
    let name = path
        .file_name()?
        .to_str()?
        .strip_prefix("rollout-")?
        .strip_suffix(".jsonl")?;
    let Some((stem, segment)) = name.rsplit_once('_') else {
        return Some((name, None));
    };
    let valid = segment.len() == 36
        && segment.bytes().enumerate().all(|(i, b)| match i {
            8 | 13 | 18 | 23 => b == b'-',
            14 => b == b'7',
            _ => b.is_ascii_hexdigit(),
        });
    valid.then_some((stem, Some(segment)))
}

/// The identity of a continuation, absent on the thread's original log.
pub(crate) fn codex_segment(path: &Path) -> Option<&str> {
    rollout_parts(path)?.1
}

/// Does an open rollout name this thread, including after a rollback?
pub(crate) fn codex_rollout_matches(path: &Path, conversation: &str) -> bool {
    rollout_parts(path)
        .and_then(|(stem, _)| stem.strip_suffix(conversation))
        .is_some_and(|prefix| prefix.ends_with('-'))
}

pub(super) fn codex_resume(
    process: &ProcessInfo,
    cwd: Option<&Path>,
    followed: Option<&str>,
) -> Option<Vec<String>> {
    let id = codex_open_thread(process.pid)
        .or_else(|| followed.map(str::to_owned))
        .or_else(|| {
            // Recency cannot tell two terminals in the same folder apart.
            if codex_shared_server().is_some() {
                return None;
            }
            codex_recent_thread(&codex_home()?, cwd?)
        })?;
    if !is_conversation_id(&id) {
        return None;
    }
    let mut argv = vec!["codex".to_string(), "resume".to_string()];
    argv.extend(keep_flags(
        &program_args(&process.cmdline, "codex"),
        CODEX_SWITCHES,
        CODEX_OPTIONS,
        &[],
    ));
    argv.push(id);
    Some(argv)
}

fn codex_open_thread(pid: u32) -> Option<String> {
    codex_open_rollout(pid).map(|(id, _)| id)
}

/// The rollout files `pid` (or a process it started) has open.
fn codex_open_rollouts(pid: u32) -> impl Iterator<Item = PathBuf> {
    let mut pids = vec![pid];
    pids.extend(crate::procinfo::descendants(pid));
    let server = codex_shared_server();
    pids.into_iter()
        .filter(move |p| Some(*p) != server)
        .flat_map(crate::procinfo::open_files)
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with("rollout-") && name.ends_with(".jsonl"))
        })
}

/// The rollout file of the interactive thread `pid` runs, when it has one open.
pub(crate) fn codex_open_rollout(pid: u32) -> Option<(String, PathBuf)> {
    codex_open_rollouts(pid).find_map(|path| {
        let id = codex_rollout_thread(&path)?;
        codex_rollout_matches(&path, &id).then_some((id, path))
    })
}

pub(crate) fn codex_rollout_thread(path: &Path) -> Option<String> {
    use std::io::BufRead;
    let file = std::fs::File::open(path).ok()?;
    let mut line = String::new();
    std::io::BufReader::new(file)
        .take(1024 * 1024)
        .read_line(&mut line)
        .ok()?;
    let meta: serde_json::Value = serde_json::from_str(&line).ok()?;
    let payload = meta.get("payload")?;
    if payload
        .get("source")
        .is_some_and(|source| !source.is_string())
    {
        return None;
    }
    payload.get("id")?.as_str().map(String::from)
}

pub(crate) fn codex_state(home: &Path) -> Option<Connection> {
    open_read_only(&newest_numbered(home, "state_", ".sqlite")?)
}

pub(super) fn codex_recent_thread(home: &Path, cwd: &Path) -> Option<String> {
    let connection = codex_state(home)?;
    connection.query_row(
        "SELECT id FROM threads WHERE cwd = ?1 AND source = 'cli' AND archived = 0 ORDER BY updated_at DESC LIMIT 1",
        [cwd.to_str()?], |row| row.get(0),
    ).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codex_rollout_names_distinguish_a_thread_from_its_continuation() {
        let thread = "019a1b2c-3d4e-7f60-8a9b-0c1d2e3f4a5b";
        let segment = "019a1c77-bb00-7abc-8234-0123456789ab";
        let path = |suffix: &str| PathBuf::from(format!("rollout-date-{thread}{suffix}.jsonl"));
        let original = path("");
        let next = path(&format!("_{segment}"));
        assert!(codex_rollout_matches(&original, thread));
        assert_eq!(codex_segment(&original), None);
        assert!(codex_rollout_matches(&next, thread));
        assert_eq!(codex_segment(&next), Some(segment));
        assert!(!codex_rollout_matches(&next, segment));
        assert!(!codex_rollout_matches(&path("_other"), thread));
        assert!(!codex_rollout_matches(
            &path(&format!("-{segment}")),
            thread
        ));
    }

    #[test]
    fn resume_the_thread_the_shared_server_is_writing() {
        let process = ProcessInfo {
            pid: 0,
            name: "codex".into(),
            cmdline: vec!["codex".into()],
            exe: None,
        };
        let argv = codex_resume(&process, None, Some("the-thread")).unwrap();
        assert_eq!(argv, ["codex", "resume", "the-thread"]);
    }
}
