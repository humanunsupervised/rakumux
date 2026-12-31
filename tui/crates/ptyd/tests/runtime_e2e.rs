//! End to end through the real binary: `rakumux-ptyd serve` with the real
//! control layer and terminal host in a temp `RAKUMUX_HOME`, driven over
//! its socket.
//!
//! Needs the real `control::ControlService` (work package A2); on a branch
//! where it is still a stub these tests are ignored.

mod runtime_support;

use runtime_support::*;
use session_core::api::{
    Auth, CreateSession, Hello, ReadRequest, ReadSource, Request, Response, Role, TextFormat,
};
use session_core::model::{ScopeRoot, SessionStatus, SessionView};
use session_core::paths::Registration;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

const EXE: &str = env!("CARGO_BIN_EXE_rakumux-ptyd");

fn pane_client(home: &TestHome) -> session_core::client::Client {
    use session_core::client::{AuthMode, Client, ClientConfig};
    Client::connect(ClientConfig {
        layout: home.layout.clone(),
        client_name: "pane-test".into(),
        version: "test".into(),
        auth: AuthMode::User,
        spawn: false,
        ptyd_path: None,
    })
    .unwrap()
}

fn pane_request(home: &TestHome) -> session_core::api::OpenTerminal {
    let mut env = home.env();
    env.push(("SHELL".into(), "/bin/bash".into()));
    session_core::api::OpenTerminal {
        id: session_core::ids::PaneId::generate(),
        cwd: home.work.clone(),
        env,
        cols: 80,
        rows: 12,
    }
}

#[test]
fn terminal_pane_exit_cleans_up_without_creating_or_deleting_a_session() {
    use session_core::api::{ErrorCode, StreamCommand, StreamEvent, TerminalAttachRequest};
    use session_core::client::{AttachEvent, SessionApi};
    let home = TestHome::new();
    let (mut daemon, registration) = start_daemon(&home, "rakumux");
    let mut user = TestClient::connect(&registration.socket);
    user.hello(&registration.token);
    let agent = create(&mut user, &home, &[]);
    let before = session(&mut user, &agent.id).terminal.unwrap();
    let client = pane_client(&home);
    let mut request = pane_request(&home);
    request.env.extend([
        ("RAKUMUX_SESSION_ID".into(), "parent-id".into()),
        ("RAKUMUX_SESSION_TOKEN".into(), "parent-token".into()),
        ("RAKUMUX_SOCKET".into(), "/invalid/parent.sock".into()),
        ("CLAUDECODE".into(), "1".into()),
    ]);
    let pane = request.id.clone();
    let stream = client.open_terminal(request).unwrap();
    let pid = stream.attached.pid.unwrap();
    assert_eq!(
        stream.attached.cwd,
        Some(std::fs::canonicalize(&home.work).unwrap())
    );
    assert_eq!(client.status().unwrap().sessions, 1);
    assert_eq!(client.list_all(true).unwrap().len(), 1);
    assert!(
        matches!(client.attach_terminal(TerminalAttachRequest { id: pane.clone(), role: Role::Observer, cols: 80, rows: 12 }), Err(error) if error.code == ErrorCode::PermissionDenied)
    );
    assert!(
        pid_alive(pid),
        "a refused second attach must not close the owning pane"
    );
    let marker = home.work.join("pane-environment");
    let line = format!("printf '%s' \"${{RAKUMUX_SESSION_ID-unset}}:${{RAKUMUX_SESSION_TOKEN-unset}}:${{RAKUMUX_SOCKET-unset}}:${{CLAUDECODE-unset}}\" > '{}'\r", marker.display());
    stream.sender().input(line.into_bytes()).unwrap();
    assert!(wait_until(TIMEOUT, || std::fs::read_to_string(&marker)
        .is_ok_and(|text| text == "unset:unset:unset:unset")));

    // Resync is passive: a fresh checkpoint does not resize either terminal.
    stream.sender().command(StreamCommand::Demote).unwrap();
    stream.sender().command(StreamCommand::Checkpoint).unwrap();
    let mut checkpoint = false;
    assert!(wait_until(TIMEOUT, || {
        if let Some(AttachEvent::Event(StreamEvent::Resized { cols, rows, .. })) =
            stream.recv_timeout(Duration::from_millis(20))
        {
            assert_eq!((cols, rows), (80, 12));
            checkpoint = true;
        }
        checkpoint
    }));
    stream
        .sender()
        .command(StreamCommand::Promote { cols: 80, rows: 12 })
        .unwrap();
    stream.sender().input(b"exit 7\r".to_vec()).unwrap();
    assert!(wait_until(TIMEOUT, || matches!(
        stream.recv_timeout(Duration::from_millis(20)),
        Some(AttachEvent::Event(StreamEvent::Exited { code: Some(7) }))
    )));
    assert!(wait_until(TIMEOUT, || !pid_alive(pid)));
    assert!(
        matches!(client.attach_terminal(TerminalAttachRequest { id: pane, role: Role::Observer, cols: 80, rows: 12 }), Err(error) if error.code == ErrorCode::NotFound)
    );
    let after = session(&mut user, &agent.id);
    assert_eq!(after.status, SessionStatus::Live);
    let after = after.terminal.unwrap();
    assert_eq!(
        (after.pid, after.cols, after.rows),
        (before.pid, before.cols, before.rows)
    );
    assert_eq!(client.status().unwrap().sessions, 1);
    if let Ok(entries) = std::fs::read_dir(home.layout.home.join("sessions")) {
        assert!(entries
            .map(Result::unwrap)
            .all(|entry| entry.file_name() == agent.id.as_str()));
    }
    client.shutdown().unwrap();
    assert_eq!(wait_exit(&mut daemon), Some(0));
}

#[test]
fn terminal_pane_stream_close_ends_only_its_temporary_process() {
    use session_core::api::{ErrorCode, TerminalAttachRequest};
    use session_core::client::SessionApi;
    let home = TestHome::new();
    let (mut daemon, _) = start_daemon(&home, "rakumux");
    let client = pane_client(&home);
    let request = pane_request(&home);
    let id = request.id.clone();
    let stream = client.open_terminal(request).unwrap();
    let pid = stream.attached.pid.unwrap();
    stream.detach();
    drop(stream);
    assert!(wait_until(TIMEOUT, || !pid_alive(pid)));
    assert!(
        matches!(client.attach_terminal(TerminalAttachRequest { id, role: Role::Observer, cols: 80, rows: 12 }), Err(error) if error.code == ErrorCode::NotFound)
    );
    assert_eq!(client.status().unwrap().sessions, 0);
    assert!(!home.layout.home.join("sessions").exists());
    client.shutdown().unwrap();
    assert_eq!(wait_exit(&mut daemon), Some(0));
}

#[test]
fn terminal_pane_survives_restart_in_place_without_a_registry_record() {
    use session_core::api::{StreamCommand, TerminalAttachRequest};
    use session_core::client::{AttachEvent, SessionApi};
    let home = TestHome::new();
    let (mut daemon, registration) = start_daemon(&home, "rakumux");
    let client = pane_client(&home);
    let request = pane_request(&home);
    let id = request.id.clone();
    let stream = client.open_terminal(request).unwrap();
    let pid = stream.attached.pid;
    client
        .restart_daemon(Some(std::path::Path::new(EXE)))
        .unwrap();
    assert!(wait_until(TIMEOUT, || matches!(
        stream.recv_timeout(Duration::from_millis(20)),
        Some(AttachEvent::Closed(_))
    )));
    let mut user = reconnect(&registration.socket, &registration.token);
    let client = pane_client(&home);
    let restored = client
        .attach_terminal(TerminalAttachRequest {
            id,
            role: Role::Observer,
            cols: 80,
            rows: 12,
        })
        .unwrap();
    assert_eq!(restored.attached.pid, pid);
    assert_eq!(restored.attached.role, Role::Observer);
    assert_eq!(client.status().unwrap().pid, registration.pid);
    assert_eq!(client.status().unwrap().sessions, 0);
    assert!(client.list_all(true).unwrap().is_empty());
    let marker = home.work.join("pane-after-restart");
    restored
        .sender()
        .command(StreamCommand::Promote { cols: 80, rows: 12 })
        .unwrap();
    restored
        .sender()
        .input(format!("printf 'AFTER_%s' 42 > '{}'\r", marker.display()).into_bytes())
        .unwrap();
    assert!(wait_until(TIMEOUT, || std::fs::read_to_string(&marker)
        .is_ok_and(|text| text == "AFTER_42")));
    assert!(!home.layout.home.join("sessions").exists());
    assert_eq!(user.request(&Request::DaemonShutdown), Response::Ok);
    assert_eq!(wait_exit(&mut daemon), Some(0));
}

