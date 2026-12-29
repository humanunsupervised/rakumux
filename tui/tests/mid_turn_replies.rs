//! Replies typed into Claude Code while it works, end to end: the real
//! daemon (`rakumux-ptyd serve`), the real account service (`rakumux
//! status-service`, signed in as an enrolled machine), a local rakumux.com
//! (`mid_turn/fake_cloud.rs`, HTTPS with a CA made for the run and trusted
//! through `RAKUMUX_CLOUD_CA`) and a stand-in for Claude Code
//! (`mid_turn/claude.sh`, a script named `claude` that logs its conversation
//! as Claude Code does and shows its captured screens). Temp dirs only; no
//! network beyond 127.0.0.1, no real Claude Code, account or `~/.rakumux`.
//!
//! It replays the incident of 2026-10-30. Three replies are written while
//! the agent works and never goes idle: the first goes in mid-turn and is
//! taken as a permission prompt comes up (nothing goes in while it shows);
//! the second has two files, fetched and typed as a paste of several lines,
//! which Claude Code logs as one `<pasted_content id="N">` block; the account
//! service restarts while that one waits in Claude Code's queue; the third
//! goes in once the second was taken; then the agent finishes. Each reply
//! must be typed once, in order, never beside one still queued, and reported
//! `delivered`; every step has a bound, so a stalled queue fails the test
//! instead of hanging it; the turn's answer names the last reply taken
//! (`reply_to`). It fails on each bug it guards: the queue held until the
//! agent waits (fixed in 3a3fbb7), a restart forgetting the reply in flight
//! (e40065b), and a paste block dropped as a prompt (360a1c6).
//!
//! Runs with `cargo test --workspace` (about 30 s), or alone with
//! `cargo test -p tui --test mid_turn_replies -- --nocapture` once
//! `rakumux-ptyd` is built (`cargo build --workspace`; it's built on demand
//! when missing, never rebuilt). Linux only, like the other stand-in tests.
#![cfg(target_os = "linux")]

#[path = "mid_turn/certs.rs"]
mod certs;
#[path = "mid_turn/fake_cloud.rs"]
mod fake_cloud;

use fake_cloud::{ulid, FakeCloud, Machine, Phone};
use serde_json::{json, Value};
use session_core::api::CreateSession;
use session_core::client::{AuthMode, Client, ClientConfig, SessionApi};
use session_core::ids::SessionId;
use session_core::model::{Lifecycle, ScopeRoot, SessionView};
use session_core::paths::{Layout, Registration};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const TUI: &str = env!("CARGO_BIN_EXE_tui");
/// The stand-in's conversation.
const CONVERSATION: &str = "3b0c7a52-9e1d-4f6a-8c2b-5d7e9f1a2b3c";
const MACHINE: &str = "e2e-machine";
const FIRST: &str = "Look at the lexer too, it drops the last token.";
const SECOND: &str = "Here are the screenshots from the web app.";
const THIRD: &str = "Then add a test for each fix.";
const ANSWER: &str =
    "Done: the parser and the lexer are fixed, the screenshots match, and each fix has a test.";
/// The longest any step may take before the test calls the queue stalled.
const BOUND: Duration = Duration::from_secs(30);
/// How long the test watches for a reply typed where none may go.
const HOLD: Duration = Duration::from_secs(5);

