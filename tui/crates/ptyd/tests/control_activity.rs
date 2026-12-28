//! Hook activity uses existing self-report permission checks and event fan-out.
mod control_common;
use control_common::*;
use ptyd::control_api::Control;
use session_core::activity::{ActivityEvent, ActivityPhase, ActivityUpdate, ACTIVITY_VERSION};
use session_core::api::{ErrorCode, Report, Request, Response, SessionEvent, SubscribeRequest};
use session_core::model::{Lifecycle, SessionStatus};

fn update(agent: &str, event: ActivityEvent) -> Report {
    Report {
        activity: Some(ActivityUpdate {
            version: ACTIVITY_VERSION,
            agent: agent.into(),
            conversation_id: "root".into(),
            completion_id: None,
            event,
        }),
        ..Default::default()
    }
}

#[test]
fn activity_hooks_update_all_clients_without_replacing_semantic_reports() {
    let harness = Harness::new();
    let session = harness.create(Some("agent"));
    let caller = harness.session_caller(&session.id);
    let subscribe = || {
        harness
            .control
            .subscribe(
                &harness.user,
                &SubscribeRequest {
                    all: true,
                    ..Default::default()
                },
            )
            .unwrap()
    };
    let first = subscribe();
    let second = subscribe();
    harness.handle(
        &caller,
        Request::SessionReport(Report {
            text: Some("keep this report".into()),
            ..Default::default()
        }),
    );
    for agent in ["claude", "codex", "opencode"] {
        assert_eq!(
            harness.handle(
                &caller,
                Request::SessionReport(update(
                    agent,
                    ActivityEvent::Phase {
                        phase: ActivityPhase::RunningTool
                    }
                ))
            ),
            Response::Ok
        );
        let view = harness.get(&session.id);
        assert_eq!(view.lifecycle, Lifecycle::Working);
        assert_eq!(view.activity.unwrap().phase, ActivityPhase::RunningTool);
        assert_eq!(view.agent.unwrap().kind, agent);
        assert_eq!(
            view.reported.unwrap().text.as_deref(),
            Some("keep this report")
        );
    }
    // The subscriber's merge thread can still be forwarding events after the report returns.
    for receiver in [first, second] {
        eventually("each subscriber receives normalized activity", || {
            receiver.try_iter().find_map(|event| match event.event {
                SessionEvent::Updated { session } if session.activity.is_some() => Some(()),
                _ => None,
            })
        });
    }
    harness.handle(
        &caller,
        Request::SessionReport(update(
            "opencode",
            ActivityEvent::Subagent {
                id: "child".into(),
                running: true,
            },
        )),
    );
    assert_eq!(
        harness.get(&session.id).activity.unwrap().active_subagents,
        1
    );
    harness.handle(
        &caller,
        Request::SessionReport(update(
            "opencode",
            ActivityEvent::Phase {
                phase: ActivityPhase::NeedsInput,
            },
        )),
    );
    assert_eq!(harness.get(&session.id).lifecycle, Lifecycle::Blocked);
    harness.handle(
        &caller,
        Request::SessionReport(update(
            "opencode",
            ActivityEvent::Phase {
                phase: ActivityPhase::Done,
            },
        )),
    );
    assert_eq!(harness.get(&session.id).lifecycle, Lifecycle::Done);
    harness.handle(
        &caller,
        Request::SessionTouch {
            id: session.id.clone(),
        },
    );
    assert_eq!(harness.get(&session.id).lifecycle, Lifecycle::Idle);
    harness.host.exit(&session.id, Some(0));
    eventually("exit clears activity", || {
        let view = harness.get(&session.id);
        (view.status == SessionStatus::Exited && view.activity.is_none()).then_some(())
    });
}

