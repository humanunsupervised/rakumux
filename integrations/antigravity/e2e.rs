//! Antigravity CLI end to end through the real daemon (`rakumux-ptyd serve`
//! in a temp `RAKUMUX_HOME`, `HOME` a temp folder too), with a stand-in for
//! `agy`: a script that keeps its conversation as Antigravity CLI 1.5.19
//! does (a presence lock held open under `~/.gemini/antigravity-cli/presence/`,
//! its steps appended to `brain/<id>/.system_generated/logs/transcript_full.jsonl`
//! as each finishes, the folder's last conversation in
//! `cache/last_conversations.json`), shows its busy line, input box and
//! footer, takes a bracketed paste, and asks a question in its numbered
//! dialog. No account, network or real Antigravity; its own screens are
//! checked by the detection fixtures and `antigravity/questions.rs`, and its
//! live behaviour by the checks in `integrations/antigravity/README.md`.
//!
//! Mounted by `tui/crates/ptyd/tests/antigravity_e2e.rs`.

use super::runtime_support::*;
use session_core::api::{
    CreateSession, QuestionAnswer, ReadRequest, ReadSource, Request, Response, ReviveSession,
    TextFormat, TranscriptPart, TranscriptRole,
};
use session_core::ids::SessionId;
use session_core::model::{Lifecycle, ResumeSource, ScopeRoot, SessionStatus, SessionView};
use session_core::paths::Registration;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

const EXE: &str = env!("CARGO_BIN_EXE_rakumux-ptyd");
const CONVERSATION: &str = "1b9d6bcd-bbfd-4b2d-9b5d-ab8dfbbd4bed";

/// What the stand-in does with each prompt: Antigravity's steps and screens,
/// a file written in the folder (`notes/<n>.txt`); `ask` asks a question.
const STAND_IN: &str = r#"#!/bin/bash
# A stand-in for Antigravity CLI (see e2e.rs).
set -u
id=1b9d6bcd-bbfd-4b2d-9b5d-ab8dfbbd4bed
prev=
for arg in "$@"; do
  [ "$prev" = "--conversation" ] && id=$arg
  prev=$arg
done
banner="AGY_STARTED $*"
data="$HOME/.gemini/antigravity-cli"
logs="$data/brain/$id/.system_generated/logs"
mkdir -p "$data/presence" "$data/cache" "$logs"
exec 3>>"$data/presence/$id.lock"
printf '{"%s": "%s"}' "$PWD" "$id" > "$data/cache/last_conversations.json"
t="$logs/transcript_full.jsonl"
touch "$t"
step=$(wc -l < "$t")
rule=$(printf '─%.0s' $(seq 1 60))
screen() { printf '\033[2J\033[H%s\n\n%s\n%s\n> \n%s\n%s   auto · Gemini 4 Neon · high' "$banner" "$1" "$rule" "$rule" "$2"; }
idle() { screen "" "? for shortcuts"; }
busy() { screen "⡿  Generating..." "esc to cancel"; }
now() { date -u +%Y-%m-%dT%H:%M:%SZ; }
add() { printf '{"step_index":%s,"created_at":"%s",%s}\n' "$step" "$(now)" "$1" >> "$t"; step=$((step + 1)); }
printf '\033[?2004h'
idle
esc=$(printf '\033')
open="${esc}[200~"
close="${esc}[201~"
n=0
while IFS= read -r line; do
  prompt=${line#*"$open"}
  prompt=${prompt%"$close"*}
  [ -z "$prompt" ] && continue
  n=$((n + 1))
  add "\"source\":\"USER_EXPLICIT\",\"type\":\"USER_INPUT\",\"status\":\"DONE\",\"content\":\"<USER_REQUEST>\\n$prompt\\n</USER_REQUEST>\\n<ADDITIONAL_METADATA>\\nThe current local time is: $(now).\\n</ADDITIONAL_METADATA>\""
  for i in 1 2 3 4 5 6; do busy; sleep 0.3; done
  if [ "$prompt" = ask ]; then
    add '"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","tool_calls":[{"name":"ask_question","args":{"questions":[{"is_multi_select":false,"options":["red","green","blue"],"question":"Which colour do you prefer?"}]}}]'
    printf '\033[2J\033[H%s\n\n? Which colour do you prefer?\n\nQuestion\n%s\n\nQuestion 1/1: Which colour do you prefer?\n\n> 1. red\n  2. green\n  3. blue\n  4. Write-in...\n\n  ↑/↓ Navigate · enter Select · esc Skip\nesc to cancel   auto · Gemini 4 Neon · high' "$banner" "$rule"
    IFS= read -rsn1 key
    case $key in 1) chosen=red ;; 2) chosen=green ;; 3) chosen=blue ;; *) chosen=? ;; esac
    busy
    add "\"source\":\"MODEL\",\"type\":\"GENERIC\",\"status\":\"DONE\",\"content\":\"Created At: $(now)\\nCompleted At: $(now)\\nA1: $chosen\""
    sleep 0.6
    add "\"source\":\"MODEL\",\"type\":\"PLANNER_RESPONSE\",\"status\":\"DONE\",\"content\":\"You chose $chosen\""
  else
    mkdir -p notes
    echo "$prompt" > "notes/$n.txt"
    add "\"source\":\"MODEL\",\"type\":\"PLANNER_RESPONSE\",\"status\":\"DONE\",\"thinking\":\"I will write it down.\",\"tool_calls\":[{\"name\":\"write_file\",\"args\":{\"Path\":\"$PWD/notes/$n.txt\",\"Content\":\"x\",\"Overwrite\":true}}]"
    add "\"source\":\"MODEL\",\"type\":\"GENERIC\",\"status\":\"DONE\",\"content\":\"Created At: $(now)\\nCompleted At: $(now)\\nCreated file.\""
    busy
    sleep 0.3
    add "\"source\":\"MODEL\",\"type\":\"PLANNER_RESPONSE\",\"status\":\"DONE\",\"content\":\"Done: $prompt\""
  fi
  idle
  sleep 1.2
  idle
