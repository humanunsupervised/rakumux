//! User-only, session-scoped model switching. Input is bounded to a known
//! agent's model command and its recognised picker. Never hold the registry
//! lock while waiting for terminal output.
use super::*;
use crate::agent_output::models as ui;
use session_core::model::SessionModel;

const QUIET: Duration = Duration::from_secs(5);
const PASTE_WAIT: Duration = Duration::from_secs(4);
const PICKER_WAIT: Duration = Duration::from_secs(10);
const POLL: Duration = Duration::from_millis(50);

fn refused() -> ApiError {
    ApiError::new(
        ErrorCode::NotTaken,
        "the agent did not confirm a session model change",
    )
}

fn busy() -> ApiError {
    ApiError::new(
        ErrorCode::SessionInUse,
        "wait for an empty, idle agent prompt in the same chat",
    )
}

/// A busy machine can still show the empty prompt when the usual submit
/// pause ends. Wait for this one paste to appear, without pasting again.
/// Stop immediately on a different draft, question, or missing composer.
fn paste_ready(
    agent: &str,
    command: &str,
    deadline: Instant,
    mut read: impl FnMut() -> Option<(Lifecycle, String)>,
) -> bool {
    while Instant::now() < deadline {
        let Some((lifecycle, screen)) = read() else {
            return false;
        };
        if matches!(lifecycle, Lifecycle::Blocked | Lifecycle::Working) {
            return false;
        }
        if ui::composer(agent, &screen) == Some(command) {
            return true;
        }
        if !ui::empty(agent, &screen) {
            return false;
        }
        std::thread::sleep(POLL);
    }
    false
}

impl Inner {
    pub(super) fn set_model(
        &self,
        caller: &Caller,
        id: &SessionId,
        model: SessionModel,
    ) -> Result<Response, ApiError> {
        let (record, terminal) = {
            let state = self.lock();
            let record = self.target(&state, caller, Op::SetModel, id)?;
            let terminal = self
                .running_terminal(&state, id)
                .ok_or_else(|| not_live(id))?;
            if record.private || !model.valid_change() {
                return Err(invalid("unavailable session or invalid model"));
            }
            let view = self.view(&state, &record, Vec::new(), None);
            if !matches!(view.lifecycle, Lifecycle::Idle | Lifecycle::Done)
                || !view
                    .agent
                    .is_some_and(|agent| ui::matches_agent(&model.agent, &agent.kind))
                || view.agent_turn.and_then(|turn| turn.conversation_id) != model.conversation_id
                || state
                    .live
                    .get(id)
                    .is_some_and(|live| live.first_input.is_some())
            {
                return Err(busy());
            }
            (record, terminal)
        };
        // Codex supports one combined command. The other agents have
        // separate menus. Verify the model before opening the effort menu.
        let result =
            if model.agent != "codex" && !model.name.is_empty() && model.reasoning.is_some() {
                let first = SessionModel {
                    reasoning: None,
                    ..model.clone()
                };
                self.change_model(terminal, &first).and_then(|()| {
                    self.change_model(
                        terminal,
                        &SessionModel {
                            name: String::new(),
                            ..model.clone()
                        },
                    )
                })
            } else {
                self.change_model(terminal, &model)
            };
        let mut state = self.lock();
        if result.is_ok() {
            if let Some(live) = state
                .live
                .get_mut(id)
                .filter(|live| live.terminal == terminal)
            {
                if !model.name.is_empty() {
                    live.agent_model = Some(model.name.clone());
                }
                if model.reasoning.is_some() {
                    live.agent_reasoning = model.reasoning.clone();
                }
            }
            self.refresh(&mut state, id);
        }
        self.audit_outcome(
            &state,
            caller,
            Op::SetModel,
            Some(&record.scope),
            Some(id),
            None,
            &result,
        );
        result.map(|()| Response::Ok)
    }

