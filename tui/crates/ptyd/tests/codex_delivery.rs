#![cfg(target_os = "linux")]

mod runtime_support;

use runtime_support::*;
use serde_json::json;
use session_core::api::{
    CreateSession, ErrorCode, ReadRequest, ReadSource, Request, Response, TextFormat,
};
use session_core::model::{ScopeRoot, SessionView};
use session_core::paths::Registration;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

const EXE: &str = env!("CARGO_BIN_EXE_rakumux-ptyd");
const REVIEW_THREAD: &str = "019a1b2c-3d4e-7f60-8a9b-0c1d2e3f4a5b";
const QUESTION_TOOL: &str = "request_user_input_async";

const SCRIPT: &str = r##"#!/bin/bash
stty raw -echo
style=$1
outcome=$2

expect_bytes() {
    local expected=$1 actual
    IFS= read -r -N "${#expected}" -t 20 actual
    actual=${actual//$'\r'/$'\n'}
    if [[ $actual != "$expected" ]]; then
        printf '\033[2J\033[HUNEXPECTED expected %q received %q' "$expected" "$actual"
        sleep 25
        exit 1
    fi
}

expect_enter() {
    expect_bytes $'\n'
}

forbid_more() {
    local extra
    if IFS= read -r -N 1 -t "$1" extra; then
        printf '\r\nSTRAY_INPUT %q' "$extra"
        sleep 25
        exit 2
    fi
}

draw_initial() {
    printf '\033]0;Review | repo\007\033[?2004h\033[2J\033[H'
    printf '• Working (1s • esc to interrupt)\r\n'
    printf '• Queued follow-up inputs\r\n  ? 1 question\r\n    shift+← to answer\r\n› Ask Codex to do anything'
}

draw_main() {
    printf '\033[2J\033[H• Working (2s • esc to interrupt)\r\n› Ask Codex to do anything'
}

draw_picker() {
    local selected=$1 i label
    printf '\033[2J\033[H• Queued follow-up inputs\r\n  1 of 1\r\n  Branch?\r\n'
    for i in 1 2 3 4; do
        case $i in
            1) label=Main ;;
            2) label=Develop ;;
            3) label=Release ;;
            4) label=Other ;;
        esac
        if [[ $i = "$selected" ]]; then
            printf '  › %s. %s\r\n' "$i" "$label"
        else
            printf '    %s. %s\r\n' "$i" "$label"
        fi
    done
    printf '  enter submit  ^] skip  shift+→ main prompt'
}

draw_free_blank() {
    printf '\033[2J\033[H• Queued follow-up inputs\r\n  1 of 1\r\n  Branch?\r\n\r\n  Type your answer\r\n  enter submit  ^] skip  shift+→ main prompt'
}

draw_free_answer() {
    printf '\033[2J\033[H• Queued follow-up inputs\r\n  1 of 1\r\n  Branch?\r\n\r\n  %s\r\n  %s\r\n  enter submit  ^] skip  shift+→ main prompt' "$1" "$2"
}

draw_custom_answer() {
    printf '\033[2J\033[H• Queued follow-up inputs\r\n  1 of 1\r\n  Branch?\r\n    1. Main\r\n    2. Develop\r\n    3. Release\r\n  › 4. %s\r\n       %s\r\n  enter submit  ^] skip  shift+→ main prompt' "$1" "$2"
}

draw_other_target() {
    printf '\033[2J\033[H• Queued follow-up inputs\r\n  1 of 1\r\n  Folder?\r\n  Type your answer\r\n  enter submit  ^] skip  shift+→ main prompt'
}

draw_initial
expect_bytes $'\033[1;2D'
case $style in
    free)
        draw_free_blank
        expect_bytes $'\033[200~develop branch\033[201~'
        draw_free_answer 'develop br' 'anch'
        ;;
    option)
        draw_picker 1
        expect_bytes $'\033[B'
        draw_picker 2
        ;;
    custom)
        draw_picker 1
        expect_bytes $'\033[200~Use trunk\033[201~'
        draw_custom_answer 'Use tr' 'unk'
        ;;
esac
expect_enter

case $outcome in
    retry)
        sleep 2.2
        expect_enter
        draw_main
        forbid_more 0.5
        printf '\r\nACCEPTED_%s\r\n' "$style"
        ;;
    target)
        draw_other_target
        forbid_more 3
        printf '\r\nNO_RETRY_%s_%s\r\n' "$style" "$outcome"
        ;;
    draft)
        case $style in
            free) draw_free_answer 'release br' 'anch' ;;
            option) draw_picker 3 ;;
            custom) draw_custom_answer 'Use ma' 'in' ;;
        esac
        forbid_more 3
        printf '\r\nNO_RETRY_%s_%s\r\n' "$style" "$outcome"
        ;;
    stuck)
        sleep 2.2
        expect_enter
        sleep 2.2
        forbid_more 3
        printf '\r\nSTUCK_CLEAN_%s\r\n' "$style"
        ;;
esac
sleep 10
"##;

#[test]
fn dropped_enter_is_retried_once_for_free_listed_and_custom_answers() {
    for style in ["free", "option", "custom"] {
        assert_eq!(run_case(style, "retry"), Response::Ok, "{style}");
    }
}

#[test]
fn changed_target_after_enter_never_gets_a_stray_retry() {
    for style in ["free", "option", "custom"] {
        let label = format!("{style} target");
        assert_no_stray_retry(run_case(style, "target"), &label);
    }
}

#[test]
fn changed_draft_after_enter_never_gets_a_stray_retry() {
    for style in ["free", "option", "custom"] {
        let label = format!("{style} draft");
        assert_no_stray_retry(run_case(style, "draft"), &label);
    }
}