#[test]
fn terminal_pane_operations_refuse_session_callers_and_invalid_requests() {
    use session_core::api::{ErrorCode, TerminalAttachRequest};
    use session_core::client::{AuthMode, Client, SessionApi};
    let home = TestHome::new();
    let (mut daemon, registration) = start_daemon(&home, "rakumux");
    let mut user = TestClient::connect(&registration.socket);
    user.hello(&registration.token);
    let token_file = home.work.join("session-token");
    let session = create(
        &mut user,
        &home,
        &[&format!(
            "printf '%s' \"$RAKUMUX_SESSION_TOKEN\" > '{}'",
            token_file.display()
        )],
    );
    // Created first, written a moment later.
    assert!(wait_until(TIMEOUT, || std::fs::read_to_string(&token_file)
        .is_ok_and(|token| !token.is_empty())));
    let client = pane_client(&home);
    let mut config = client.config().clone();
    config.auth = AuthMode::Session {
        id: session.id,
        token: std::fs::read_to_string(token_file).unwrap(),
    };
    let inside = Client::connect(config).unwrap();
    let request = pane_request(&home);
    let id = request.id.clone();
    assert!(
        matches!(inside.open_terminal(request.clone()), Err(error) if error.code == ErrorCode::PermissionDenied)
    );
    assert!(
        matches!(inside.attach_terminal(TerminalAttachRequest { id, role: Role::Observer, cols: 80, rows: 12 }), Err(error) if error.code == ErrorCode::PermissionDenied)
    );
    let mut invalid = request.clone();
    invalid.cwd = home.work.join("missing");
    assert!(
        matches!(client.open_terminal(invalid), Err(error) if error.code == ErrorCode::InvalidArgument)
    );
    let mut invalid = request.clone();
    invalid.env.push(("BAD=NAME".into(), "value".into()));
    assert!(
        matches!(client.open_terminal(invalid), Err(error) if error.code == ErrorCode::InvalidArgument)
    );
    let mut invalid = request;
    invalid.cols = u16::MAX;
    invalid.rows = u16::MAX;
    assert!(
        matches!(client.open_terminal(invalid), Err(error) if error.code == ErrorCode::InvalidArgument)
    );
    assert_eq!(client.status().unwrap().sessions, 1);
    client.shutdown().unwrap();
    assert_eq!(wait_exit(&mut daemon), Some(0));
}

/// Kills the daemon if a test fails before shutting it down.
struct Daemon(Child);

impl std::ops::Deref for Daemon {
    type Target = Child;
    fn deref(&self) -> &Child {
        &self.0
    }
}

