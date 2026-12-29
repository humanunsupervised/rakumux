use super::*;
use session_core::activity::AgentActivity;
use session_core::model::{AgentInfo, AgentTurn, GitInfo};

use crate::source::fake::live_view;

const NOW: Duration = Duration::from_secs(100);
const WALL: i64 = 1_761_220_000_000;
const CHAT: &str = "5f1c2a90-3b7e-4d1a-9c2e-6a8b0d4f1e23";

fn view(id: &str) -> SessionView {
    let mut view = live_view(&SessionId::from_string(id), "/home/me/rakumux", 1);
    view.name = format!("session {id}");
    view.last_active_at = 1_761_219_990;
    view
}

fn agent(mut view: SessionView) -> SessionView {
    view.agent = Some(AgentInfo {
        kind: "claude".into(),
        agent_session_id: None,
        agent_session_path: None,
    });
    view.agent_turn = Some(AgentTurn {
        id: 1,
        messages: 2,
        conversation_id: Some(CHAT.into()),
    });
    view.git = Some(GitInfo {
        branch: Some("web-session".into()),
        ..Default::default()
    });
    view
}

/// rakumux.com's answer to an upload: it holds one session, and takes
/// places when `places`.
fn stored(places: bool) -> wire::SessionsStored {
    wire::SessionsStored {
        stored: 1,
        places,
        subagents: false,
        output: false,
        choices: false,
        models: false,
        answered_questions: false,
        reasoning: false,
        heartbeats: false,
        run_sessions: false,
        signed_commands: false,
        phone_terminal: false,
        workspaces: false,
    }
}

fn on(views: &[SessionView]) -> SessionSync {
    let mut sessions = SessionSync::new("studio".into(), true);
    sessions.set_enabled(true, NOW);
    sessions.connected(views);
    sessions
}

fn body(request: Option<FeedRequest>) -> serde_json::Value {
    match request {
        Some(FeedRequest::Sessions { body }) => serde_json::from_slice(&body).unwrap(),
        other => panic!("expected a session list, got {other:?}"),
    }
}

#[test]
fn the_list_says_what_the_tuis_status_and_folders_tabs_group_by() {
    let mut working = agent(view("01K89ZQ4D2F6H8J0K2M4N6P8R0"));
    working.pinned = true;
    working.agent_output = Some(
        "Bash: \u{1b}[1mexport OPENAI_API_KEY=sk-proj-abcdefghijklmnopqrstuvwxyz0123456789\u{1b}[0m\n  && cargo test"
            .into(),
    );
    working.activity = Some(AgentActivity {
        phase: ActivityPhase::WaitingForResponse,
        active_subagents: 0,
        updated_at: 1,
    });
    let mut private = view("01K89ZQ4D2F6H8J0K2M4N6P8R1");
    private.private = true;
    let mut dead = view("01K89ZQ4D2F6H8J0K2M4N6P8R2");
    dead.status = SessionStatus::Dead;
    let mut exited = view("01K89ZQ4D2F6H8J0K2M4N6P8R3");
    exited.status = SessionStatus::Exited;
    exited.lifecycle = Lifecycle::None;
    exited.last_active_at = 1_761_210_000;
    exited.agent_output = Some("Read src/main.rs".into());
    let mut long = agent(view("01K89ZQ4D2F6H8J0K2M4N6P8R4"));
    long.last_active_at = 1_761_200_000;
    long.agent_output = Some("thinking ".repeat(60));
    let mut sessions = on(&[working, private, dead, exited, long]);
    let upload = body(sessions.next_request(NOW, WALL));
    assert_eq!(upload["machine"], "studio");
    assert_eq!(upload["at"], WALL);
    let listed = upload["sessions"].as_array().unwrap();
    assert_eq!(listed.len(), 3, "private and dead sessions aren't listed");
    assert_eq!(
        listed[0],
        serde_json::json!({
            "id": "01K89ZQ4D2F6H8J0K2M4N6P8R0", "name": "session 01K89ZQ4D2F6H8J0K2M4N6P8R0",
            "folder": "rakumux", "branch": "web-session", "agent": "claude-code",
            "status": "live", "lifecycle": "working", "phase": "waiting_for_response",
            "conversation_id": CHAT, "pinned": true, "last_active_at": 1_761_219_990_000_i64
        })
    );
    assert_eq!(listed[1]["status"], "exited");
    assert_eq!(listed[1]["lifecycle"], "none");
    assert!(listed[1].get("agent").is_none());

    // Agents' latest steps go once rakumux.com says it takes them: one line,
    // escapes gone and keys masked, cut to 300 characters; never an ended
    // session's.
    sessions.done(
        true,
        Ok(wire::SessionsStored {
            output: true,
            choices: false,
            models: false,
            reasoning: false,
            heartbeats: false,
            run_sessions: false,
            signed_commands: false,
            phone_terminal: false,
            ..stored(false)
        }),
        NOW,
    );
    let upload = body(sessions.next_request(NOW + SETTLE, WALL));
    let listed = upload["sessions"].as_array().unwrap();
    // The key's assignment masked as chat text masks it.
    assert_eq!(listed[0]["output"], "Bash: export [REDACTED] && cargo test");
    assert!(listed[1].get("output").is_none(), "{upload}");
    let cut = listed[2]["output"].as_str().unwrap();
    assert_eq!(cut.chars().count(), 300);
    assert!(cut.ends_with('…'), "{cut}");
}

