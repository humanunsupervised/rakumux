//! A session's AI title once the program started at its prompt has run 1 s,
//! end to end: the real daemon (`rakumux-ptyd serve`), the real account
//! service (`rakumux status-service`, signed in as an enrolled machine, AI
//! session titles on) and a local rakumux.com (`mid_turn/fake_cloud.rs`,
//! HTTPS through `RAKUMUX_CLOUD_CA`). Temp dirs only; no network beyond
//! 127.0.0.1, no real account or `~/.rakumux`.
//!
//! A new session ("New session") starts at its login shell's prompt. A
//! program (`sleep 120`) gets the session's title a second after it started,
//! made of its screen, where the command that started it shows, and the
//! generated name becomes that title.
//!
//! Runs with `cargo test --workspace` (about 15 s), or alone with
//! `cargo test -p tui --test app_titles -- --nocapture`. Linux only, like the
//! other end-to-end tests with a local rakumux.com.
#![cfg(target_os = "linux")]

#[path = "mid_turn/certs.rs"]
mod certs;
// Its reply routes and reports serve the reply tests, not this one.
#[allow(dead_code)]
#[path = "mid_turn/fake_cloud.rs"]
mod fake_cloud;

use fake_cloud::{now_ms, ulid, FakeCloud, Machine};
use rakumux_sensagent::owner::{OwnerClient, OwnerLayout};
use serde_json::{json, Value};
use session_core::api::CreateSession;
use session_core::client::{AuthMode, Client, ClientConfig, SessionApi};
use session_core::ids::SessionId;
use session_core::model::{ScopeRoot, SessionView};
use session_core::paths::{Layout, Registration};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const TUI: &str = env!("CARGO_BIN_EXE_tui");
const MACHINE: &str = "e2e-machine";
const TITLE: &str = "Watching the build";
/// How long a program runs before its session is titled (`APP_RUNNING`).
const APP_RUNNING: Duration = Duration::from_secs(1);
/// The service ticks every second and reads views as the daemon publishes
/// them: a title asked for this much sooner than `APP_RUNNING` is too soon.
const SLACK: Duration = Duration::from_millis(500);
/// The longest any step may take.
const BOUND: Duration = Duration::from_secs(45);

#[test]
fn a_program_started_at_the_prompt_titles_its_session_after_a_second() {
    let world = World::new();
    let _daemon = world.start_daemon();
    let client = world.client();
    let session = world.start_shell(&client);
    assert!(session.auto_named, "{}", world.diagnostics());
    assert_eq!(session.name, "New session");
    let mut service = world.start_service();
    world.wait("the account service to list the session", || {
        world.cloud.state().sessions.as_ref().is_some_and(|list| {
            list["sessions"].as_array().is_some_and(|sessions| {
                sessions
                    .iter()
                    .any(|listed| listed["id"] == session.id.as_str())
            })
        })
    });

    // At the shell's prompt: no title.
    std::thread::sleep(Duration::from_secs(2));
    assert!(
        world.cloud.state().titles.is_empty(),
        "a title was asked for at the shell's prompt\n{}",
        world.diagnostics()
    );
    client.submit(&session.id, "sleep 120").unwrap();
    let started = world.foreground(&client, &session.id, "sleep");
    world.wait("the session's title asked for", || {
        !world.cloud.state().titles.is_empty()
    });
    let (asked, body) = world.cloud.state().titles[0].clone();
    let after = Duration::from_millis(asked.saturating_sub(started));
    assert!(
        after + SLACK >= APP_RUNNING,
        "asked {after:?} after `sleep 120` started\n{}",
        world.diagnostics()
    );
    assert!(
        after <= APP_RUNNING + Duration::from_secs(5),
        "asked only {after:?} after `sleep 120` started\n{}",
        world.diagnostics()
    );
    // Made of the screen, where the command shows.
    assert!(
        body["context"]["recent_output"]
            .as_str()
            .is_some_and(|output| output.contains("sleep 120")),
        "{body}\n{}",
        world.diagnostics()
    );
    world.wait("the session named by its title", || {
        client.get(&session.id).is_ok_and(|view| view.name == TITLE)
    });

    // Its one automatic title: nothing more while it runs on.
    std::thread::sleep(Duration::from_secs(3));
    assert_eq!(
        world.cloud.state().titles.len(),
        1,
        "{}",
        world.diagnostics()
    );
    service.stop();
    let _ = client.shutdown();
}