impl std::ops::DerefMut for Daemon {
    fn deref_mut(&mut self) -> &mut Child {
        &mut self.0
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        if let Ok(None) = self.0.try_wait() {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

/// A launcher file for the daemon's `RAKUMUX_BIN`: it passes on only one
/// that exists.
fn launcher(home: &TestHome) -> String {
    let bin = home.dir.path().join("bin/rakumux");
    std::fs::create_dir_all(home.dir.path().join("bin")).unwrap();
    std::fs::write(&bin, "").unwrap();
    bin.to_string_lossy().into_owned()
}

fn start_daemon(home: &TestHome, rakumux_bin: &str) -> (Daemon, Registration) {
    start_daemon_with(home, rakumux_bin, &[])
}

fn start_daemon_with(
    home: &TestHome,
    rakumux_bin: &str,
    env: &[(&str, &std::path::Path)],
) -> (Daemon, Registration) {
    let child = Command::new(EXE)
        .arg("serve")
        .envs(env.iter().map(|(k, v)| (*k, *v)))
        .env(session_core::env::HOME, &home.layout.home)
        .env(session_core::env::BIN, rakumux_bin)
        .env("RAKUMUX_PTYD_LOG", "debug")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn rakumux-ptyd");
    let mut registration = None;
    assert!(
        wait_until(TIMEOUT, || {
            registration = Registration::load(&home.layout).ok();
            // A crashed daemon's registration stays until the next one claims.
            registration
                .as_ref()
                .is_some_and(|r| r.pid == child.id() && r.socket.exists())
        }),
        "daemon never registered"
    );
    (Daemon(child), registration.unwrap())
}

fn wait_exit(child: &mut Child) -> Option<i32> {
    let mut status = None;
    wait_until(TIMEOUT, || {
        status = child.try_wait().unwrap();
        status.is_some()
    });
    status.and_then(|s| s.code())
}

fn create(
    client: &mut TestClient,
    home: &TestHome,
    startup: &[&str],
) -> session_core::model::SessionView {
    let response = client.request(&Request::SessionCreate(CreateSession {
        scope: Some(ScopeRoot::resolve(&home.work).unwrap()),
        name: Some("e2e".into()),
        cwd: None,
        argv: Some(bash_argv()),
        startup_cmds: startup.iter().map(|s| s.to_string()).collect(),
        env: home.env(),
        cols: 80,
        rows: 24,
        machine: None,
        prefill: None,
        existing_prefill: None,
        first_input: None,
        workspace: None,
    }));
    match response {
        Response::Session { session } => session,
        other => panic!("create failed: {other:?}"),
    }
}

fn read(client: &mut TestClient, id: &session_core::ids::SessionId) -> String {
    match client.request(&Request::SessionRead(ReadRequest {
        id: id.clone(),
        source: ReadSource::RecentUnwrapped,
        lines: None,
        format: TextFormat::Text,
    })) {
        Response::Read(result) => result.text,
        other => panic!("read failed: {other:?}"),
    }
}

fn wait_read(client: &mut TestClient, id: &session_core::ids::SessionId, needle: &str) {
    let mut screen = String::new();
    let found = wait_until(TIMEOUT, || {
        screen = read(client, id);
        screen.contains(needle)
    });
    assert!(found, "never saw {needle:?}; screen:\n{screen}");
}

#[test]
fn serve_runs_sessions_with_the_real_control_layer() {
    let home = TestHome::new();
    let bin = launcher(&home);
    let (mut daemon, registration) = start_daemon(&home, &bin);
    let mut client = TestClient::connect(&registration.socket);
    assert!(matches!(
        client.hello(&registration.token),
        Response::Hello(_)
    ));

    let session = create(&mut client, &home, &["echo E2E_$((1+2))"]);
    assert_eq!(session.status, SessionStatus::Live);
    wait_read(&mut client, &session.id, "E2E_3");

    // The control layer injects the session identity and daemon details.
    client.submit(
        &session.id,
        "echo \"ID=$RAKUMUX_SESSION_ID SOCK=$RAKUMUX_SOCKET BIN=$RAKUMUX_BIN TERM=$TERM\"",
    );
    let expected = format!(
        "ID={} SOCK={} BIN={bin} TERM=xterm-256color",
        session.id,
        registration.socket.display()
    );
    wait_read(&mut client, &session.id, &expected);

    // Attach as controller through the real prepare_attach.
    let mut attached = TestClient::connect(&registration.socket);
    assert!(matches!(
        attached.hello(&registration.token),
        Response::Hello(_)
    ));
    let mut stream = attached.attach(&session.id, Role::Controller, 100, 30);
    stream.input(b"echo ATTACHED_$((2*2))\r");
    stream.wait_for_screen("ATTACHED_4");

    // The real server takes every op the control layer serves: a shell has no
    // agent conversation to read, which is an answer, not an unknown op.
    match client.request(&Request::SessionTranscript {
        id: session.id.clone(),
        after: None,
        max_bytes: None,
        subagents: false,
    }) {
        Response::Error { error } => {
            assert_eq!(
                error.code,
                session_core::api::ErrorCode::NotFound,
                "{error:?}"
            )
        }
        other => panic!("{other:?}"),
    }

    match client.request(&Request::DaemonStatus) {
        Response::Status(status) => {
            assert_eq!(status.sessions, 1);
            assert_eq!(status.live_terminals, 1);
            assert_eq!(status.pid, registration.pid);
        }
        other => panic!("{other:?}"),
    }

    // Delete: terminate and move it to the history, its saved screen kept.
    assert_eq!(
        client.request(&Request::SessionDelete {
            id: session.id.clone()
        }),
        Response::Ok
    );
    assert!(stream.wait_closed());
    let dir = home.layout.session_dir(&session.id);
    std::thread::sleep(Duration::from_millis(500));
    assert!(dir.join("scrollback.ansi").exists(), "{}", dir.display());
    match client.request(&Request::SessionHistory {
        query: None,
        limit: None,
        before: None,
    }) {
        Response::History(page) => {
            let ids: Vec<_> = page.sessions.iter().map(|s| &s.id).collect();
            assert_eq!(ids, [&session.id]);
        }
        other => panic!("{other:?}"),
    }

    assert_eq!(client.request(&Request::DaemonShutdown), Response::Ok);
    assert_eq!(wait_exit(&mut daemon), Some(0));
    assert!(!registration.socket.exists());
    assert!(!home.layout.registration_file().exists());
    let log = std::fs::read_to_string(home.layout.log_file()).unwrap();
    assert!(log.contains("rakumux-ptyd stopped"), "{log}");
}

#[test]
fn projects_pins_and_git_context_through_the_real_daemon() {
    let home = TestHome::new();
    let repo = home.work.join("repo");
    std::fs::create_dir_all(repo.join(".git/refs/heads")).unwrap();
    std::fs::write(repo.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
    let other = home.dir.path().join("other");
    std::fs::create_dir_all(&other).unwrap();
    let (mut daemon, registration) = start_daemon(&home, "rakumux");
    let mut client = TestClient::connect(&registration.socket);
    match client.hello(&registration.token) {
        Response::Hello(ok) => {
            for capability in ["projects", "session.pin", "session.git", "sessions.all"] {
                assert!(
                    ok.capabilities.iter().any(|c| c == capability),
                    "{capability}"
                );
            }
        }
        other => panic!("{other:?}"),
    }
    let session = create(&mut client, &home, &[]);
    wait_read(&mut client, &session.id, "$");
    let work = ScopeRoot::resolve(&home.work).unwrap();
    let other_scope = ScopeRoot::resolve(&other).unwrap();

    match client.request(&Request::ProjectAdd {
        path: other.clone(),
        create: false,
    }) {
        Response::Project { project } => {
            assert_eq!(project.path, other_scope);
            assert_eq!(project.sessions, 0);
        }
        other => panic!("{other:?}"),
    }
    let projects = match client.request(&Request::ProjectList) {
        Response::Projects { projects } => projects,
        other => panic!("{other:?}"),
    };
    let mine = projects.iter().find(|p| p.path == work).unwrap();
    assert_eq!((mine.sessions, mine.live), (1, 1));
    assert!(projects.iter().any(|p| p.path == other_scope));

    match client.request(&Request::SessionPin {
        id: session.id.clone(),
        pinned: true,
    }) {
        Response::Session { session } => assert!(session.pinned),
        other => panic!("{other:?}"),
    }
    match client.request(&Request::SessionList {
        scope: None,
        scopes: vec![work.clone(), other_scope.clone()],
        include_dead: false,
        all: false,
    }) {
        Response::Sessions { sessions } => {
            assert_eq!(sessions.len(), 1);
            assert!(sessions[0].pinned);
            assert_eq!(sessions[0].git, None);
        }
        other => panic!("{other:?}"),
    }
    match client.request(&Request::SessionList {
        scope: None,
        scopes: Vec::new(),
        include_dead: true,
        all: true,
    }) {
        Response::Sessions { sessions } => {
            assert_eq!(sessions.len(), 1);
            assert_eq!(sessions[0].id, session.id);
        }
        other => panic!("{other:?}"),
    }

    // The daemon follows the shell into the repository and reads its branch.
    client.submit(&session.id, "cd repo");
    let mut git = None;
    let found = wait_until(TIMEOUT, || {
        // Output makes the host look at the shell's cwd again.
        client.submit(&session.id, ":");
        std::thread::sleep(Duration::from_millis(250));
        git = match client.request(&Request::SessionGet {
            id: session.id.clone(),
        }) {
            Response::Session { session } => session.git,
            other => panic!("{other:?}"),
        };
        git.is_some()
    });
    assert!(found, "no git context after cd");
    let git = git.unwrap();
    assert_eq!(git.branch.as_deref(), Some("main"));
    assert_eq!(git.repo_root, std::fs::canonicalize(&repo).unwrap());

    assert_eq!(
        client.request(&Request::ProjectRemove { path: other_scope }),
        Response::Ok
    );
    assert_eq!(client.request(&Request::DaemonShutdown), Response::Ok);
    assert_eq!(wait_exit(&mut daemon), Some(0));
}

#[test]
fn sigterm_shuts_down_gracefully() {
    let home = TestHome::new();
    let (mut daemon, registration) = start_daemon(&home, "rakumux");
    let mut client = TestClient::connect(&registration.socket);
    assert!(matches!(
        client.hello(&registration.token),
        Response::Hello(_)
    ));
    let session = create(&mut client, &home, &[]);
    wait_read(&mut client, &session.id, "$");

    // SAFETY: signalling our own child.
    unsafe {
        libc::kill(daemon.id() as i32, libc::SIGTERM);
    }
    assert_eq!(wait_exit(&mut daemon), Some(0));
    assert!(!registration.socket.exists());
    assert!(!home.layout.registration_file().exists());
}

#[test]
fn exits_when_its_registration_file_is_removed() {
    let home = TestHome::new();
    let (mut daemon, _registration) = start_daemon(&home, "rakumux");
    std::fs::remove_file(home.layout.registration_file()).unwrap();
    let mut status = None;
    wait_until(Duration::from_secs(15), || {
        status = daemon.try_wait().unwrap();
        status.is_some()
    });
    assert_eq!(
        status.and_then(|s| s.code()),
        Some(0),
        "daemon kept running"
    );
}

fn session(client: &mut TestClient, id: &session_core::ids::SessionId) -> SessionView {
    match client.request(&Request::SessionGet { id: id.clone() }) {
        Response::Session { session } => session,
        other => panic!("get failed: {other:?}"),
    }
}

/// Connect and say hello once the restarted daemon answers.
fn reconnect(socket: &std::path::Path, token: &str) -> TestClient {
    let mut client = None;
    let answered = wait_until(TIMEOUT, || {
        let Ok(stream) = std::os::unix::net::UnixStream::connect(socket) else {
            return false;
        };
        stream.set_read_timeout(Some(TIMEOUT)).unwrap();
        let mut candidate = TestClient { stream };
        let hello = Request::Hello(Hello {
            max_blocking_ms: None,
            protocol: session_core::PROTOCOL_VERSION,
            client: "test".into(),
            version: "0".into(),
            auth: Auth::User {
                token: token.into(),
            },
        });
        if session_core::frame::write_control(&mut candidate.stream, &hello).is_err() {
            return false;
        }
        match session_core::frame::read_control::<_, Response>(&mut candidate.stream) {
            Ok(Response::Hello(_)) => {
                client = Some(candidate);
                true
            }
            _ => false,
        }
    });
    assert!(answered, "the restarted daemon never answered");
    client.unwrap()
}

#[test]
fn restart_in_place_keeps_sessions_running() {
    let home = TestHome::new();
    let (mut daemon, registration) = start_daemon(&home, "rakumux");
    let mut client = TestClient::connect(&registration.socket);
    match client.hello(&registration.token) {
        Response::Hello(ok) => assert!(ok
            .capabilities
            .iter()
            .any(|c| c == session_core::api::CAPABILITY_DAEMON_RESTART)),
        other => panic!("{other:?}"),
    }
    let token_file = home.work.join("token");
    let started = create(
        &mut client,
        &home,
        &[
            &format!("echo \"$RAKUMUX_SESSION_TOKEN\" > {}", token_file.display()),
            "seq 1 60; echo BEFORE_$((1+1))",
        ],
    );
    wait_read(&mut client, &started.id, "BEFORE_2");
    let pid = session(&mut client, &started.id).terminal.unwrap().pid;
    let observer = {
        let mut attach = TestClient::connect(&registration.socket);
        assert!(matches!(
            attach.hello(&registration.token),
            Response::Hello(_)
        ));
        attach.attach(&started.id, Role::Observer, 80, 24)
    };

    // A binary that can't take over is refused and nothing changes.
    match client.request(&Request::DaemonRestart {
        binary: Some("/bin/true".into()),
    }) {
        Response::Error { error } => {
            assert_eq!(error.code, session_core::api::ErrorCode::Unsupported)
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(
        session(&mut client, &started.id).status,
        SessionStatus::Live
    );

    assert_eq!(
        client.request(&Request::DaemonRestart {
            binary: Some(EXE.into()),
        }),
        Response::Ok
    );
    let mut observer = observer;
    assert!(observer.wait_closed(), "attach streams end on a restart");
    let mut client = reconnect(&registration.socket, &registration.token);

    // Same process, same session, same program, same screen and history.
    assert_eq!(
        daemon.try_wait().unwrap(),
        None,
        "the daemon process exited"
    );
    match client.request(&Request::DaemonStatus) {
        Response::Status(status) => {
            assert_eq!(status.pid, registration.pid);
            assert_eq!(status.live_terminals, 1);
        }
        other => panic!("{other:?}"),
    }
    let after = session(&mut client, &started.id);
    assert_eq!(after.status, SessionStatus::Live);
    assert_eq!(after.terminal.unwrap().pid, pid);
    let restored = read(&mut client, &started.id);
    assert!(restored.contains("BEFORE_2"), "{restored}");
    assert!(restored.contains("\n3\n"), "history lost:\n{restored}");
    assert_eq!(
        Registration::load(&home.layout).unwrap().instance_id,
        registration.instance_id
    );

    // Input and output work, and the program inside still authenticates.
    client.submit(&started.id, "echo AFTER_$((3+3))");
    wait_read(&mut client, &started.id, "AFTER_6");
    let token = std::fs::read_to_string(&token_file).unwrap();
    let mut inside = TestClient::connect(&registration.socket);
    let hello = inside.request(&Request::Hello(Hello {
        max_blocking_ms: None,
        protocol: session_core::PROTOCOL_VERSION,
        client: "agent".into(),
        version: "0".into(),
        auth: Auth::Session {
            id: started.id.clone(),
            token: token.trim().into(),
        },
    }));
    assert!(matches!(hello, Response::Hello(_)), "{hello:?}");

    // An attach works again, and the exit code still arrives.
    let mut attach = TestClient::connect(&registration.socket);
    assert!(matches!(
        attach.hello(&registration.token),
        Response::Hello(_)
    ));
    let mut stream = attach.attach(&started.id, Role::Controller, 80, 24);
    stream.wait_for_screen("AFTER_6");
    stream.input(b"exit 7\r");
    let exited = wait_until(TIMEOUT, || {
        session(&mut client, &started.id).status == SessionStatus::Exited
    });
    assert!(exited, "the exit never arrived");
    assert_eq!(session(&mut client, &started.id).exit_code, Some(7));

    assert_eq!(client.request(&Request::DaemonShutdown), Response::Ok);
    assert_eq!(wait_exit(&mut daemon), Some(0));
    let log = std::fs::read_to_string(home.layout.log_file()).unwrap();
    assert!(log.contains("restarted in place"), "{log}");
    assert!(log.contains("adopted 1 running terminal(s)"), "{log}");
}

/// The session's view once `check` holds.
fn wait_session(
    client: &mut TestClient,
    id: &session_core::ids::SessionId,
    what: &str,
    check: impl Fn(&SessionView) -> bool,
) -> SessionView {
    let mut last = None;
    let found = wait_until(Duration::from_secs(20), || {
        let view = session(client, id);
        let done = check(&view);
        last = Some(view);
        done
    });
    assert!(found, "never {what}: {last:?}");
    last.unwrap()
}

#[test]
fn sessions_come_back_after_a_crash_but_not_after_a_stop() {
    use session_core::model::ResumeSource;
    let home = TestHome::new();
    // A stand-in for Claude Code: it records its conversation the way
    // Claude Code does (`<config dir>/sessions/<pid>.json`) and waits.
    let bin = home.dir.path().join("bin");
    let claude_dir = home.dir.path().join("claude-config");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::create_dir_all(claude_dir.join("sessions")).unwrap();
    let script = bin.join("claude");
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\necho \"{{\\\"pid\\\":$$,\\\"sessionId\\\":\\\"conv-123\\\"}}\" > {}/sessions/$$.json\necho CLAUDE_RUNNING \"$@\"\nwhile :; do sleep 1; done\n",
            claude_dir.display()
        ),
    )
    .unwrap();
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    // Revived sessions get the daemon's environment: the stand-in comes
    // first on its PATH too, so no real `claude` ever starts.
    let path = format!(
        "{}:{}",
        bin.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let path_value = std::path::PathBuf::from(&path);
    let daemon_env = [
        ("CLAUDE_CONFIG_DIR", claude_dir.as_path()),
        ("PATH", path_value.as_path()),
    ];
    let (mut daemon, registration) = start_daemon_with(&home, "rakumux", &daemon_env);
    let mut client = TestClient::connect(&registration.socket);
    assert!(matches!(
        client.hello(&registration.token),
        Response::Hello(_)
    ));
    let create_with_path = |client: &mut TestClient, name: &str| {
        let mut env = home.env();
        env.retain(|(k, _)| k != "PATH");
        env.push(("PATH".into(), path.clone()));
        match client.request(&Request::SessionCreate(CreateSession {
            scope: Some(ScopeRoot::resolve(&home.work).unwrap()),
            name: Some(name.into()),
            cwd: None,
            argv: Some(bash_argv()),
            startup_cmds: Vec::new(),
            env,
            cols: 100,
            rows: 24,
            machine: None,
            prefill: None,
            existing_prefill: None,
            first_input: None,
            workspace: None,
        })) {
            Response::Session { session } => session,
            other => panic!("create failed: {other:?}"),
        }
    };
    let agent = create_with_path(&mut client, "agent");
    let server = create_with_path(&mut client, "server");
    wait_read(&mut client, &agent.id, "$");
    wait_read(&mut client, &server.id, "$");
    client.submit(
        &agent.id,
        "claude --dangerously-skip-permissions --model opus 'fix the bug'",
    );
    client.submit(&server.id, "sleep 1000");
    wait_read(&mut client, &agent.id, "CLAUDE_RUNNING");
    let resumed = wait_session(&mut client, &agent.id, "resumable", |view| {
        view.resume
            .as_ref()
            .is_some_and(|r| r.source == ResumeSource::KnownAgent)
    })
    .resume
    .unwrap();
    assert_eq!(
        resumed.argv,
        [
            "claude",
            "--dangerously-skip-permissions",
            "--model",
            "opus",
            "--resume",
            "conv-123"
        ]
    );
    let last = wait_session(&mut client, &server.id, "remembered", |view| {
        view.resume
            .as_ref()
            .is_some_and(|r| r.source == ResumeSource::LastCommand)
    })
    .resume
    .unwrap();
    assert_eq!(last.argv, ["sleep", "1000"]);

    // A crash: the programs end with the daemon's PTYs.
    daemon.kill().unwrap();
    daemon.wait().unwrap();
    let (mut daemon, registration) = start_daemon_with(&home, "rakumux", &daemon_env);
    let mut client = TestClient::connect(&registration.socket);
    assert!(matches!(
        client.hello(&registration.token),
        Response::Hello(_)
    ));
    // Both come back: the agent in its conversation, the command typed at
    // the prompt but not run.
    wait_session(&mut client, &agent.id, "revived", |view| {
        view.status == SessionStatus::Live
    });
    wait_read(
        &mut client,
        &agent.id,
        "CLAUDE_RUNNING --dangerously-skip-permissions --model opus --resume conv-123",
    );
    wait_session(&mut client, &server.id, "revived", |view| {
        view.status == SessionStatus::Live
    });
    wait_read(&mut client, &server.id, "sleep 1000");
    std::thread::sleep(Duration::from_millis(700));
    let view = session(&mut client, &server.id);
    assert_eq!(
        view.terminal.unwrap().foreground_process.as_deref(),
        Some("bash"),
        "the last command ran"
    );

    // Stopping on purpose: nothing comes back.
    assert_eq!(client.request(&Request::DaemonShutdown), Response::Ok);
    assert_eq!(wait_exit(&mut daemon), Some(0));
    let (mut daemon, registration) = start_daemon_with(&home, "rakumux", &daemon_env);
    let mut client = TestClient::connect(&registration.socket);
    assert!(matches!(
        client.hello(&registration.token),
        Response::Hello(_)
    ));
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(session(&mut client, &agent.id).status, SessionStatus::Dead);
    assert_eq!(session(&mut client, &server.id).status, SessionStatus::Dead);
    assert_eq!(client.request(&Request::DaemonShutdown), Response::Ok);
    assert_eq!(wait_exit(&mut daemon), Some(0));
}

/// The screen part of a detection fixture (`tests/fixtures/detect/`).
fn fixture_screen(name: &str) -> String {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/detect")
        .join(format!("{name}.txt"));
    let text = std::fs::read_to_string(path).unwrap();
    text.split_once("\n---\n").unwrap().1.to_string()
}

// Shared Codex threads are found through the app server's open files on Linux.
#[cfg(target_os = "linux")]
const REVIEW_THREAD: &str = "019a1b2c-3d4e-7f60-8a9b-0c1d2e3f4a5b";

#[cfg(target_os = "linux")]
fn shared_codex(home: &TestHome, folder: &std::path::Path) -> (std::path::PathBuf, std::fs::File) {
    use std::fs;

    let codex = home.dir.path().join("codex");
    fs::create_dir_all(codex.join("app-server-daemon")).unwrap();
    // This process plays the shared app server, holding the thread log
    // open. The foreground TUI has only the thread's name in its title.
    fs::write(
        codex.join("app-server-daemon/daemon.pid"),
        serde_json::json!({"pid": std::process::id()}).to_string(),
    )
    .unwrap();
    let path = codex.join(format!("rollout-date-{REVIEW_THREAD}.jsonl"));
    let meta =
        serde_json::json!({"type":"session_meta","payload":{"id":REVIEW_THREAD,"source":"vscode"}});
    fs::write(
        &path,
        format!("{meta}\n") + concat!(
            "{\"type\":\"event_msg\",\"payload\":{\"type\":\"user_message\",\"message\":\"Check docs\"}}\n",
            "{\"type\":\"response_item\",\"payload\":{\"type\":\"message\",\"role\":\"assistant\",\"content\":[{\"type\":\"output_text\",\"text\":\"Checking now\"}]}}\n",
        ),
    )
    .unwrap();
    let open = fs::File::open(&path).unwrap();
    let db = rusqlite::Connection::open(codex.join("state_5.sqlite")).unwrap();
    db.execute_batch(
        "CREATE TABLE threads (id TEXT, rollout_path TEXT, name TEXT, cwd TEXT,
            originator TEXT, thread_source TEXT, archived INTEGER)",
    )
    .unwrap();
    db.execute(
        "INSERT INTO threads VALUES (?1, ?2, 'Review', ?3, 'codex-tui', 'user', 0)",
        [
            REVIEW_THREAD,
            path.to_str().unwrap(),
            folder.to_str().unwrap(),
        ],
    )
    .unwrap();
    (codex, open)
}

#[cfg(target_os = "linux")]
#[test]
fn a_shared_codex_chat_continues_in_a_new_rollout_without_changing_threads() {
    use serde_json::json;
    use session_core::api::TranscriptRole;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    let home = TestHome::new();
    let (codex, original) = shared_codex(&home, &home.work);
    let script = home.work.join("codex");
    fs::write(
        &script,
        "#!/bin/bash\nprintf '\\033]0;Review | repo\\007'\nread -r -t 60\n",
    )
    .unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
    let (mut daemon, reg) = start_daemon_with(&home, &launcher(&home), &[("CODEX_HOME", &codex)]);
    let mut client = TestClient::connect(&reg.socket);
    client.hello(&reg.token);
    let id = create(&mut client, &home, &["exec ./codex"]).id;
    wait_session(&mut client, &id, "following the first file", |s| {
        s.user_prompt.as_deref() == Some("Check docs")
    });
    let read = |client: &mut TestClient, after| {
        let Response::Transcript { transcript } = client.request(&Request::SessionTranscript {
            id: id.clone(),
            after,
            max_bytes: None,
            subagents: false,
        }) else {
            panic!("missing chat");
        };
        transcript
    };
    let old = read(&mut client, None);
    assert_eq!(old.messages.len(), 2);
    assert_eq!(old.cursor.key, None);

    // Codex rolls back part of the thread. The title, pid and thread id
    // stay the same. The old byte cursor lands inside the new prompt.
    const SEGMENT: &str = "019a1c77-bb00-7abc-8234-0123456789ab";
    let path = codex.join(format!("rollout-later-{REVIEW_THREAD}_{SEGMENT}.jsonl"));
    let meta = json!({"type":"session_meta","ordinal":2,"payload":{"id":REVIEW_THREAD,
        "source":"vscode","history_base":{"thread_id":REVIEW_THREAD,"end_ordinal_exclusive":2,"end_byte_offset":120}}});
    let prompt = json!({"type":"event_msg","ordinal":3,"payload":{"type":"item_completed",
        "item":{"type":"UserMessage","content":[{"type":"text","text":"Review again"}]}}});
    let answer = json!({"type":"response_item","ordinal":4,"payload":{"type":"message",
        "role":"assistant","content":[{"type":"output_text","text":"All checked"}]}});
    let event = json!({"type":"event_msg","ordinal":5,"payload":{"type":"item_completed",
        "item":{"type":"AgentMessage","content":[{"type":"Text","text":"All checked"}]}}});
    fs::write(&path, format!("{meta}\n{prompt}\n{answer}\n{event}\n")).unwrap();
    let _new = fs::File::open(&path).unwrap();
    rusqlite::Connection::open(codex.join("state_5.sqlite"))
        .unwrap()
        .execute(
            "UPDATE threads SET rollout_path = ?1 WHERE id = ?2",
            [path.to_str().unwrap(), REVIEW_THREAD],
        )
        .unwrap();
    drop(original);
    let updated = wait_until(Duration::from_secs(10), || {
        let view = session(&mut client, &id);
        view.user_prompt.as_deref() == Some("Review again")
            && view.agent_output.as_deref() == Some("All checked")
    });
    let next = read(&mut client, Some(old.cursor.clone()));
    let replay = read(&mut client, None);
    let idle = read(&mut client, Some(next.cursor.clone()));
    assert_eq!(client.request(&Request::DaemonShutdown), Response::Ok);
    assert_eq!(wait_exit(&mut daemon), Some(0));

    assert!(updated, "still following the old rollout");
    assert_eq!(next.conversation_id, REVIEW_THREAD);
    assert_eq!(next.cursor.key.as_deref(), Some(SEGMENT));
    assert_eq!(next.messages.len(), 2);
    assert_eq!(next.messages[0].role, TranscriptRole::User);
    assert_eq!(next.messages[1].role, TranscriptRole::Assistant);
    assert!(next.messages[0].position > old.cursor.offset);
    assert!(next.messages[1].position > next.messages[0].position);
    assert_eq!(replay, next);
    assert!(idle.messages.is_empty());
}

#[cfg(target_os = "linux")]
#[test]
fn a_shared_codex_hook_from_another_terminal_never_changes_the_visible_chat() {
    use session_core::activity::{ActivityEvent, ActivityPhase, ActivityUpdate, ACTIVITY_VERSION};
    use session_core::api::{AgentWorkingDirectory, Report};
    use session_core::client::{AuthMode, Client, SessionApi};
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    let home = TestHome::new();
    let (codex, _review) = shared_codex(&home, &home.work);
    const OTHER: &str = "019a1b2c-3d4e-7f60-8a9b-0c1d2e3f4a5c";
    let path = codex.join(format!("rollout-date-{OTHER}.jsonl"));
    let meta = serde_json::json!({"type":"session_meta","payload":{"id":OTHER,"source":"cli"}});
    let prompt = serde_json::json!({"type":"event_msg","payload":{"type":"user_message","message":"Other prompt"}});
    fs::write(&path, format!("{meta}\n{prompt}\n")).unwrap();
    let _other = fs::File::open(&path).unwrap();
    rusqlite::Connection::open(codex.join("state_5.sqlite"))
        .unwrap()
        .execute(
            "INSERT INTO threads VALUES (?1, ?2, 'Another', ?3, 'codex-tui', 'user', 0)",
            [OTHER, path.to_str().unwrap(), home.work.to_str().unwrap()],
        )
        .unwrap();
    let script = home.work.join("codex");
    fs::write(
        &script,
        r#"#!/bin/bash
printf '%s' "$RAKUMUX_SESSION_TOKEN" > session-token
printf '\033]0;Review | repo\007'
while ! test -e switch; do sleep .1; done
printf '\033]0;Another | repo\007'
read -r -t 60
"#,
    )
    .unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
    let (mut daemon, reg) = start_daemon_with(&home, &launcher(&home), &[("CODEX_HOME", &codex)]);
    let mut client = TestClient::connect(&reg.socket);
    client.hello(&reg.token);
    let id = create(&mut client, &home, &["exec ./codex"]).id;
    wait_session(&mut client, &id, "following Review", |s| {
        s.user_prompt.as_deref() == Some("Check docs")
    });

    // A shared server runs hooks for all terminals with its launcher's credentials.
    let mut config = pane_client(&home).config().clone();
    config.auth = AuthMode::Session {
        id: id.clone(),
        token: fs::read_to_string(home.work.join("session-token")).unwrap(),
    };
    let inside = Client::connect(config).unwrap();
    let report = |conversation: &str| Report {
        activity: Some(ActivityUpdate {
            version: ACTIVITY_VERSION,
            agent: "codex".into(),
            conversation_id: conversation.into(),
            completion_id: None,
            event: ActivityEvent::Phase {
                phase: ActivityPhase::Working,
            },
        }),
        working_directory: Some(AgentWorkingDirectory {
            agent: "codex".into(),
            conversation_id: Some(conversation.into()),
            path: home.work.clone(),
        }),
        ..Default::default()
    };
    inside.report(report(REVIEW_THREAD)).unwrap();
    inside.report(report(OTHER)).unwrap();
    // Directory-only notifications must respect the same selection.
    inside
        .report(Report {
            working_directory: report(OTHER).working_directory,
            ..Default::default()
        })
        .unwrap();
    // Wait until the daemon reads a new turn.
    use std::io::Write;
    let mut review = fs::OpenOptions::new()
        .append(true)
        .open(codex.join(format!("rollout-date-{REVIEW_THREAD}.jsonl")))
        .unwrap();
    writeln!(review,"{}",serde_json::json!({"type":"event_msg","payload":{"type":"user_message","message":"Review follow-up"}})).unwrap();
    let before_switch = wait_session(&mut client, &id, "reading the next prompt", |s| {
        matches!(
            s.user_prompt.as_deref(),
            Some("Review follow-up" | "Other prompt")
        )
    });
    let response = client.request(&Request::SessionTranscript {
        id: id.clone(),
        after: None,
        max_bytes: None,
        subagents: false,
    });
    fs::write(home.work.join("switch"), "").unwrap();
    let after_switch = wait_session(&mut client, &id, "following the new title", |s| {
        s.user_prompt.as_deref() == Some("Other prompt")
    });
    assert_eq!(client.request(&Request::DaemonShutdown), Response::Ok);
    assert_eq!(wait_exit(&mut daemon), Some(0));
    let Response::Transcript { transcript } = response else {
        panic!("{response:?}");
    };
    assert_eq!(transcript.conversation_id, REVIEW_THREAD);
    assert_eq!(
        after_switch.agent.unwrap().agent_session_id.as_deref(),
        Some(OTHER)
    );
    assert_eq!(
        before_switch.user_prompt.as_deref(),
        Some("Review follow-up")
    );
    assert_eq!(
        before_switch.agent.unwrap().agent_session_id.as_deref(),
        Some(REVIEW_THREAD)
    );
}

#[cfg(target_os = "linux")]
#[test]
fn a_shared_codex_chat_resumed_from_a_linked_worktree_has_a_transcript() {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    let home = TestHome::new();
    let repo = home.dir.path().join("repo");
    let git_dir = repo.join(".git/worktrees/work");
    fs::create_dir_all(&git_dir).unwrap();
    fs::write(git_dir.join("commondir"), "../..\n").unwrap();
    fs::write(
        home.work.join(".git"),
        "gitdir: ../repo/.git/worktrees/work\n",
    )
    .unwrap();
    let (codex, _open) = shared_codex(&home, &repo);
    let script = home.work.join("codex");
    fs::write(
        &script,
        "#!/bin/bash\nprintf '\\033]0;Review | repo\\007'\nread -r -t 60\n",
    )
    .unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
    let (mut daemon, reg) = start_daemon_with(&home, &launcher(&home), &[("CODEX_HOME", &codex)]);
    let mut client = TestClient::connect(&reg.socket);
    client.hello(&reg.token);
    let id = create(&mut client, &home, &["exec ./codex"]).id;
    wait_session(&mut client, &id, "following the resumed thread", |s| {
        s.user_prompt.as_deref() == Some("Check docs")
    });
    let response = client.request(&Request::SessionTranscript {
        id,
        after: None,
        max_bytes: None,
        subagents: false,
    });
    let Response::Transcript { transcript } = response else {
        panic!("{response:?}");
    };
    assert_eq!(transcript.conversation_id, REVIEW_THREAD);
    assert_eq!(transcript.messages.len(), 2);
    assert_eq!(client.request(&Request::DaemonShutdown), Response::Ok);
    assert_eq!(wait_exit(&mut daemon), Some(0));
}

#[cfg(target_os = "linux")]
#[test]
fn a_codex_async_question_keeps_the_shared_thread_and_accepts_a_guarded_reply() {
    use session_core::api::ErrorCode;
    use session_core::model::Lifecycle;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    let home = TestHome::new();
    let (codex, _open) = shared_codex(&home, &home.work);
    let script = home.work.join("codex");
    fs::write(
        home.work.join("working"),
        fixture_screen("codex_async_working"),
    )
    .unwrap();
    fs::write(
        home.work.join("approval"),
        fixture_screen("codex_async_blocked"),
    )
    .unwrap();
    fs::write(
        &script,
        r#"#!/bin/bash
stty -echo
printf '\033]0;[ ! ] Action Required | Review | repo\007\033[2J\033[H'
cat working
IFS= read -r reply
printf '\033]0;[ . ] Action Required | Review | repo\007\033[2J\033[H'
printf 'Received %s\n' "$reply"
cat approval
read -r -t 60
"#,
    )
    .unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
    let (mut daemon, reg) = start_daemon_with(&home, &launcher(&home), &[("CODEX_HOME", &codex)]);
    let mut client = TestClient::connect(&reg.socket);
    client.hello(&reg.token);
    let id = create(&mut client, &home, &["exec ./codex"]).id;
    let view = wait_session(&mut client, &id, "following the working thread", |s| {
        s.user_prompt.as_deref() == Some("Check docs") && s.lifecycle == Lifecycle::Working
    });
    let submit = Request::SessionSubmit {
        id: id.clone(),
        text: "also check links".into(),
        quiet_ms: None,
        expect_foreground: view.terminal.unwrap().foreground_process,
        refuse_if_blocked: true,
    };
    assert_eq!(client.request(&submit), Response::Ok);
    wait_read(&mut client, &id, "Received also check links");
    wait_session(&mut client, &id, "blocked at the approval", |s| {
        s.user_prompt.as_deref() == Some("Check docs") && s.lifecycle == Lifecycle::Blocked
    });
    assert!(
        matches!(client.request(&submit), Response::Error { error } if error.code == ErrorCode::SessionBlocked)
    );
    assert_eq!(client.request(&Request::DaemonShutdown), Response::Ok);
    assert_eq!(wait_exit(&mut daemon), Some(0));
}

#[cfg(target_os = "linux")]
#[test]
fn codex_answer_types_only_the_answer_and_never_the_transport_envelope() {
    use serde_json::json;
    use session_core::api::ErrorCode;
    use std::fs;
    use std::io::Write;
    use std::os::unix::fs::PermissionsExt;

    for mode in ["working", "slow", "changed", "idle"] {
        let home = TestHome::new();
        let (codex, _open) = shared_codex(&home, &home.work);
        let path = codex.join(format!("rollout-date-{REVIEW_THREAD}.jsonl"));
        let mut log = fs::OpenOptions::new().append(true).open(path).unwrap();
        let tool = "request_user_input_async";
        let input = json!({"questions":[{"title":"Branch?"},{"title":"Folder?"}]});
        for payload in [
            json!({"type":"function_call","name":tool,"call_id":"ask","arguments":input.to_string()}),
            json!({"type":"function_call_output","call_id":"ask","output":"{\"accepted\":true}"}),
        ] {
            writeln!(log, "{}", json!({"type":"response_item","payload":payload})).unwrap();
        }
        // The real PTY must see a guarded paste, one Enter, and, if
        // Codex focused the next item, a return to the main composer.
        let script = home.work.join("codex");
        fs::write(&script, r#"#!/bin/bash
stty raw -echo
printf '\033]0;Review | repo\007\033[?2004h\033[2J\033[H'
if [[ $1 != idle ]]; then printf '• Working (1s • esc to interrupt)\r\n'; fi
printf '• Queued follow-up inputs\r\n  ? 2 questions\r\n    shift+← to answer\r\n› Ask Codex to do anything'
expect_bytes() {
    local actual
    IFS= read -r -N "${#1}" -t 15 actual
    # Bash read can translate Enter to LF when reading a terminal.
    actual=${actual//$'\r'/$'\n'}
    if [[ $actual != "$1" ]]; then printf '\r\nexpected %q, received %q' "$1" "$actual"; sleep 15; exit 1; fi
}
if [[ $1 != idle ]]; then
    expect_bytes $'\033[1;2D'
    printf '\033[2J\033[H• Queued follow-up inputs\r\n  1 of 2\r\n  Branch?\r\n  › 1. Main\r\n    2. Other\r\n  enter submit  ^] skip  shift+→ main prompt  shift+← next question'
    expect_bytes $'\033[200~develop\033[201~'
    # Simulate Codex redrawing later than the PTY writer's normal delay.
    if [[ $1 = slow ]]; then
        printf '\033[2J\033[H• Queued follow-up inputs\r\n  1 of 2\r\n'
        sleep 0.95
    fi
    if [[ $1 = changed ]]; then
        printf '\033[2J\033[H• Queued follow-up inputs\r\n  Folder?\r\n  Type your answer\r\n  enter submit  ^] skip  shift+→ main prompt'
        if IFS= read -r -N 1 -t 1 unexpected; then exit 2; fi
        printf '\r\nno stray key'
        sleep 20
        exit
    fi
    printf '\033[2J\033[H• Queued follow-up inputs\r\n  1 of 2\r\n  Branch?\r\n    1. Main\r\n  › 2. develop\r\n  enter submit  ^] skip  shift+→ main prompt  shift+← next question'
    expect_bytes $'\n'
    if [[ $1 = slow ]]; then
        printf '\033[2J\033[H• Queued follow-up inputs\r\n'
        sleep 0.15
    fi
    printf '\033[2J\033[H• Queued follow-up inputs\r\n  Folder?\r\n  Type your answer\r\n  enter submit  ^] skip  shift+→ main prompt'
    expect_bytes $'\033[1;2C'
else
    expect_bytes $'\033[200~Re: Branch?\ndevelop\033[201~\n'
fi
printf '\r\nreceived clean answer'
sleep 20
"#).unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        let (mut daemon, reg) =
            start_daemon_with(&home, &launcher(&home), &[("CODEX_HOME", &codex)]);
        let mut client = TestClient::connect(&reg.socket);
        client.hello(&reg.token);
        let start = format!("exec ./codex {mode}");
        let id = create(&mut client, &home, &[&start]).id;
        let view = wait_session(&mut client, &id, "both Codex questions", |s| {
            s.terminal.as_ref().is_some_and(|t| t.questions.len() == 2)
        });
        let process = view.terminal.unwrap().foreground_process;
        let submit = |call_id: &str| {
            let selection = json!([{"question":"Branch?", "answer":"develop",
                "questionItemId":json!([tool,call_id,0]).to_string()}]);
            Request::SessionSubmit {
                id: id.clone(),
                text: format!("<send_user_message_question_reply>\n{selection}\n</send_user_message_question_reply>"),
                quiet_ms: Some(10000),
                expect_foreground: process.clone(),
                refuse_if_blocked: true,
            }
        };
        assert!(
            matches!(client.request(&submit("stale")), Response::Error { error } if error.code == ErrorCode::QuestionGone)
        );
        if mode == "changed" {
            assert!(
                matches!(client.request(&submit("ask")), Response::Error { error }
                if error.code == ErrorCode::NotTaken)
            );
            wait_read(&mut client, &id, "no stray key");
        } else {
            assert_eq!(client.request(&submit("ask")), Response::Ok);
            wait_read(&mut client, &id, "received clean answer");
        }
        assert_eq!(client.request(&Request::DaemonShutdown), Response::Ok);
        assert_eq!(wait_exit(&mut daemon), Some(0));
    }
}

#[cfg(target_os = "linux")]
#[test]
fn codex_option_answers_drive_the_real_picker_and_never_fall_back_to_text() {
    use serde_json::json;
    use session_core::api::ErrorCode;
    use std::fs;
    use std::io::Write;
    use std::os::unix::fs::PermissionsExt;

    const TOOL: &str = "request_user_input_async";
    for mode in [
        "default",
        "second",
        "third",
        "up",
        "changed",
        "idle",
        "wide",
        "clipped",
        "open",
        "custom",
        "custom_open",
        "custom_clipped",
        "custom_changed",
    ] {
        let home = TestHome::new();
        let (codex, _open) = shared_codex(&home, &home.work);
        let path = codex.join(format!("rollout-date-{REVIEW_THREAD}.jsonl"));
        let mut log = fs::OpenOptions::new().append(true).open(path).unwrap();
        let input = json!({"questions": [{
            "title": "Branch?",
            "options": ["Main", "Develop", "Release"],
        }]});
        for payload in [
            json!({"type": "function_call", "name": TOOL, "call_id": "ask",
                "arguments": input.to_string()}),
            json!({"type": "function_call_output", "call_id": "ask",
                "output": json!({"accepted": true}).to_string()}),
        ] {
            writeln!(
                log,
                "{}",
                json!({"type": "response_item", "payload": payload})
            )
            .unwrap();
        }
        let script = home.work.join("codex");
        fs::write(
            &script,
            r#"#!/bin/bash
stty raw -echo
mode=$1
if [[ $mode = open || $mode = custom_open ]]; then
    printf '\033]0;[ ! ] Action Required | Review | repo\007\033[?2004h\033[2J\033[H'
else
    printf '\033]0;Review | repo\007\033[?2004h\033[2J\033[H'
    if [[ $mode != idle ]]; then
        printf '• Working (1s • esc to interrupt)\r\n'
    fi
    printf '• Queued follow-up inputs\r\n  ? 1 question\r\n    shift+← to answer\r\n› Ask Codex to do anything'
fi
expect_bytes() {
    local actual
    IFS= read -r -N "${#1}" -t 15 actual
    # Bash read can translate Enter to LF when reading a terminal.
    actual=${actual//$'\r'/$'\n'}
    if [[ $actual != "$1" ]]; then
        printf '\r\nexpected %q, received %q' "$1" "$actual"
        sleep 20
        exit 1
    fi
}
picker() {
    local index=$1 wrapped=${2:-} i label
    case $mode in
        wide|clipped|open|custom_open|custom_clipped)
            printf '\033[2J\033[H• Working (10s • esc to interrupt)\r\n'
            if [[ $mode = wide ]]; then
                printf '• Queued follow-up inputs\r\n'
            fi
            printf '  Branch?\r\n\r\n'
            ;;
        *)
            printf '\033[2J\033[H• Queued follow-up inputs\r\n  1 of 1\r\n  Branch?\r\n'
            ;;
    esac
    for i in 1 2 3 4; do
        case $i in
            1) label=Main ;;
            2) label=Develop ;;
            3) label=Release ;;
            4) label=Other ;;
        esac
        if [[ $i = 2 && -n "$wrapped" ]]; then
            label=$'Devel\r\n       op'
        fi
        if [[ $i = "$index" ]]; then
            printf '  › %s. %s\r\n' "$i" "$label"
        else
            printf '    %s. %s\r\n' "$i" "$label"
        fi
    done
    printf '  enter submit  ^] skip  shift+→ main prompt'
}
custom_header() {
    case $mode in
        custom_open|custom_clipped)
            printf '\033[2J\033[H• Working (10s • esc to interrupt)\r\n  Branch?\r\n\r\n'
            ;;
        *)
            printf '\033[2J\033[H• Queued follow-up inputs\r\n  1 of 1\r\n  Branch?\r\n'
            ;;
    esac
}
custom_partial() {
    custom_header
    printf '    1. Main\r\n    2. Develop\r\n    3. Release\r\n  › 4. Use\r\n'
}
custom_picker() {
    custom_header
    printf '    1. Main\r\n    2. Develop\r\n    3. Release\r\n  › 4. Use tr\r\n       unk\r\n'
    printf '  enter submit  ^] skip  shift+→ main prompt'
}
if [[ $mode = idle ]]; then
    if IFS= read -r -N 1 -t 1 unexpected; then
        printf '\r\nUNEXPECTED_FALLBACK %q' "$unexpected"
        sleep 20
        exit 2
    fi
    printf '\r\nNO_FALLBACK'
    sleep 20
    exit
fi
if [[ $mode = open || $mode = custom_open ]]; then
    if [[ $mode = custom_open ]]; then
        picker 2
    else
        picker 1
    fi
else
    expect_bytes $'\033[1;2D'
fi
case $mode in
    default)
        picker 1
        expect_bytes $'\n'
        ;;
    second)
        picker 1
        expect_bytes $'\033[B'
        picker 2
        expect_bytes $'\n'
        ;;
    third)
        picker 1
        expect_bytes $'\033[B'
        picker 2
        expect_bytes $'\033[B'
        picker 3
        expect_bytes $'\n'
        ;;
    up)
        picker 3 wrapped
        expect_bytes $'\033[A'
        picker 2 wrapped
        expect_bytes $'\n'
        ;;
    changed)
        picker 1
        expect_bytes $'\033[B'
        printf '\033[2J\033[H• Queued follow-up inputs\r\n  Folder?\r\n  Type your answer\r\n  enter submit  ^] skip  shift+→ main prompt'
        if IFS= read -r -N 1 -t 1 unexpected; then
            printf '\r\nSTRAY_KEY %q' "$unexpected"
            sleep 20
            exit 2
        fi
        printf '\r\nNO_STRAY_KEY'
        sleep 20
        exit
        ;;
    wide)
        picker 1
        expect_bytes $'\n'
        ;;
    clipped)
        picker 1
        expect_bytes $'\033[B'
        picker 2
        expect_bytes $'\n'
        ;;
    open)
        expect_bytes $'\033[B'
        picker 2
        expect_bytes $'\n'
        ;;
    custom|custom_open|custom_clipped)
        if [[ $mode = custom ]]; then
            picker 3
        elif [[ $mode = custom_clipped ]]; then
            picker 1
        fi
        expect_bytes $'\033[200~Use trunk\033[201~'
        custom_partial
        if IFS= read -r -N 1 -t 0.3 early; then
            printf '\r\nEARLY_ENTER %q' "$early"
            sleep 20
            exit 2
        fi
        custom_picker
        expect_bytes $'\n'
        ;;
    custom_changed)
        picker 3
        expect_bytes $'\033[200~Use trunk\033[201~'
        printf '\033[2J\033[H• Queued follow-up inputs\r\n  Folder?\r\n  Type your answer\r\n  enter submit  ^] skip  shift+→ main prompt'
        if IFS= read -r -N 1 -t 1 unexpected; then
            printf '\r\nSTRAY_KEY %q' "$unexpected"
            sleep 20
            exit 2
        fi
        printf '\r\nNO_STRAY_KEY'
        sleep 20
        exit
        ;;
