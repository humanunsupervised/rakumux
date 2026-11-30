//! A heartbeat run's sessions end to end: the real `rakumux` (this crate's
//! `tui`) and the real daemon in a temp home. A run's session starts two
//! sessions with `rakumux new --detach`, and one of those starts another:
//! all three belong to the run (`heartbeat_run`, kept in the registry), so
//! `rakumux ls` leaves them out (but for the run's own `ls`), `ls --all`
//! shows them marked with their heartbeat and run, and `heartbeat runs`
//! lists them under it; a plain session's sessions stay in the list. The
//! grouping outlives a restart in place and a stop; deleting the run takes
//! its ended sessions to the session history. A run's session may start one
//! in a linked worktree of its folder's repository (`--cwd`), never in an
//! unrelated folder, and a plain session may not.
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

    fn rakumux(&self, args: &[&str]) -> Output {
        self.command_in(&self.work).args(args).output().unwrap()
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

    fn ok(&self, args: &[&str]) -> String {
        self.ok_in(&self.work, args)
    }

    /// `rakumux <args> --json`'s sessions.
    fn sessions(&self, args: &[&str]) -> Vec<Value> {
        let mut args = args.to_vec();
        args.push("--json");
        let json: Value = serde_json::from_str(&self.ok(&args)).unwrap();
        json["sessions"].as_array().unwrap().clone()
    }

    /// An executable script at `name` in the temp root.
    fn script(&self, name: &str, body: &str) -> PathBuf {
        let path = self.root.join(name);
        std::fs::write(&path, format!("#!/bin/bash\n{body}")).unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    fn wait(&self, what: &str, mut check: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(30);
        while !check() {
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    /// The file `path` once it holds `done`.
    fn read_when(&self, path: &Path, done: &str) -> String {
        self.wait(&format!("{} to say {done}", path.display()), || {
            std::fs::read_to_string(path).is_ok_and(|text| text.contains(done))
        });
        std::fs::read_to_string(path).unwrap()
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

fn names(sessions: &[Value]) -> Vec<String> {
    let mut names: Vec<String> = sessions
        .iter()
        .map(|s| s["name"].as_str().unwrap().to_owned())
        .collect();
    names.sort();
    names
}

#[test]
fn a_runs_sessions_are_grouped_under_it_and_left_out_of_the_session_list() {
    let world = World::new();
    let out = world.root.join("run.out");
    // A session of the run starts one of its own.
    let child = world.script(
        "child.sh",
        &format!("'{TUI}' new --detach --name 'grandchild' -- sleep 600\nexec sleep 600\n"),
    );
    let run = world.script(
        "run.sh",
        &format!(
            "'{TUI}' new --detach --name 'child a' -- sleep 600 > '{out}' 2>&1\n\
             '{TUI}' new --detach --name 'child b' -- '{child}' >> '{out}' 2>&1\n\
             '{TUI}' ls --json > '{out}.ls' 2>&1\n\
             echo run-done >> '{out}'\n\
             exec sleep 600\n",
            out = out.display(),
            child = child.display(),
        ),
    );
    let command = run.display().to_string();
    world.ok(&[
        "heartbeat",
        "add",
        "fixer",
        "--every",
        "1h",
        "--command",
        &command,
        "--prompt",
        "Fix what's open.",
    ]);
    world.ok(&["heartbeat", "run", "fixer"]);
    let said = world.read_when(&out, "run-done");
    assert!(said.contains("Created session child a"), "{said}");
    assert!(said.contains("Created session child b"), "{said}");
    world.wait("the grandchild", || {
        named(&world.sessions(&["ls", "--all"]), "grandchild").is_some()
    });

    // `ls --all`: every one, the three marked with their heartbeat and run.
    let all = world.sessions(&["ls", "--all"]);
    let run = named(&all, "fixer #1").expect("the run");
    let run_id = run["id"].as_str().unwrap();
    let heartbeat = run["heartbeat"]["heartbeat"].as_str().unwrap();
    assert!(run.get("heartbeat_run").is_none(), "{run}");
    for name in ["child a", "child b", "grandchild"] {
        let session = named(&all, name).unwrap_or_else(|| panic!("no {name}: {all:?}"));
        assert_eq!(session["heartbeat_run"]["session"], run_id, "{session}");
        assert_eq!(
            session["heartbeat_run"]["heartbeat"], heartbeat,
            "{session}"
        );
        assert_eq!(session["heartbeat_run"]["run"], 1, "{session}");
    }
    let grandchild = named(&all, "grandchild").unwrap();
    assert_eq!(
        grandchild["parent_id"],
        named(&all, "child b").unwrap()["id"],
        "a child of a child"
    );
    let table = world.ok(&["ls", "--all"]);
    let row = |name: &str| {
        table
            .lines()
            .find(|line| line.contains(name))
            .unwrap_or_else(|| panic!("no {name}:\n{table}"))
            .to_owned()
    };
    assert!(table.lines().next().unwrap().contains("RUN"), "{table}");
    for name in ["child a", "child b", "grandchild"] {
        assert!(row(name).contains("fixer #1"), "{table}");
    }

    // `ls`, text and JSON: the run, none of its sessions.
    let listed = world.sessions(&["ls"]);
    assert_eq!(names(&listed), ["fixer #1"], "{listed:?}");
    let text = world.ok(&["ls"]);
    assert!(
        text.contains("fixer #1") && !text.contains("child a"),
        "{text}"
    );
    assert!(!text.lines().next().unwrap().contains("RUN"), "{text}");
    // The run's own `ls` lists the sessions it started.
    let own: Value =
        serde_json::from_str(&world.read_when(&out.with_extension("out.ls"), "]}")).unwrap();
    let own = own["sessions"].as_array().unwrap();
    assert!(named(own, "child a").is_some(), "{own:?}");
    assert!(named(own, "child b").is_some(), "{own:?}");

    // `heartbeat runs`: each run, its sessions under it.
    let runs = world.ok(&["heartbeat", "runs", "fixer"]);
    let lines: Vec<&str> = runs.lines().collect();
    assert!(lines[1].starts_with("#1 "), "{runs}");
    for (line, name) in lines[2..].iter().zip(["child a", "child b", "grandchild"]) {
        assert!(line.starts_with(&format!("  └ {name}")), "{runs}");
        assert!(line.contains("live, "), "{runs}");
        assert!(line.contains(world.work.to_str().unwrap()), "{runs}");
    }
    let json: Value =
        serde_json::from_str(&world.ok(&["heartbeat", "runs", "fixer", "--json"])).unwrap();
    let under = json["runs"][0]["sessions"].as_array().unwrap();
    assert_eq!(names(under), ["child a", "child b", "grandchild"]);

    // A plain session's sessions are listed as before.
    let plain = world.root.join("plain.out");
    let line = format!(
        "'{TUI}' new --detach --name helper -- sleep 600 > '{out}' 2>&1; echo done=$? >> '{out}'",
        out = plain.display()
    );
    world.ok(&["new", "--detach", "--name", "plain", "--cmd", &line]);
    assert!(world.read_when(&plain, "done=").contains("done=0"));
    let listed = world.sessions(&["ls"]);
    assert_eq!(
        names(&listed),
        ["fixer #1", "helper", "plain"],
        "{listed:?}"
    );
    assert!(named(&listed, "helper")
        .unwrap()
        .get("heartbeat_run")
        .is_none());

    // A restart in place keeps the grouping.
    let restarted = world.ok(&["daemon", "restart"]);
    assert!(restarted.contains("restarted in place"), "{restarted}");
    let listed = world.sessions(&["ls"]);
    assert_eq!(
        names(&listed),
        ["fixer #1", "helper", "plain"],
        "{listed:?}"
    );
    let all = world.sessions(&["ls", "--all"]);
    for name in ["child a", "child b", "grandchild"] {
        let session = named(&all, name).unwrap();
        assert_eq!(session["status"], "live", "{session}");
        assert_eq!(session["heartbeat_run"]["session"], run_id, "{session}");
    }

    // So does a stop: the registry keeps it, the sessions dead now.
    world.ok(&["daemon", "stop", "--yes"]);
    let listed = world.sessions(&["ls", "--dead"]);
    assert_eq!(
        names(&listed),
        ["fixer #1", "helper", "plain"],
        "{listed:?}"
    );
    let all = world.sessions(&["ls", "--all", "--dead"]);
    for name in ["child a", "child b", "grandchild"] {
        let session = named(&all, name).unwrap();
        assert_eq!(session["status"], "dead", "{session}");
        assert_eq!(session["heartbeat_run"]["session"], run_id, "{session}");
    }

    // Deleting the run takes its ended sessions to the session history.
    world.ok(&["rm", "fixer #1"]);
    let all = world.sessions(&["ls", "--all", "--dead"]);
    assert_eq!(names(&all), ["helper", "plain"], "{all:?}");
    let history: Value = serde_json::from_str(&world.ok(&["history", "--json"])).unwrap();
    let deleted = history["sessions"].as_array().unwrap();
    assert_eq!(
        names(deleted),
        ["child a", "child b", "fixer #1", "grandchild"],
        "{deleted:?}"
    );
}

/// `dir` as a main checkout (a `.git` directory) with a linked worktree at
/// `checkout`, made as git makes them; no git runs.
fn linked_worktree(dir: &Path, name: &str, checkout: &Path) {
    std::fs::create_dir_all(dir.join(".git/refs/heads")).unwrap();
    std::fs::write(dir.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
    let admin = dir.join(".git/worktrees").join(name);
    std::fs::create_dir_all(&admin).unwrap();
    std::fs::write(admin.join("HEAD"), format!("ref: refs/heads/{name}\n")).unwrap();
    std::fs::write(admin.join("commondir"), "../..\n").unwrap();
    std::fs::write(
        admin.join("gitdir"),
        format!("{}\n", checkout.join(".git").display()),
    )
    .unwrap();
    std::fs::create_dir_all(checkout).unwrap();
    std::fs::write(
        checkout.join(".git"),
        format!("gitdir: {}\n", admin.display()),
    )
    .unwrap();
}

#[test]
fn a_runs_session_starts_one_in_a_linked_worktree_and_its_live_sessions_outlast_it() {
    let world = World::new();
    let worktree = world.root.join("work-fix");
    linked_worktree(&world.work, "work-fix", &worktree);
    let other = world.root.join("other");
    std::fs::create_dir_all(&other).unwrap();
    let out = world.root.join("run.out");
    // The first run only starts them.
    let run = world.script(
        "run.sh",
        &format!(
            "[ -e '{out}' ] && exec sleep 600\n\
             '{TUI}' new --detach --name 'in worktree' --cwd '{worktree}' -- sleep 600 > '{out}' 2>&1\n\
             echo worktree=$? >> '{out}'\n\
             '{TUI}' new --detach --name 'elsewhere' --cwd '{other}' -- sleep 600 >> '{out}' 2>&1\n\
             echo other=$? >> '{out}'\n\
             echo run-done >> '{out}'\n\
             exec sleep 600\n",
            out = out.display(),
            worktree = worktree.display(),
            other = other.display(),
        ),
    );
    let command = run.display().to_string();
    world.ok(&[
        "heartbeat",
        "add",
        "fixer",
        "--every",
        "1h",
        "--command",
        &command,
        "--prompt",
        "Fix it.",
    ]);
    world.ok(&["heartbeat", "run", "fixer"]);
    let said = world.read_when(&out, "run-done");
    assert!(said.contains("worktree=0"), "{said}");
    assert!(said.contains("other=1"), "{said}");
    assert!(said.contains("is outside"), "{said}");

    // Started in the worktree, which is its folder; it belongs to the run.
    let all = world.sessions(&["ls", "--all"]);
    let session = named(&all, "in worktree").unwrap_or_else(|| panic!("{all:?}"));
    assert_eq!(session["folder"], worktree.to_str().unwrap(), "{session}");
    assert_eq!(session["cwd"], worktree.to_str().unwrap(), "{session}");
    let run_id = named(&all, "fixer #1").unwrap()["id"].clone();
    assert_eq!(session["heartbeat_run"]["session"], run_id, "{session}");
    assert!(named(&all, "elsewhere").is_none(), "{all:?}");
    // `ls` in the worktree's folder leaves it out too.
    let here: Value = serde_json::from_str(&world.ok_in(&worktree, &["ls", "--json"])).unwrap();
    assert!(here["sessions"].as_array().unwrap().is_empty(), "{here}");

    // A plain session may not start one there.
    let plain = world.root.join("plain.out");
    let line = format!(
        "'{TUI}' new --detach --name nope --cwd '{worktree}' -- sleep 600 > '{out}' 2>&1; echo done=$? >> '{out}'",
        worktree = worktree.display(),
        out = plain.display()
    );
    world.ok(&["new", "--detach", "--name", "plain", "--cmd", &line]);
    let said = world.read_when(&plain, "done=");
    assert!(
        said.contains("done=1") && said.contains("is outside"),
        "{said}"
    );

    // The run deleted while it still runs: it stays, under the run.
    world.ok(&["rm", "fixer #1"]);
    let all = world.sessions(&["ls", "--all"]);
    let session = named(&all, "in worktree").unwrap_or_else(|| panic!("{all:?}"));
    assert_eq!(session["status"], "live", "{session}");
    assert_eq!(session["heartbeat_run"]["session"], run_id, "{session}");
    let id = session["id"].as_str().unwrap().to_owned();
    // Ended, it follows the run at the heartbeat's next run.
    world.ok_in(&worktree, &["kill", &id]);
    world.wait("it ended", || {
        named(&world.sessions(&["ls", "--all"]), "in worktree")
            .is_some_and(|session| session["status"] == "exited")
    });
    world.ok(&["heartbeat", "run", "fixer"]);
    world.wait("it in the session history", || {
        named(&world.sessions(&["ls", "--all", "--dead"]), "in worktree").is_none()
    });
    let history: Value = serde_json::from_str(&world.ok(&["history", "--json"])).unwrap();
    let deleted = history["sessions"].as_array().unwrap();
    assert!(named(deleted, "in worktree").is_some(), "{deleted:?}");
}
