//! A heartbeat run's sessions in the feed's session list, end to end: the real daemon, the real
//! account service (signed in as an enrolled machine) and a local rakumux.com
//! (`mid_turn/fake_cloud.rs`). The run is marked `heartbeat`; the sessions its session starts are
//! marked `heartbeat_run` with that run, only once rakumux.com's answer `accepts` `run_sessions`,
//! so rakumux.com and the app leave them out of the session list as they leave out runs.
#![cfg(target_os = "linux")]

#[path = "mid_turn/certs.rs"]
mod certs;
// Shared with tests that use more of it.
#[allow(dead_code)]
#[path = "mid_turn/fake_cloud.rs"]
mod fake_cloud;

use fake_cloud::{ulid, FakeCloud, Machine};
use serde_json::{json, Value};
use session_core::paths::{Layout, Registration};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

const TUI: &str = env!("CARGO_BIN_EXE_tui");
const MACHINE: &str = "e2e-runs";
const BOUND: Duration = Duration::from_secs(90);

struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        // SAFETY: kill(2) on our own child's pid.
        unsafe {
            libc::kill(self.0.id() as libc::pid_t, libc::SIGTERM);
        }
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            if let Ok(Some(_)) = self.0.try_wait() {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn ptyd_binary() -> PathBuf {
    Path::new(TUI).with_file_name("rakumux-ptyd")
}

fn private(path: &Path, value: &Value) {
    std::fs::write(path, serde_json::to_vec(value).unwrap()).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).unwrap();
}

/// `program` for this home, without anything of the session or cloud running these tests.
fn command(program: &Path, layout: &Layout, home: &Path) -> Command {
    let mut command = Command::new(program);
    for name in [
        session_core::env::SESSION_ID,
        session_core::env::SESSION_TOKEN,
        session_core::env::SOCKET,
        "XDG_RUNTIME_DIR",
        "RAKUMUX_CLOUD_ORIGIN",
        "RAKUMUX_CLOUD_CA",
    ] {
        command.env_remove(name);
    }
    command
        .env(session_core::env::HOME, &layout.home)
        .env(session_core::env::BIN, TUI)
        .env("RAKUMUX_PTYD_BIN", ptyd_binary())
        .env("HOME", home)
        .env("SHELL", "/bin/bash")
        .stdin(Stdio::null());
    command
}

/// The latest session list's session named `name`.
fn listed(cloud: &FakeCloud, name: &str) -> Option<Value> {
    cloud.state().sessions.as_ref().and_then(|list| {
        list["sessions"]
            .as_array()?
            .iter()
            .find(|session| session["name"] == name)
            .cloned()
    })
}