esac
if IFS= read -r -N 1 -t 1 extra; then
    printf '\r\nEXTRA_INPUT %q' "$extra"
    sleep 20
    exit 2
fi
printf '\r\nOPTION_ACCEPTED %s' "$mode"
sleep 20
"#,
        )
        .unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        let (mut daemon, reg) =
            start_daemon_with(&home, &launcher(&home), &[("CODEX_HOME", &codex)]);
        let mut client = TestClient::connect(&reg.socket);
        client.hello(&reg.token);
        let start = format!("exec ./codex {mode}");
        let id = create(&mut client, &home, &[&start]).id;
        let view = wait_session(&mut client, &id, "the pending option question", |s| {
            s.terminal
                .as_ref()
                .is_some_and(|t| t.questions.len() == 1 && t.questions[0].question == "Branch?")
        });
        let answer = match mode {
            "default" | "wide" => "Main",
            "second" | "up" | "idle" | "clipped" | "open" => "Develop",
            "custom" | "custom_open" | "custom_clipped" | "custom_changed" => "Use trunk",
            _ => "Release",
        };
        let selection = json!([{"question": "Branch?", "answer": answer,
            "questionItemId": json!([TOOL, "ask", 0]).to_string()}]);
        let submit = Request::SessionSubmit {
            id: id.clone(),
            text: format!(
                "<send_user_message_question_reply>\n{selection}\n</send_user_message_question_reply>"
            ),
            quiet_ms: Some(10000),
            expect_foreground: view.terminal.unwrap().foreground_process,
            refuse_if_blocked: true,
        };
        let response = client.request(&submit);
        if matches!(
            mode,
            "default"
                | "second"
                | "third"
                | "up"
                | "wide"
                | "clipped"
                | "open"
                | "custom"
                | "custom_open"
                | "custom_clipped"
        ) {
            assert_eq!(response, Response::Ok, "{mode}");
            wait_read(&mut client, &id, &format!("OPTION_ACCEPTED {mode}"));
        } else {
            let marker = if mode == "changed" || mode == "custom_changed" {
                "NO_STRAY_KEY"
            } else {
                "NO_FALLBACK"
            };
            wait_read(&mut client, &id, marker);
            match response {
                Response::Error { error } => match error.code {
                    ErrorCode::QuestionGone | ErrorCode::NotTaken => {}
                    other => panic!("{mode}: {other:?}"),
                },
                other => panic!("{mode}: expected a refusal, got {other:?}"),
            }
        }
        assert_eq!(client.request(&Request::DaemonShutdown), Response::Ok);
        assert_eq!(wait_exit(&mut daemon), Some(0));
    }
}

