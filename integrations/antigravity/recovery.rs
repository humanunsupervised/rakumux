//! Antigravity CLI's conversation for a process, and its resume command.
//!
//! Antigravity keeps its data in `~/.gemini/antigravity-cli`: each
//! conversation's log under `brain/<id>/.system_generated/logs/`, its
//! database in `conversations/<id>.db`, and `presence/<id>.lock`, which the
//! process holds open for the conversation it shows (a subagent's it opens
//! too, but holds no lock on). `cache/last_conversations.json` maps each
//! folder to the conversation shown there last. Which one a process runs, in
//! order:
//! - the one it holds the presence lock on (Linux, from its descriptors);
//! - the one the session named (its hooks' `conversationId`);
//! - where a process's open files can't be read, the folder's last.
//!
//! Resume is `agy <kept flags> --conversation <id>`. Its subcommands (`agy
//! mcp …`, `agy acp`) and `--print` runs are typed back, never run.
use super::*;

/// Its options that take a value, and its subcommands.
const AGY_OPTIONS: &[&str] = &[
    "--add-dir",
    "--agent",
    "--effort",
    "--mode",
    "--model",
    "--project",
    "--settings",
    "--log-file",
];
const AGY_SWITCHES: &[&str] = &[
    "--dangerously-skip-permissions",
    "--sandbox",
    "--remote-agent",
];
/// What takes a value without being kept (a prompt, a conversation, a
/// print run's formats), so the value isn't read as a subcommand.
const AGY_DROPPED_OPTIONS: &[&str] = &[
    "-i",
    "--prompt-interactive",
    "-r",
    "--conversation",
    "--resume",
    "--input-format",
    "--output-format",
    "--json-schema",
    "--print-timeout",
];
const AGY_COMMANDS: &[&str] = &[
    "acp",
    "agent",
    "agents",
    "changelog",
    "conversations",
    "help",
    "install",
    "mcp",
    "mic-serve",
    "models",
    "plugin",
    "plugins",
    "remote-control",
    "update",
    "agentapi",
];

/// Antigravity CLI's data folder: `~/.gemini/antigravity-cli`.
pub(crate) fn antigravity_data_dir() -> Option<PathBuf> {
    home_dir().map(|home| home.join(".gemini/antigravity-cli"))
}

/// The log of the conversation `id`: its full transcript, one JSON line per
/// step.
pub(crate) fn antigravity_transcript(data: &Path, id: &str) -> Option<PathBuf> {
    is_conversation_id(id).then(|| {
        data.join("brain")
            .join(id)
            .join(".system_generated/logs/transcript_full.jsonl")
    })
}

/// The conversation the process `pid` shows: the one it holds a presence
/// lock on.
pub(crate) fn antigravity_locked(data: &Path, pid: u32) -> Option<String> {
    let presence = data.join("presence");
    crate::procinfo::open_files(pid)
        .into_iter()
        .find_map(|path| {
            if path.parent()? != presence {
                return None;
            }
            let id = path.file_name()?.to_str()?.strip_suffix(".lock")?;
            is_conversation_id(id).then(|| id.to_owned())
        })
}

/// The conversation shown last in `cwd` (`cache/last_conversations.json`).
pub(crate) fn antigravity_last_for(data: &Path, cwd: &Path) -> Option<String> {
    let mut text = String::new();
    std::fs::File::open(data.join("cache/last_conversations.json"))
        .ok()?
        .take(1024 * 1024)
        .read_to_string(&mut text)
        .ok()?;
    let folders: serde_json::Value = serde_json::from_str(&text).ok()?;
    let id = folders.get(cwd.to_str()?)?.as_str()?;
    is_conversation_id(id).then(|| id.to_owned())
}

/// Whether the platform says which files a process has open: then a process
/// without a presence lock shows no conversation yet.
fn open_files_known() -> bool {
    cfg!(target_os = "linux")
}

/// The conversation the Antigravity process `pid` shows, for following it:
/// its lock's, else the one the session named, else (where open files
/// aren't known) the folder's last.
pub(crate) fn antigravity_conversation(
    data: &Path,
    pid: u32,
    cwd: Option<&Path>,
    bound: Option<&str>,
) -> Option<String> {
    antigravity_locked(data, pid)
        .or_else(|| bound.filter(|id| is_conversation_id(id)).map(str::to_owned))
        .or_else(|| {
            (!open_files_known())
                .then(|| cwd.and_then(|cwd| antigravity_last_for(data, cwd)))
                .flatten()
        })
}

/// Whether the process is the interactive agent, not a subcommand or a
/// `--print` run.
pub(super) fn antigravity_is_interactive(process: &ProcessInfo) -> bool {
    let args = program_args(&process.cmdline, "agy");
    let mut words = args.iter().map(String::as_str);
    while let Some(word) = words.next() {
        let flag = word.split_once('=').map_or(word, |(flag, _)| flag);
        match flag {
            "--" => return true,
            "-p" | "--print" | "--prompt" => return false,
            _ if word.contains('=') => {}
            value if AGY_OPTIONS.contains(&value) || AGY_DROPPED_OPTIONS.contains(&value) => {
                words.next();
            }
            flag if flag.starts_with('-') => {}
            command => return !AGY_COMMANDS.contains(&command),
        }
    }
    true
}