#[test]
fn another_machines_sessions_are_left_to_that_machine() {
    let mine = agent(view("01K89ZQ4D2F6H8J0K2M4N6P8R0"));
    let mut elsewhere = agent(view("01K89ZQ4D2F6H8J0K2M4N6P8R1"));
    elsewhere.machine = Some(session_core::model::MachineRef {
        id: session_core::ids::MachineId::from_string("m"),
        name: "my-sprite".into(),
        scope: "/home/sprite/rakumux".into(),
    });
    let mut sessions = on(&[mine, elsewhere]);
    let upload = body(sessions.next_request(NOW, WALL));
    let listed = upload["sessions"].as_array().unwrap();
    assert_eq!(listed.len(), 1, "{listed:?}");
    assert_eq!(listed[0]["id"], "01K89ZQ4D2F6H8J0K2M4N6P8R0");
}

#[test]
fn a_changed_list_goes_once_settled_and_an_unchanged_one_every_minute() {
    let mut sessions = on(&[view("01K89ZQ4D2F6H8J0K2M4N6P8R0")]);
    assert!(sessions.next_request(NOW, WALL).is_some());
    assert!(sessions.next_request(NOW, WALL).is_none(), "one at a time");
    sessions.done(true, Ok(stored(false)), NOW);
    assert!(sessions
        .next_request(NOW + Duration::from_secs(1), WALL)
        .is_none());

    // A change waits for the list to settle.
    let mut done = view("01K89ZQ4D2F6H8J0K2M4N6P8R0");
    done.lifecycle = Lifecycle::Done;
    sessions.observe(&done);
    assert!(sessions
        .next_request(NOW + Duration::from_secs(2), WALL)
        .is_none());
    let changed = body(sessions.next_request(NOW + SETTLE, WALL));
    assert_eq!(changed["sessions"][0]["lifecycle"], "done");
    sessions.done(true, Ok(stored(false)), NOW + SETTLE);

    // Unchanged: nothing until the heartbeat.
    let later = NOW + SETTLE;
    assert!(sessions
        .next_request(later + Duration::from_secs(30), WALL)
        .is_none());
    assert!(sessions.next_request(later + HEARTBEAT, WALL).is_some());
    sessions.done(true, Ok(stored(false)), later + HEARTBEAT);

    // A session that goes is left out of the next list.
    sessions.forget(&SessionId::from_string("01K89ZQ4D2F6H8J0K2M4N6P8R0"));
    let gone = body(sessions.next_request(later + HEARTBEAT + SETTLE, WALL));
    assert_eq!(gone["sessions"], serde_json::json!([]));
}

#[test]
fn failures_back_off_and_the_switch_turning_on_again_sends_at_once() {
    let mut sessions = on(&[view("01K89ZQ4D2F6H8J0K2M4N6P8R0")]);
    assert!(sessions.next_request(NOW, WALL).is_some());
    sessions.done(true, Err(FeedFailure::Unavailable(None)), NOW);
    assert!(sessions
        .next_request(NOW + Duration::from_secs(4), WALL)
        .is_none());
    assert!(sessions.next_request(NOW + RETRY_MIN, WALL).is_some());
    // An answer for an account signed out meanwhile changes nothing.
    sessions.done(false, Ok(stored(false)), NOW + RETRY_MIN);
    sessions.set_enabled(false, NOW + RETRY_MIN);
    assert!(sessions.next_request(NOW + HEARTBEAT * 2, WALL).is_none());
    sessions.set_enabled(true, NOW + HEARTBEAT * 2);
    assert!(sessions.next_request(NOW + HEARTBEAT * 2, WALL).is_some());
}