done
"#;

/// Kills the daemon if the test fails before shutting it down.
struct Daemon(Child);

impl Drop for Daemon {
    fn drop(&mut self) {
        if let Ok(None) = self.0.try_wait() {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

fn start_daemon(home: &TestHome, env: &[(String, String)]) -> (Daemon, Registration) {
    let child = Command::new(EXE)
        .arg("serve")
        .envs(env.iter().cloned())
        .env(session_core::env::HOME, &home.layout.home)
        .env(session_core::env::BIN, "rakumux")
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

fn view(client: &mut TestClient, id: &SessionId) -> SessionView {
    match client.request(&Request::SessionGet { id: id.clone() }) {
        Response::Session { session } => session,
        other => panic!("get failed: {other:?}"),
    }
}

/// The session's view once `check` holds.
fn wait_view(
    client: &mut TestClient,
    id: &SessionId,
    what: &str,
    check: impl Fn(&SessionView) -> bool,
) -> SessionView {
    let mut last = None;
    let found = wait_until(Duration::from_secs(20), || {
        let current = view(client, id);
        let done = check(&current);
        last = Some(current);
        done
    });
    assert!(found, "never {what}: {last:#?}");
    last.unwrap()
}

fn wait_screen(client: &mut TestClient, id: &SessionId, needle: &str) {
    let mut screen = String::new();
    let found = wait_until(Duration::from_secs(20), || {
        screen = match client.request(&Request::SessionRead(ReadRequest {
            id: id.clone(),
            source: ReadSource::RecentUnwrapped,
            lines: None,
            format: TextFormat::Text,
        })) {
            Response::Read(result) => result.text,
            other => panic!("read failed: {other:?}"),
        };
        screen.contains(needle)
    });
    assert!(found, "never saw {needle:?}; screen:\n{screen}");
}

fn submit(client: &mut TestClient, id: &SessionId, text: &str) {
    // As the account service types a reply in: only into agy, never into a
    // question it asks.
    let response = client.request(&Request::SessionSubmit {
        id: id.clone(),
        text: text.into(),
        quiet_ms: Some(10_000),
        expect_foreground: Some("agy".into()),
        refuse_if_blocked: true,
    });
    assert_eq!(response, Response::Ok, "submit {text:?}");
}

fn replies(client: &mut TestClient) -> Vec<session_core::api::AgentReply> {
    match client.request(&Request::ReplyList { after: None }) {
        Response::Replies { replies, .. } => replies,
        other => panic!("replies failed: {other:?}"),
    }
}

#[test]
fn antigravitys_conversation_reaches_the_session_feed_places_questions_and_revive() {
    let home = TestHome::new();
    // The folder is a repository, so where the agent writes is a place.
    std::fs::create_dir_all(home.work.join(".git/refs/heads")).unwrap();
    std::fs::write(home.work.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
    let bin = home.dir.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let script = bin.join("agy");
    std::fs::write(&script, STAND_IN).unwrap();
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let path = format!(
        "{}:{}",
        bin.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    // Antigravity's data is under the daemon's HOME, and the session's.
    let agent_env = vec![
        ("HOME".to_string(), home.dir.path().display().to_string()),
        ("PATH".to_string(), path),
    ];
    let mut env = home.env();
    env.retain(|(name, _)| name != "PATH" && name != "HOME");
    env.extend(agent_env.clone());
    let (mut daemon, registration) = start_daemon(&home, &agent_env);
    let mut client = TestClient::connect(&registration.socket);
    let Response::Hello(hello) = client.hello(&registration.token) else {
        panic!("no hello");
    };
    assert!(hello
        .capabilities
        .iter()
        .any(|c| c == session_core::api::CAPABILITY_ANSWER_ANTIGRAVITY));
    assert_eq!(
        client.request(&Request::ReplyCapture { enabled: true }),
        Response::Ok
    );
    let session = match client.request(&Request::SessionCreate(CreateSession {
        scope: Some(ScopeRoot::resolve(&home.work).unwrap()),
        name: Some("agy".into()),
        cwd: None,
        argv: Some(bash_argv()),
        startup_cmds: Vec::new(),
        env: env.clone(),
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
    let id = session.id.clone();
    wait_screen(&mut client, &id, "$");
    client.submit(&id, "agy --mode accept-edits --model gemini-4-neon-high");
    wait_screen(&mut client, &id, "AGY_STARTED");
    wait_view(&mut client, &id, "Antigravity at rest", |view| {
        view.agent.as_ref().is_some_and(|a| a.kind == "antigravity")
            && view.lifecycle == Lifecycle::Idle
    });

    // A prompt typed in as a reply is: a paste, then Enter.
    submit(&mut client, &id, "first prompt");
    wait_view(&mut client, &id, "working", |view| {
        view.lifecycle == Lifecycle::Working
    });
    let done = wait_view(&mut client, &id, "done with its reply read", |view| {
        view.lifecycle == Lifecycle::Done
            && view.agent_output.as_deref() == Some("Done: first prompt")
    });
    assert_eq!(done.user_prompt.as_deref(), Some("first prompt"));
    let turn = done.agent_turn.clone().expect("the turn");
    assert_eq!(turn.conversation_id.as_deref(), Some(CONVERSATION));
    assert!(done.last_message_at.is_some(), "the log's time");
    match client.request(&Request::SessionTurn { id: id.clone() }) {
        Response::Turn { turn: content } => {
            assert_eq!(content.prompt.as_deref(), Some("first prompt"));
            assert_eq!(
                content.messages,
                [
                    "I will write it down.",
                    "Write: notes/1.txt",
                    "Done: first prompt"
                ]
            );
        }
        other => panic!("turn failed: {other:?}"),
    }

    // Its reply, for the feed: what it said after its last tool call.
    let mut captured = Vec::new();
    assert!(
        wait_until(Duration::from_secs(15), || {
            captured = replies(&mut client);
            !captured.is_empty()
        }),
        "no reply captured"
    );
    assert_eq!(captured[0].agent, "antigravity");
    assert_eq!(captured[0].conversation_id.as_deref(), Some(CONVERSATION));
    assert_eq!(captured[0].text, "Done: first prompt");

    // The whole conversation.
    let page = match client.request(&Request::SessionTranscript {
        id: id.clone(),
        after: None,
        max_bytes: None,
        subagents: false,
    }) {
        Response::Transcript { transcript } => transcript,
        other => panic!("transcript failed: {other:?}"),
    };
    assert_eq!(
        (page.agent.as_str(), page.conversation_id.as_str()),
        ("antigravity", CONVERSATION)
    );
    let roles: Vec<TranscriptRole> = page.messages.iter().map(|m| m.role).collect();
    assert_eq!(
        roles,
        [
            TranscriptRole::User,
            TranscriptRole::Assistant,
            TranscriptRole::Tool,
            TranscriptRole::Assistant
        ]
    );
    assert_eq!(
        captured[0].position,
        page.messages.last().map(|m| m.position)
    );

    // Where it worked: the folder it wrote a file in.
    let repo = std::fs::canonicalize(&home.work).unwrap();
    wait_view(&mut client, &id, "a place", |view| {
        view.places
            .iter()
            .any(|place| place.path == repo && place.edited)
    });

    // How it comes back: the conversation it holds its presence lock on.
    let resume = wait_view(&mut client, &id, "resumable", |view| {
        view.resume
            .as_ref()
            .is_some_and(|resume| resume.source == ResumeSource::KnownAgent)
    })
    .resume
    .unwrap();
    assert_eq!(
        resume.argv,
        [
            "agy",
            "--mode",
            "accept-edits",
            "--model",
            "gemini-4-neon-high",
            "--conversation",
            CONVERSATION
        ]
    );

    // A question it asks is answered in its dialog, by the option's digit;
    // nothing is typed into it as a reply meanwhile.
    submit(&mut client, &id, "ask");
    wait_view(&mut client, &id, "asking", |view| {
        view.lifecycle == Lifecycle::Blocked
    });
    let refused = client.request(&Request::SessionSubmit {
        id: id.clone(),
        text: "a reply".into(),
        quiet_ms: None,
        expect_foreground: Some("agy".into()),
        refuse_if_blocked: true,
    });
    assert!(
        matches!(refused, Response::Error { ref error } if error.code == session_core::api::ErrorCode::SessionBlocked),
        "{refused:?}"
    );
    // Its log names no calls: the question is named by its result's step.
    // Refused, nothing typed, until the daemon has read the call.
    let mut answered = None;
    assert!(
        wait_until(Duration::from_secs(10), || {
            let response = client.request(&Request::SessionAnswer {
                id: id.clone(),
                call_id: "6".into(),
                answers: vec![QuestionAnswer {
                    question: "Which colour do you prefer?".into(),
                    choices: vec!["green".into()],
                    text: None,
                }],
                quiet_ms: None,
            });
            let gone = matches!(&response, Response::Error { error }
                if error.code == session_core::api::ErrorCode::QuestionGone);
            answered = Some(response);
            !gone
        }),
        "the question was never open"
    );
    assert_eq!(answered, Some(Response::Ok));
    wait_view(&mut client, &id, "its answer read", |view| {
        view.agent_output.as_deref() == Some("You chose green")
    });
    let page = match client.request(&Request::SessionTranscript {
        id: id.clone(),
        after: Some(page.cursor.clone()),
        max_bytes: None,
        subagents: false,
    }) {
        Response::Transcript { transcript } => transcript,
        other => panic!("transcript failed: {other:?}"),
    };
    let ids: Vec<Option<&str>> = page
        .messages
        .iter()
        .flat_map(|m| &m.parts)
        .filter_map(|part| match part {
            TranscriptPart::ToolCall { call_id, .. }
            | TranscriptPart::ToolResult { call_id, .. } => Some(call_id.as_deref()),
            _ => None,
        })
        .collect();
    assert_eq!(ids, [Some("6"), Some("6")]);

    // Killed, then revived: the conversation is resumed, flags and all.
    assert!(matches!(
        client.request(&Request::SessionKill {
            id: id.clone(),
            tree: false
        }),
        Response::Killed { .. }
    ));
    wait_view(&mut client, &id, "ended", |view| {
        view.status != SessionStatus::Live
    });
    match client.request(&Request::SessionRevive(ReviveSession {
        id: id.clone(),
        env,
        cols: 100,
        rows: 30,
        resume: true,
    })) {
        Response::Session { .. } => {}
        other => panic!("revive failed: {other:?}"),
    }
    wait_screen(
        &mut client,
        &id,
        &format!(
            "AGY_STARTED --mode accept-edits --model gemini-4-neon-high --conversation {CONVERSATION}"
        ),
    );

    assert_eq!(client.request(&Request::DaemonShutdown), Response::Ok);
    assert!(wait_until(TIMEOUT, || daemon
        .0
        .try_wait()
        .unwrap()
        .is_some()));
}