#[test]
fn invalid_activity_is_rejected_before_changing_identity_or_state() {
    let harness = Harness::new();
    let session = harness.create(Some("agent"));
    let caller = harness.session_caller(&session.id);
    let mut report = update(
        "codex",
        ActivityEvent::Phase {
            phase: ActivityPhase::Working,
        },
    );
    report.activity.as_mut().unwrap().version = 99;
    assert_eq!(
        error(harness.handle(&caller, Request::SessionReport(report))).code,
        ErrorCode::InvalidArgument
    );
    assert!(harness.get(&session.id).activity.is_none());
    let denied = harness.handle(
        &harness.user,
        Request::SessionReport(update(
            "codex",
            ActivityEvent::Phase {
                phase: ActivityPhase::Working,
            },
        )),
    );
    assert_eq!(
        error(denied).code,
        ErrorCode::InvalidArgument,
        "a user has no self session to report"
    );
    harness.host.exit(&session.id, Some(0));
    eventually("exit recorded", || {
        (harness.get(&session.id).status == SessionStatus::Exited).then_some(())
    });
    assert_eq!(
        error(harness.handle(
            &caller,
            Request::SessionReport(update(
                "codex",
                ActivityEvent::Phase {
                    phase: ActivityPhase::Working
                }
            ))
        ))
        .code,
        ErrorCode::SessionNotLive
    );
}

#[test]
fn fresh_activity_survives_a_compatible_handoff_without_extending_its_age() {
    use ptyd::control::{ControlConfig, ControlService, Limits};
    let harness = Harness::new();
    let session = harness.create(Some("agent"));
    let caller = harness.session_caller(&session.id);
    harness.handle(
        &caller,
        Request::SessionReport(update(
            "opencode",
            ActivityEvent::Snapshot {
                phase: ActivityPhase::RunningTool,
                subagents: vec!["child".into()],
            },
        )),
    );
    let before = harness.get(&session.id).activity.unwrap();
    let handed = harness.control.handoff();
    assert_eq!(handed.activity.len(), 1);
    let restored = ControlService::open_after_handoff(
        ControlConfig {
            layout: harness.layout.clone(),
            user_token: harness.user_token.clone(),
            socket: "/tmp/rakumux-test/ptyd.sock".into(),
            rakumux_bin: Some(rakumux_bin(&harness.layout)),
            version: "test".into(),
            limits: Limits::default(),
        },
        harness.host.clone(),
        handed,
    )
    .unwrap();
    let after = control_common::session(
        restored.handle(&harness.user, Request::SessionGet { id: session.id }),
    );
    assert_eq!(after.activity, Some(before));
    assert_eq!(after.lifecycle, Lifecycle::Working);
}

#[test]
fn completed_replies_stay_seen_across_snapshots_and_daemon_handoff() {
    use ptyd::control::{ControlConfig, ControlService, Limits};
    use session_core::api::{AttachRequest, Role};

    for seen in [false, true] {
        let harness = Harness::new();
        let session = harness.create(Some("agent"));
        let caller = harness.session_caller(&session.id);
        let mut report = update(
            "opencode",
            ActivityEvent::Snapshot {
                phase: ActivityPhase::Done,
                subagents: vec![],
            },
        );
        report.activity.as_mut().unwrap().completion_id = Some("reply-1".into());
        harness.handle(&caller, Request::SessionReport(report.clone()));
        harness
            .control
            .prepare_attach(
                &harness.user,
                &AttachRequest {
                    id: session.id.clone(),
                    role: Role::Observer,
                    cols: 80,
                    rows: 24,
                    scrollback: false,
                },
            )
            .unwrap();
        assert_eq!(harness.get(&session.id).lifecycle, Lifecycle::Done);
        if seen {
            harness.handle(
                &harness.user,
                Request::SessionTouch {
                    id: session.id.clone(),
                },
            );
        }
        let expected = if seen {
            Lifecycle::Idle
        } else {
            Lifecycle::Done
        };
        harness.handle(&caller, Request::SessionReport(report.clone()));
        assert_eq!(harness.get(&session.id).lifecycle, expected);

        let handed = harness.control.handoff();
        let restored = ControlService::open_after_handoff(
            ControlConfig {
                layout: harness.layout.clone(),
                user_token: harness.user_token.clone(),
                socket: "/tmp/rakumux-test/ptyd.sock".into(),
                rakumux_bin: Some(rakumux_bin(&harness.layout)),
                version: "test".into(),
                limits: Limits::default(),
            },
            harness.host.clone(),
            handed,
        )
        .unwrap();
        let get = || {
            control_common::session(restored.handle(
                &harness.user,
                Request::SessionGet {
                    id: session.id.clone(),
                },
            ))
        };
        assert_eq!(get().lifecycle, expected);
        restored.handle(&caller, Request::SessionReport(report.clone()));
        assert_eq!(
            get().lifecycle,
            expected,
            "a heartbeat cannot resurrect a seen reply"
        );
        report.activity.as_mut().unwrap().completion_id = Some("reply-2".into());
        restored.handle(&caller, Request::SessionReport(report));
        assert_eq!(
            get().lifecycle,
            Lifecycle::Done,
            "a new reply becomes unread"
        );
    }
}