#[test]
fn rakumux_com_says_how_many_it_holds() {
    let reply = |status: u16, body: &str| crate::cloud::FeedHttpReply {
        status,
        retry_after: None,
        body: body.as_bytes().to_vec(),
    };
    assert_eq!(
        wire::sessions_stored(&reply(200, r#"{"version":1,"stored":2}"#)),
        Ok(wire::SessionsStored {
            stored: 2,
            places: false,
            subagents: false,
            output: false,
            choices: false,
            models: false,
            answered_questions: false,
            reasoning: false,
            heartbeats: false,
            run_sessions: false,
            signed_commands: false,
            phone_terminal: false,
            workspaces: false,
        })
    );
    // A cloud that takes places says so; names it doesn't know are ignored.
    assert_eq!(
        wire::sessions_stored(&reply(
            200,
            r#"{"version":1,"stored":2,"accepts":["later","places"]}"#
        )),
        Ok(wire::SessionsStored {
            stored: 2,
            places: true,
            subagents: false,
            output: false,
            choices: false,
            models: false,
            answered_questions: false,
            reasoning: false,
            heartbeats: false,
            run_sessions: false,
            signed_commands: false,
            phone_terminal: false,
            workspaces: false,
        })
    );
    // One that takes subagents' messages in chats says that too.
    assert_eq!(
        wire::sessions_stored(&reply(
            200,
            r#"{"version":1,"stored":2,"accepts":["places","subagents"]}"#
        )),
        Ok(wire::SessionsStored {
            stored: 2,
            places: true,
            subagents: true,
            output: false,
            choices: false,
            models: false,
            answered_questions: false,
            reasoning: false,
            heartbeats: false,
            run_sessions: false,
            signed_commands: false,
            phone_terminal: false,
            workspaces: false,
        })
    );
    // And one that takes agents' latest steps.
    assert_eq!(
        wire::sessions_stored(&reply(
            200,
            r#"{"version":1,"stored":2,"accepts":["places","subagents","output"]}"#
        )),
        Ok(wire::SessionsStored {
            stored: 2,
            places: true,
            subagents: true,
            output: true,
            choices: false,
            models: false,
            answered_questions: false,
            reasoning: false,
            heartbeats: false,
            run_sessions: false,
            signed_commands: false,
            phone_terminal: false,
            workspaces: false,
        })
    );
    assert_eq!(
        wire::sessions_stored(&reply(200, r#"{"version":1,"stored":201}"#)),
        Err(FeedFailure::Invalid)
    );
    assert_eq!(
        wire::sessions_stored(&reply(
            403,
            r#"{"error":{"code":"forbidden","message":"x"}}"#
        )),
        Err(FeedFailure::Off)
    );
}

#[test]
fn sessions_without_a_named_agent_say_the_program_the_app_tab_files_them_under() {
    let running = |id: &str, program: &str| {
        let mut view = view(id);
        if let Some(terminal) = view.terminal.as_mut() {
            terminal.foreground_process = Some(program.into());
        }
        view
    };
    let node = running("01K89ZQ4D2F6H8J0K2M4N6P8R0", "node");
    let shell = running("01K89ZQ4D2F6H8J0K2M4N6P8R1", "zsh");
    let mut launched = running("01K89ZQ4D2F6H8J0K2M4N6P8R2", "node");
    launched.status = SessionStatus::Exited;
    launched.launch.argv = Some(vec!["/usr/local/bin/HTOP".into(), "-d".into(), "10".into()]);
    let mut other_agent = running("01K89ZQ4D2F6H8J0K2M4N6P8R3", "node");
    other_agent.agent = Some(AgentInfo {
        kind: "gemini".into(),
        agent_session_id: None,
        agent_session_path: None,
    });
    let named = agent(running("01K89ZQ4D2F6H8J0K2M4N6P8R4", "node"));
    let mut cursor = running("01K89ZQ4D2F6H8J0K2M4N6P8R5", "MainThread");
    cursor.agent = Some(AgentInfo {
        kind: "cursor-agent".into(),
        agent_session_id: None,
        agent_session_path: None,
    });
    let mut sessions = on(&[node, shell, launched, other_agent, named, cursor]);
    let upload = body(sessions.next_request(NOW, WALL));
    let field = |id: &str, name: &str| {
        upload["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .find(|session| session["id"] == id)
            .unwrap()
            .get(name)
            .cloned()
    };
    let program = |id: &str| field(id, "program");
    // Its foreground program while it runs; a shell is no program.
    assert_eq!(program("01K89ZQ4D2F6H8J0K2M4N6P8R0"), Some("node".into()));
    assert_eq!(program("01K89ZQ4D2F6H8J0K2M4N6P8R1"), None);
    // Ended: the program it started with, its name only, in lowercase.
    assert_eq!(program("01K89ZQ4D2F6H8J0K2M4N6P8R2"), Some("htop".into()));
    // An agent the contract doesn't name is its program; a named one is the agent.
    assert_eq!(program("01K89ZQ4D2F6H8J0K2M4N6P8R3"), Some("gemini".into()));
    assert_eq!(field("01K89ZQ4D2F6H8J0K2M4N6P8R3", "agent"), None);
    assert_eq!(program("01K89ZQ4D2F6H8J0K2M4N6P8R4"), None);
    assert_eq!(
        field("01K89ZQ4D2F6H8J0K2M4N6P8R5", "agent"),
        Some("cursor-agent".into())
    );
    assert_eq!(program("01K89ZQ4D2F6H8J0K2M4N6P8R5"), None);
}

/// `view` changed files in its folder, a worktree in it and two
/// repositories elsewhere, one at a detached HEAD (`branch` `None`), most
/// recent first, and in `extra` more worktrees in its folder.
fn worked(mut view: SessionView, extra: usize) -> SessionView {
    let place = |path: &str, branch: Option<&str>, worktree: Option<&str>, at: i64| {
        session_core::model::SessionPlace {
            path: path.into(),
            git: Some(GitInfo {
                repo_root: path.into(),
                branch: branch.map(String::from),
                detached_at: branch.is_none().then(|| "1a2b3c4".into()),
                worktree: worktree.map(String::from),
                repo: Some("rakumux".into()),
                origin: None,
            }),
            last_at: at,
            edited: true,
        }
    };
    view.places = vec![
        place(
            "/home/me/rakumux/worktrees/fix",
            Some("fix"),
            Some("fix"),
            1_761_219_990,
        ),
        place("/home/me/rakumux", Some("main"), None, 1_761_219_000),
        place(
            "/home/me/repos/rakumux-cloud",
            Some("main"),
            None,
            1_761_218_001,
        ),
        place("/home/me/repos/logo", None, None, 1_761_210_000),
    ];
    view.places.extend((0..extra).map(|n| {
        let path = format!("/home/me/rakumux/p{n}");
        place(&path, Some("main"), Some(&format!("p{n}")), 1_761_200_000)
    }));
    view
}

#[test]
fn places_go_as_names_only_once_rakumux_com_takes_them() {
    let id = "01K89ZQ4D2F6H8J0K2M4N6P8R0";
    let mut sessions = on(&[worked(agent(view(id)), 6)]);
    // A cloud that hasn't said it takes them gets none.
    let first = body(sessions.next_request(NOW, WALL));
    assert!(first["sessions"][0].get("places").is_none(), "{first}");
    sessions.done(true, Ok(stored(true)), NOW);
    // Once it has, the list changed: the 8 most recent go, as names.
    let upload = body(sessions.next_request(NOW + SETTLE, WALL));
    let places = upload["sessions"][0]["places"].as_array().unwrap();
    assert_eq!(places.len(), 8);
    assert_eq!(
        places[..4],
        [
            serde_json::json!({"name": "worktrees/fix", "inside": true, "branch": "fix",
                "worktree": "fix", "edited": true, "last_at": 1_761_219_990_000_i64}),
            serde_json::json!({"name": ".", "inside": true, "branch": "main",
                "edited": true, "last_at": 1_761_219_000_000_i64}),
            serde_json::json!({"name": "rakumux-cloud", "inside": false, "branch": "main",
                "edited": true, "last_at": 1_761_218_001_000_i64}),
            serde_json::json!({"name": "logo", "inside": false, "edited": true,
                "last_at": 1_761_210_000_000_i64}),
        ]
    );
    assert!(!upload.to_string().contains("/home/me"), "{upload}");
    // Nor their repositories' names, which the contract doesn't take yet.
    assert!(!upload.to_string().contains("\"repo\""), "{upload}");
    // A cloud that stops taking them gets none again.
    sessions.done(true, Ok(stored(false)), NOW + SETTLE);
    let upload = body(sessions.next_request(NOW + SETTLE * 2, WALL));
    assert!(upload["sessions"][0].get("places").is_none(), "{upload}");
}

#[test]
fn an_overfull_list_keeps_pins_and_live_sessions_ahead_of_recent_exits() {
    let mut views: Vec<_> = (0..MAX_SESSIONS + 5)
        .map(|n| {
            let mut session = view(&format!("01K89ZQ4D2F6H8J0K2M4N{n:05}"));
            session.last_active_at += n as i64;
            session.pinned = n < 4;
            if n == 0 || n >= 5 {
                session.status = SessionStatus::Exited;
                session.lifecycle = Lifecycle::None;
                session.terminal = None;
            }
            session
        })
        .collect();
    let mut sync = on(&views);
    let first = body(sync.next_request(NOW, WALL));
    let list = first["sessions"].as_array().unwrap();
    assert_eq!(list.len(), MAX_SESSIONS);
    assert!(list.windows(2).all(|pair| {
        pair[0]["last_active_at"].as_i64().unwrap() > pair[1]["last_active_at"].as_i64().unwrap()
    }));
    assert_eq!(list.iter().filter(|s| s["pinned"] == true).count(), 4);
    assert_eq!(list.iter().filter(|s| s["status"] == "live").count(), 4);
    for (i, view) in views.iter().enumerate() {
        let included = list.iter().any(|s| s["id"] == view.id.as_str());
        assert_eq!(included, !(5..10).contains(&i), "session {i}");
    }

    // Changing a pin without opening the session must change the next upload.
    sync.done(true, Ok(stored(false)), NOW);
    views[0].pinned = false;
    views[5].pinned = true;
    sync.observe(&views[0]);
    sync.observe(&views[5]);
    let next = body(sync.next_request(NOW + SETTLE, WALL));
    let list = next["sessions"].as_array().unwrap();
    assert_eq!(list.len(), MAX_SESSIONS);
    assert!(!list.iter().any(|s| s["id"] == views[0].id.as_str()));
    assert!(list
        .iter()
        .any(|s| s["id"] == views[5].id.as_str() && s["pinned"] == true));
}

#[test]
fn a_list_too_large_with_its_places_goes_without_them_once() {
    let views: Vec<SessionView> = (0..MAX_SESSIONS)
        .map(|n| {
            let mut session = worked(agent(view(&format!("01K89ZQ4D2F6H8J0K2M4N{n:05}"))), 4);
            session.name = "n".repeat(64);
            for place in &mut session.places {
                place.path = place.path.join("a-rather-long-folder-name-".repeat(8));
            }
            session
        })
        .collect();
    let mut sessions = on(&views);
    body(sessions.next_request(NOW, WALL));
    sessions.done(true, Ok(stored(true)), NOW);
    let request = sessions.next_request(NOW + SETTLE, WALL);
    let Some(FeedRequest::Sessions { body: bytes }) = &request else {
        panic!("expected a session list, got {request:?}");
    };
    assert!(bytes.len() <= MAX_BODY_BYTES, "{}", bytes.len());
    let upload = body(request);
    assert_eq!(upload["sessions"].as_array().unwrap().len(), MAX_SESSIONS);
    assert!(upload["sessions"][0].get("places").is_none());
    // Sent as it is, it isn't sent again until it changes.
    sessions.done(true, Ok(stored(true)), NOW + SETTLE);
    assert!(sessions.next_request(NOW + SETTLE * 2, WALL).is_none());
}

#[test]
fn the_list_says_this_machine_takes_replies_with_files_when_it_saves_them() {
    let mut sessions = on(&[view("01K89ZQ4D2F6H8J0K2M4N6P8R0")]);
    let upload = body(sessions.next_request(NOW, WALL));
    assert_eq!(
        upload["capabilities"],
        serde_json::json!(["reply_attachments"])
    );

    let mut sessions = SessionSync::new("studio".into(), false);
    sessions.set_enabled(true, NOW);
    let upload = body(sessions.next_request(NOW, WALL));
    assert!(upload.get("capabilities").is_none(), "{upload}");
}

#[test]
fn the_list_says_resources_only_while_the_daemon_tells_them() {
    let mut sessions = on(&[view("01K89ZQ4D2F6H8J0K2M4N6P8R0")]);
    sessions.set_resources(true);
    let upload = body(sessions.next_request(NOW, WALL));
    assert_eq!(
        upload["capabilities"],
        serde_json::json!(["reply_attachments", "resources"])
    );
    sessions.done(true, Ok(stored(true)), NOW);
    assert!(sessions.next_request(NOW + SETTLE, WALL).is_none());

    // An older daemon (reconnected, or refusing): the same sessions go again
    // once settled, without it.
    sessions.set_resources(false);
    sessions.set_resources(false);
    assert!(sessions.next_request(NOW + SETTLE / 2, WALL).is_none());
    let upload = body(sessions.next_request(NOW + SETTLE, WALL));
    assert_eq!(
        upload["capabilities"],
        serde_json::json!(["reply_attachments"])
    );
}

#[test]
fn the_list_says_question_answers_only_while_the_daemon_gives_them() {
    let mut sessions = on(&[view("01K89ZQ4D2F6H8J0K2M4N6P8R0")]);
    sessions.set_answers(true);
    let upload = body(sessions.next_request(NOW, WALL));
    assert_eq!(
        upload["capabilities"],
        serde_json::json!(["reply_attachments", "question_answers"])
    );
    sessions.done(true, Ok(stored(true)), NOW);
    // An older daemon after a reconnect: the same sessions go again without it.
    sessions.set_answers(false);
    let upload = body(sessions.next_request(NOW + SETTLE, WALL));
    assert_eq!(
        upload["capabilities"],
        serde_json::json!(["reply_attachments"])
    );
}

#[test]
fn the_list_says_which_other_agents_questions_the_daemon_answers() {
    let mut sessions = on(&[view("01K89ZQ4D2F6H8J0K2M4N6P8R0")]);
    sessions.set_answers(true);
    sessions.set_agent_answers(&[true, false, true, false, true]);
    let upload = body(sessions.next_request(NOW, WALL));
    assert_eq!(
        upload["capabilities"],
        serde_json::json!([
            "reply_attachments",
            "question_answers",
            "question_answers.copilot",
            "question_answers.opencode",
            "question_answers.kimi"
        ])
    );
    sessions.done(true, Ok(stored(true)), NOW);
    // A daemon that answers Claude Code's alone after a reconnect.
    sessions.set_agent_answers(&[false; 5]);
    let upload = body(sessions.next_request(NOW + SETTLE, WALL));
    assert_eq!(
        upload["capabilities"],
        serde_json::json!(["reply_attachments", "question_answers"])
    );
}

#[test]
fn the_name_is_confirmed_by_rakumux_coms_answer_and_renamed_when_another_machine_holds_it() {
    let mut sessions = on(&[view("01K89ZQ4D2F6H8J0K2M4N6P8R0")]);
    assert!(!sessions.confirmed(), "not before rakumux.com took a list");
    body(sessions.next_request(NOW, WALL));
    // A failure for now says nothing about the name.
    sessions.done(true, Err(FeedFailure::Unavailable(None)), NOW);
    assert!(!sessions.confirmed());
    // Another machine holds it: not confirmed, and renamed, the list goes at
    // once under the new name.
    let later = NOW + Duration::from_secs(60);
    body(sessions.next_request(later, WALL));
    sessions.done(true, Err(FeedFailure::MachineTaken), later);
    assert!(!sessions.confirmed());
    sessions.rename("studio-6m8b".into(), later);
    assert_eq!(
        body(sessions.next_request(later, WALL))["machine"],
        "studio-6m8b"
    );
    sessions.done(true, Ok(stored(true)), later);
    assert!(sessions.confirmed());
    // The switch going off forgets it.
    sessions.set_enabled(false, later);
    sessions.set_enabled(true, later);
    assert!(!sessions.confirmed());
}

#[test]
fn a_prompt_with_numbered_options_goes_while_the_daemon_picks_and_the_cloud_takes_it() {
    use session_core::model::{ChoiceOption, ChoicePrompt};
    let mut asking = agent(view("01K89ZQ4D2F6H8J0K2M4N6P8R0"));
    asking.lifecycle = Lifecycle::Blocked;
    if let Some(terminal) = asking.terminal.as_mut() {
        terminal.choice = Some(ChoicePrompt {
            key: "9f3c1a2b4d5e6f70".into(),
            title: Some("Bash command".into()),
            detail: Some("export API_KEY=sk-abcdefghijklmnopqrstuvwx && cargo test".into()),
            question: "Do you want to proceed?".into(),
            options: vec![
                ChoiceOption {
                    number: 1,
                    label: "Yes".into(),
                },
                ChoiceOption {
                    number: 2,
                    label: "No".into(),
                },
            ],
        });
    }
    let mut sessions = on(&[asking.clone()]);
    // Neither the daemon nor the cloud said so yet: none.
    let upload = body(sessions.next_request(NOW, WALL));
    assert!(upload["sessions"][0].get("choice").is_none(), "{upload}");
    assert!(!upload["capabilities"]
        .to_string()
        .contains("choice_answers"));
    let takes = || wire::SessionsStored {
        choices: true,
        ..stored(false)
    };
    sessions.done(true, Ok(takes()), NOW);
    let upload = body(sessions.next_request(NOW + HEARTBEAT, WALL));
    assert!(
        upload["sessions"][0].get("choice").is_none(),
        "the daemon doesn't pick"
    );
    sessions.done(true, Ok(takes()), NOW + HEARTBEAT);
    sessions.set_choices(true);
    let upload = body(sessions.next_request(NOW + HEARTBEAT + SETTLE, WALL));
    assert!(upload["capabilities"]
        .to_string()
        .contains("choice_answers"));
    let choice = &upload["sessions"][0]["choice"];
    assert_eq!(choice["key"], "9f3c1a2b4d5e6f70");
    assert_eq!(choice["question"], "Do you want to proceed?");
    assert_eq!(
        choice["options"][1],
        serde_json::json!({"number": 2, "label": "No"})
    );
    // Masked as chat text is.
    let detail = choice["detail"].as_str().unwrap();
    assert!(!detail.contains("sk-abcdef"), "{detail}");
    // Asking nothing any more: gone.
    asking.lifecycle = Lifecycle::Working;
    sessions.done(true, Ok(takes()), NOW + HEARTBEAT + SETTLE);
    sessions.connected(&[asking]);
    let upload = body(sessions.next_request(NOW + 2 * HEARTBEAT, WALL));
    assert!(upload["sessions"][0].get("choice").is_none(), "{upload}");
}

#[test]
fn workspaces_go_by_name_while_the_daemon_has_them_and_rakumux_com_takes_them() {
    let launch = Workspace {
        id: WorkspaceId::generate(),
        name: "Launch".into(),
        created_at: 1,
    };
    let empty = Workspace {
        id: WorkspaceId::generate(),
        name: "Empty".into(),
        created_at: 2,
    };
    let mut in_launch = view("01K89ZQ4D2F6H8J0K2M4N6P8R0");
    in_launch.workspace = Some(launch.id.clone());
    let loose = view("01K89ZQ4D2F6H8J0K2M4N6P8R1");
    let mut sessions = on(&[in_launch.clone(), loose]);
    // Not read yet: the session names a workspace the list doesn't know.
    assert!(!sessions.knows_workspace(&in_launch));
    sessions.set_workspace_list(vec![launch.clone(), empty]);
    assert!(sessions.knows_workspace(&in_launch));
    // The daemon hasn't said it has them: none, and no capability.
    let first = body(sessions.next_request(NOW, WALL));
    assert!(first.get("workspaces").is_none(), "{first}");
    assert!(!first.to_string().contains("Launch"), "{first}");
    sessions.done(true, Ok(stored(false)), NOW);
    sessions.set_workspaces(true);
    // Said, but the cloud hasn't said it takes them.
    let said = body(sessions.next_request(NOW + SETTLE, WALL));
    assert!(said["capabilities"]
        .as_array()
        .unwrap()
        .contains(&"workspaces".into()));
    assert!(said.get("workspaces").is_none(), "{said}");
    let mut takes = stored(false);
    takes.workspaces = true;
    sessions.done(true, Ok(takes.clone()), NOW + SETTLE);
    // Once it does, at once: every name, oldest first, empty ones too, and
    // each session's.
    let upload = body(sessions.next_request(NOW + SETTLE * 2, WALL));
    assert_eq!(upload["workspaces"], serde_json::json!(["Launch", "Empty"]));
    let by_id = |id: &str| {
        upload["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .find(|session| session["id"] == id)
            .unwrap()
            .clone()
    };
    assert_eq!(by_id("01K89ZQ4D2F6H8J0K2M4N6P8R0")["workspace"], "Launch");
    assert!(by_id("01K89ZQ4D2F6H8J0K2M4N6P8R1")
        .get("workspace")
        .is_none());
    sessions.done(true, Ok(takes), NOW + SETTLE * 2);
    // A new workspace with no session in it goes as soon as it's read.
    assert_eq!(sessions.next_request(NOW + SETTLE * 3, WALL), None);
    sessions.set_workspace_list(vec![
        launch,
        Workspace {
            id: WorkspaceId::generate(),
            name: "Research".into(),
            created_at: 3,
        },
    ]);
    let upload = body(sessions.next_request(NOW + SETTLE * 3, WALL));
    assert_eq!(
        upload["workspaces"],
        serde_json::json!(["Launch", "Research"])
    );
}

#[test]
fn the_list_says_workspaces_edit_only_while_the_daemon_renames_workspaces() {
    let mut sessions = on(&[view("01K89ZQ4D2F6H8J0K2M4N6P8R0")]);
    sessions.set_workspaces(true);
    let capabilities = |upload: &serde_json::Value| -> Vec<String> {
        upload["capabilities"]
            .as_array()
            .unwrap()
            .iter()
            .map(|name| name.as_str().unwrap().to_owned())
            .collect()
    };
    let first = body(sessions.next_request(NOW, WALL));
    assert!(!capabilities(&first).contains(&"workspaces.edit".to_owned()));
    sessions.done(true, Ok(stored(false)), NOW);
    sessions.set_workspace_edit(true);
    let said = body(sessions.next_request(NOW + SETTLE, WALL));
    assert!(capabilities(&said).contains(&"workspaces.edit".to_owned()));
    sessions.done(true, Ok(stored(false)), NOW + SETTLE);
    sessions.set_workspace_edit(false);
    let unsaid = body(sessions.next_request(NOW + SETTLE * 2, WALL));
    assert!(!capabilities(&unsaid).contains(&"workspaces.edit".to_owned()));
}

#[test]
fn workspaces_that_change_while_an_upload_is_out_go_with_the_next_one() {
    let launch = Workspace {
        id: WorkspaceId::generate(),
        name: "Launch".into(),
        created_at: 1,
    };
    let research = Workspace {
        id: WorkspaceId::generate(),
        name: "Research".into(),
        created_at: 2,
    };
    let mut sessions = on(&[view("01K89ZQ4D2F6H8J0K2M4N6P8R0")]);
    sessions.set_workspaces(true);
    sessions.set_workspace_list(vec![launch.clone(), research.clone()]);
    let mut takes = stored(false);
    takes.workspaces = true;
    body(sessions.next_request(NOW, WALL));
    sessions.done(true, Ok(takes.clone()), NOW);
    let first = body(sessions.next_request(NOW + SETTLE, WALL));
    assert_eq!(
        first["workspaces"],
        serde_json::json!(["Launch", "Research"])
    );
    // Launch is deleted while that upload is out: its answer doesn't make
    // the old names count as sent.
    sessions.set_workspace_list(vec![research]);
    sessions.done(true, Ok(takes), NOW + SETTLE);
    let next = body(sessions.next_request(NOW + SETTLE * 2, WALL));
    assert_eq!(next["workspaces"], serde_json::json!(["Research"]));
}

#[test]
fn sessions_a_run_started_belong_to_it_once_rakumux_com_takes_them() {
    use session_core::heartbeat::{HeartbeatRunParent, HeartbeatRunRef};
    use session_core::ids::HeartbeatId;
    let beat = HeartbeatId::from_string("01K8A2B3C4D5E6F7G8H9J0K1M2");
    let mut run = view("01K89ZQ4D2F6H8J0K2M4N6P8R0");
    run.heartbeat = Some(HeartbeatRunRef {
        heartbeat: beat.clone(),
        run: 3,
    });
    let mut started = view("01K89ZQ4D2F6H8J0K2M4N6P8R1");
    started.heartbeat_run = Some(HeartbeatRunParent {
        heartbeat: beat.clone(),
        run: 3,
        session: run.id.clone(),
    });
    let by_id = |upload: &serde_json::Value, id: &str| {
        upload["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .find(|session| session["id"] == id)
            .cloned()
            .unwrap()
    };
    let mut sessions = on(&[run.clone(), started.clone()]);
    // Taking heartbeats but not run sessions: the run is marked, the other isn't.
    let heartbeats = wire::SessionsStored {
        heartbeats: true,
        ..stored(false)
    };
    sessions.done(true, Ok(heartbeats.clone()), NOW);
    let upload = body(sessions.next_request(NOW + HEARTBEAT, WALL));
    assert_eq!(by_id(&upload, run.id.as_str())["heartbeat"]["run"], 3);
    assert!(
        by_id(&upload, started.id.as_str())
            .get("heartbeat_run")
            .is_none(),
        "{upload}"
    );
    // Taking both: the session a run started names its run, never as a run.
    let both = wire::SessionsStored {
        run_sessions: true,
        ..heartbeats
    };
    sessions.done(true, Ok(both.clone()), NOW + HEARTBEAT);
    let upload = body(sessions.next_request(NOW + 2 * HEARTBEAT, WALL));
    let marked = by_id(&upload, started.id.as_str());
    assert_eq!(
        marked["heartbeat_run"],
        serde_json::json!({"heartbeat": "01K8A2B3C4D5E6F7G8H9J0K1M2", "run": 3})
    );
    assert!(marked.get("heartbeat").is_none(), "{marked}");
    assert!(by_id(&upload, run.id.as_str())
        .get("heartbeat_run")
        .is_none());
    // Without heartbeats, neither.
    let neither = wire::SessionsStored {
        heartbeats: false,
        ..both
    };
    sessions.done(true, Ok(neither), NOW + 2 * HEARTBEAT);
    let upload = body(sessions.next_request(NOW + 3 * HEARTBEAT, WALL));
    assert!(by_id(&upload, started.id.as_str())
        .get("heartbeat_run")
        .is_none());
}

#[test]
fn only_accepted_live_codex_answer_ids_are_shared_with_their_conversation() {
    let mut session = agent(view("01K89ZQ4D2F6H8J0K2M4N6P8R0"));
    session.terminal.as_mut().unwrap().answered_questions = vec![
        QuestionItemId {
            call_id: "call_a".into(),
            index: 1,
        },
        QuestionItemId {
            call_id: "not a call".into(),
            index: 1,
        },
        QuestionItemId {
            call_id: "call_b".into(),
            index: 65536,
        },
    ];
    assert!(SessionState::of(&session)
        .unwrap()
        .answered_questions
        .is_empty());
    session.agent.as_mut().unwrap().kind = "codex".into();
    let mut sessions = on(&[session.clone()]);
    let first = body(sessions.next_request(NOW, WALL));
    assert!(first["sessions"][0].get("answered_questions").is_none());
    sessions.done(
        true,
        Ok(wire::SessionsStored {
            answered_questions: true,
            ..stored(false)
        }),
        NOW,
    );
    let sent = body(sessions.next_request(NOW + SETTLE, WALL));
    assert_eq!(
        sent["sessions"][0]["answered_questions"],
        serde_json::json!([{"call_id":"call_a","index":1}])
    );
    session.agent_turn = None;
    assert!(SessionState::of(&session)
        .unwrap()
        .answered_questions
        .is_empty());
}

#[test]
fn model_information_requires_support_at_both_ends_and_never_overlaps_a_choice() {
    let mut session = agent(view("01K89ZQ4D2F6H8J0K2M4N6P8R0"));
    session.lifecycle = Lifecycle::Idle;
    session.terminal.as_mut().unwrap().agent_model = Some("haiku".into());
    let mut sessions = on(&[session.clone()]);
    sessions.set_capability("session_models", true);
    let first = body(sessions.next_request(NOW, WALL));
    assert!(first["sessions"][0].get("models").is_none());
    sessions.done(
        true,
        Ok(wire::SessionsStored {
            models: true,
            ..stored(false)
        }),
        NOW,
    );
    let next = body(sessions.next_request(NOW + SETTLE, WALL));
    assert_eq!(next["sessions"][0]["models"]["current"], "haiku");
    assert_eq!(next["sessions"][0]["models"]["options"][0], "opus");
    sessions.set_capability("session_models", false);
    assert!(sessions.list()[0].models.is_none());
    sessions.set_capability("session_models", true);
    session.lifecycle = Lifecycle::Blocked;
    sessions.observe(&session);
    assert!(sessions.list()[0].models.is_none());
}

#[test]
fn only_opted_in_paired_phones_on_a_compatible_cloud_get_the_terminal_address() {
    use crate::signing::KeyFormat;
    use session_core::remote::{PhoneTerminal, RemoteConfig};
    let home = tempfile::tempdir().unwrap();
    let layout = session_core::paths::Layout::with_home(home.path().to_owned());
    let mut config = RemoteConfig::new().unwrap();
    config.terminal = Some(PhoneTerminal {
        host: "studio.example.ts.net".into(),
        port: 7338,
    });
    config.save(&layout).unwrap();
    let mut sessions =
        on(&[view("01K89ZQ4D2F6H8J0K2M4N6P8R0")]).with_terminal_layout(Some(layout.clone()));
    let device = |name: &str, format| wire::ListedDevice {
        key_id: name.into(),
        name: name.into(),
        format,
        terminal_address: None,
    };
    sessions.set_signing(wire::ListedSigning {
        machine_id: SessionId::generate().to_string(),
        devices: vec![
            device("phone", KeyFormat::P256),
            device("browser", KeyFormat::Webauthn),
        ],
    });
    let initial = body(sessions.next_request(NOW, WALL));
    assert!(initial.get("paired_devices").is_none());
    let accepts = |phone_terminal| {
        Ok(wire::SessionsStored {
            signed_commands: true,
            phone_terminal,
            ..stored(false)
        })
    };
    sessions.done(true, accepts(false), NOW);
    let next = body(sessions.next_request(NOW + SETTLE, WALL));
    assert!(next["paired_devices"][0].get("terminal_address").is_none());
    sessions.done(true, accepts(true), NOW + SETTLE);
    let later = NOW + Duration::from_secs(70);
    let with = body(sessions.next_request(later, WALL));
    assert_eq!(
        with["paired_devices"][0]["terminal_address"],
        "studio.example.ts.net:7338"
    );
    assert!(with["paired_devices"][1].get("terminal_address").is_none());
    assert!(!with.to_string().contains(&config.token));
    sessions.done(true, accepts(true), later);
    config.terminal = None;
    config.save(&layout).unwrap();
    let off = body(sessions.next_request(later + Duration::from_secs(70), WALL));
    assert!(off["paired_devices"][0].get("terminal_address").is_none());
}