#[cfg(target_os = "linux")]
#[test]
fn a_working_codex_session_reports_only_unanswered_items_in_its_live_view() {
    use serde_json::json;
    use session_core::api::ErrorCode;
    use std::fs;
    use std::io::Write;
    use std::os::unix::fs::PermissionsExt;

    let home = TestHome::new();
    let (codex, _open) = shared_codex(&home, &home.work);
    let path = codex.join(format!("rollout-date-{REVIEW_THREAD}.jsonl"));
    let mut log = fs::OpenOptions::new().append(true).open(path).unwrap();
    let input = json!({"questions":[{"title":"Branch?"},{"title":"Folder?"}]});
    let tool = "request_user_input_async";
    for payload in [
        json!({"type":"function_call","name":tool,"call_id":"call_1","arguments":input.to_string()}),
        json!({"type":"function_call_output","call_id":"call_1","output":"{\"accepted\":true}"}),
    ] {
        writeln!(log, "{}", json!({"type":"response_item","payload":payload})).unwrap();
    }
    fs::write(
        home.work.join("working"),
        fixture_screen("codex_async_working"),
    )
    .unwrap();
    let script = home.work.join("codex");
    fs::write(
        &script,
        r#"#!/bin/bash
printf '\033]0;[ ! ] Action Required | Review | repo\007\033[2J\033[H'
cat working
while sleep 0.25; do
    if [ -s queued ] && [ "$(<queued)" != "$shown" ]; then
        shown=$(<queued)
        printf '\033[2J\033[H%s' "$shown"
    else
        printf '\033[0m'
    fi
done
"#,
    )
    .unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
    let (mut daemon, reg) = start_daemon_with(&home, &launcher(&home), &[("CODEX_HOME", &codex)]);
    let mut client = TestClient::connect(&reg.socket);
    client.hello(&reg.token);
    let id = create(&mut client, &home, &["exec ./codex"]).id;
    let first = wait_session(&mut client, &id, "showing both questions", |s| {
        s.terminal
            .as_ref()
            .is_some_and(|terminal| terminal.questions.len() == 2)
    });
    assert_eq!(first.lifecycle, session_core::model::Lifecycle::Working);
    // A terminal answer is queued immediately. Codex writes the user message
    // only once its current tool finishes, possibly minutes later.
    fs::write(
        home.work.join("queued"),
        concat!(
            "• Working (5s • esc to interrupt)\n",
            "• Messages to be submitted after next tool call (press esc to interrupt and\n",
            "  send immediately)\n",
            "  ↳ > Folder?\n\n    src\n",
            "• Queued follow-up inputs\n  ? 1 question\n    shift+← to answer\n",
            "› Ask Codex to do anything\n",
        ),
    )
    .unwrap();
    let queued = wait_session(
        &mut client,
        &id,
        "hiding the queued answer before the log changes",
        |s| {
            s.terminal.as_ref().is_some_and(|terminal| {
                terminal.questions.len() == 1
                    && terminal.questions[0].index == 0
                    && json!(terminal.answered_questions)
                        == json!([{"call_id":"call_1", "index":1}])
            })
        },
    );
    let selection = json!([{"question":"Folder?", "answer":"src",
        "questionItemId":json!([tool,"call_1",1]).to_string()}]);
    let reply = format!(
        "<send_user_message_question_reply>\n{selection}\n</send_user_message_question_reply>"
    );
    let stale = Request::SessionSubmit {
        id: id.clone(),
        text: reply.clone(),
        quiet_ms: Some(10000),
        expect_foreground: queued.terminal.unwrap().foreground_process,
        refuse_if_blocked: true,
    };
    assert!(
        matches!(client.request(&stale), Response::Error { error } if error.code == ErrorCode::QuestionGone)
    );
    // A recalled answer should re-open until it is actually recorded.
    fs::copy(home.work.join("working"), home.work.join("queued")).unwrap();
    wait_session(&mut client, &id, "showing the recalled item", |s| {
        s.terminal
            .as_ref()
            .is_some_and(|t| t.questions.len() == 2 && t.answered_questions.is_empty())
    });
    for (text, remaining) in [(reply, 1), ("Use main".to_string(), 0)] {
        writeln!(
            log,
            "{}",
            json!({"type":"event_msg","payload":{"type":"user_message","message":text}})
        )
        .unwrap();
        wait_session(&mut client, &id, "updating Catchup after the answer", |s| {
            s.terminal.as_ref().is_some_and(|terminal| {
                terminal.questions.len() == remaining
                    && terminal.answered_questions.len() == remaining
                    && terminal
                        .questions
                        .iter()
                        .all(|q| q.question == "Branch?" && q.index == 0)
            })
        });
    }
    assert_eq!(client.request(&Request::DaemonShutdown), Response::Ok);
    assert_eq!(wait_exit(&mut daemon), Some(0));
}