#[test]
fn an_owner_gets_a_feed_turn_suggestion_from_the_cloud() {
    const SUGGESTION: &str = "Check the build logs before rerunning the suite.";
    let world = World::new();
    let _daemon = world.start_daemon();
    let entry = ulid();
    world
        .cloud
        .state()
        .turn_suggestions
        .insert(entry.clone(), SUGGESTION.into());
    let mut service = world.start_service();
    let owner_layout = OwnerLayout::new(&world.layout);
    let deadline = Instant::now() + BOUND;
    let mut owner = loop {
        match OwnerClient::connect(&owner_layout, "tui") {
            Ok(owner) => break owner,
            Err(_) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(error) => panic!(
                "connecting to the owner socket: {error:?}\n{}",
                world.diagnostics()
            ),
        }
    };
    let suggestion = owner.feed_suggestion(&entry).unwrap();
    assert_eq!(suggestion.as_deref(), Some(SUGGESTION));
    let turns = world.cloud.state().turns.clone();
    assert_eq!(turns.len(), 1, "{}", world.diagnostics());
    let turn = &turns[0];
    assert_eq!(turn["method"], json!("POST"));
    assert_eq!(turn["path"], json!("/api/v1/feed/turn"));
    assert_eq!(turn["entry"], json!(entry));
    assert_eq!(turn["suggest"], json!(1));
    assert_eq!(turn["body_bytes"], json!(0));
    drop(owner);
    service.stop();
}