#[test]
fn invalid_completion_identifiers_are_rejected_without_changing_activity() {
    let harness = Harness::new();
    let session = harness.create(Some("agent"));
    let caller = harness.session_caller(&session.id);
    for completion_id in [String::new(), "a".repeat(257), "bad\nidentifier".into()] {
        let mut report = update(
            "opencode",
            ActivityEvent::Phase {
                phase: ActivityPhase::Done,
            },
        );
        report.activity.as_mut().unwrap().completion_id = Some(completion_id);
        assert_eq!(
            error(harness.handle(&caller, Request::SessionReport(report))).code,
            ErrorCode::InvalidArgument
        );
        assert!(harness.get(&session.id).activity.is_none());
    }
}

#[test]
fn opencode_v2_started_as_opencode2_keeps_its_activity_through_terminal_output() {
    use session_core::model::ResumeSource;
    let harness = Harness::new();
    let session = harness.create(Some("agent"));
    let caller = harness.session_caller(&session.id);
    harness.handle(
        &caller,
        Request::SessionBind {
            agent: "opencode".into(),
            conversations: vec!["root".into()],
        },
    );
    harness.host.set_foreground(
        &session.id,
        ptyd::host::ProcessInfo {
            pid: 4242,
            name: "opencode2".into(),
            cmdline: vec!["opencode2".into()],
            exe: None,
        },
    );
    harness.handle(
        &caller,
        Request::SessionReport(update(
            "opencode",
            ActivityEvent::Snapshot {
                phase: ActivityPhase::RunningTool,
                subagents: vec!["child".into()],
            },
        )),
    );
    // Output was detected as "no agent", which dropped the plugin's activity
    // (and its unread replies) every time OpenCode drew.
    harness.host.show(&session.id, "■■■■⬝⬝⬝⬝  esc interrupt");
    let view = eventually("output is detected as OpenCode", || {
        let view = harness.get(&session.id);
        (view.resume.as_ref()?.source == ResumeSource::KnownAgent).then_some(view)
    });
    assert_eq!(
        view.resume.unwrap().argv,
        vec!["opencode2".to_string(), "-s".into(), "root".into()]
    );
    let activity = view.activity.expect("the plugin's activity is kept");
    assert_eq!(activity.phase, ActivityPhase::RunningTool);
    assert_eq!(activity.active_subagents, 1);
    assert_eq!(view.lifecycle, Lifecycle::Working);
}

