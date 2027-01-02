//! Wrapped free-text and compact option answers for shared Codex questions.
#![cfg(target_os = "linux")]

mod runtime_support;

use runtime_support::*;
use session_core::api::{
    CreateSession, ErrorCode, ReadRequest, ReadSource, Request, Response, TextFormat,
};
use session_core::model::{ScopeRoot, SessionView};
use session_core::paths::Registration;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

const EXE: &str = env!("CARGO_BIN_EXE_rakumux-ptyd");
const REVIEW_THREAD: &str = "019a1b2c-3d4e-7f60-8a9b-0c1d2e3f4a5b";
const TOOL: &str = "request_user_input_async";

const FREE_TEXT_SCRIPT: &str = r#"#!/bin/bash
stty raw -echo
answer=$(<expected-answer)
prefix=$(<expected-prefix)
tail=$(<expected-tail)
changed=$(<expected-changed)
expect_bytes() {
    local actual
    IFS= read -r -N "${#1}" -t 12 actual
    # Bash can translate Enter to LF when reading a terminal.
    actual=${actual//$'\r'/$'\n'}
    if [[ $actual != "$1" ]]; then
        printf '\r\nexpected %q, received %q' "$1" "$actual"
        sleep 12
        exit 1
    fi
}
question() {
    printf '\033[2J\033[H• Queued follow-up inputs\r\n  1 of 1\r\n  What should we build?\r\n  Type your answer\r\n  enter submit   ^] skip   shift+→ main prompt'
}
draft() {
    local text=$1 i=0
    printf '\033[2J\033[H• Queued follow-up inputs\r\n  1 of 1\r\n  What should we build?\r\n'
    while (( i < ${#text} )); do
        printf '  %s\r\n' "${text:i:78}"
        (( i += 78 ))
    done
    printf '  enter submit   ^] skip   shift+→ main prompt'
}
other_open() {
    printf '\033[2J\033[H  What should we build?\r\n\r\n'
    printf '  › 1. Main\r\n'
    printf '    2. Develop\r\n'
    printf '    3. Other\r\n\r\n'
    printf '  enter submit   ^] skip   shift+→ main prompt'
}
other_draft() {
    local text=$1 i=0
    printf '\033[2J\033[H  What should we build?\r\n\r\n'
    printf '    1. Main\r\n'
    printf '    2. Develop\r\n'
    printf '  › 3. %s\r\n' "${text:0:78}"
    i=78
    while (( i < ${#text} )); do
        printf '       %s\r\n' "${text:i:78}"
        (( i += 78 ))
    done
    printf '\r\n  enter submit   ^] skip   shift+→ main prompt'
}
main_prompt() {
    printf '\033[2J\033[H• Working (1s • esc to interrupt)\r\n› Ask Codex to do anything'
}
printf '\033]0;Review | repo\007\033[?2004h\033[2J\033[H'
printf '• Working (1s • esc to interrupt)\r\n• Queued follow-up inputs\r\n  ? 1 question\r\n    shift+← to answer\r\n› Ask Codex to do anything'
expect_bytes $'\033[1;2D'
if [[ $1 = other ]]; then
    initial=other_open
    view=other_draft
else
    initial=question
    view=draft
fi
$initial
bracketed=$'\033[200~'"$answer"$'\033[201~'
expect_bytes "$bracketed"
$view "$tail"
expect_bytes $'\033[H'
if [[ $1 = changed ]]; then
    draft "$changed"
    if IFS= read -r -N 1 -t 12 unexpected; then
        printf '\r\nUNEXPECTED_INPUT %q' "$unexpected"
    else
        printf '\r\nNO_ENTER'
    fi
    sleep 12
    exit
fi
$view "$prefix"
expect_bytes $'\033[F'
$view "$tail"
expect_bytes $'\n'
main_prompt
if IFS= read -r -N 1 -t 0.5 extra; then
    printf '\r\nEXTRA_INPUT %q' "$extra"
else
    printf '\r\nNO_EXTRA_INPUT'
fi
sleep 20
"#;

const COMPACT_SCRIPT: &str = r#"#!/bin/bash
stty raw -echo
rollout='__ROLLOUT__'
mode=$1
expect_bytes() {
    local actual
    IFS= read -r -N "${#1}" -t 12 actual
    # Bash can translate Enter to LF when reading a terminal.
    actual=${actual//$'\r'/$'\n'}
    if [[ $actual != "$1" ]]; then
        printf '\r\nexpected %q, received %q' "$1" "$actual"
        sleep 12
        exit 1
    fi
}
picker() {
    local index=$1 label=$2
    printf '\033[2J\033[H  Branch?\r\n\r\n'
    printf '  › %s. %s\r\n\r\n' "$index" "$label"
    printf '  enter submit   ^] skip   option %s/3\r\n' "$index"
    printf '  shift+→ main prompt'
}
main_prompt() {
    printf '\033[2J\033[H• Working (1s • esc to interrupt)\r\n› Ask Codex to do anything'
}
printf '\033]0;Review | repo\007\033[?2004h\033[2J\033[H'
printf '• Working (1s • esc to interrupt)\r\n• Queued follow-up inputs\r\n  ? 1 question\r\n    shift+← to answer\r\n› Ask Codex to do anything'
expect_bytes $'\033[1;2D'
picker 1 Main
if [[ $mode = develop ]]; then
    expect_bytes $'\033[B'
    picker 2 Develop
fi
expect_bytes $'\n'
main_prompt
if [[ $mode = main ]]; then choice=Main; else choice=Develop; fi
# Codex adds an implicit Other option, so the footer counts /3.
printf '{"type":"event_msg","payload":{"type":"user_message","message":"%s"}}\n' "$choice" >> "$rollout"
if IFS= read -r -N 1 -t 0.5 extra; then
    printf '\r\nEXTRA_INPUT %q' "$extra"
else
    printf '\r\nNO_EXTRA_INPUT'
fi
sleep 20
"#;

/// A launcher file for the daemon's `RAKUMUX_BIN`: it passes on only one
/// that exists.
fn launcher(home: &TestHome) -> String {
    let bin = home.dir.path().join("bin/rakumux");
    std::fs::create_dir_all(home.dir.path().join("bin")).unwrap();
    std::fs::write(&bin, "").unwrap();
    bin.to_string_lossy().into_owned()
}

fn start_daemon(home: &TestHome, env: &[(&str, &Path)]) -> (Daemon, Registration) {
    let bin = launcher(home);
    let child = Command::new(EXE)
        .arg("serve")
        .envs(env.iter().map(|(k, v)| (*k, *v)))
        .env(session_core::env::HOME, &home.layout.home)
        .env(session_core::env::BIN, &bin)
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

fn create(
    client: &mut TestClient,
    home: &TestHome,
    startup: &[&str],
) -> session_core::model::SessionView {
    let response = client.request(&Request::SessionCreate(CreateSession {
        scope: Some(ScopeRoot::resolve(&home.work).unwrap()),
        name: Some("wrapped".into()),
        cwd: None,
        argv: Some(bash_argv()),
        startup_cmds: startup.iter().map(|s| s.to_string()).collect(),
        env: home.env(),
        cols: 100,
        rows: 30,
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

fn session(client: &mut TestClient, id: &session_core::ids::SessionId) -> SessionView {
    match client.request(&Request::SessionGet { id: id.clone() }) {
        Response::Session { session } => session,
        other => panic!("get failed: {other:?}"),
    }
}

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

fn shared_codex(home: &TestHome, folder: &Path) -> (PathBuf, std::fs::File) {
    use std::fs;

    let codex = home.dir.path().join("codex");
    fs::create_dir_all(codex.join("app-server-daemon")).unwrap();
    // This process plays the shared app server, holding the thread log open.
    // The foreground TUI has only the thread's name in its title.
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

fn append_question(path: &Path, title: &str, options: Option<&[&str]>) {
    use serde_json::json;
    use std::fs::OpenOptions;
    use std::io::Write;

    let mut question = json!({"title": title});
    if let Some(options) = options {
        question["options"] = json!(options);
    }
    let input = json!({"questions": [question]});
    let mut log = OpenOptions::new().append(true).open(path).unwrap();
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
}

/// 106 unique three-letter synthetic words: 106 * 3 + 105 spaces = 423 bytes.
fn long_answer() -> String {
    const CONSONANTS: &[u8] = b"bcdfghjklmnpqrstvwxyz";
    const VOWELS: &[u8] = b"aeiou";

    (0..106)
        .map(|i| {
            let first = CONSONANTS[i % CONSONANTS.len()] as char;
            let vowel = VOWELS[(i / CONSONANTS.len()) % VOWELS.len()] as char;
            let last =
                CONSONANTS[(i / (CONSONANTS.len() * VOWELS.len())) % CONSONANTS.len()] as char;
            format!("{first}{vowel}{last}")
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[test]
fn codex_wrapped_free_text_checks_prefix_and_tail_without_a_second_paste() {
    use serde_json::json;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    for mode in ["wrapped", "changed", "other"] {
        let home = TestHome::new();
        let (codex, _open) = shared_codex(&home, &home.work);
        let rollout = codex.join(format!("rollout-date-{REVIEW_THREAD}.jsonl"));
        let choices = ["Main", "Develop"];
        let options = (mode == "other").then_some(choices.as_slice());
        append_question(&rollout, "What should we build?", options);

        let answer = long_answer();
        assert_eq!(answer.len(), 423);
        let prefix = &answer[..310];
        let tail = &answer[answer.len() - 310..];
        let mut changed = prefix.as_bytes().to_vec();
        // Index 201 is in the overlap of the 310-byte prefix and tail.
        changed[201] = if changed[201] == b'a' { b'b' } else { b'a' };
        let changed = String::from_utf8(changed).unwrap();
        fs::write(home.work.join("expected-answer"), &answer).unwrap();
        fs::write(home.work.join("expected-prefix"), prefix).unwrap();
        fs::write(home.work.join("expected-tail"), tail).unwrap();
        fs::write(home.work.join("expected-changed"), changed).unwrap();

        let script = home.work.join("codex");
        fs::write(&script, FREE_TEXT_SCRIPT).unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        let (mut daemon, reg) = start_daemon(&home, &[("CODEX_HOME", codex.as_path())]);
        let mut client = TestClient::connect(&reg.socket);
        assert!(matches!(client.hello(&reg.token), Response::Hello(_)));

        let start = format!("exec ./codex {mode}");
        let id = create(&mut client, &home, &[start.as_str()]).id;
        let view = wait_session(&mut client, &id, "the free-text question", |s| {
            s.terminal.as_ref().is_some_and(|t| {
                t.questions.len() == 1 && t.questions[0].question == "What should we build?"
            })
        });
        let selection = json!([{
            "question": "What should we build?",
            "answer": answer,
            "questionItemId": json!([TOOL, "ask", 0]).to_string(),
        }]);
        let response = client.request(&Request::SessionSubmit {
            id: id.clone(),
            text: format!(
                "<send_user_message_question_reply>\n{selection}\n</send_user_message_question_reply>"
            ),
            quiet_ms: Some(10_000),
            expect_foreground: view.terminal.unwrap().foreground_process,
            refuse_if_blocked: true,
        });

        if mode == "wrapped" || mode == "other" {
            assert_eq!(response, Response::Ok);
            wait_read(&mut client, &id, "Ask Codex to do anything");
            wait_read(&mut client, &id, "NO_EXTRA_INPUT");
        } else {
            let settled = wait_until(Duration::from_secs(15), || {
                let screen = read(&mut client, &id);
                screen.contains("NO_ENTER") || screen.contains("UNEXPECTED_INPUT")
            });
            let screen = read(&mut client, &id);
            let refused = matches!(
                &response,
                Response::Error { error } if error.code == ErrorCode::NotTaken
            );
            assert!(refused, "{mode}: {response:?}");
            assert!(settled && screen.contains("NO_ENTER"), "{screen}");
        }

        assert_eq!(client.request(&Request::DaemonShutdown), Response::Ok);
        assert_eq!(wait_exit(&mut daemon), Some(0));
    }
}

#[test]
fn codex_compact_single_selection_accepts_and_logs_main_and_develop() {
    use serde_json::json;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    // The question has two explicit options; Codex adds an implicit Other,
    // so the compact footer counts Main as 1/3 and Develop as 2/3.
    for (mode, choice) in [("main", "Main"), ("develop", "Develop")] {
        let home = TestHome::new();
        let (codex, _open) = shared_codex(&home, &home.work);
        let rollout = codex.join(format!("rollout-date-{REVIEW_THREAD}.jsonl"));
        append_question(&rollout, "Branch?", Some(&["Main", "Develop"]));

        let script = home.work.join("codex");
        let text = COMPACT_SCRIPT.replace("__ROLLOUT__", rollout.to_str().unwrap());
        fs::write(&script, text).unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        let (mut daemon, reg) = start_daemon(&home, &[("CODEX_HOME", codex.as_path())]);
        let mut client = TestClient::connect(&reg.socket);
        assert!(matches!(client.hello(&reg.token), Response::Hello(_)));

        let start = format!("exec ./codex {mode}");
        let id = create(&mut client, &home, &[start.as_str()]).id;
        let view = wait_session(&mut client, &id, "the option question", |s| {
            s.terminal
                .as_ref()
                .is_some_and(|t| t.questions.len() == 1 && t.questions[0].question == "Branch?")
        });
        let selection = json!([{
            "question": "Branch?",
            "answer": choice,
            "questionItemId": json!([TOOL, "ask", 0]).to_string(),
        }]);
        let response = client.request(&Request::SessionSubmit {
            id: id.clone(),
            text: format!(
                "<send_user_message_question_reply>\n{selection}\n</send_user_message_question_reply>"
            ),
            quiet_ms: Some(10_000),
            expect_foreground: view.terminal.unwrap().foreground_process,
            refuse_if_blocked: true,
        });
        assert_eq!(response, Response::Ok, "{mode}");
        wait_read(&mut client, &id, "Ask Codex to do anything");
        wait_read(&mut client, &id, "NO_EXTRA_INPUT");
        wait_session(&mut client, &id, "the logged choice", |s| {
            s.user_prompt.as_deref() == Some(choice)
        });

        assert_eq!(client.request(&Request::DaemonShutdown), Response::Ok);
        assert_eq!(wait_exit(&mut daemon), Some(0));
    }
}