#[test]
fn a_chat_refresh_replays_the_transcript_even_while_idle() {
    let world = World::new();
    let _daemon = world.start_daemon();
    let client = world.client();

    let conversation = "5d6f8e7c-5b4a-4c3d-9e2f-1a2b3c4d5e6f";
    let prompt = "Where does the parser keep its state?";
    let answer = "The parser keeps its state in parser/src/state.rs.";
    let stamp = {
        let output = Command::new("date")
            .args(["-u", "+%Y-%m-%dT%H:%M:%S.000Z"])
            .output()
            .unwrap();
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    };
    let config = world.home.join(".claude");
    let project = config.join("projects").join(slug(&world.work));
    let sessions = config.join("sessions");
    for dir in [&project, &sessions] {
        std::fs::create_dir_all(dir).unwrap();
    }
    let transcript = project.join(format!("{conversation}.jsonl"));
    let user_uuid = "0a1b2c3d-4e5f-4a6b-8c7d-9e0f1a2b3c4d";
    let assistant_uuid = "1b2c3d4e-5f6a-4b7c-8d9e-0f1a2b3c4d5e";
    let user = json!({
        "parentUuid": null,
        "isSidechain": false,
        "userType": "external",
        "cwd": world.work.to_str().unwrap(),
        "sessionId": conversation,
        "version": "2.1.296",
        "gitBranch": "main",
        "type": "user",
        "message": {"role": "user", "content": prompt},
        "uuid": user_uuid,
        "timestamp": stamp.clone(),
    });
    let assistant = json!({
        "parentUuid": user_uuid,
        "isSidechain": false,
        "userType": "external",
        "cwd": world.work.to_str().unwrap(),
        "sessionId": conversation,
        "version": "2.1.296",
        "gitBranch": "main",
        "type": "assistant",
        "message": {
            "id": "msg_01E2Erefresh0001",
            "type": "message",
            "role": "assistant",
            "model": "claude-opus-5-5",
            "content": [{"type": "text", "text": answer}],
            "stop_reason": "end_turn",
            "usage": {"input_tokens": 4, "output_tokens": 12},
        },
        "uuid": assistant_uuid,
        "timestamp": stamp,
    });
    std::fs::write(&transcript, format!("{user}\n{assistant}\n")).unwrap();

    let bin = world.root.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let claude = bin.join("claude");
    let started_at = now_ms();
    let script = format!(
        r#"#!/bin/bash
set -u
printf '{{"pid":%d,"sessionId":"{conversation}","cwd":"%s","startedAt":{started_at}}}\n' "$$" "$PWD" > "$CLAUDE_CONFIG_DIR/sessions/$$.json"
printf 'stand-in for claude\n'
read -r _
"#
    );
    std::fs::write(&claude, script).unwrap();
    std::fs::set_permissions(&claude, std::fs::Permissions::from_mode(0o755)).unwrap();
    let session = client
        .create(CreateSession {
            scope: Some(ScopeRoot::resolve(&world.work).unwrap()),
            name: None,
            cwd: None,
            argv: Some(vec![claude.to_str().unwrap().to_owned()]),
            startup_cmds: Vec::new(),
            env: vec![
                ("HOME".into(), world.home.to_str().unwrap().into()),
                ("CLAUDE_CONFIG_DIR".into(), config.to_str().unwrap().into()),
            ],
            cols: 80,
            rows: 24,
            machine: None,
            prefill: None,
            existing_prefill: None,
            first_input: None,
            workspace: None,
        })
        .unwrap();
    world.wait("the claude stand-in in the foreground", || {
        world.foreground_is(&client, &session.id, "claude")
    });
    world.wait("the claude agent detected", || {
        client.get(&session.id).is_ok_and(|view| {
            view.agent
                .as_ref()
                .is_some_and(|agent| agent.kind == "claude")
        })
    });
    let mut service = world.start_service();
    world.wait("the account service to list the session", || {
        world.cloud.state().sessions.as_ref().is_some_and(|list| {
            list["sessions"].as_array().is_some_and(|sessions| {
                sessions
                    .iter()
                    .any(|listed| listed["id"] == session.id.as_str())
            })
        })
    });
    world.wait("the transcript's messages to upload", || {
        let state = world.cloud.state();
        let text: String = state
            .messages
            .iter()
            .map(|message| message.to_string())
            .collect::<Vec<_>>()
            .join("\n");
        text.contains(prompt) && text.contains(answer)
    });
    std::thread::sleep(Duration::from_millis(500));

    let before = world.cloud.state().message_posts.len();
    let expected: Vec<String> = {
        let state = world.cloud.state();
        let mut ids: Vec<String> = state.messages.iter().filter_map(message_id).collect();
        ids.sort();
        ids.dedup();
        ids
    };
    assert!(
        expected.len() >= 2,
        "the transcript's messages did not upload\n{}",
        world.diagnostics()
    );

    let refresh_id = ulid();
    {
        let mut state = world.cloud.state();
        state.chat_refresh = Some(json!({
            "id": refresh_id,
            "session_id": session.id.as_str(),
            "agent": "claude-code",
            "conversation_id": conversation,
        }));
    }
    world.wait("the refreshed transcript to upload", || {
        let state = world.cloud.state();
        state.message_posts.len() > before
            && state.message_posts[before..]
                .iter()
                .any(|post| post.get("refresh").is_some())
    });
    std::thread::sleep(Duration::from_millis(500));

    let fresh: Vec<Value> = {
        let state = world.cloud.state();
        if state.message_posts.len() > before {
            state.message_posts[before..].to_vec()
        } else {
            Vec::new()
        }
    };
    let (last, earlier) = fresh
        .split_last()
        .unwrap_or_else(|| panic!("no refreshed upload\n{}", world.diagnostics()));
    for post in earlier {
        assert!(
            post.get("refresh").is_none(),
            "a refresh marker on a non-final batch: {post}\n{}",
            world.diagnostics()
        );
    }
    let refresh = last.get("refresh").unwrap_or_else(|| {
        panic!(
            "no refresh marker on the final batch\n{}",
            world.diagnostics()
        )
    });
    assert_eq!(
        refresh["id"],
        json!(refresh_id),
        "wrong refresh id\n{}",
        world.diagnostics()
    );
    let ids: Vec<String> = refresh["ids"]
        .as_array()
        .unwrap_or_else(|| panic!("no refresh ids: {refresh}\n{}", world.diagnostics()))
        .iter()
        .map(|id| {
            id.as_str()
                .unwrap_or_else(|| panic!("refresh id is not a string: {id}"))
                .to_owned()
        })
        .collect();
    let mut distinct = ids.clone();
    distinct.sort();
    distinct.dedup();
    assert_eq!(
        ids.len(),
        distinct.len(),
        "refresh ids repeat: {refresh}\n{}",
        world.diagnostics()
    );
    assert_eq!(
        distinct,
        expected,
        "refresh ids are not the transcript's\n{}",
        world.diagnostics()
    );
    let mut uploaded: Vec<String> = fresh
        .iter()
        .flat_map(|post| post["messages"].as_array().into_iter().flatten())
        .filter_map(message_id)
        .collect();
    uploaded.sort();
    uploaded.dedup();
    assert_eq!(
        uploaded,
        expected,
        "the refreshed upload is not the former transcript\n{}",
        world.diagnostics()
    );
    let text: String = fresh
        .iter()
        .map(|post| post.to_string())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        text.contains(prompt) && text.contains(answer),
        "the refreshed upload lost the transcript's text\n{}",
        world.diagnostics()
    );
    service.stop();
    let _ = client.shutdown();
}