#[test]
fn unchanged_picker_after_retry_fails_not_taken_without_a_third_enter() {
    for style in ["free", "option", "custom"] {
        match run_case(style, "stuck") {
            Response::Error { error } => {
                assert_eq!(error.code, ErrorCode::NotTaken, "{style}")
            }
            other => panic!("{style}: expected NotTaken, got {other:?}"),
        }
    }
}

fn assert_no_stray_retry(response: Response, label: &str) {
    match response {
        Response::Ok => {}
        Response::Error { error } => assert!(
            matches!(error.code, ErrorCode::QuestionGone | ErrorCode::NotTaken),
            "{label}: {error:?}"
        ),
        other => panic!("{label}: expected Ok or refusal, got {other:?}"),
    }
}

fn answer(style: &str) -> &'static str {
    match style {
        "free" => "develop branch",
        "option" => "Develop",
        "custom" => "Use trunk",
        _ => unreachable!(),
    }
}

/// Drives one real daemon and returns the guarded submit's response.
fn run_case(style: &str, outcome: &str) -> Response {
    let home = TestHome::new();
    let (codex, _open) = shared_codex(&home, &home.work);
    let question = if style == "free" {
        json!({"questions": [{"title": "Branch?"}]})
    } else {
        json!({
            "questions": [{
                "title": "Branch?",
                "options": ["Main", "Develop", "Release"],
            }]
        })
    };
    let log_path = codex.join(format!("rollout-date-{REVIEW_THREAD}.jsonl"));
    let mut log = OpenOptions::new().append(true).open(&log_path).unwrap();
    for payload in [
        json!({
            "type": "function_call",
            "name": QUESTION_TOOL,
            "call_id": "ask",
            "arguments": question.to_string(),
        }),
        json!({
            "type": "function_call_output",
            "call_id": "ask",
            "output": json!({"accepted": true}).to_string(),
        }),
    ] {
        writeln!(
            log,
            "{}",
            json!({"type": "response_item", "payload": payload})
        )
        .unwrap();
    }
    let script = home.work.join("codex");
    fs::write(&script, SCRIPT).unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
    let codex_env = [("CODEX_HOME", codex.as_path())];
    let (mut daemon, registration) = start_daemon_with(&home, &launcher(&home), &codex_env);
    let mut client = TestClient::connect(&registration.socket);
    assert!(matches!(
        client.hello(&registration.token),
        Response::Hello(_)
    ));
    let startup = format!("exec ./codex {style} {outcome}");
    let created = create(&mut client, &home, &[&startup]);
    let view = wait_session(&mut client, &created.id, "the pending question", |view| {
        view.terminal.as_ref().is_some_and(|terminal| {
            terminal.questions.len() == 1 && terminal.questions[0].question == "Branch?"
        })
    });
    let selection = json!([{
        "question": "Branch?",
        "answer": answer(style),
        "questionItemId": json!([QUESTION_TOOL, "ask", 0]).to_string(),
    }]);
    let response = client.request(&Request::SessionSubmit {
        id: created.id.clone(),
        text: format!(
            "<send_user_message_question_reply>\n{selection}\n</send_user_message_question_reply>"
        ),
        quiet_ms: Some(10_000),
        expect_foreground: view.terminal.unwrap().foreground_process,
        refuse_if_blocked: true,
    });
    let marker = match outcome {
        "retry" => format!("ACCEPTED_{style}"),
        "target" | "draft" => format!("NO_RETRY_{style}_{outcome}"),
        "stuck" => format!("STUCK_CLEAN_{style}"),
        _ => unreachable!(),
    };
    wait_read(&mut client, &created.id, &marker);
    assert_eq!(client.request(&Request::DaemonShutdown), Response::Ok);
    assert_eq!(wait_exit(&mut daemon), Some(0));
    response
}

fn shared_codex(home: &TestHome, folder: &Path) -> (PathBuf, File) {
    let codex = home.dir.path().join("codex");
    fs::create_dir_all(codex.join("app-server-daemon")).unwrap();
    fs::write(
        codex.join("app-server-daemon/daemon.pid"),
        json!({"pid": std::process::id()}).to_string(),
    )
    .unwrap();
    let path = codex.join(format!("rollout-date-{REVIEW_THREAD}.jsonl"));
    let meta = json!({"type":"session_meta","payload":{"id":REVIEW_THREAD,"source":"vscode"}});
    fs::write(
        &path,
        format!("{meta}\n") + concat!(
            "{\"type\":\"event_msg\",\"payload\":{\"type\":\"user_message\",\"message\":\"Check docs\"}}\n",
            "{\"type\":\"response_item\",\"payload\":{\"type\":\"message\",\"role\":\"assistant\",\"content\":[{\"type\":\"output_text\",\"text\":\"Checking now\"}]}}\n",
        ),
    )
    .unwrap();
    let open = File::open(&path).unwrap();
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
    fs::create_dir_all(home.dir.path().join("bin")).unwrap();
    fs::write(&bin, "").unwrap();
    bin.to_string_lossy().into_owned()
}

fn start_daemon_with(
    home: &TestHome,
    rakumux_bin: &str,
    env: &[(&str, &Path)],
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

fn create(client: &mut TestClient, home: &TestHome, startup: &[&str]) -> SessionView {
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

fn session(client: &mut TestClient, id: &session_core::ids::SessionId) -> SessionView {
    match client.request(&Request::SessionGet { id: id.clone() }) {
        Response::Session { session } => session,
        other => panic!("get failed: {other:?}"),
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