/// `agy <kept flags> --conversation <id>`: the conversation it shows, else
/// the one the session named, else the folder's last.
pub(super) fn antigravity_resume(
    process: &ProcessInfo,
    cwd: Option<&Path>,
    bound: Option<&str>,
) -> Option<Vec<String>> {
    let data = antigravity_data_dir()?;
    let id = antigravity_locked(&data, process.pid)
        .or_else(|| bound.filter(|id| is_conversation_id(id)).map(str::to_owned))
        .or_else(|| antigravity_last_for(&data, cwd?))?;
    let mut argv = vec!["agy".to_string()];
    argv.extend(antigravity_flags(&program_args(&process.cmdline, "agy")));
    argv.push("--conversation".into());
    argv.push(id);
    Some(argv)
}

pub(super) fn antigravity_flags(args: &[String]) -> Vec<String> {
    keep_flags(args, AGY_SWITCHES, AGY_OPTIONS, &[])
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: &str = "d612e4f2-476e-43e9-adce-e0b5cd18949a";

    fn args(words: &[&str]) -> Vec<String> {
        words.iter().map(|w| w.to_string()).collect()
    }

    fn agy(cmdline: &[&str]) -> ProcessInfo {
        ProcessInfo {
            pid: 4_000_000,
            name: "agy".into(),
            cmdline: args(cmdline),
            exe: None,
        }
    }

    #[test]
    fn it_keeps_the_flags_that_shape_the_session() {
        assert_eq!(
            antigravity_flags(&args(&[
                "--mode",
                "accept-edits",
                "-i",
                "fix it",
                "--model",
                "gemini-4-neon-high",
                "--conversation",
                "old",
                "-c",
                "--dangerously-skip-permissions",
                "--add-dir",
                "/a",
                "--add-dir=/b",
                "--new-project",
                "--effort=xhigh",
            ])),
            args(&[
                "--mode",
                "accept-edits",
                "--model",
                "gemini-4-neon-high",
                "--dangerously-skip-permissions",
                "--add-dir",
                "/a",
                "--add-dir=/b",
                "--effort=xhigh",
            ])
        );
    }

    #[test]
    fn subcommands_and_print_runs_are_typed_back() {
        for interactive in [
            &["agy"][..],
            &["agy", "--mode", "plan"],
            &["agy", "-r", A],
            &["agy", "-i", "mcp"],
            &["/home/me/.local/bin/agy", "--model", "agy"],
        ] {
            assert!(
                antigravity_is_interactive(&agy(interactive)),
                "{interactive:?}"
            );
        }
        for command in [
            &["agy", "mcp", "list"][..],
            &["agy", "acp"],
            &["agy", "-p", "hello"],
            &["agy", "--print=hello"],
            &["agy", "--mode", "auto", "update"],
        ] {
            assert!(!antigravity_is_interactive(&agy(command)), "{command:?}");
        }
    }

    #[test]
    fn the_conversation_is_named_by_its_folder_when_nothing_else_says() {
        let data = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(data.path().join("cache")).unwrap();
        std::fs::write(
            data.path().join("cache/last_conversations.json"),
            format!(r#"{{"/home/me/proj": "{A}", "/home/me/bad": "../x"}}"#),
        )
        .unwrap();
        assert_eq!(
            antigravity_last_for(data.path(), Path::new("/home/me/proj")).as_deref(),
            Some(A)
        );
        assert_eq!(
            antigravity_last_for(data.path(), Path::new("/home/me/bad")),
            None
        );
        assert_eq!(
            antigravity_last_for(data.path(), Path::new("/elsewhere")),
            None
        );
        // A process with no lock (none runs with this pid): the bound one.
        assert_eq!(
            antigravity_conversation(data.path(), 4_000_000, None, Some(A)).as_deref(),
            Some(A)
        );
        assert_eq!(
            antigravity_transcript(data.path(), A),
            Some(data.path().join(format!(
                "brain/{A}/.system_generated/logs/transcript_full.jsonl"
            )))
        );
        assert_eq!(antigravity_transcript(data.path(), "../x"), None);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn the_presence_lock_it_holds_names_the_conversation_it_shows() {
        let data = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(data.path().join("presence")).unwrap();
        let lock = data.path().join(format!("presence/{A}.lock"));
        let _held = std::fs::File::create(&lock).unwrap();
        // This test's own process holds it.
        let me = std::process::id();
        assert_eq!(antigravity_locked(data.path(), me).as_deref(), Some(A));
        assert_eq!(
            antigravity_conversation(data.path(), me, None, Some("other")).as_deref(),
            Some(A)
        );
    }
}