/// Everything the test runs, in one temp dir.
struct World {
    _dir: tempfile::TempDir,
    root: PathBuf,
    layout: Layout,
    /// `HOME` for everything started here.
    home: PathBuf,
    /// The session's folder.
    work: PathBuf,
    /// The CA the account service trusts for the local rakumux.com.
    ca: PathBuf,
    cloud: FakeCloud,
}

impl World {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let layout = Layout::with_home(root.join("rakumux"));
        let home = root.join("home");
        let work = root.join("work");
        for path in [&home, &work] {
            std::fs::create_dir_all(path).unwrap();
        }
        let certs = certs::TestCerts::new();
        let ca = root.join("ca.pem");
        std::fs::write(&ca, &certs.ca_pem).unwrap();
        let id = ulid();
        let secret = format!("rkm_{}", format!("{}{}", ulid(), ulid()).get(..43).unwrap());
        // An enrolled machine: its credential and its feed identity, as the
        // machine that enrolled it writes them.
        let sensagent = layout.home.join("sensagent");
        std::fs::create_dir_all(&sensagent).unwrap();
        std::fs::set_permissions(&sensagent, std::fs::Permissions::from_mode(0o700)).unwrap();
        private(
            &sensagent.join("machine-credential.json"),
            &json!({"version": 1, "machine_id": id, "secret": secret,
                "account": {"subject": "user_e2e", "email": "e2e@example.com",
                    "email_verified": true}}),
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
        {
            let mut state = cloud.state();
            state.summaries = true;
            state.title = TITLE.into();
        }
        Self {
            _dir: dir,
            root,
            layout,
            home,
            work,
            ca,
            cloud,
        }
    }