#[test]
fn a_reply_never_answers_a_prompt_its_agent_opened_after_the_paste() {
    let home = TestHome::new();
    // A stand-in for Claude Code at work: it shows Claude's screen while
    // working, reads what's typed (the paste, then whatever follows within
    // three seconds) and shows the bytes. With `ask`, it opens Claude's
    // permission prompt as soon as the paste is in, before its Enter is due.
    let bin = home.dir.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let screens = home.dir.path().join("screens");
    std::fs::create_dir_all(&screens).unwrap();
    for (file, fixture) in [
        ("working.txt", "claude_working_model_turn"),
        ("asking.txt", "claude_blocked_bash_permission"),
    ] {
        std::fs::write(screens.join(file), fixture_screen(fixture)).unwrap();
    }
    let script = bin.join("claude");
    let hex = "od -An -tx1 | tr -d ' \\n'";
    std::fs::write(
        &script,
        format!(
            "#!/bin/bash\n\
             stty -icanon -icrnl -echo min 1 time 0\n\
             printf '\\033[?2004h'\n\
             cat {screens}/working.txt\n\
             first=$(dd bs=65536 count=1 2>/dev/null | {hex})\n\
             if [ \"$1\" = ask ]; then printf '\\033[2J\\033[H'; cat {screens}/asking.txt; fi\n\
             stty min 0 time 30\n\
             second=$(dd bs=65536 count=1 2>/dev/null | {hex})\n\
             printf '\\033[2J\\033[H'\n\
             echo \"FIRST=$first.\"\n\
             echo \"SECOND=$second.\"\n\
             sleep 60\n",
            screens = screens.display()
        ),
    )
    .unwrap();
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let (mut daemon, registration) = start_daemon(&home, &launcher(&home));
    let mut client = TestClient::connect(&registration.socket);
    assert!(matches!(
        client.hello(&registration.token),
        Response::Hello(_)
    ));
    let mut run = |name: &str, mode: &str| -> String {
        let created = match client.request(&Request::SessionCreate(CreateSession {
            scope: Some(ScopeRoot::resolve(&home.work).unwrap()),
            name: Some(name.into()),
            cwd: None,
            argv: Some(vec![script.display().to_string(), mode.into()]),
            startup_cmds: Vec::new(),
            env: home.env(),
            cols: 100,
            rows: 30,
            machine: None,
            prefill: None,
            existing_prefill: None,
            first_input: None,
            workspace: None,
        })) {
            Response::Session { session } => session,
            other => panic!("create failed: {other:?}"),
        };
        // As the account service sees it: Claude Code, working.
        let view = wait_session(&mut client, &created.id, "working", |view| {
            view.agent
                .as_ref()
                .is_some_and(|agent| agent.kind == "claude")
                && view.lifecycle == session_core::model::Lifecycle::Working
        });
        let program = view.terminal.unwrap().foreground_process.unwrap();
        let reply = Request::SessionSubmit {
            id: created.id.clone(),
            text: "also update the docs".into(),
            quiet_ms: Some(10_000),
            expect_foreground: Some(program),
            refuse_if_blocked: true,
        };
        assert_eq!(client.request(&reply), Response::Ok, "{name}");
        wait_read(&mut client, &created.id, "SECOND=");
        read(&mut client, &created.id)
    };
    let paste = "FIRST=1b5b3230307e";
    // Still working when its Enter is due: the Enter goes.
    let working = run("working", "work");
    assert!(working.contains(paste), "{working}");
    assert!(working.contains("SECOND=0d."), "{working}");
    // Asking by then: the Enter is held back, the prompt left unanswered.
    let asking = run("asking", "ask");
    assert!(asking.contains(paste), "{asking}");
    assert!(asking.contains("SECOND=."), "{asking}");

    assert_eq!(client.request(&Request::DaemonShutdown), Response::Ok);
    assert_eq!(wait_exit(&mut daemon), Some(0));
}
