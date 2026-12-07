//! `rakumux rm` from inside a session, end to end: the real `rakumux` (this
//! crate's `tui`) and the real daemon in a temp home. A session in one folder
//! deletes, by id, a session the user started in another folder, one in its
//! own, and a heartbeat's run; never itself. They go to the session history.
#![cfg(target_os = "linux")]

use serde_json::Value;
use session_core::paths::Layout;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const TUI: &str = env!("CARGO_BIN_EXE_tui");

struct World {
    _dir: tempfile::TempDir,
    root: PathBuf,
    home: PathBuf,
    layout: Layout,
}

impl Drop for World {
    fn drop(&mut self) {
        let root = self.root.clone();
        let _ = self
            .command_in(&root)
            .args(["daemon", "stop", "--yes"])
            .output();
    }
}

impl World {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let home = root.join("home");
        std::fs::create_dir_all(&home).unwrap();
        let layout = Layout::with_home(root.join("rakumux"));
        Self {
            _dir: dir,
            root,
            home,
            layout,
        }
    }

    fn folder(&self, name: &str) -> PathBuf {
        let folder = self.root.join(name);
        std::fs::create_dir_all(&folder).unwrap();
        folder
    }

    fn command_in(&self, dir: &Path) -> Command {
        let mut command = Command::new(TUI);
        for name in [
            session_core::env::SESSION_ID,
            session_core::env::SESSION_TOKEN,
            session_core::env::SOCKET,
            "XDG_RUNTIME_DIR",
        ] {
            command.env_remove(name);
        }
        command
            .current_dir(dir)
            .env(session_core::env::HOME, &self.layout.home)
            .env(session_core::env::BIN, TUI)
            .env("RAKUMUX_PTYD_BIN", ptyd_binary())
            .env("HOME", &self.home)
            .env("SHELL", "/bin/bash")
            .stdin(Stdio::null());
        command
    }

    /// Run `args` in `dir`, which must succeed; its stdout.
    fn ok_in(&self, dir: &Path, args: &[&str]) -> String {
        let output = self.command_in(dir).args(args).output().unwrap();
        assert!(
            output.status.success(),
            "rakumux {args:?} failed: {}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap()
    }

    /// Every session (`ls --all --dead --json`).
    fn sessions(&self) -> Vec<Value> {
        let text = self.ok_in(&self.root, &["ls", "--all", "--dead", "--json"]);
        let json: Value = serde_json::from_str(&text).unwrap();
        json["sessions"].as_array().unwrap().clone()
    }

    /// The id of the session named `name`, once it's listed.
    fn id_of(&self, name: &str) -> String {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            if let Some(session) = self.sessions().iter().find(|s| s["name"] == name) {
                return session["id"].as_str().unwrap().to_owned();
            }
            assert!(Instant::now() < deadline, "no session {name}");
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    /// The file `path` once it holds `done`.
    fn read_when(&self, path: &Path, done: &str) -> String {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            if let Ok(text) = std::fs::read_to_string(path) {
                if text.contains(done) {
                    return text;
                }
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for {} to say {done}",
                path.display()
            );
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

/// The `rakumux-ptyd` of this build, next to the `tui` under test.
fn ptyd_binary() -> PathBuf {
    let path = Path::new(TUI).with_file_name("rakumux-ptyd");
    assert!(
        path.is_file(),
        "build the workspace first (cargo build --workspace): {} is missing",
        path.display()
    );
    path
}

fn names(sessions: &[Value]) -> Vec<String> {
    let mut names: Vec<String> = sessions
        .iter()
        .map(|s| s["name"].as_str().unwrap().to_owned())
        .collect();
    names.sort();
    names
}

#[test]
fn a_session_deletes_any_other_session_by_id_but_never_itself() {
    let world = World::new();
    let work = world.folder("work");
    let elsewhere = world.folder("elsewhere");
    let agent = world.folder("agent");

    // The user's sessions: two folders, and a heartbeat's run.
    world.ok_in(
        &work,
        &["new", "--detach", "--name", "users", "--", "sleep", "600"],
    );
    world.ok_in(
        &elsewhere,
        &["new", "--detach", "--name", "away", "--", "sleep", "600"],
    );
    let script = world.root.join("run.sh");
    std::fs::write(&script, "#!/bin/bash\nexec sleep 600\n").unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    let command = script.display().to_string();
    world.ok_in(
        &work,
        &[
            "heartbeat",
            "add",
            "fixer",
            "--every",
            "1h",
            "--command",
            &command,
            "--prompt",
            "Fix what's open.",
        ],
    );
    world.ok_in(&work, &["heartbeat", "run", "fixer"]);
    let targets = [
        world.id_of("users"),
        world.id_of("away"),
        world.id_of("fixer #1"),
    ];

    // A session in a third folder deletes them by id, then tries itself.
    let out = world.root.join("rm.out");
    let line = format!(
        "for id in {ids}; do '{TUI}' rm $id >> '{out}' 2>&1; echo rc=$? >> '{out}'; done; \
         '{TUI}' rm \"$RAKUMUX_SESSION_ID\" >> '{out}' 2>&1; echo self=$? >> '{out}'",
        ids = targets.join(" "),
        out = out.display(),
    );
    world.ok_in(
        &agent,
        &["new", "--detach", "--name", "driver", "--cmd", &line],
    );
    let said = world.read_when(&out, "self=");
    for name in ["users", "away", "fixer #1"] {
        assert!(said.contains(&format!("Deleted {name}\nrc=0")), "{said}");
    }
    assert!(said.contains("doesn't delete itself"), "{said}");
    assert!(said.contains("self=1"), "{said}");

    // Gone from every list, into the session history.
    assert_eq!(names(&world.sessions()), ["driver"]);
    let history: Value = serde_json::from_str(&world.ok_in(&work, &["history", "--json"])).unwrap();
    assert_eq!(
        names(history["sessions"].as_array().unwrap()),
        ["away", "fixer #1", "users"]
    );
    world.ok_in(&work, &["restore", &targets[1]]);
    assert_eq!(names(&world.sessions()), ["away", "driver"]);
}