#[test]
fn an_esc_interrupted_claude_turn_ends_without_a_stop_hook() {
    const BUSY: &str =
        "⏺ Bash(cargo test)\n  ⎿  Running…\n\n✻ Bloviating… (12s · ↓ 1.2k tokens)\n\n\
        ────────────────────────────────────────\n❯\n────────────────────────────────────────\n\
        \u{20} ⏵⏵ bypass permissions on (shift+tab to cycle) · esc to interrupt\n";
    const INTERRUPTED: &str =
        "⏺ Bash(cargo test)\n  ⎿  Interrupted · What should Claude do instead?\n\n\
        ────────────────────────────────────────\n❯\n────────────────────────────────────────\n\
        \u{20} ⏵⏵ bypass permissions on (shift+tab to cycle)\n";
    let harness = Harness::new();
    let session = harness.create(Some("agent"));
    let caller = harness.session_caller(&session.id);
    harness.host.set_foreground(
        &session.id,
        ptyd::host::ProcessInfo {
            pid: 4242,
            name: "claude".into(),
            cmdline: vec!["claude".into()],
            exe: None,
        },
    );
    harness.handle(
        &caller,
        Request::SessionReport(update(
            "claude",
            ActivityEvent::Phase {
                phase: ActivityPhase::RunningTool,
            },
        )),
    );
    harness.host.show(&session.id, BUSY);
    std::thread::sleep(std::time::Duration::from_millis(300));
    // Esc: Claude Code redraws its idle prompt; no Stop or other hook follows.
    harness.host.show(&session.id, INTERRUPTED);
    std::thread::sleep(std::time::Duration::from_millis(1_000));
    assert_eq!(
        harness.get(&session.id).lifecycle,
        Lifecycle::Working,
        "a Stop hook may still be on its way"
    );
    std::thread::sleep(std::time::Duration::from_millis(4_000));
    let view = eventually("the missed turn end", || {
        let view = harness.get(&session.id);
        view.activity.is_none().then_some(view)
    });
    assert_eq!(view.lifecycle, Lifecycle::Done);
}

#[test]
fn any_agents_conversation_named_by_its_hooks_or_a_binding_reaches_its_resume_command() {
    use session_core::model::ResumeSource;
    // The agent shows up after what the session said, so its first resume
    // plan (made when the foreground changes) reads all of it.
    let resumed = |harness: &Harness, id: &session_core::ids::SessionId| {
        harness.host.set_foreground(
            id,
            ptyd::host::ProcessInfo {
                pid: 4242,
                name: "opencode2".into(),
                cmdline: vec!["opencode2".into()],
                exe: None,
            },
        );
        harness.host.show(id, "■■■■⬝⬝⬝⬝  esc interrupt");
        eventually("output is detected as OpenCode", || {
            let resume = harness.get(id).resume?;
            (resume.source == ResumeSource::KnownAgent).then_some(resume.argv)
        })
    };
    let working = || {
        Request::SessionReport(update(
            "opencode",
            ActivityEvent::Phase {
                phase: ActivityPhase::Working,
            },
        ))
    };

    // No binding of its own: the conversation its hooks report. Another
    // agent's binding names nothing for it.
    let harness = Harness::new();
    let session = harness.create(Some("agent"));
    let caller = harness.session_caller(&session.id);
    harness.handle(
        &caller,
        Request::SessionBind {
            agent: "pi".into(),
            conversations: vec!["pi-chat".into()],
        },
    );
    harness.handle(&caller, working());
    assert_eq!(resumed(&harness, &session.id), ["opencode2", "-s", "root"]);

    // A binding of its own wins over its hooks'.
    let harness = Harness::new();
    let session = harness.create(Some("agent"));
    let caller = harness.session_caller(&session.id);
    harness.handle(&caller, working());
    harness.handle(
        &caller,
        Request::SessionBind {
            agent: "opencode".into(),
            conversations: vec!["bound".into()],
        },
    );
    assert_eq!(resumed(&harness, &session.id), ["opencode2", "-s", "bound"]);

    // Hooks that report only where the agent works (Kimi Code's) name it too.
    let harness = Harness::new();
    let session = harness.create(Some("agent"));
    let caller = harness.session_caller(&session.id);
    let report = Report {
        working_directory: Some(session_core::api::AgentWorkingDirectory {
            agent: "opencode".into(),
            conversation_id: Some("from-cwd".into()),
            path: harness.scope.path().to_path_buf(),
        }),
        ..Report::default()
    };
    assert_eq!(
        harness.handle(&caller, Request::SessionReport(report)),
        Response::Ok
    );
    assert_eq!(
        resumed(&harness, &session.id),
        ["opencode2", "-s", "from-cwd"]
    );
}