    /// A command with this world's environment: its homes, never the
    /// session identity of whatever runs the test.
    fn command(&self, program: &Path) -> Command {
        let mut command = Command::new(program);
        for name in [
            session_core::env::SESSION_ID,
            session_core::env::SESSION_TOKEN,
            session_core::env::SOCKET,
            session_core::env::BIN,
            "XDG_RUNTIME_DIR",
            "RAKUMUX_CLOUD_ORIGIN",
            "RAKUMUX_CLOUD_CA",
        ] {
            command.env_remove(name);
        }
        command
            .env(session_core::env::HOME, &self.layout.home)
            .env("HOME", &self.home)
            .env("CLAUDE_CONFIG_DIR", self.home.join(".claude"))
            .env("CODEX_HOME", self.home.join(".codex"))
            .env("XDG_DATA_HOME", self.home.join(".local/share"))
            .env("SHELL", "/bin/bash")
            .stdin(Stdio::null())
            .stdout(Stdio::null());
        command
    }

    fn start_daemon(&self) -> Running {
        let child = self
            .command(&ptyd_binary())
            .arg("serve")
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let pid = child.id();
        let running = Running(child);
        self.wait("the daemon to register", || {
            Registration::load(&self.layout).is_ok_and(|r| r.pid == pid && r.socket.exists())
        });
        running
    }

    fn client(&self) -> Client {
        Client::connect(ClientConfig {
            layout: self.layout.clone(),
            client_name: "e2e".into(),
            version: "test".into(),
            auth: AuthMode::User,
            spawn: false,
            ptyd_path: None,
        })
        .unwrap()
    }

    /// A new session at its login shell's prompt, with a generated name.
    fn start_shell(&self, client: &Client) -> SessionView {
        let path = std::env::var("PATH").unwrap_or_else(|_| "/usr/bin:/bin".into());
        let created = client
            .create(CreateSession {
                scope: Some(ScopeRoot::resolve(&self.work).unwrap()),
                name: None,
                cwd: None,
                argv: None,
                startup_cmds: Vec::new(),
                env: vec![
                    ("PATH".into(), path),
                    ("HOME".into(), self.home.to_str().unwrap().into()),
                    ("SHELL".into(), "/bin/bash".into()),
                ],
                cols: 80,
                rows: 24,
                machine: None,
                prefill: None,
                existing_prefill: None,
                first_input: None,
                workspace: None,
            })
            .unwrap();
        self.wait("the login shell in the foreground", || {
            self.foreground_is(client, &created.id, "bash")
        });
        client.get(&created.id).unwrap()
    }

    /// `rakumux status-service` for this home, against the local
    /// rakumux.com; its log is `status-service.log`.
    fn start_service(&self) -> Running {
        let log = std::fs::File::create(self.root.join("status-service.log")).unwrap();
        let origin = &self.cloud.origin;
        let child = self
            .command(Path::new(TUI))
            .arg("status-service")
            .env("RAKUMUX_CLOUD_ORIGIN", origin)
            .env("RAKUMUX_CLOUD_CA", &self.ca)
            .env("RAKUMUX_CLERK_ISSUER", origin)
            .env("RAKUMUX_CLERK_DEVICE_PAGE", format!("{origin}/device"))
            .stderr(log)
            .spawn()
            .unwrap();
        Running(child)
    }

    fn foreground_is(&self, client: &Client, id: &SessionId, program: &str) -> bool {
        client.get(id).is_ok_and(|view| {
            view.terminal
                .as_ref()
                .and_then(|terminal| terminal.foreground_process.as_deref())
                == Some(program)
        })
    }

    /// Wait for `program` in the session's foreground; when it was seen
    /// there (Unix ms).
    fn foreground(&self, client: &Client, id: &SessionId, program: &str) -> u64 {
        self.wait(&format!("`{program}` in the foreground"), || {
            self.foreground_is(client, id, program)
        });
        now_ms()
    }

