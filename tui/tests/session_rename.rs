//! A session renames other sessions end to end: the real `rakumux` (this
//! crate's `tui`) and the real daemon in a temp home. An agent's session runs
//! `rakumux rename` on a session the user started (whose generated name then
//! stops counting as one, so automatic titles leave it alone) and on itself;
//! a name another session of the folder has is refused, and pinning another
//! session stays the user's.
#![cfg(target_os = "linux")]

use serde_json::Value;
use session_core::paths::Layout;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

const TUI: &str = env!("CARGO_BIN_EXE_tui");

struct World {
    _dir: tempfile::TempDir,
    root: PathBuf,
    home: PathBuf,
    layout: Layout,
    work: PathBuf,
}

impl Drop for World {
    fn drop(&mut self) {
        let _ = self.rakumux(&["daemon", "stop", "--yes"]);
    }
}

impl World {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let home = root.join("home");
        let work = root.join("work");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&work).unwrap();
        let layout = Layout::with_home(root.join("rakumux"));
        Self {
            _dir: dir,
            root,
            home,
            layout,
            work,
        }
    }

    fn rakumux(&self, args: &[&str]) -> Output {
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
            .current_dir(&self.work)
            .env(session_core::env::HOME, &self.layout.home)
            .env(session_core::env::BIN, TUI)
            .env("RAKUMUX_PTYD_BIN", ptyd_binary())
            .env("HOME", &self.home)
            .env("SHELL", "/bin/bash")
            .stdin(Stdio::null())
            .args(args)
            .output()
            .unwrap()
    }

    /// Run `args`, which must succeed; its stdout.
    fn ok(&self, args: &[&str]) -> String {
        let output = self.rakumux(args);
        assert!(
            output.status.success(),
            "rakumux {args:?} failed: {}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap()
    }

    fn sessions(&self) -> Vec<Value> {
        let json: Value = serde_json::from_str(&self.ok(&["ls", "--json"])).unwrap();
        json["sessions"].as_array().unwrap().clone()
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

fn named<'a>(sessions: &'a [Value], name: &str) -> Option<&'a Value> {
    sessions.iter().find(|s| s["name"] == name)
}

#[test]
fn a_session_renames_other_sessions_and_itself() {
    let world = World::new();
    // The user's sessions: one with a generated name, one named.
    world.ok(&["new", "--detach", "--", "sleep", "600"]);
    world.ok(&["new", "--detach", "--name", "keeper", "--", "sleep", "600"]);
    let sessions = world.sessions();
    let generated = sessions
        .iter()
        .find(|s| s["name"] != "keeper")
        .expect("the generated one")
        .clone();
    assert_eq!(generated["auto_named"], true, "{generated}");
    let generated_name = generated["name"].as_str().unwrap();
    let keeper_id = named(&sessions, "keeper").unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();

    // A lead session renames them, then itself.
    let out = world.root.join("agent.out");
    let line = format!(
        "{{ '{TUI}' rename '{generated_name}' 'worker one'; echo other=$?; \
         '{TUI}' rename {keeper_id} 'worker two'; echo by_id=$?; \
         '{TUI}' rename 'worker one' 'worker two'; echo clash=$?; \
         '{TUI}' rename 'lead renamed'; echo itself=$?; \
         '{TUI}' pin 'worker one'; echo pin=$?; }} > '{out}' 2>&1; echo done >> '{out}'",
        out = out.display()
    );
    world.ok(&["new", "--detach", "--name", "lead", "--cmd", &line]);
    let said = world.read_when(&out, "done");
    for expected in ["other=0", "by_id=0", "itself=0"] {
        assert!(said.contains(expected), "{expected}: {said}");
    }
    assert!(!said.contains("clash=0"), "a taken name: {said}");
    assert!(said.contains("already"), "{said}");
    assert!(!said.contains("pin=0"), "pinning another: {said}");

    let sessions = world.sessions();
    let one = named(&sessions, "worker one").expect("worker one");
    assert_eq!(one["id"], generated["id"]);
    assert_eq!(one["auto_named"], false, "{one}");
    assert_eq!(one["pinned"], false, "{one}");
    let two = named(&sessions, "worker two").expect("worker two");
    assert_eq!(two["id"], keeper_id.as_str());
    assert!(named(&sessions, "lead renamed").is_some(), "{sessions:?}");
    assert!(named(&sessions, "lead").is_none(), "{sessions:?}");
}
