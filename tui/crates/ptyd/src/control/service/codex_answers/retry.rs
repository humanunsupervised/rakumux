use super::*;

const CONFIRM_GRACE: Duration = Duration::from_millis(1_500);
const CONFIRM_POLL: Duration = Duration::from_millis(40);

enum PickerState {
    Open { conversation: Option<String> },
    Stop,
}

fn picker_ready(screen: &str, still_ready: &impl Fn(&str) -> bool) -> bool {
    still_ready(screen)
        && !(picker(screen).is_none()
            && (screen.trim().is_empty()
                || screen.contains("Queued follow-up inputs")
                || painting_picker(screen)))
}

impl Inner {
    fn codex_picker_state(
        &self,
        id: &SessionId,
        terminal: TerminalId,
        item: &Selection,
    ) -> PickerState {
        let state = self.lock();
        let Some(live) = state.live.get(id) else {
            return PickerState::Stop;
        };
        if live.terminal != terminal {
            return PickerState::Stop;
        }
        let answered = live
            .questions
            .codex_answers()
            .iter()
            .chain(live.queued_answers.iter())
            .any(|entry| entry.call_id == item.call_id && entry.index == item.index);
        if answered {
            return PickerState::Stop;
        }
        if !live
            .open_questions(false)
            .iter()
            .any(|open| matches(item, open))
        {
            return PickerState::Stop;
        }
        PickerState::Open {
            conversation: live.conversation().map(str::to_owned),
        }
    }

    fn codex_picker_unchanged(
        &self,
        id: &SessionId,
        terminal: TerminalId,
        item: &Selection,
        conversation: &Option<String>,
        foreground: &str,
    ) -> bool {
        if !self.same_codex(terminal, foreground) {
            return false;
        }
        match self.codex_picker_state(id, terminal, item) {
            PickerState::Open {
                conversation: current,
            } => current.as_deref() == conversation.as_deref(),
            PickerState::Stop => false,
        }
    }

    fn read_codex_picker_screen(&self, terminal: TerminalId) -> Result<String, ApiError> {
        let read = self
            .host
            .read(terminal, ReadSource::Visible, None, TextFormat::Text)
            .map_err(host_error)?;
        Ok(read.text)
    }

    pub(super) fn confirm_picker(
        &self,
        id: &SessionId,
        terminal: TerminalId,
        item: &Selection,
        foreground: &str,
        quiet: Duration,
        still_ready: impl Fn(&str) -> bool,
    ) -> Result<(), ApiError> {
        let conversation = match self.codex_picker_state(id, terminal, item) {
            PickerState::Open { conversation } => conversation,
            PickerState::Stop => return Ok(()),
        };
        let first_deadline = Instant::now() + CONFIRM_GRACE;
        loop {
            if !self.codex_picker_unchanged(id, terminal, item, &conversation, foreground) {
                return Ok(());
            }
            let screen = self.read_codex_picker_screen(terminal)?;
            if !picker_ready(&screen, &still_ready) {
                return Ok(());
            }
            let now = Instant::now();
            if now >= first_deadline {
                break;
            }
            std::thread::sleep(CONFIRM_POLL.min(first_deadline - now));
        }

        if !self.codex_picker_unchanged(id, terminal, item, &conversation, foreground) {
            return Ok(());
        }
        let screen = self.read_codex_picker_screen(terminal)?;
        if !picker_ready(&screen, &still_ready) {
            return Ok(());
        }
        if !self.codex_picker_unchanged(id, terminal, item, &conversation, foreground) {
            return Ok(());
        }
        let keys = ["enter".to_owned()];
        let host = &self.host;
        let sent = host.send_keys_when_quiet(terminal, &keys, None, quiet);
        if sent.is_err() {
            crate::log_info!("codex picker enter retry blocked by guard");
            return Err(ApiError::new(
                ErrorCode::NotTaken,
                "Codex could not safely retry the answer confirmation",
            ));
        }
        crate::log_info!("codex picker enter retried once");

        let second_deadline = Instant::now() + CONFIRM_GRACE;
        loop {
            if !self.codex_picker_unchanged(id, terminal, item, &conversation, foreground) {
                return Ok(());
            }
            let screen = self.read_codex_picker_screen(terminal)?;
            if !picker_ready(&screen, &still_ready) {
                return Ok(());
            }
            let now = Instant::now();
            if now >= second_deadline {
                crate::log_info!("codex picker enter retry not confirmed");
                return Err(ApiError::new(
                    ErrorCode::NotTaken,
                    "Codex did not accept the answer confirmation",
                ));
            }
            std::thread::sleep(CONFIRM_POLL.min(second_deadline - now));
        }
    }
}