    fn change_model(&self, terminal: TerminalId, model: &SessionModel) -> Result<(), ApiError> {
        let process = self
            .host
            .info(terminal)
            .and_then(|info| info.foreground)
            .ok_or_else(busy)?;
        let (detected, screen) = detect_screen(&*self.host, self.detector, terminal);
        if !crate::detect::agent_label(&process)
            .is_some_and(|label| ui::matches_agent(&model.agent, label))
            || !detected.is_some_and(|d| d.lifecycle == Lifecycle::Idle)
            || !ui::empty(&model.agent, &screen)
        {
            return Err(busy());
        }
        let command = match (model.agent.as_str(), model.reasoning.as_deref()) {
            ("codex", Some(level)) if model.name.is_empty() => {
                format!("/model --reasoning={level}")
            }
            ("codex", Some(level)) => format!("/model {} --reasoning={level}", model.name),
            ("codex", None) => format!("/model {}", model.name),
            ("claude-code", None) => "/model".to_owned(),
            ("claude-code", Some(_)) => "/effort".to_owned(),
            ("opencode", None) => "/models".to_owned(),
            ("opencode", Some(_)) => "/variants".to_owned(),
            _ => return Err(refused()),
        };
        let host = Arc::downgrade(&self.host);
        let detector = self.detector;
        let agent = model.agent.clone();
        let pasted = command.clone();
        let (ready, entered) = std::sync::mpsc::channel();
        let deadline = Instant::now() + PASTE_WAIT;
        self.host
            .submit_checked(
                terminal,
                &command,
                Some(QUIET),
                Some(&process.name),
                Box::new(move || {
                    let Some(host) = host.upgrade() else {
                        return false;
                    };
                    paste_ready(&agent, &pasted, deadline, || {
                        let (detected, screen) = detect_screen(&*host, detector, terminal);
                        Some((detected?.lifecycle, screen))
                    }) && ready.send(()).is_ok()
                }),
            )
            .map_err(host_error)?;
        entered.recv_timeout(PASTE_WAIT).map_err(|_| refused())?;

        let same_agent = || {
            self.host
                .info(terminal)
                .and_then(|info| info.foreground)
                .is_some_and(|now| now.pid == process.pid && now.name == process.name)
        };
        let send = |keys: &[String], text: Option<&str>| {
            if !same_agent() {
                return Err(busy());
            }
            self.host
                .send_keys_when_quiet(terminal, keys, text, QUIET)
                .map_err(host_error)
        };
        let mut navigating = false;
        let mut selected = model.agent == "codex";
        let mut variant = false;
        let started = Instant::now();
        while started.elapsed() < PICKER_WAIT {
            std::thread::sleep(POLL);
            if !same_agent() {
                return Err(busy());
            }
            let screen = self
                .host
                .read(terminal, ReadSource::Visible, None, TextFormat::Text)
                .map_err(host_error)?
                .text;
            if selected {
                if model.agent == "opencode"
                    && model.reasoning.is_none()
                    && ui::open_variant(&screen)
                {
                    if !variant {
                        // Leave the current reasoning variant as it is.
                        send(&["esc".into()], None)?;
                        variant = true;
                    }
                    continue;
                }
                if ui::empty(&model.agent, &screen) && ui::confirmed_change(model, &screen) {
                    return Ok(());
                }
                continue;
            }
            if model.agent == "claude-code" || model.reasoning.is_some() {
                let (offset, previous, next, confirm) = match model.reasoning.as_deref() {
                    Some(level) if model.agent == "opencode" => {
                        if !ui::open_variant(&screen) {
                            continue;
                        }
                        (ui::variant_offset(&screen, level), "up", "down", "enter")
                    }
                    Some(level) => {
                        if !ui::effort_menu(&screen) {
                            continue;
                        }
                        (ui::effort_offset(&screen, level), "left", "right", "s")
                    }
                    None => {
                        if !screen.contains("Select model") || !screen.contains("esc to cancel") {
                            continue;
                        }
                        (ui::claude_offset(&screen, &model.name), "up", "down", "s")
                    }
                };
                if let Some(offset) = offset {
                    if offset == 0 {
                        send(&[confirm.into()], None)?;
                        selected = true;
                    } else if !navigating && offset.unsigned_abs() <= 10 {
                        let key = if offset > 0 { next } else { previous };
                        send(&vec![key.into(); offset.unsigned_abs()], None)?;
                        navigating = true;
                    }
                } else {
                    send(&["esc".into()], None)?;
                    return Err(refused());
                }
            } else if ui::open_menu(&screen) {
                let search = ui::open_search(&model.name);
                if !navigating && screen.contains("Search models") {
                    send(&[], Some(&search))?;
                    navigating = true;
                } else if navigating && ui::open_result(&screen, &search) {
                    send(&["enter".into()], None)?;
                    selected = true;
                }
            }
        }
        if model.agent == "opencode" && !selected && same_agent() {
            let screen = self
                .host
                .read(terminal, ReadSource::Visible, None, TextFormat::Text)
                .map_err(host_error)?
                .text;
            if ui::open_menu(&screen) {
                send(&["esc".into()], None)?;
            }
        }
        Err(refused())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waits_for_the_pasted_model_command_to_be_visible() {
        let mut screens = [
            "┃\n┃ Ask anything…\n┃\n┃ Build · Flint 40B Free OpenCode\nctrl+p commands",
            "┃\n┃ /models\n┃\n┃ Build · Flint 40B Free OpenCode\nctrl+p commands",
        ]
        .into_iter();
        assert!(paste_ready(
            "opencode",
            "/models",
            Instant::now() + PASTE_WAIT,
            || { Some((Lifecycle::Idle, screens.next()?.into())) }
        ));
        assert!(screens.next().is_none());
    }

    #[test]
    fn never_enters_over_a_draft_or_dialog_while_waiting_for_the_paste() {
        for (state, text) in [
            (Lifecycle::Idle, "› existing draft"),
            (Lifecycle::Idle, "Select model"),
            (Lifecycle::Working, "› /model gpt-5"),
            (Lifecycle::Blocked, "› /model gpt-5"),
        ] {
            let mut reads = 0;
            assert!(!paste_ready(
                "codex",
                "/model gpt-5",
                Instant::now() + PASTE_WAIT,
                || {
                    reads += 1;
                    Some((state, text.into()))
                }
            ));
            assert_eq!(reads, 1);
        }
        assert!(!paste_ready(
            "codex",
            "/model gpt-5",
            Instant::now(),
            || { panic!("the paste deadline has already passed") }
        ));
    }
}