#[test]
fn a_screen_gone_quiet_is_still_looked_at_once_the_checks_it_skipped_are_due() {
    use session_core::model::ResumeSource;
    // An agent whose conversation is known only after it showed up (Pi
    // writes its file at the first prompt), whose screen changes again too
    // soon to look again (at most every 5 s) and then stays still.
    let harness = Harness::new();
    let session = harness.create(Some("agent"));
    let caller = harness.session_caller(&session.id);
    harness.host.set_foreground(
        &session.id,
        ptyd::host::ProcessInfo {
            // No such process: nothing on this machine is read for it.
            pid: u32::MAX,
            name: "opencode2".into(),
            cmdline: vec!["opencode2".into()],
            exe: None,
        },
    );
    harness.host.show(&session.id, "■■■■⬝⬝⬝⬝  esc interrupt");
    std::thread::sleep(std::time::Duration::from_millis(300));
    harness.handle(
        &caller,
        Request::SessionBind {
            agent: "opencode".into(),
            conversations: vec!["late".into()],
        },
    );
    harness.host.show(&session.id, "■■■■■⬝⬝⬝  esc interrupt");
    assert_eq!(harness.get(&session.id).resume, None);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let resume = loop {
        if let Some(resume) = harness.get(&session.id).resume {
            break resume;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the resume command was never looked for again"
        );
        std::thread::sleep(std::time::Duration::from_millis(50));
    };
    assert_eq!(resume.source, ResumeSource::KnownAgent);
    assert_eq!(resume.argv, ["opencode2", "-s", "late"]);
}

#[test]
fn a_subagents_own_hooks_keep_it_counted_without_taking_the_session_over() {
    let harness = Harness::new();
    let session = harness.create(Some("agent"));
    let caller = harness.session_caller(&session.id);
    let report = |conversation: &str, event| {
        let mut report = update("droid", event);
        let activity = report.activity.as_mut().unwrap();
        activity.conversation_id = conversation.into();
        report.working_directory = Some(session_core::api::AgentWorkingDirectory {
            agent: "droid".into(),
            conversation_id: Some(conversation.into()),
            path: harness.scope.path().to_path_buf(),
        });
        Request::SessionReport(report)
    };
    let phase = |phase| ActivityEvent::Phase { phase };
    harness.handle(&caller, report("root", phase(ActivityPhase::RunningTool)));
    harness.handle(
        &caller,
        report(
            "root",
            ActivityEvent::Subagent {
                id: "child".into(),
                running: true,
            },
        ),
    );
    // A hook of the subagent's own (Droid's carry its session id): counted.
    assert_eq!(
        harness.handle(&caller, report("child", phase(ActivityPhase::Working))),
        Response::Ok
    );
    let view = harness.get(&session.id);
    assert_eq!(view.activity.as_ref().unwrap().active_subagents, 1);
    assert_eq!(
        view.agent.as_ref().unwrap().agent_session_id.as_deref(),
        Some("root"),
        "the session's conversation stays the parent's"
    );
    // Its own Stop: it ended, the parent works on.
    harness.handle(&caller, report("child", phase(ActivityPhase::Done)));
    let view = harness.get(&session.id);
    let activity = view.activity.unwrap();
    assert_eq!(activity.phase, ActivityPhase::RunningTool);
    assert_eq!(activity.active_subagents, 0);
    assert_eq!(view.lifecycle, Lifecycle::Working, "no finished reply");
    assert_eq!(
        view.agent.unwrap().agent_session_id.as_deref(),
        Some("root")
    );
}

#[test]
fn a_program_status_report_drives_the_sessions_lifecycle_and_subagent_count() {
    use ptyd::host::HostEvent;
    use vt::{ProgramState, ProgramStatus};
    let harness = Harness::new();
    let session = harness.create(Some("agent"));
    harness.host.set_foreground(
        &session.id,
        ptyd::host::ProcessInfo {
            pid: 4242,
            name: "kimi-code".into(),
            cmdline: vec!["kimi-code".into()],
            exe: Some("/home/me/.kimi-code/bin/kimi".into()),
        },
    );
    let report = |state, id: Option<&str>| {
        harness.host.emit(HostEvent::ProgramStatus {
            id: harness.host.terminal_of(&session.id),
            session_id: session.id.clone(),
            status: ProgramStatus {
                state,
                kind: None,
                id: id.map(String::from),
                app: Some("kimi-code".into()),
            },
        });
    };
    report(ProgramState::Working, None);
    report(ProgramState::Working, Some("agent-1"));
    let view = eventually("the report is applied", || {
        let view = harness.get(&session.id);
        (view.activity.as_ref()?.active_subagents == 1).then_some(view)
    });
    assert_eq!(view.agent.unwrap().kind, "kimi");
    assert_eq!(view.lifecycle, Lifecycle::Working);
    report(ProgramState::Clear, Some("agent-1"));
    report(ProgramState::Done, None);
    let view = eventually("the turn finishes", || {
        let view = harness.get(&session.id);
        (view.lifecycle == Lifecycle::Done).then_some(view)
    });
    let activity = view.activity.unwrap();
    assert_eq!(activity.phase, ActivityPhase::Done);
    assert_eq!(activity.active_subagents, 0);
}

