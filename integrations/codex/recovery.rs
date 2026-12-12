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

pub(super) fn codex_resume(
    process: &ProcessInfo,
    cwd: Option<&Path>,
    followed: Option<&str>,
) -> Option<Vec<String>> {
    let id = codex_open_thread(process.pid)
        .or_else(|| followed.map(str::to_owned))
        .or_else(|| codex_recent_thread(&codex_home()?, cwd?))?;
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
    codex_open_rollouts(pid).find_map(|path| codex_rollout_thread(&path))
}

/// The rollout files `pid` (or a process it started) has open.
fn codex_open_rollouts(pid: u32) -> impl Iterator<Item = PathBuf> {
    let mut pids = vec![pid];
    pids.extend(crate::procinfo::descendants(pid));
    pids.into_iter()
        .flat_map(crate::procinfo::open_files)
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with("rollout-") && name.ends_with(".jsonl"))
        })
}

/// The rollout file of the interactive thread `pid` runs, when it has one open.
pub(crate) fn codex_open_rollout(pid: u32) -> Option<PathBuf> {
    codex_open_rollouts(pid).find(|path| codex_rollout_thread(path).is_some())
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
