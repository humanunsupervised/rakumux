//! User-only, session-scoped model switching. Input is bounded to a known
//! agent's model command and its recognised picker. Never hold the registry
//! lock while waiting for terminal output.
use super::*;
use crate::agent_output::models as ui;
use session_core::model::SessionModel;

const QUIET: Duration = Duration::from_secs(5);
const WAIT: Duration = Duration::from_secs(5);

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
            if record.private || !SessionModel::valid_name(&model.agent, &model.name) {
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
        let result = self.change_model(terminal, &model);
        let mut state = self.lock();
        if result.is_ok() {
            if let Some(live) = state
                .live
                .get_mut(id)
                .filter(|live| live.terminal == terminal)
            {
                live.agent_model = Some(model.name.clone());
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
        let command = match model.agent.as_str() {
            "codex" => format!("/model {}", model.name),
            "claude-code" => "/model".to_owned(),
            "opencode" => "/models".to_owned(),
            _ => return Err(refused()),
        };
        let host = Arc::downgrade(&self.host);
        let detector = self.detector;
        let agent = model.agent.clone();
        let pasted = command.clone();
        let entered = Arc::new(AtomicBool::new(false));
        let checked = entered.clone();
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
                    let (detected, screen) = detect_screen(&*host, detector, terminal);
                    let allowed = detected.is_some_and(|d| {
                        !matches!(d.lifecycle, Lifecycle::Blocked | Lifecycle::Working)
                    }) && ui::composer(&agent, &screen) == Some(pasted.as_str());
                    checked.store(allowed, Ordering::Release);
                    allowed
                }),
            )
            .map_err(host_error)?;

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
        while started.elapsed() < WAIT {
            std::thread::sleep(Duration::from_millis(50));
            if !entered.load(Ordering::Acquire) {
                continue;
            }
            if !same_agent() {
                return Err(busy());
            }
            let screen = self
                .host
                .read(terminal, ReadSource::Visible, None, TextFormat::Text)
                .map_err(host_error)?
                .text;
            if selected {
                if model.agent == "opencode" && ui::open_variant(&screen) {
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
            if model.agent == "claude-code" {
                if let Some(offset) = ui::claude_offset(&screen, &model.name) {
                    if offset == 0 {
                        send(&["s".into()], None)?;
                        selected = true;
                    } else if !navigating && offset.unsigned_abs() <= 10 {
                        let key = if offset > 0 { "down" } else { "up" };
                        send(&vec![key.into(); offset.unsigned_abs()], None)?;
                        navigating = true;
                    }
                } else if screen.contains("Select model") && screen.contains("esc to cancel") {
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