#[test]
fn amps_plugin_drives_its_lifecycle_and_names_the_thread_it_resumes() {
    use session_core::model::ResumeSource;
    let thread = "T-5f0c1d2e-3a4b-4c5d-8e9f-0a1b2c3d4e5f";
    let harness = Harness::new();
    let session = harness.create(Some("agent"));
    let caller = harness.session_caller(&session.id);
    harness.handle(
        &caller,
        Request::SessionBind {
            agent: "amp".into(),
            conversations: vec![thread.into()],
        },
    );
    harness.host.set_foreground(
        &session.id,
        ptyd::host::ProcessInfo {
            pid: 4242,
            name: "amp".into(),
            cmdline: vec![
                "/home/me/.local/bin/amp".into(),
                "--dangerously-allow-all".into(),
            ],
            exe: None,
        },
    );
    let snapshot = |phase, subagents: &[&str], completion: Option<&str>| {
        let mut report = update(
            "amp",
            ActivityEvent::Snapshot {
                phase,
                subagents: subagents.iter().map(|id| id.to_string()).collect(),
            },
        );
        let activity = report.activity.as_mut().unwrap();
        activity.conversation_id = thread.into();
        activity.completion_id = completion.map(String::from);
        assert_eq!(
            harness.handle(&caller, Request::SessionReport(report)),
            Response::Ok
        );
        harness.get(&session.id)
    };
    snapshot(ActivityPhase::RunningTool, &["toolu_task"], None);
    // Amp's TUI animates, and its screen alone looks idle: the plugin's
    // state stays.
    harness
        .host
        .show(&session.id, "  fix the parser\n\n  ╭────╮\n  ╰────╯");
    let view = eventually("output is detected as Amp", || {
        let view = harness.get(&session.id);
        (view.resume.as_ref()?.source == ResumeSource::KnownAgent).then_some(view)
    });
    assert_eq!(
        view.resume.unwrap().argv,
        [
            "amp",
            "threads",
            "continue",
            thread,
            "--dangerously-allow-all"
        ]
    );
    assert_eq!(view.agent.unwrap().kind, "amp");
    let activity = view.activity.expect("the plugin's activity is kept");
    assert_eq!(activity.phase, ActivityPhase::RunningTool);
    assert_eq!(activity.active_subagents, 1);
    assert_eq!(view.lifecycle, Lifecycle::Working);
    // `awaiting-approval` waits for the user.
    assert_eq!(
        snapshot(ActivityPhase::NeedsInput, &[], None).lifecycle,
        Lifecycle::Blocked
    );
    // A turn Amp ended as done is an unread reply until it's seen, and the
    // plugin's heartbeats don't make it unread again.
    assert_eq!(
        snapshot(ActivityPhase::Done, &[], Some("msg-6")).lifecycle,
        Lifecycle::Done
    );
    harness.handle(
        &harness.user,
        Request::SessionTouch {
            id: session.id.clone(),
        },
    );
    assert_eq!(
        snapshot(ActivityPhase::Done, &[], Some("msg-6")).lifecycle,
        Lifecycle::Idle
    );
    assert_eq!(
        snapshot(ActivityPhase::Done, &[], Some("msg-9")).lifecycle,
        Lifecycle::Done
    );
}