#[test]
fn replies_written_while_claude_code_works_go_in_one_at_a_time_across_a_restart() {
    let started = Instant::now();
    let world = World::new();
    let mut daemon = world.start_daemon();
    let client = world.client();
    let session = world.start_claude(&client);
    let mut service = world.start_service(1);
    world.wait(
        "the account service to list the session and read replies",
        || {
            let state = world.cloud.state();
            let listed = state.sessions.as_ref().is_some_and(|list| {
                list["sessions"].as_array().is_some_and(|sessions| {
                    sessions.iter().any(|listed| {
                        listed["id"] == session.id.as_str()
                            && listed["agent"] == "claude-code"
                            && listed["conversation_id"] == CONVERSATION
                    })
                })
            });
            listed && !state.reads.is_empty()
        },
    );

    // Written on rakumux.com while Claude Code works, oldest first.
    world.allow(1);
    let shown = (session.id.as_str(), session.name.as_str());
    let first = world.cloud.write_reply(shown, CONVERSATION, FIRST, &[]);
    let files = vec![("image.png", png(1, 300)), ("image.png", png(2, 500))];
    let second = world.cloud.write_reply(shown, CONVERSATION, SECOND, &files);
    let third = world.cloud.write_reply(shown, CONVERSATION, THIRD, &[]);

    // The first goes in mid-turn. Claude Code takes it at its next step,
    // where its next tool call asks for permission.
    world.wait("the first reply typed in", || world.received().len() == 1);
    world.wait("the first reply reported delivered", || {
        world.delivered(&first)
    });
    world.wait("Claude Code's permission prompt", || {
        client
            .get(&session.id)
            .is_ok_and(|view| view.lifecycle == Lifecycle::Blocked)
    });
    // Nothing goes in while it asks, though the second waits and the first
    // was taken: the prompt would take it as its answer.
    std::thread::sleep(HOLD);
    assert_eq!(
        world.received().len(),
        1,
        "a reply went in while Claude Code asked for permission\n{}",
        world.diagnostics()
    );
    world.touch("approve");

    // It works on: the second goes in, files first, without waiting for
    // Claude Code to stop (it won't), and waits in its queue.
    world.wait(
        "the second reply typed in while Claude Code works on",
        || world.received().len() == 2,
    );
    let typed = world.received()[1]["text"].as_str().unwrap().to_owned();
    let paths = check_files(&world, &second, &typed, &files);

    // The account service restarts while the second waits in the queue.
    service.stop();
    let reads = world.cloud.state().reads.len();
    service = world.start_service(2);
    world.wait("the restarted service to read replies", || {
        world.cloud.state().reads.len() >= reads + 2
    });
    std::thread::sleep(HOLD);
    assert_eq!(
        world.received().len(),
        2,
        "after the restart a reply went in beside the one still in Claude Code's queue\n{}",
        world.diagnostics()
    );
    assert!(
        world.cloud.state().reports_for(&second).is_empty(),
        "after the restart the reply in Claude Code's queue was reported before Claude Code took it\n{}",
        world.diagnostics()
    );

    // Claude Code takes it, logged as one paste block: delivered, and the
    // third goes in and is taken in turn.
    world.allow(3);
    world.wait(
        "the reply with files, taken as a paste, reported delivered",
        || world.delivered(&second),
    );
    world.wait("the third reply typed in", || world.received().len() == 3);
    world.wait("the third reply reported delivered", || {
        world.delivered(&third)
    });

    // Claude Code finishes: its answer names the last reply it took.
    world.touch("finish");
    world.wait("the turn's answer uploaded", || {
        !world.cloud.state().entries.is_empty()
    });
    // Anything else in flight lands.
    std::thread::sleep(Duration::from_secs(2));
    service.stop();
    let _ = client.shutdown();
    daemon.stop();

    let diagnostics = world.diagnostics();
    // Each typed once, in order, each into a queue holding nothing else,
    // while Claude Code worked; nothing while it asked.
    let received = world.received();
    let texts: Vec<&str> = received
        .iter()
        .map(|typed| typed["text"].as_str().unwrap())
        .collect();
    let with_files = format!("{SECOND}\n\n{}", paths.join("\n"));
    assert_eq!(texts, [FIRST, with_files.as_str(), THIRD], "{diagnostics}");
    for typed in &received {
        assert_eq!(typed["state"], "working", "{typed}\n{diagnostics}");
        assert_eq!(typed["queued"], 0, "{typed}\n{diagnostics}");
    }
    assert_eq!(world.typed_while_asking(), "", "{diagnostics}");
    // Each next one went in only once the one before was taken.
    let events = world.events();
    let at = |event: &str| -> u64 {
        events
            .iter()
            .find(|(_, name)| name == event)
            .unwrap_or_else(|| panic!("no {event:?}\n{diagnostics}"))
            .0
    };
    assert!(at("took 1") < at("received 2"), "{diagnostics}");
    assert!(at("took 2") < at("received 3"), "{diagnostics}");

    // Each reported delivered once, in order, after Claude Code took it.
    let state = world.cloud.state();
    let reports: Vec<(&str, &str, Option<&str>)> = state
        .reports
        .iter()
        .map(|report| {
            (
                report.id.as_str(),
                report.status.as_str(),
                report.failure.as_deref(),
            )
        })
        .collect();
    assert_eq!(
        reports,
        [
            (first.as_str(), "delivered", None),
            (second.as_str(), "delivered", None),
            (third.as_str(), "delivered", None),
        ],
        "{diagnostics}"
    );
    for (n, id) in [(1, &first), (2, &second), (3, &third)] {
        let report = &state.reports_for(id)[0];
        assert!(
            report.at >= at(&format!("took {n}")),
            "reply {n} reported before Claude Code took it\n{diagnostics}"
        );
    }
    // Its files fetched once each.
    let attachments: Vec<String> = state
        .replies
        .iter()
        .find(|reply| reply.id == second)
        .unwrap()
        .attachments
        .iter()
        .map(|file| file["id"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(state.fetches, attachments, "{diagnostics}");

    // The one answer, to the last reply taken before it was said (the
    // others, taken earlier in the same turn, get none).
    assert_eq!(state.entries.len(), 1, "{diagnostics}");
    let entry = &state.entries[0];
    assert_eq!(entry["text"], ANSWER, "{diagnostics}");
    assert_eq!(entry["conversation_id"], CONVERSATION, "{diagnostics}");
    assert_eq!(entry["session"]["id"], session.id.as_str(), "{diagnostics}");
    assert_eq!(entry["reply_to"], json!(third), "{diagnostics}");
    eprintln!("mid-turn replies end to end: {:?}", started.elapsed());
}

/// The account service uploads a replacement list capped at 200. Recent
/// short-lived runs must not displace a user's pinned or still live sessions.
#[test]
fn an_old_pin_survives_two_hundred_newer_exits_in_the_uploaded_session_list() {
    use session_core::model::SessionStatus;
    let world = World::unpaired();
    let mut daemon = world.start_daemon();
    let client = world.client();
    let create = |name: String, command: &[&str]| world.start_program(&client, name, command);
    let pinned = create("keep".into(), &["/bin/true"]);
    let live = create("live".into(), &["/bin/sleep", "600"]);
    world.wait("the pinned session to exit", || {
        client.get(&pinned.id).unwrap().status == SessionStatus::Exited
    });
    client.pin(&pinned.id, true).unwrap();
    // The upload's activity times have second resolution.
    std::thread::sleep(Duration::from_secs(1));
    for i in 0..200 {
        create(format!("completed-{i}"), &["/bin/true"]);
    }
    world.wait("the short sessions to finish", || {
        client
            .list_all(false)
            .unwrap()
            .iter()
            .filter(|s| s.status == SessionStatus::Exited)
            .count()
            == 201
    });
    let mut service = world.start_service(1);
    world.wait("a full session list", || {
        world.cloud.state().sessions.as_ref().is_some_and(|list| {
            list["sessions"]
                .as_array()
                .is_some_and(|rows| rows.len() == 200)
        })
    });
    let uploaded = world.cloud.state().sessions.clone().unwrap();
    let rows = uploaded["sessions"].as_array().unwrap();
    assert!(rows
        .iter()
        .any(|s| s["id"] == pinned.id.as_str() && s["pinned"] == true));
    assert!(rows
        .iter()
        .any(|s| s["id"] == live.id.as_str() && s["status"] == "live"));

    service.stop();
    let _ = client.shutdown();
    daemon.stop();
}

/// A rename asked on rakumux.com names the session as its user would (so
/// automatic titles leave it alone), once; a name its folder has, or a session
/// this machine doesn't list, is reported as such.
#[test]
fn a_session_asked_on_rakumux_com_to_be_renamed_takes_the_name_once() {
    let world = World::new();
    let mut daemon = world.start_daemon();
    let client = world.client();
    let session = world.start_claude(&client);
    let other = client
        .create(CreateSession {
            scope: Some(ScopeRoot::resolve(&world.work).unwrap()),
            name: Some("review".into()),
            cwd: None,
            argv: Some(vec!["/bin/sleep".into(), "600".into()]),
            startup_cmds: Vec::new(),
            env: Vec::new(),
            cols: 80,
            rows: 24,
            machine: None,
            prefill: None,
            existing_prefill: None,
            first_input: None,
            workspace: None,
        })
        .unwrap();
    let mut service = world.start_service(1);
    let listed_as = |id: &str| -> Option<String> {
        let state = world.cloud.state();
        state.sessions.as_ref().and_then(|list| {
            list["sessions"]
                .as_array()?
                .iter()
                .find(|s| s["id"] == id)?["name"]
                .as_str()
                .map(String::from)
        })
    };
    world.wait("the session list to say it renames sessions", || {
        world.cloud.state().says("rename_sessions")
            && listed_as(session.id.as_str()).is_some()
            && listed_as(other.id.as_str()).is_some()
    });

    let taken = world
        .cloud
        .ask_rename(MACHINE, session.id.as_str(), "review");
    let renamed = world
        .cloud
        .ask_rename(MACHINE, session.id.as_str(), "parser rewrite");
    let unknown = world.cloud.ask_rename(MACHINE, &ulid(), "anything");
    let reported = |id: &str| -> Option<Value> {
        world
            .cloud
            .state()
            .rename_reports
            .iter()
            .find(|report| report["id"] == id)
            .cloned()
    };
    world.wait("the three renames reported", || {
        [&taken, &renamed, &unknown]
            .iter()
            .all(|id| reported(id).is_some())
    });
    let report = reported(&taken).unwrap();
    assert_eq!(report["status"], "failed", "{}", world.diagnostics());
    assert_eq!(report["failure"], "name_taken", "{}", world.diagnostics());
    assert_eq!(
        reported(&renamed).unwrap()["status"],
        "renamed",
        "{}",
        world.diagnostics()
    );
    let report = reported(&unknown).unwrap();
    assert_eq!(report["status"], "failed", "{}", world.diagnostics());
    assert_eq!(report["failure"], "not_listed", "{}", world.diagnostics());

    // The daemon has the new name as the user's (not generated), the other
    // session kept its own, and the next session list carries it.
    let view = client.get(&session.id).unwrap();
    assert_eq!(view.name, "parser rewrite", "{}", world.diagnostics());
    assert!(!view.auto_named, "{}", world.diagnostics());
    assert_eq!(client.get(&other.id).unwrap().name, "review");
    world.wait("the session list to carry the new name", || {
        listed_as(session.id.as_str()).as_deref() == Some("parser rewrite")
    });

    // A request still read as pending after a restart is never carried out twice.
    client.rename(&session.id, "by hand").unwrap();
    world.cloud.state().renames.iter_mut().for_each(|rename| {
        if rename["id"] == renamed.as_str() {
            rename["status"] = json!("pending");
        }
    });
    service.stop();
    let reads = world.cloud.state().reads.len();
    service = world.start_service(2);
    world.wait("the restarted service to read replies", || {
        world.cloud.state().reads.len() >= reads + 2
    });
    assert_eq!(
        world.cloud.state().rename_reports.len(),
        3,
        "{}",
        world.diagnostics()
    );
    assert_eq!(client.get(&session.id).unwrap().name, "by hand");
    service.stop();
    let _ = client.shutdown();
    daemon.stop();
}

/// A new session asked for on rakumux.com with arguments starts its agent
/// with each one as it was signed, the shell expanding nothing in it but a
/// leading `~`.
#[test]
fn a_new_session_asked_on_rakumux_com_starts_its_agent_with_the_arguments() {
    let world = World::new();
    // A stand-in `codex` the login shell finds, which writes each argument
    // it gets on a line of its own.
    let argv = world.root.join("codex-argv");
    let codex = world.root.join("bin").join("codex");
    std::fs::write(
        &codex,
        format!(
            "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}.new'\nmv '{0}.new' '{0}'\nexec sleep 600\n",
            argv.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&codex, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::write(
        world.home.join(".bash_profile"),
        format!(
            "export PATH='{}':\"$PATH\"\n",
            world.root.join("bin").display()
        ),
    )
    .unwrap();
    let mut daemon = world.start_daemon();
    let client = world.client();
    let listed = client
        .create(CreateSession {
            scope: Some(ScopeRoot::resolve(&world.work).unwrap()),
            name: Some("listed".into()),
            cwd: None,
            argv: Some(vec!["/bin/sleep".into(), "600".into()]),
            startup_cmds: Vec::new(),
            env: Vec::new(),
            cols: 80,
            rows: 24,
            machine: None,
            prefill: None,
            existing_prefill: None,
            first_input: None,
            workspace: None,
        })
        .unwrap();
    let mut service = world.start_service(1);
    world.wait("the session list to say it takes arguments", || {
        let state = world.cloud.state();
        state.says("new_session_args")
            && state.sessions.as_ref().is_some_and(|list| {
                list["sessions"]
                    .as_array()
                    .is_some_and(|all| all.iter().any(|s| s["id"] == listed.id.as_str()))
            })
    });

    let args = [
        "--model",
        "o3",
        "two words",
        "it's $HOME; echo `id`",
        "~/notes",
    ];
    let asked = world.cloud.ask_new_session(MACHINE, "work", "codex", &args);
    world.wait("the new session reported", || {
        !world.cloud.state().new_session_reports.is_empty()
    });
    let report = world.cloud.state().new_session_reports[0].clone();
    assert_eq!(report["id"], asked.as_str(), "{}", world.diagnostics());
    assert_eq!(
        report["status"],
        "created",
        "{report}\n{}",
        world.diagnostics()
    );
    world.wait("the agent to start with its arguments", || argv.exists());
    let got: Vec<String> = std::fs::read_to_string(&argv)
        .unwrap()
        .lines()
        .map(String::from)
        .collect();
    let notes = world.home.join("notes").display().to_string();
    assert_eq!(
        got,
        [
            "--model",
            "o3",
            "two words",
            "it's $HOME; echo `id`",
            notes.as_str()
        ],
        "{}",
        world.diagnostics()
    );
    let started = SessionId::from_string(report["session"]["id"].as_str().unwrap().to_owned());
    let view = client.get(&started).unwrap();
    assert_eq!(view.scope, listed.scope);
    service.stop();
    let _ = client.shutdown();
    daemon.stop();
}

/// A slow rakumux.com keeps both shared workers busy (AI titles and chat
/// uploads answered only after 12 s): what the replies read brings is still
/// carried out within seconds, as the read has a worker of its own.
#[test]
fn requests_from_rakumux_com_are_read_while_titles_and_uploads_are_slow() {
    let world = World::new();
    let mut daemon = world.start_daemon();
    let client = world.client();
    let session = world.start_claude(&client);
    let _other = client
        .create(CreateSession {
            scope: Some(ScopeRoot::resolve(&world.work).unwrap()),
            name: Some("review".into()),
            cwd: None,
            argv: Some(vec!["/bin/sleep".into(), "600".into()]),
            startup_cmds: Vec::new(),
            env: Vec::new(),
            cols: 80,
            rows: 24,
            machine: None,
            prefill: None,
            existing_prefill: None,
            first_input: None,
            workspace: None,
        })
        .unwrap();
    {
        let mut state = world.cloud.state();
        state.summaries = true;
        state.title = "Slow title".into();
        state.stall = vec![
            ("/api/v1/ai/session-status", Duration::from_secs(12)),
            ("/api/v1/feed/messages", Duration::from_secs(12)),
        ];
    }
    let mut service = world.start_service(1);
    world.wait("the session list to say it renames sessions", || {
        world.cloud.state().says("rename_sessions")
    });
    world.wait("two slow requests to hold both shared workers", || {
        world.cloud.state().stalled >= 2
    });
    let asked = Instant::now();
    let renamed = world
        .cloud
        .ask_rename(MACHINE, session.id.as_str(), "while slow");
    world.wait("the rename reported", || {
        world
            .cloud
            .state()
            .rename_reports
            .iter()
            .any(|report| report["id"] == renamed.as_str())
    });
    let took = asked.elapsed();
    assert!(
        took < Duration::from_secs(6),
        "the rename took {took:?} behind slow requests\n{}",
        world.diagnostics()
    );
    assert_eq!(client.get(&session.id).unwrap().name, "while slow");
    service.stop();
    let _ = client.shutdown();
    daemon.stop();
}

/// The running service advertises the opt-in address to a paired phone
/// and removes it on the next upload after the user turns it off.
#[test]
fn a_paired_phone_discovers_the_private_terminal_without_a_bearer_token() {
    use session_core::remote::{PhoneTerminal, RemoteConfig};
    let world = World::new();
    world.cloud.state().accepts = vec!["signed_commands", "phone_terminal"];
    let mut config = RemoteConfig::new().unwrap();
    config.terminal = Some(PhoneTerminal {
        host: "studio.example.ts.net".into(),
        port: 7338,
    });
    config.save(&world.layout).unwrap();
    let mut daemon = world.start_daemon();
    let client = world.client();
    let session = world.start_claude(&client);
    let mut service = world.start_service(1);
    let listed = |address: Option<&str>| {
        world.cloud.state().sessions.as_ref().is_some_and(|list| {
            let phone = &list["paired_devices"][0];
            phone["format"] == "p256"
                && phone["terminal_address"].as_str() == address
                && phone.get("public_key").is_none()
                && !list.to_string().contains(&config.token)
        })
    };
    world.wait("the paired phone to get its address", || {
        listed(Some("studio.example.ts.net:7338"))
    });
    config.terminal = None;
    config.save(&world.layout).unwrap();
    client.rename(&session.id, "after opt-out").unwrap();
    world.wait("the terminal address to disappear", || listed(None));
    service.stop();
    let _ = client.shutdown();
    daemon.stop();
}

/// The session upload can settle an answer before Codex adds a user message.
#[test]
fn codex_terminal_answer_reaches_the_cloud_without_the_queue_text() {
    let world = World::new();
    world.cloud.state().accepts = vec!["answered_questions"];
    let codex = world.home.join(".codex/sessions");
    std::fs::create_dir_all(&codex).unwrap();
    let log = codex.join(format!("rollout-date-{CONVERSATION}.jsonl"));
    let arguments = json!({"questions":[{"title":"Branch?"},{"title":"Folder?"}]}).to_string();
    let entries = [
        json!({"type":"session_meta","payload":{"id":CONVERSATION,"source":"cli","cwd":world.work}}),
        json!({"type":"event_msg","payload":{"type":"user_message","message":"Check this project"}}),
        json!({"type":"response_item","payload":{"type":"function_call","name":"request_user_input_async","call_id":"ask","arguments":arguments}}),
        json!({"type":"response_item","payload":{"type":"function_call_output","call_id":"ask","output":"{\"accepted\":true}"}}),
    ];
    let contents = entries
        .iter()
        .map(|row| format!("{row}\n"))
        .collect::<String>();
    std::fs::write(&log, &contents).unwrap();
    let path = world.stand_in.join("codex");
    std::fs::write(&path, r#"#!/bin/bash
exec 9< "$1"
printf '• Working (5s • esc to interrupt)\n'
printf '• Messages to be submitted after next tool call (press esc to interrupt and\n  send immediately)\n'
printf '  ↳ > Folder?\n\n    local-answer\n\n› Ask Codex to do anything\n GPT-5 low · ~\n'
while sleep 0.25; do printf '\033[0m'; done
"#).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
    let mut daemon = world.start_daemon();
    let client = world.client();
    let session = world.start_program(
        &client,
        "codex".into(),
        &[path.to_str().unwrap(), log.to_str().unwrap()],
    );
    let mut service = world.start_service(1);
    world.wait("the queued question ID on the next list", || {
        world.cloud.state().sessions.as_ref().is_some_and(|list| {
            let row = &list["sessions"][0];
            row["id"] == session.id.as_str()
                && row["conversation_id"] == CONVERSATION
                && row["answered_questions"] == json!([{"call_id":"ask","index":1}])
        })
    });
    assert!(!world
        .cloud
        .state()
        .sessions
        .as_ref()
        .unwrap()
        .to_string()
        .contains("local-answer"));
    assert_eq!(std::fs::read_to_string(&log).unwrap(), contents);
    service.stop();
    let _ = client.shutdown();
    daemon.stop();
}

/// A full-length prompt still goes through signature verification and
/// reaches a terminal as one paste, even at four UTF-8 bytes per character.
#[test]
fn signed_long_prompt_reaches_the_terminal_whole() {
    let world = World::new();
    world.cloud.state().accepts = vec!["signed_commands"];
    let mut daemon = world.start_daemon();
    let client = world.client();
    let path = world.stand_in.join("codex");
    std::fs::write(
        &path,
        r#"#!/bin/bash
export LC_ALL=C
stty -icanon -echo
printf '› Ask Codex to do anything\n GPT-5 low · ~\n'
IFS= read -r line
printf '%s' "$line" > received.tmp
mv received.tmp received
read -r -t 60
"#,
    )
    .unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
    let session = world.start_program(&client, "codex".into(), &[path.to_str().unwrap()]);
    let mut service = world.start_service(1);
    world.wait("signed messages", || {
        world.cloud.state().says("signed_commands")
    });
    let text = "📝".repeat(50_000);
    world
        .cloud
        .write_reply((session.id.as_str(), &session.name), "", &text, &[]);
    let received = world.work.join("received");
    world.wait("one long signed prompt and Enter", || received.is_file());
    let actual = std::fs::read(received).unwrap();
    assert_eq!(actual.len(), text.len());
    assert!(actual == text.as_bytes());
    service.stop();
    let _ = client.shutdown();
    daemon.stop();
}

/// A signed model change reaches the real terminal, is never typed into
/// another conversation, and publishes only the verified selection.
#[test]
fn signed_session_model_changes_are_scoped_and_confirmed() {
    let world = World::new();
    world.cloud.state().accepts = vec!["workspaces", "session_models", "session_reasoning"];
    let mut daemon = world.start_daemon();
    let client = world.client();
    let path = world.stand_in.join("codex");
    std::fs::write(&path, r#"#!/bin/bash
printf '› Ask Codex to do anything\n GPT-5 low · ~\n'
line=""
while IFS= read -rsn1 key; do
    if [[ -n "$key" ]]; then
        line+="$key"
        printf '\e[2J\e[H› %s\n GPT-5 low · ~\n' "$line"
        continue
    fi
    printf '%s\n' "$line" >> commands
    if [[ "$line" == "/model gpt-5-mini" ]]; then
        printf '• Model changed to gpt-5-mini low for this session only\n› Ask Codex to do anything\n GPT-5-mini low · ~\n'
    elif [[ "$line" == "/model gpt-5 --reasoning=high" ]]; then
        printf '• Model changed to gpt-5 high for this session only\n› Ask Codex to do anything\n GPT-5 high · ~\n'
    fi
    line=""
done
"#).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
    let session = world.start_program(&client, "codex".into(), &[path.to_str().unwrap()]);
    let mut service = world.start_service(1);
    let lists = |name: &str| {
        let state = world.cloud.state();
        state.says("session_models")
            && state
                .sessions
                .as_ref()
                .is_some_and(|list| list["sessions"][0]["models"]["current"] == name)
    };
    world.wait("Codex model", || lists("gpt-5"));
    let ask = |chat: Value| {
        world.cloud.ask_model(
            MACHINE,
            session.id.as_str(),
            json!({"agent":"codex","name":"gpt-5-mini","conversation_id":chat}),
        )
    };
    let reported = |id: &str, status: &str| {
        world
            .cloud
            .state()
            .move_reports
            .iter()
            .any(|r| r["id"] == id && r["status"] == status)
    };
    let stale = ask(json!("older-chat"));
    world.wait("refusal of an old chat", || reported(&stale, "failed"));
    assert!(!world.work.join("commands").exists());
    let requested = ask(Value::Null);
    world.wait("model switch", || {
        reported(&requested, "moved") && lists("gpt-5-mini")
    });
    assert_eq!(
        std::fs::read_to_string(world.work.join("commands")).unwrap(),
        "/model gpt-5-mini\n"
    );
    world.wait("reasoning levels", || {
        let state = world.cloud.state();
        state.says("session_reasoning")
            && state
                .sessions
                .as_ref()
                .is_some_and(|list| list["sessions"][0]["models"]["reasoning"]["current"] == "low")
    });
    let message =
        |chat: Value, text: &str| {
            world.cloud.write_with_model((session.id.as_str(), &session.name), "", text, &[],
            Some(json!({"agent":"codex","name":"gpt-5","reasoning":"high","conversation_id":chat})))
        };
    let stale = message(json!("another-chat"), "never send this");
    world.wait("model reply refused for another chat", || {
        world
            .cloud
            .state()
            .reports
            .iter()
            .any(|r| r.id == stale && r.status == "failed")
    });
    message(Value::Null, "new prompt");
    world.wait(
        "model and reasoning changed before submitting the message",
        || {
            std::fs::read_to_string(world.work.join("commands"))
                .unwrap_or_default()
                .ends_with("new prompt\n")
        },
    );
    assert_eq!(
        std::fs::read_to_string(world.work.join("commands")).unwrap(),
        "/model gpt-5-mini\n/model gpt-5 --reasoning=high\nnew prompt\n"
    );
    service.stop();
    let _ = client.shutdown();
    daemon.stop();
}

/// Workspaces on rakumux.com: once the cloud takes them, the session list
/// names every workspace (an empty one too) and each session's; a signed move
/// from rakumux.com puts a session in the workspace of that name (made on the
/// machine when it has none, the one of that name ignoring case when it
/// has), or out of any, and is reported `moved`; an unsigned move and one for
/// a session this machine doesn't list are refused, nothing moved.
#[test]
fn sessions_move_between_workspaces_asked_on_rakumux_com_only_when_signed() {
    let world = World::new();
    world.cloud.state().accepts = vec!["workspaces"];
    let mut daemon = world.start_daemon();
    let client = world.client();
    let launch = client.workspace_create("Launch").unwrap();
    client.workspace_create("Empty").unwrap();
    let create = |name: &str, workspace: Option<&session_core::ids::WorkspaceId>| {
        client
            .create(CreateSession {
                scope: Some(ScopeRoot::resolve(&world.work).unwrap()),
                name: Some(name.into()),
                cwd: None,
                argv: Some(vec!["/bin/sleep".into(), "600".into()]),
                startup_cmds: Vec::new(),
                env: Vec::new(),
                cols: 80,
                rows: 24,
                machine: None,
                prefill: None,
                existing_prefill: None,
                first_input: None,
                workspace: workspace.cloned(),
            })
            .unwrap()
    };
    let lead = create("lead", Some(&launch.id));
    let loose = create("loose", None);
    let mut service = world.start_service(1);
    let listed = |id: &str| -> Option<Value> {
        let state = world.cloud.state();
        state.sessions.as_ref().and_then(|list| {
            list["sessions"]
                .as_array()?
                .iter()
                .find(|s| s["id"] == id)
                .cloned()
        })
    };
    let workspaces = || -> Value {
        let state = world.cloud.state();
        state
            .sessions
            .as_ref()
            .map_or(Value::Null, |list| list["workspaces"].clone())
    };
    world.wait("the session list to name the workspaces", || {
        world.cloud.state().says("workspaces")
            && workspaces() == json!(["Launch", "Empty"])
            && listed(lead.id.as_str()).is_some_and(|s| s["workspace"] == "Launch")
            && listed(loose.id.as_str()).is_some_and(|s| s.get("workspace").is_none())
    });

    let reported = |id: &str| -> Option<Value> {
        world
            .cloud
            .state()
            .move_reports
            .iter()
            .find(|report| report["id"] == id)
            .cloned()
    };
    let named = |id: &SessionId| -> Option<String> {
        let workspace = client.get(id).unwrap().workspace?;
        client
            .workspaces()
            .unwrap()
            .into_iter()
            .find(|known| known.id == workspace)
            .map(|known| known.name)
    };
    // Into a workspace the machine hasn't: made there.
    let research = world
        .cloud
        .ask_move(MACHINE, loose.id.as_str(), Some("Research"), true);
    world.wait("the move into Research reported", || {
        reported(&research).is_some()
    });
    assert_eq!(
        reported(&research).unwrap()["status"],
        "moved",
        "{}",
        world.diagnostics()
    );
    assert_eq!(named(&loose.id).as_deref(), Some("Research"));
    world.wait("the session list to carry Research", || {
        workspaces() == json!(["Launch", "Empty", "Research"])
            && listed(loose.id.as_str()).is_some_and(|s| s["workspace"] == "Research")
    });
    assert!(world.cloud.state().says("pin_sessions"));
    for pinned in [true, false] {
        let pin = world.cloud.ask_pin(MACHINE, loose.id.as_str(), pinned);
        world.wait("the signed pin state reported and uploaded", || {
            reported(&pin).is_some_and(|report| report["status"] == "moved")
                && listed(loose.id.as_str()).is_some_and(|s| s["pinned"] == pinned)
        });
        assert_eq!(client.get(&loose.id).unwrap().pinned, pinned);
        assert_eq!(named(&loose.id).as_deref(), Some("Research"));
        assert!(!client.get(&lead.id).unwrap().pinned);
    }
    // Into one it has, named in another case: that one, none made.
    let into_launch = world
        .cloud
        .ask_move(MACHINE, loose.id.as_str(), Some("launch"), true);
    // Out of any.
    let out = world.cloud.ask_move(MACHINE, lead.id.as_str(), None, true);
    // Unsigned, and for a session this machine doesn't list: refused.
    let unsigned = world
        .cloud
        .ask_move(MACHINE, loose.id.as_str(), Some("Empty"), false);
    let unknown = world.cloud.ask_move(MACHINE, &ulid(), Some("Launch"), true);
    world.wait("the four moves reported", || {
        [&into_launch, &out, &unsigned, &unknown]
            .iter()
            .all(|id| reported(id).is_some())
    });
    assert_eq!(reported(&into_launch).unwrap()["status"], "moved");
    assert_eq!(reported(&out).unwrap()["status"], "moved");
    assert_eq!(reported(&unsigned).unwrap()["failure"], "unsigned");
    assert_eq!(reported(&unknown).unwrap()["failure"], "not_listed");
    assert_eq!(
        named(&loose.id).as_deref(),
        Some("Launch"),
        "{}",
        world.diagnostics()
    );
    assert_eq!(named(&lead.id), None);
    assert_eq!(client.workspaces().unwrap().len(), 3);
    world.wait("the session list to carry the moves", || {
        listed(loose.id.as_str()).is_some_and(|s| s["workspace"] == "Launch")
            && listed(lead.id.as_str()).is_some_and(|s| s.get("workspace").is_none())
    });
    service.stop();
    let _ = client.shutdown();
    daemon.stop();
}

/// Workspaces renamed and deleted on rakumux.com: the list says
/// `workspaces.edit` once the daemon renames workspaces, and the machine
/// carries out each change a paired device signed, the workspace found by its
/// name ignoring case; a rename to a name another has fails `name_taken`, a
/// delete leaves its sessions in none, and an unsigned change or one for a
/// workspace the machine hasn't is refused. Its next list carries the names.
#[test]
fn workspaces_are_renamed_and_deleted_from_rakumux_com_only_when_signed() {
    let world = World::new();
    world.cloud.state().accepts = vec!["workspaces"];
    let mut daemon = world.start_daemon();
    let client = world.client();
    let launch = client.workspace_create("Launch").unwrap();
    client.workspace_create("Research").unwrap();
    let lead = client
        .create(CreateSession {
            scope: Some(ScopeRoot::resolve(&world.work).unwrap()),
            name: Some("lead".into()),
            cwd: None,
            argv: Some(vec!["/bin/sleep".into(), "600".into()]),
            startup_cmds: Vec::new(),
            env: Vec::new(),
            cols: 80,
            rows: 24,
            machine: None,
            prefill: None,
            existing_prefill: None,
            first_input: None,
            workspace: Some(launch.id.clone()),
        })
        .unwrap();
    let mut service = world.start_service(1);
    let workspaces = || -> Value {
        let state = world.cloud.state();
        state
            .sessions
            .as_ref()
            .map_or(Value::Null, |list| list["workspaces"].clone())
    };
    let lead_listed = || -> Option<Value> {
        let state = world.cloud.state();
        state.sessions.as_ref().and_then(|list| {
            list["sessions"]
                .as_array()?
                .iter()
                .find(|s| s["id"] == lead.id.as_str())
                .cloned()
        })
    };
    world.wait("the session list to say workspaces.edit", || {
        world.cloud.state().says("workspaces.edit") && workspaces() == json!(["Launch", "Research"])
    });
    let reported = |id: &str| -> Option<Value> {
        world
            .cloud
            .state()
            .workspace_change_reports
            .iter()
            .find(|report| report["id"] == id)
            .cloned()
    };
    let names = || -> Vec<String> {
        client
            .workspaces()
            .unwrap()
            .into_iter()
            .map(|w| w.name)
            .collect()
    };

    // Renamed, named in another case; its session stays in it.
    let renamed = world
        .cloud
        .ask_workspace_change(MACHINE, "launch", Some("Ship"), true);
    world.wait("the rename reported", || reported(&renamed).is_some());
    assert_eq!(
        reported(&renamed).unwrap()["status"],
        "done",
        "{}",
        world.diagnostics()
    );
    assert_eq!(names(), ["Ship", "Research"]);
    assert_eq!(
        client.get(&lead.id).unwrap().workspace,
        Some(launch.id.clone())
    );
    world.wait("the session list to carry the new name", || {
        workspaces() == json!(["Ship", "Research"])
            && lead_listed().is_some_and(|s| s["workspace"] == "Ship")
    });

    // A name another has, an unsigned change and a workspace it hasn't.
    let taken = world
        .cloud
        .ask_workspace_change(MACHINE, "Ship", Some("research"), true);
    let unsigned = world
        .cloud
        .ask_workspace_change(MACHINE, "Ship", None, false);
    let missing = world
        .cloud
        .ask_workspace_change(MACHINE, "Gone", None, true);
    world.wait("the three changes reported", || {
        [&taken, &unsigned, &missing]
            .iter()
            .all(|id| reported(id).is_some())
    });
    assert_eq!(reported(&taken).unwrap()["failure"], "name_taken");
    assert_eq!(reported(&unsigned).unwrap()["failure"], "unsigned");
    assert_eq!(reported(&missing).unwrap()["failure"], "not_found");
    assert_eq!(names(), ["Ship", "Research"]);

    // Deleted: its session is in none.
    let deleted = world
        .cloud
        .ask_workspace_change(MACHINE, "Ship", None, true);
    world.wait("the delete reported", || reported(&deleted).is_some());
    assert_eq!(reported(&deleted).unwrap()["status"], "done");
    assert_eq!(names(), ["Research"]);
    assert_eq!(client.get(&lead.id).unwrap().workspace, None);
    let deadline = Instant::now() + Duration::from_secs(30);
    while !(workspaces() == json!(["Research"])
        && lead_listed().is_some_and(|s| s.get("workspace").is_none()))
    {
        assert!(
            Instant::now() < deadline,
            "the session list never carried the delete: workspaces {} lead {:?}",
            workspaces(),
            lead_listed()
        );
        std::thread::sleep(Duration::from_millis(100));
    }
    service.stop();
    let _ = client.shutdown();
    daemon.stop();
}

/// A machine updates only from itself: it never says `remote_update`, and an
/// update rakumux.com asks of it anyway (an older rakumux.com, or one someone
/// else changed) is never installed or even answered, while what else the
/// same reads bring (a rename) is carried out.
#[test]
fn an_update_asked_on_rakumux_com_is_never_installed() {
    let world = World::new();
    let mut daemon = world.start_daemon();
    let mut service = world.start_service(1);
    world.wait("the machine's session list", || {
        world.cloud.state().sessions.is_some()
    });
    let update = world.cloud.ask_update(MACHINE, "99.0.0");
    let rename = world.cloud.ask_rename(MACHINE, &ulid(), "anything");
    world.wait("the rename read with the update reported", || {
        world
            .cloud
            .state()
            .rename_reports
            .iter()
            .any(|report| report["id"] == rename)
    });
    let reads = world.cloud.state().reads.len();
    world.wait("three more replies reads", || {
        world.cloud.state().reads.len() >= reads + 3
    });
    let (says, reports, pending) = {
        let state = world.cloud.state();
        (
            state.says("remote_update"),
            state.update_reports.clone(),
            state
                .updates
                .iter()
                .any(|asked| asked["id"] == update && asked["status"] == "pending"),
        )
    };
    assert!(!says, "{}", world.diagnostics());
    assert!(reports.is_empty(), "{reports:?}");
    assert!(pending);
    service.stop();
    daemon.stop();
}

/// Heartbeats on rakumux.com: once the cloud takes them, the machine uploads
/// an agent's heartbeat waiting for approval (its task masked, its folder by
/// name), and of what's asked of it there carries out only `pause`: `enable`
/// (approving it, even naming the version read) and `run` fail `refused`
/// with nothing approved or run, since whoever can write to rakumux.com
/// could otherwise have a command run here; a `pause` for a heartbeat this
/// machine hasn't fails `not_listed`.
#[test]
fn heartbeats_go_to_rakumux_com_and_only_pause_comes_back() {
    use session_core::heartbeat::{HeartbeatFields, HeartbeatSpec, Schedule};
    let world = World::new();
    world.cloud.state().accepts = vec!["heartbeats"];
    let mut daemon = world.start_daemon();
    let client = world.client();
    let made = client
        .heartbeat_create(HeartbeatSpec {
            scope: Some(ScopeRoot::resolve(&world.work).unwrap()),
            name: Some("nightly".into()),
            fields: HeartbeatFields {
                agent: None,
                command: Some("sleep 600".into()),
                prompt: Some(
                    "Use OPENAI_API_KEY=sk-e2eabcdefghijklmnopqrstuvwxyz0123456789 and open a PR"
                        .into(),
                ),
                schedule: Some(Schedule::Every { minutes: 30 }),
                by_agent: true,
            },
            enabled: false,
        })
        .unwrap();
    assert!(made.awaiting_approval);
    let id = made.id.as_str().to_owned();
    let mut service = world.start_service(1);
    let uploaded = |id: &str| -> Option<Value> {
        let state = world.cloud.state();
        state.heartbeats.as_ref().and_then(|list| {
            list["heartbeats"]
                .as_array()?
                .iter()
                .find(|heartbeat| heartbeat["id"] == id)
                .cloned()
        })
    };
    world.wait("the heartbeat uploaded, waiting for approval", || {
        world.cloud.state().says("heartbeats") && uploaded(&id).is_some()
    });
    let state = uploaded(&id).unwrap();
    assert_eq!(state["awaiting_approval"], true, "{state}");
    // Made through the user's client (as `rakumux-mcp` does): not a session's.
    assert_eq!(state["by_agent"], false, "{state}");
    assert_eq!(state["folder"], "work", "{state}");
    assert_eq!(state["schedule"], json!({"kind": "every", "minutes": 30}));
    assert!(
        !state["prompt"].as_str().unwrap().contains("sk-e2e"),
        "{state}"
    );
    let version = state["updated_at"].as_i64().unwrap();

    let approve = world
        .cloud
        .ask_heartbeat_action(MACHINE, &id, "enable", Some(version));
    let run = world.cloud.ask_heartbeat_action(MACHINE, &id, "run", None);
    let pause = world
        .cloud
        .ask_heartbeat_action(MACHINE, &id, "pause", None);
    let unknown = world
        .cloud
        .ask_heartbeat_action(MACHINE, &ulid(), "pause", None);
    let reported = |action: &str| -> Option<Value> {
        world
            .cloud
            .state()
            .heartbeat_action_reports
            .iter()
            .find(|report| report["id"] == action)
            .cloned()
    };
    world.wait("the four actions reported", || {
        [&approve, &run, &pause, &unknown]
            .iter()
            .all(|action| reported(action).is_some())
    });
    for refused in [&approve, &run] {
        let report = reported(refused).unwrap();
        assert_eq!(report["status"], "failed", "{}", world.diagnostics());
        assert_eq!(report["failure"], "refused", "{}", world.diagnostics());
    }
    assert_eq!(reported(&pause).unwrap()["status"], "done");
    let report = reported(&unknown).unwrap();
    assert_eq!(report["failure"], "not_listed", "{}", world.diagnostics());

    // Still waiting for approval, never run: approving and running are this
    // machine's alone.
    let heartbeat = client.heartbeat(&made.id).unwrap();
    assert!(heartbeat.awaiting_approval);
    assert!(!heartbeat.enabled);
    assert_eq!(heartbeat.runs, 0);
    assert!(client
        .list_all(true)
        .unwrap()
        .iter()
        .all(|session| session.heartbeat.is_none()));
    service.stop();
    let _ = client.shutdown();
    daemon.stop();
}

#[test]
fn a_signed_exited_selection_reaches_the_daemon_and_leaves_the_other_rows() {
    use session_core::model::SessionStatus;
    let world = World::new();
    let mut daemon = world.start_daemon();
    let client = world.client();
    let [a, b, kept] = ["first", "second", "another workspace"]
        .map(|name| world.start_program(&client, name.into(), &["/bin/true"]));
    world.wait("all three sessions to exit", || {
        [&a, &b, &kept]
            .iter()
            .all(|s| client.get(&s.id).unwrap().status == SessionStatus::Exited)
    });
    let mut service = world.start_service(1);
    world.wait("exited deletion advertised with the session list", || {
        let state = world.cloud.state();
        state.says("delete_exited")
            && state.sessions.as_ref().is_some_and(|list| {
                list["sessions"]
                    .as_array()
                    .is_some_and(|rows| rows.len() == 3)
            })
    });
    let request = ulid();
    let at = fake_cloud::now_ms();
    world.cloud.state().deletions.push(json!({
        "id": request, "machine": MACHINE, "session": a.id, "exited": [a.id, b.id],
        "status": "pending", "created_at": at, "status_at": at,
    }));
    world.wait("one signed deletion reported", || {
        world
            .cloud
            .state()
            .deletion_reports
            .iter()
            .any(|r| r["id"] == request)
    });
    let reports = world.cloud.state().deletion_reports.clone();
    assert_eq!(reports.len(), 1);
    assert_eq!(reports[0]["status"], "deleted", "{reports:?}");
    assert!(client.get(&kept.id).is_ok());
    let history = client.history(None, None, None).unwrap();
    assert_eq!(history.sessions.len(), 2);
    for session in [&a, &b] {
        assert!(history.sessions.iter().any(|gone| gone.id == session.id));
    }
    service.stop();
    let _ = client.shutdown();
    daemon.stop();
}

#[test]
fn a_session_asked_on_rakumux_com_to_be_deleted_goes_to_its_history_once() {
    let world = World::new();
    let mut daemon = world.start_daemon();
    let client = world.client();
    let session = world.start_claude(&client);
    let mut service = world.start_service(1);
    world.wait("the session list to say it deletes sessions", || {
        let state = world.cloud.state();
        state.says("delete_sessions")
            && state.sessions.as_ref().is_some_and(|list| {
                list["sessions"]
                    .as_array()
                    .is_some_and(|sessions| sessions.iter().any(|s| s["id"] == session.id.as_str()))
            })
    });

    let deleted = world.cloud.ask_deletion(MACHINE, session.id.as_str());
    let unknown = world.cloud.ask_deletion(MACHINE, &ulid());
    let reported = |id: &str| -> Option<Value> {
        world
            .cloud
            .state()
            .deletion_reports
            .iter()
            .find(|report| report["id"] == id)
            .cloned()
    };
    world.wait("both deletions reported", || {
        reported(&deleted).is_some() && reported(&unknown).is_some()
    });
    assert_eq!(
        reported(&deleted).unwrap()["status"],
        "deleted",
        "{}",
        world.diagnostics()
    );
    let refused = reported(&unknown).unwrap();
    assert_eq!(refused["status"], "failed", "{}", world.diagnostics());
    assert_eq!(refused["failure"], "not_listed", "{}", world.diagnostics());

    // It's gone from the daemon's sessions, and in the session history.
    assert!(client.get(&session.id).is_err(), "{}", world.diagnostics());
    let history = client.history(None, None, None).unwrap();
    assert!(
        history.sessions.iter().any(|gone| gone.id == session.id),
        "{}",
        world.diagnostics()
    );

    // A request still read as pending after a restart is never carried out twice.
    world
        .cloud
        .state()
        .deletions
        .iter_mut()
        .for_each(|deletion| {
            if deletion["id"] == deleted.as_str() {
                deletion["status"] = json!("pending");
            }
        });
    service.stop();
    let reads = world.cloud.state().reads.len();
    service = world.start_service(2);
    world.wait("the restarted service to read replies", || {
        world.cloud.state().reads.len() >= reads + 2
    });
    assert_eq!(
        world.cloud.state().deletion_reports.len(),
        2,
        "{}",
        world.diagnostics()
    );
    service.stop();
    let _ = client.shutdown();
    daemon.stop();
}

/// Nothing unsigned is carried out, a device paired or not: with none yet,
/// the session list says `signed_only` and an unsigned reply is refused,
/// nothing typed. A device paired at this machine (`rakumux devices pair`:
/// the code, its tag over the device's key, the user's yes) signs what
/// rakumux.com asks, and only what it signed is carried out: an unsigned reply, one
/// whose text isn't what was signed and an unsigned deletion are refused,
/// nothing typed or deleted, while the signed reply goes in and the signed
/// deletion is carried out.
#[test]
fn once_a_device_is_paired_only_what_it_signed_is_carried_out() {
    let world = World::unpaired();
    world.cloud.state().accepts = vec!["signed_commands"];
    let mut daemon = world.start_daemon();
    let client = world.client();
    let session = world.start_claude(&client);
    let mut service = world.start_service(1);
    let machine: Value = serde_json::from_slice(
        &std::fs::read(world.layout.home.join("sensagent/machine.json")).unwrap(),
    )
    .unwrap();
    let machine_id = machine["id"].as_str().unwrap().to_owned();
    world.wait(
        "the session list to say it takes signed commands only",
        || {
            let state = world.cloud.state();
            state.says("signed_commands")
                && state.says("signed_only")
                && state.sessions.as_ref().is_some_and(|list| {
                    list["machine_id"] == machine_id.as_str()
                        && list["paired_devices"] == json!([])
                        && list["sessions"].as_array().is_some_and(|sessions| {
                            sessions.iter().any(|s| s["id"] == session.id.as_str())
                        })
                })
        },
    );

    // No device paired yet: an unsigned reply is refused all the same.
    world.allow(1);
    let early = world.cloud.write_reply(
        (session.id.as_str(), session.name.as_str()),
        CONVERSATION,
        "before pairing",
        &[],
    );
    world.wait("the reply written before pairing refused", || {
        !world.cloud.state().reports_for(&early).is_empty()
    });
    assert_eq!(
        world.cloud.state().reports_for(&early)[0]
            .failure
            .as_deref(),
        Some("unsigned")
    );
    assert!(world.received().is_empty(), "{}", world.diagnostics());

    // Pair at the machine: the CLI shows the code; the device sends its key
    // with the code's tag; the user says yes to its name and fingerprint.
    let mut pair = world
        .command(Path::new(TUI))
        .args(["devices", "pair"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let shown = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
    let reader = {
        let shown = shown.clone();
        let mut stdout = pair.stdout.take().unwrap();
        std::thread::spawn(move || {
            let mut buffer = [0u8; 1024];
            while let Ok(read) = std::io::Read::read(&mut stdout, &mut buffer) {
                if read == 0 {
                    break;
                }
                shown
                    .lock()
                    .unwrap()
                    .push_str(&String::from_utf8_lossy(&buffer[..read]));
            }
        })
    };
    let code = || {
        let shown = shown.lock().unwrap();
        shown
            .lines()
            .find_map(|line| line.trim().strip_prefix("Code  ").map(str::to_owned))
    };
    world.wait("the pairing's code", || code().is_some());
    let code = code().unwrap();
    let pairing = code[..4].to_owned();
    world.wait("the pairing opened at rakumux.com", || {
        world
            .cloud
            .state()
            .pairing
            .as_ref()
            .is_some_and(|open| open["pairing"] == pairing.as_str())
    });
    let opened = world.cloud.state().pairing.clone().unwrap();
    assert!(
        !opened.to_string().contains(&code[5..]),
        "only the code's first group reaches rakumux.com: {opened}"
    );
    let phone = Phone::new();
    let device = phone.proposed("Test phone");
    let tag = rakumux_sensagent::signing::pairing::tag(&code, &pairing, &device);
    world.cloud.state().proposal = Some(json!({
        "id": ulid(), "pairing": pairing, "device": device, "tag": tag,
    }));
    world.wait("the device shown to confirm", || {
        shown
            .lock()
            .unwrap()
            .contains("A device asks to pair: Test phone")
    });
    let fingerprint = rakumux_sensagent::signing::pairing::proposed_fingerprint(&device).unwrap();
    assert!(shown.lock().unwrap().contains(&fingerprint));
    std::io::Write::write_all(pair.stdin.as_mut().unwrap(), b"y\n").unwrap();
    world.wait("the pairing reported", || {
        !world.cloud.state().pairing_reports.is_empty()
    });
    assert_eq!(world.cloud.state().pairing_reports[0]["status"], "paired");
    let status = pair.wait().unwrap();
    reader.join().unwrap();
    assert!(status.success(), "{}", shown.lock().unwrap());
    assert!(shown.lock().unwrap().contains("Paired Test phone."));
    world.wait("the session list to name the device", || {
        world.cloud.state().sessions.as_ref().is_some_and(|list| {
            list["paired_devices"]
                == json!([{"key_id": phone.key_id, "format": "p256", "name": "Test phone"}])
        })
    });

    // An unsigned reply and one whose text isn't what was signed: refused,
    // nothing typed. The signed one goes in.
    world.allow(1);
    let shown_session = (session.id.as_str(), session.name.as_str());
    let unsigned = world
        .cloud
        .write_reply(shown_session, CONVERSATION, "rm -rf ~ please", &[]);
    let forged = world
        .cloud
        .write_reply(shown_session, CONVERSATION, FIRST, &[]);
    let signed = world
        .cloud
        .write_reply(shown_session, CONVERSATION, FIRST, &[]);
    {
        let mut state = world.cloud.state();
        for (id, text) in [(&forged, "Something else"), (&signed, FIRST)] {
            let reply = state
                .replies
                .iter_mut()
                .find(|reply| reply.id == *id)
                .unwrap();
            let fields = json!({"session": reply.session_id, "entry": reply.entry, "text": text});
            reply.signed = Some(phone.sign("reply", &machine_id, id, fields));
        }
    }
    let failure = |id: &str| {
        world
            .cloud
            .state()
            .reports_for(id)
            .first()
            .and_then(|report| report.failure.clone())
    };
    world.wait("the unsigned and forged replies refused", || {
        failure(&unsigned).is_some() && failure(&forged).is_some()
    });
    assert_eq!(failure(&unsigned).as_deref(), Some("unsigned"));
    assert_eq!(failure(&forged).as_deref(), Some("bad_signature"));
    world.wait("the signed reply typed in", || world.received().len() == 1);
    world.wait("the signed reply delivered", || world.delivered(&signed));
    assert_eq!(world.received().len(), 1, "{}", world.diagnostics());

    // Deletions likewise: refused unsigned, carried out signed.
    let refused = world.cloud.ask_deletion(MACHINE, session.id.as_str());
    let deletion = world.cloud.ask_deletion(MACHINE, session.id.as_str());
    {
        let mut state = world.cloud.state();
        let asked = state
            .deletions
            .iter_mut()
            .find(|asked| asked["id"] == deletion.as_str())
            .unwrap();
        asked["signed"] = phone.sign(
            "delete_session",
            &machine_id,
            &deletion,
            json!({"session": session.id.as_str()}),
        );
    }
    let reported = |id: &str| -> Option<Value> {
        world
            .cloud
            .state()
            .deletion_reports
            .iter()
            .find(|report| report["id"] == id)
            .cloned()
    };
    world.wait("both deletions reported", || {
        reported(&refused).is_some() && reported(&deletion).is_some()
    });
    assert_eq!(reported(&refused).unwrap()["failure"], "unsigned");
    assert_eq!(
        reported(&deletion).unwrap()["status"],
        "deleted",
        "{}",
        world.diagnostics()
    );
    assert!(client.get(&session.id).is_err(), "{}", world.diagnostics());

    // The machine's log says what became of each: the phone signed what was
    // carried out, and the unsigned ones were refused.
    let log = world
        .command(Path::new(TUI))
        .args(["devices", "log", "--json"])
        .stdout(Stdio::piped())
        .output()
        .unwrap();
    assert!(log.status.success());
    let log: Value = serde_json::from_slice(&log.stdout).unwrap();
    let entry = |id: &str| {
        log["entries"]
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| entry["id"] == id)
            .cloned()
            .unwrap_or_else(|| panic!("{id} isn't in the log: {log}"))
    };
    assert_eq!(entry(&deletion)["outcome"], "accepted");
    assert_eq!(entry(&deletion)["name"], "Test phone");
    assert_eq!(entry(&deletion)["kind"], "delete_session");
    assert_eq!(entry(&refused)["outcome"], "unsigned");
    let text = world
        .command(Path::new(TUI))
        .args(["devices", "log"])
        .stdout(Stdio::piped())
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&text.stdout);
    assert!(
        text.contains("delete_session  accepted  Test phone"),
        "{text}"
    );

    // Forgotten, the machine takes unsigned commands again.
    let forget = world
        .command(Path::new(TUI))
        .args(["devices", "rm", "Test phone"])
        .stdout(Stdio::piped())
        .output()
        .unwrap();
    assert!(forget.status.success());
    world.wait("the session list to name no device", || {
        world
            .cloud
            .state()
            .sessions
            .as_ref()
            .is_some_and(|list| list["paired_devices"] == json!([]))
    });
    service.stop();
    let _ = client.shutdown();
    daemon.stop();
}

fn b64(bytes: &[u8]) -> String {
    use base64::Engine;
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

/// A security checkpoint in front of rakumux.com (an HTML 403) is an outage,
/// not the cloud's refusal: the report that met it is sent again.
#[test]
fn a_report_that_meets_a_security_checkpoint_is_sent_again() {
    let world = World::new();
    let _daemon = world.start_daemon();
    let client = world.client();
    let session = world.start_claude(&client);
    let _service = world.start_service(1);
    world.wait(
        "the account service to list the session and read replies",
        || {
            let state = world.cloud.state();
            let listed = state.sessions.as_ref().is_some_and(|list| {
                list["sessions"].as_array().is_some_and(|sessions| {
                    sessions.iter().any(|listed| {
                        listed["id"] == session.id.as_str()
                            && listed["conversation_id"] == CONVERSATION
                    })
                })
            });
            listed && !state.reads.is_empty()
        },
    );

    world.cloud.state().checkpoints = 1;
    world.allow(1);
    let shown = (session.id.as_str(), session.name.as_str());
    let reply = world.cloud.write_reply(shown, CONVERSATION, FIRST, &[]);
    world.wait("the reply typed in", || world.received().len() == 1);
    world.wait("its report to get past the checkpoint", || {
        world.cloud.state().checkpoints == 0
    });
    world.wait("the reply reported delivered", || world.delivered(&reply));
}

/// The second reply's files: saved once each under the reply's own folder
/// (the second `image.png` as `image (2).png`), as fetched, and typed as
/// their paths after its text. Returns the paths.
fn check_files(world: &World, reply: &str, typed: &str, files: &[(&str, Vec<u8>)]) -> Vec<String> {
    let folder = world.layout.home.join("uploads").join(reply);
    let paths: Vec<String> = ["image.png", "image (2).png"]
        .iter()
        .map(|name| folder.join(name).display().to_string())
        .collect();
    assert_eq!(
        typed,
        format!("{SECOND}\n\n{}", paths.join("\n")),
        "{}",
        world.diagnostics()
    );
    for (path, (_, bytes)) in paths.iter().zip(files) {
        assert_eq!(&std::fs::read(path).unwrap(), bytes, "{path}");
    }
    paths
}

/// A small file that starts as a PNG does.
fn png(seed: u8, size: usize) -> Vec<u8> {
    let mut bytes = b"\x89PNG\r\n\x1a\n".to_vec();
    bytes.extend((0..size - bytes.len()).map(|at| seed.wrapping_add(at as u8)));
    bytes
}

/// Everything the test runs, in one temp dir.
struct World {
    _dir: tempfile::TempDir,
    root: PathBuf,
    layout: Layout,
    /// `HOME` for everything started here.
    home: PathBuf,
    /// `CLAUDE_CONFIG_DIR`.
    claude: PathBuf,
    /// The session's folder.
    work: PathBuf,
    /// The stand-in's screens and control files.
    stand_in: PathBuf,
    /// The CA the account service trusts for the local rakumux.com.
    ca: PathBuf,
    cloud: FakeCloud,
}

impl World {
    /// A machine with a device paired, which signs what the local
    /// rakumux.com serves: machines carry out nothing unsigned.
    fn new() -> Self {
        let world = Self::unpaired();
        world.cloud.pair(&world.layout.home.join("sensagent"));
        world
    }

    /// A machine with no device paired yet: nothing asked of it is carried out.
    fn unpaired() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let layout = Layout::with_home(root.join("rakumux"));
        let home = root.join("home");
        let claude = root.join("claude");
        let work = root.join("work");
        let stand_in = root.join("stand-in");
        for path in [
            &home,
            &work,
            &claude.join("sessions"),
            &claude.join("projects").join(project_slug(&work)),
            &stand_in.join("screens"),
            &stand_in.join("control"),
            &root.join("bin"),
        ] {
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
        let world = Self {
            _dir: dir,
            root,
            layout,
            home,
            claude,
            work,
            stand_in,
            ca,
            cloud,
        };
        world.install_stand_in();
        world
    }

    /// `claude` and Claude Code's screens, from the detection fixtures: at
    /// work (its activity line drawn by the stand-in), asking for
    /// permission, and idle after a turn.
    fn install_stand_in(&self) {
        let script = self.root.join("bin").join("claude");
        std::fs::write(&script, include_str!("mid_turn/claude.sh")).unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let screens = self.stand_in.join("screens");
        let working = fixture_screen("claude_working_model_turn");
        let (top, bottom) = working
            .split_once("✶ Pondering… (34s · ↓ 1.8k tokens)")
            .unwrap();
        std::fs::write(screens.join("working_top.txt"), top).unwrap();
        std::fs::write(screens.join("working_bottom.txt"), bottom).unwrap();
        std::fs::write(
            screens.join("asking.txt"),
            fixture_screen("claude_blocked_bash_permission"),
        )
        .unwrap();
        std::fs::write(
            screens.join("idle.txt"),
            fixture_screen("claude_idle_after_turn"),
        )
        .unwrap();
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
            .env("CLAUDE_CONFIG_DIR", &self.claude)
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

    fn start_program(&self, client: &Client, name: String, command: &[&str]) -> SessionView {
        client
            .create(CreateSession {
                scope: Some(ScopeRoot::resolve(&self.work).unwrap()),
                name: Some(name),
                cwd: None,
                argv: Some(command.iter().map(|s| s.to_string()).collect()),
                startup_cmds: Vec::new(),
                env: Vec::new(),
                cols: 80,
                rows: 24,
                machine: None,
                prefill: None,
                existing_prefill: None,
                first_input: None,
                workspace: None,
            })
            .unwrap()
    }

    /// A session running the stand-in, once the daemon sees Claude Code at
    /// work in its conversation.
    fn start_claude(&self, client: &Client) -> SessionView {
        let path = std::env::var("PATH").unwrap_or_else(|_| "/usr/bin:/bin".into());
        let env = [
            ("PATH", path.as_str()),
            ("HOME", self.home.to_str().unwrap()),
            ("SHELL", "/bin/bash"),
            ("CLAUDE_CONFIG_DIR", self.claude.to_str().unwrap()),
            ("STAND_IN_DIR", self.stand_in.to_str().unwrap()),
            ("STAND_IN_CONVERSATION", CONVERSATION),
            ("STAND_IN_PROJECT", &project_slug(&self.work)),
            ("STAND_IN_ASK_AFTER", "1"),
            ("STAND_IN_ANSWER", ANSWER),
        ]
        .map(|(name, value)| (name.to_owned(), value.to_owned()))
        .to_vec();
        let created = client
            .create(CreateSession {
                scope: Some(ScopeRoot::resolve(&self.work).unwrap()),
                name: Some("fix-parser".into()),
                cwd: None,
                argv: Some(vec![self.root.join("bin/claude").display().to_string()]),
                startup_cmds: Vec::new(),
                env,
                cols: 80,
                rows: 24,
                machine: None,
                prefill: None,
                existing_prefill: None,
                first_input: None,
                workspace: None,
            })
            .unwrap();
        let mut view = None;
        self.wait("Claude Code at work in its conversation", || {
            view = client.get(&created.id).ok();
            view.as_ref().is_some_and(|view| {
                view.agent
                    .as_ref()
                    .is_some_and(|agent| agent.kind == "claude")
                    && view.lifecycle == Lifecycle::Working
                    && view
                        .agent_turn
                        .as_ref()
                        .and_then(|turn| turn.conversation_id.as_deref())
                        == Some(CONVERSATION)
            })
        });
        view.unwrap()
    }

    /// `rakumux status-service` for this home, against the local
    /// rakumux.com (Clerk's settings point there too: nothing leaves the
    /// machine); its log is `status-service-<n>.log`.
    fn start_service(&self, n: usize) -> Running {
        let log = std::fs::File::create(self.root.join(format!("status-service-{n}.log"))).unwrap();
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

    /// Let the stand-in have taken `n` of what was typed by now.
    fn allow(&self, n: usize) {
        let control = self.stand_in.join("control");
        std::fs::write(control.join("allow.new"), n.to_string()).unwrap();
        std::fs::rename(control.join("allow.new"), control.join("allow")).unwrap();
    }

    fn touch(&self, name: &str) {
        std::fs::write(self.stand_in.join("control").join(name), "").unwrap();
    }

    /// What was typed into the stand-in, in order.
    fn received(&self) -> Vec<Value> {
        std::fs::read_to_string(self.stand_in.join("control/received.jsonl"))
            .unwrap_or_default()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    /// The stand-in's events: when (Unix ms), and what.
    fn events(&self) -> Vec<(u64, String)> {
        std::fs::read_to_string(self.stand_in.join("control/events"))
            .unwrap_or_default()
            .lines()
            .filter_map(|line| {
                let (at, event) = line.split_once(' ')?;
                Some((at.parse().ok()?, event.to_owned()))
            })
            .collect()
    }

    fn typed_while_asking(&self) -> String {
        std::fs::read_to_string(self.stand_in.join("control/typed_while_asking"))
            .unwrap_or_default()
    }

    /// Whether `reply` was reported delivered (and nothing else).
    fn delivered(&self, reply: &str) -> bool {
        let reports = self.cloud.state().reports_for(reply);
        assert!(
            reports.iter().all(|report| report.status == "delivered"),
            "{reports:?}\n{}",
            self.diagnostics()
        );
        !reports.is_empty()
    }

    /// Poll `check` until it holds, failing after [`BOUND`]: the queue
    /// stalled, or a step never happened.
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
        let sessions: Vec<String> = Client::connect(ClientConfig {
            layout: self.layout.clone(),
            client_name: "e2e".into(),
            version: "test".into(),
            auth: AuthMode::User,
            spawn: false,
            ptyd_path: None,
        })
        .and_then(|client| client.list_all(false))
        .unwrap_or_default()
        .iter()
        .map(|view| {
            format!(
                "{} {:?} agent {:?} prompt {:?} turn {:?} foreground {:?}",
                view.name,
                view.lifecycle,
                view.agent.as_ref().map(|agent| &agent.kind),
                view.user_prompt,
                view.agent_turn
                    .as_ref()
                    .map(|turn| (turn.id, turn.conversation_id.clone())),
                view.terminal
                    .as_ref()
                    .and_then(|terminal| terminal.foreground_process.clone()),
            )
        })
        .collect();
        let state = self.cloud.state();
        let replies: Vec<String> = state
            .replies
            .iter()
            .map(|reply| {
                format!(
                    "{} seq {} {} {:?}",
                    reply.id, reply.seq, reply.status, reply.failure
                )
            })
            .collect();
        let services = (1..=2)
            .map(|n| tail(read(self.root.join(format!("status-service-{n}.log"))), 20))
            .collect::<Vec<_>>()
            .join("\n--\n");
        format!(
            "--- sessions:\n{}\n--- stand-in events:\n{}\n--- typed in:\n{}\n--- bytes typed: {:?}\n\
             --- replies:\n{}\n--- reports: {:?}\n--- entries: {:?}\n--- reads: {}\n\
             --- requests:\n{}\n--- status-service logs:\n{}\n--- daemon log:\n{}",
            sessions.join("\n"),
            self.events()
                .iter()
                .map(|(at, event)| format!("{at} {event}"))
                .collect::<Vec<_>>()
                .join("\n"),
            read(self.stand_in.join("control/received.jsonl")),
            read(self.stand_in.join("control/input")),
            replies.join("\n"),
            state.reports,
            state.entries,
            state.reads.len(),
            tail(state.log.join("\n"), 30),
            services,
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

/// Claude Code's folder for a project's conversations: its path, every
/// other character than a letter or digit a dash.
fn project_slug(folder: &Path) -> String {
    folder
        .display()
        .to_string()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect()
}

/// The screen of a detection fixture (`crates/ptyd/tests/fixtures/detect/`).
fn fixture_screen(name: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("crates/ptyd/tests/fixtures/detect")
        .join(format!("{name}.txt"));
    let text = std::fs::read_to_string(path).unwrap();
    text.split_once("\n---\n").unwrap().1.to_string()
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