#[test]
fn a_runs_sessions_name_their_run_in_the_feeds_session_list() {
    let dir = tempfile::tempdir().unwrap();
    let root = std::fs::canonicalize(dir.path()).unwrap();
    let layout = Layout::with_home(root.join("rakumux"));
    let home = root.join("home");
    let work = root.join("work");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&work).unwrap();
    let logs = layout.home.join("logs");
    std::fs::create_dir_all(&logs).unwrap();
    let certs = certs::TestCerts::new();
    let ca = root.join("ca.pem");
    std::fs::write(&ca, &certs.ca_pem).unwrap();
    let id = ulid();
    let secret = format!("rkm_{}", format!("{}{}", ulid(), ulid()).get(..43).unwrap());
    let sensagent = layout.home.join("sensagent");
    std::fs::create_dir_all(&sensagent).unwrap();
    std::fs::set_permissions(&sensagent, std::fs::Permissions::from_mode(0o700)).unwrap();
    private(
        &sensagent.join("machine-credential.json"),
        &json!({"version": 1, "machine_id": id, "secret": secret,
            "account": {"subject": "user_e2e", "email": "e2e@example.com", "email_verified": true}}),
    );
    private(
        &sensagent.join("machine.json"),
        &json!({"version": 1, "id": id, "base": MACHINE, "renames": 0}),
    );
    let cloud = FakeCloud::start(
        &certs,
        Machine {
            name: MACHINE.into(),
            id,
            secret,
        },
    );
    // A rakumux.com that takes heartbeats but not yet run sessions.
    cloud.state().accepts = vec!["heartbeats"];
    let wait = |what: &str, check: &mut dyn FnMut() -> bool| {
        let deadline = Instant::now() + BOUND;
        while !check() {
            assert!(
                Instant::now() < deadline,
                "waited {BOUND:?} for {what}\n--- requests:\n{}\n--- service log:\n{}",
                cloud.state().log.join("\n"),
                std::fs::read_to_string(logs.join("status-service.log")).unwrap_or_default()
            );
            std::thread::sleep(Duration::from_millis(200));
        }
    };

    let daemon = Running(
        command(&ptyd_binary(), &layout, &home)
            .arg("serve")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    );
    let pid = daemon.0.id();
    wait("the daemon to register", &mut || {
        Registration::load(&layout).is_ok_and(|r| r.pid == pid && r.socket.exists())
    });

    // A heartbeat whose run starts a session of its own.
    let run = root.join("run.sh");
    std::fs::write(
        &run,
        format!("#!/bin/bash\n'{TUI}' new --detach --name 'helper' -- sleep 600\nexec sleep 600\n"),
    )
    .unwrap();
    std::fs::set_permissions(&run, std::fs::Permissions::from_mode(0o755)).unwrap();
    let cli = |args: &[&str]| {
        let out = command(Path::new(TUI), &layout, &home)
            .current_dir(&work)
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{args:?}: {out:?}");
    };
    cli(&[
        "heartbeat",
        "add",
        "fixer",
        "--every",
        "1h",
        "--command",
        &run.display().to_string(),
        "--prompt",
        "Fix what's open.",
    ]);
    cli(&["heartbeat", "run", "fixer"]);

    let service = || {
        command(Path::new(TUI), &layout, &home)
            .arg("status-service")
            .env("RAKUMUX_CLOUD_ORIGIN", &cloud.origin)
            .env("RAKUMUX_CLOUD_CA", &ca)
            .env("RAKUMUX_CLERK_ISSUER", &cloud.origin)
            .env(
                "RAKUMUX_CLERK_DEVICE_PAGE",
                format!("{}/device", cloud.origin),
            )
            .stdout(Stdio::null())
            .stderr(
                std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(logs.join("status-service.log"))
                    .unwrap(),
            )
            .spawn()
            .unwrap()
    };
    let first = Running(service());

    // Taking heartbeats only: the run is marked, the helper isn't.
    wait("the run and its helper marked as runs are", &mut || {
        listed(&cloud, "fixer #1").is_some_and(|run| run["heartbeat"]["run"] == 1)
            && listed(&cloud, "helper").is_some()
    });
    let run_ref = listed(&cloud, "fixer #1").unwrap()["heartbeat"].clone();
    let helper = listed(&cloud, "helper").unwrap();
    assert!(helper.get("heartbeat_run").is_none(), "{helper}");
    assert!(helper.get("heartbeat").is_none(), "{helper}");

    // Taking run sessions too: the helper names its run, never as a run itself. The list's
    // next upload comes within its minute; a restarted service sends it at once.
    cloud.state().accepts = vec!["heartbeats", "run_sessions"];
    drop(first);
    let _second = Running(service());
    wait("the helper to name its run", &mut || {
        listed(&cloud, "helper").is_some_and(|helper| helper.get("heartbeat_run").is_some())
    });
    let helper = listed(&cloud, "helper").unwrap();
    assert_eq!(helper["heartbeat_run"], run_ref, "{helper}");
    assert!(helper.get("heartbeat").is_none(), "{helper}");
    let run = listed(&cloud, "fixer #1").unwrap();
    assert_eq!(run["heartbeat"], run_ref, "{run}");
    assert!(run.get("heartbeat_run").is_none(), "{run}");
    drop(daemon);
}