    /// Poll `check` until it holds, failing after [`BOUND`].
    fn wait(&self, what: &str, mut check: impl FnMut() -> bool) {
        let deadline = Instant::now() + BOUND;
        while !check() {
            assert!(
                Instant::now() < deadline,
                "waited {BOUND:?} for {what}\n{}",
                self.diagnostics()
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// What each part did, for a failure's message.
    fn diagnostics(&self) -> String {
        let read = |path: PathBuf| std::fs::read_to_string(path).unwrap_or_default();
        let tail = |text: String, lines: usize| {
            let all: Vec<&str> = text.lines().collect();
            all[all.len().saturating_sub(lines)..].join("\n")
        };
        let sessions: Vec<String> = self
            .client()
            .list_all(false)
            .unwrap_or_default()
            .iter()
            .map(|view| {
                format!(
                    "{} auto_named {} {:?} foreground {:?}",
                    view.name,
                    view.auto_named,
                    view.lifecycle,
                    view.terminal
                        .as_ref()
                        .and_then(|terminal| terminal.foreground_process.clone()),
                )
            })
            .collect();
        let state = self.cloud.state();
        let titles: Vec<String> = state
            .titles
            .iter()
            .map(|(at, body)| format!("{at} {body}"))
            .collect();
        let registrations = self.home.join(".claude/sessions");
        let registration = std::fs::read_dir(&registrations)
            .map(|entries| {
                let mut files: Vec<PathBuf> = entries
                    .filter_map(Result::ok)
                    .map(|entry| entry.path())
                    .collect();
                files.sort();
                if files.is_empty() {
                    format!("{}: no registration files", registrations.display())
                } else {
                    files
                        .iter()
                        .map(|path| format!("{} exists: {}", path.display(), read(path.clone())))
                        .collect::<Vec<_>>()
                        .join("\n")
                }
            })
            .unwrap_or_else(|error| format!("{}: {error}", registrations.display()));
        format!(
            "--- sessions:\n{}\n--- stand-in registration:\n{registration}\n\
             --- title requests:\n{}\n--- requests:\n{}\n--- status-service log:\n{}\n\
             --- daemon log:\n{}",
            sessions.join("\n"),
            titles.join("\n"),
            tail(state.log.join("\n"), 30),
            tail(read(self.root.join("status-service.log")), 30),
            tail(read(self.layout.home.join("logs/ptyd.log")), 20),
        )
    }
}

/// A child process the test started, stopped (SIGTERM, then SIGKILL) when
/// dropped.
struct Running(std::process::Child);

impl Running {
    fn stop(&mut self) {
        if let Ok(None) = self.0.try_wait() {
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
        }
        let _ = self.0.wait();
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Write `value` to a file only this user can read.
fn private(path: &Path, value: &Value) {
    std::fs::write(path, value.to_string()).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).unwrap();
}

/// The Claude Code project folder for `path`: its characters other than
/// ASCII letters and digits become `-`.
fn slug(path: &Path) -> String {
    path.to_str()
        .unwrap()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect()
}

/// A chat message's id, when it has one.
fn message_id(message: &Value) -> Option<String> {
    message
        .get("id")
        .and_then(Value::as_str)
        .map(|id| id.to_owned())
}

/// The `rakumux-ptyd` of this build, next to the `tui` under test (built
/// when missing, as when this test runs without the rest of the workspace).
fn ptyd_binary() -> PathBuf {
    let profile = Path::new(TUI).parent().unwrap();
    let path = profile.join("rakumux-ptyd");
    if path.is_file() {
        return path;
    }
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
    let mut command = Command::new(cargo);
    command
        .args([
            "build",
            "-p",
            "rakumux-ptyd",
            "--bin",
            "rakumux-ptyd",
            "--manifest-path",
        ])
        .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml"))
        .arg("--target-dir")
        .arg(profile.parent().unwrap());
    if profile.file_name().is_some_and(|name| name == "release") {
        command.arg("--release");
    }
    assert!(
        command.status().unwrap().success(),
        "cargo build -p rakumux-ptyd failed"
    );
    path
}
