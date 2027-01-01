//! Writing back from the feed (`r`): only a session's newest card takes a
//! reply (`FeedStore::reply_to`). The account service stores it on
//! rakumux.com (`AccountAccess::feed_reply`), and the entry's machine types
//! it into the entry's session once its agent waits for input, or while it
//! works when it takes what's typed during a turn; this machine at once, when
//! the session runs here. The agent's next reply there answers
//! it, and the detail shows them as a thread. A prompt still waiting for its
//! answer replies to the session's newest entry in its chat, or with none
//! writes to the session itself (`AccountAccess::session_message`), typed in
//! the same way. Each reply has an id made here, sent again with the same
//! text after a failure, so one rakumux.com stored before the answer was lost
//! (a time-out) isn't stored, and typed in, twice.

use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use rakumux_sensagent::feed::{ReplyWrite, ReplyWriteStatus};
use session_core::api::MAX_PROMPT_CHARS;
use session_core::ids::ReplyId;
use session_core::model::{Lifecycle, SessionStatus, SessionView};

use super::{Card, EntryStatus, ReplyTo};
use crate::app::runtime::AppEvent;
use crate::app::types::{AccountStatus, AppMode, FeedReplyDialog, Focus};
use crate::app::{App, TextInput};

/// How long an eligible entry waits before its live suggestion is asked for.
const LIVE_SUGGESTION_DWELL: Duration = Duration::from_millis(500);

impl super::FeedStore {
    /// The newest feed entry that can be answered for a live suggestion:
    /// this machine's, `session_id`'s, `conversation_id`'s, fully synced,
    /// replyable and done, with no open question for the session.
    fn live_suggestion_entry(
        &self,
        machine: &str,
        session_id: &str,
        conversation_id: &str,
    ) -> Option<String> {
        let entry = self.entries.iter().find(|entry| {
            entry.machine.as_str() == machine
                && entry.session_id.as_str() == session_id
                && entry.conversation_id.as_deref() == Some(conversation_id)
        })?;
        if entry.seq.is_none()
            || !self.can_reply(entry)
            || self.status_of(entry) != EntryStatus::Done
        {
            return None;
        }
        if self.requests.iter().any(|request| {
            request.machine.as_str() == machine && request.session_id.as_str() == session_id
        }) {
            return None;
        }
        if self.open.iter().any(|open| {
            open.machine.as_str() == machine
                && open.session_id.as_str() == session_id
                && !self.entries.iter().any(|entry| super::answers(entry, open))
        }) {
            return None;
        }
        Some(entry.id.clone())
    }

    /// Mark exactly `entry` read without moving the Catchup selection.
    fn mark_entry_read_exact(&mut self, entry: &str) {
        self.read_keys.insert(entry.to_owned());
    }
}

impl App {
    /// The session whose terminal has the keys now, with its known
    /// conversation, when a live reply suggestion may be shown.
    fn live_suggestion_session(&self) -> Option<(&SessionView, &str)> {
        if self.focus != Focus::Session
            || !matches!(self.mode, AppMode::Normal)
            || self.spend.is_some()
            || !self.connection.is_connected()
            || !matches!(self.account, AccountStatus::SignedIn(_))
        {
            return None;
        }
        if self.detail.attachment.as_ref()?.role != session_core::api::Role::Controller {
            return None;
        }
        let session = self.list.get(self.detail.session_id()?)?;
        if session.machine.is_some() || session.status != SessionStatus::Live || session.private {
            return None;
        }
        let agent = session.agent.as_ref()?;
        if agent.kind.trim().is_empty() {
            return None;
        }
        if !matches!(session.lifecycle, Lifecycle::Idle | Lifecycle::Done) {
            return None;
        }
        let conversation = session.agent_turn.as_ref()?.conversation_id.as_deref()?;
        if conversation.trim().is_empty() {
            return None;
        }
        if let Some(terminal) = session.terminal.as_ref() {
            if !terminal.questions.is_empty() || terminal.choice.is_some() {
                return None;
            }
        }
        Some((session, conversation))
    }

    pub(in crate::app) fn live_suggestion_target(&self) -> Option<String> {
        let (session, conversation) = self.live_suggestion_session()?;
        self.feed
            .live_suggestion_entry(self.feed.machine(), session.id.as_str(), conversation)
    }

    fn live_suggestion_for_action(&self) -> Option<(String, String)> {
        let (entry, text) = self.live_suggestion_shown.as_ref()?;
        if self.live_suggestion_target().as_deref() != Some(entry.as_str()) {
            return None;
        }
        Some((entry.clone(), text.clone()))
    }

    pub(in crate::app) fn handle_live_suggestion_key(&mut self, key: &KeyEvent) -> bool {
        if self.focus != Focus::Session || !matches!(self.mode, AppMode::Normal) {
            return false;
        }
        let plain_f6 = key.code == KeyCode::F(6) && key.modifiers == KeyModifiers::NONE;
        if plain_f6
            && !self.rakumux_key.matches(key)
            && !(self.settings.sessions.cycle_keys_in_session
                && self.cycle_direction(key).is_some())
        {
            if let Some((entry, suggestion)) = self.live_suggestion_for_action() {
                self.open_live_suggestion_reply(entry, suggestion);
                return true;
            }
        }
        self.dismiss_live_suggestion_on_input();
        false
    }

    pub(in crate::app) fn dismiss_live_suggestion_on_input(&mut self) {
        if let Some((entry, _)) = self.live_suggestion_shown.take() {
            self.live_suggestion_asked.insert(entry);
        }
        if let Some((_, entry)) = self.live_suggestion_pending.take() {
            self.live_suggestion_asked.insert(entry);
        }
        if let Some((entry, _)) = self.live_suggestion_candidate.take() {
            self.live_suggestion_asked.insert(entry);
        }
    }

    /// Advance the live reply suggestion: dwell, request once, and clear
    /// hints that no longer match the session on screen. Returns whether
    /// what the footer shows changed.
    pub(in crate::app) fn tick_live_suggestion(&mut self, now: Instant) -> bool {
        let target = self.live_suggestion_target();
        let mut changed = false;

        if self
            .live_suggestion_shown
            .as_ref()
            .is_some_and(|(entry, _)| target.as_deref() != Some(entry.as_str()))
        {
            self.live_suggestion_shown = None;
            changed = true;
        }
        if self
            .live_suggestion_pending
            .as_ref()
            .is_some_and(|(_, entry)| target.as_deref() != Some(entry.as_str()))
        {
            self.live_suggestion_pending = None;
            changed = true;
        }

        let Some(entry) = target else {
            if self.live_suggestion_candidate.take().is_some() {
                changed = true;
            }
            return changed;
        };

        if self
            .live_suggestion_shown
            .as_ref()
            .is_some_and(|(shown, _)| shown == &entry)
        {
            if self.live_suggestion_candidate.take().is_some() {
                changed = true;
            }
            return changed;
        }
        if self
            .live_suggestion_pending
            .as_ref()
            .is_some_and(|(_, pending)| pending == &entry)
        {
            return changed;
        }
        if self.live_suggestion_asked.contains(&entry) {
            if self.live_suggestion_candidate.take().is_some() {
                changed = true;
            }
            return changed;
        }

        let since = match &self.live_suggestion_candidate {
            Some((candidate, since)) if candidate == &entry => *since,
            _ => {
                self.live_suggestion_candidate = Some((entry.clone(), now));
                return true;
            }
        };
        if now.duration_since(since) < LIVE_SUGGESTION_DWELL {
            return changed;
        }

        self.live_suggestion_candidate = None;
        self.live_suggestion_asked.insert(entry.clone());
        let request = format!("live:{}", ReplyId::generate().as_str());
        self.live_suggestion_pending = Some((request.clone(), entry.clone()));
        let generation = self.feed.request_generation;
        let access = self.account_access.clone();
        let job_entry = entry.clone();
        self.exec.job(move || AppEvent::FeedSuggestion {
            generation,
            request,
            entry: job_entry.clone(),
            result: access.feed_suggestion(&job_entry),
        });
        changed = true;
        changed
    }

    fn open_live_suggestion_reply(&mut self, entry_id: String, suggestion: String) {
        let Some(entry) = self
            .feed
            .entries
            .iter()
            .find(|entry| entry.id.as_str() == entry_id.as_str())
        else {
            return;
        };
        let session_name = super::plain(&entry.session_name);
        let answering = super::plain(&entry.text)
            .lines()
            .map(str::trim)
            .find(|line| !line.is_empty())
            .unwrap_or_default()
            .to_owned();
        self.live_suggestion_shown = None;
        self.live_suggestion_pending = None;
        self.live_suggestion_candidate = None;
        self.live_suggestion_asked.insert(entry_id.clone());
        self.feed_reply_untouched = false;
        self.mode = AppMode::FeedReply(FeedReplyDialog {
            to: ReplyTo::Entry(entry_id),
            session_name,
            machine: None,
            answering,
            input: TextInput::new(&suggestion),
            error_message: None,
            busy: false,
            sent: None,
            suggestion: Some(suggestion),
            suggestion_request: None,
        });
    }

    /// Open the reply box for the selected card.
    pub fn open_feed_reply(&mut self) {
        if !matches!(self.account, AccountStatus::SignedIn(_)) {
            self.set_status("Sign in to reply: Settings → Account.");
            return;
        }
        let Some(card) = self.feed.selected_card() else {
            self.set_status("Select a reply to answer.");
            return;
        };
        let shown = match card {
            Card::Request(_) => {
                self.go_into_feed_session();
                return;
            }
            Card::Entry(entry) => {
                if entry.seq.is_none() {
                    self.set_status("It's still being sent; answer it in a moment.");
                    return;
                }
                if entry.conversation_id.is_none() {
                    self.set_status("Its agent's chat isn't known, so it can't be answered.");
                    return;
                }
                &entry.text
            }
            Card::Open(open) => &open.prompt.text,
        };
        let Some(to) = self.feed.reply_to(card) else {
            self.set_status("Only a session's newest message can be answered: reply to that one.");
            return;
        };
        let suggestion_entry = match (card, &to) {
            (Card::Entry(entry), ReplyTo::Entry(id)) if entry.id == *id => Some(entry.id.clone()),
            _ => None,
        };
        let suggestion_request = suggestion_entry
            .as_ref()
            .map(|_| ReplyId::generate().as_str().to_owned());
        let answering = super::plain(shown)
            .lines()
            .map(str::trim)
            .find(|line| !line.is_empty())
            .unwrap_or_default()
            .to_owned();
        let machine = (card.machine() != self.feed.machine()).then(|| super::plain(card.machine()));
        self.feed_reply_untouched = true;
        self.mode = AppMode::FeedReply(FeedReplyDialog {
            to,
            session_name: super::plain(card.session_name()),
            machine,
            answering,
            input: TextInput::new(""),
            error_message: None,
            busy: false,
            sent: None,
            suggestion: None,
            suggestion_request: suggestion_request.clone(),
        });
        if let (Some(entry), Some(request)) = (suggestion_entry, suggestion_request) {
            let generation = self.feed.request_generation;
            let access = self.account_access.clone();
            self.exec.job(move || {
                let result = access.feed_suggestion(&entry);
                AppEvent::FeedSuggestion {
                    generation,
                    request,
                    entry,
                    result,
                }
            });
        }
    }

    pub(in crate::app) fn submit_feed_reply(&mut self) {
        let AppMode::FeedReply(dialog) = &mut self.mode else {
            return;
        };
        if dialog.busy {
            return;
        }
        let text = dialog.input.value().trim().to_owned();
        if text.is_empty() {
            dialog.error_message = Some("Write something to send.".into());
            return;
        }
        if text.chars().count() > MAX_PROMPT_CHARS {
            dialog.error_message = Some("Use 50,000 characters or fewer.".into());
            return;
        }
        dialog.busy = true;
        dialog.error_message = None;
        let id = match &dialog.sent {
            Some((id, sent)) if *sent == text => id.clone(),
            _ => ReplyId::generate().as_str().to_owned(),
        };
        dialog.sent = Some((id.clone(), text.clone()));
        let to = dialog.to.clone();
        let generation = self.feed.request_generation;
        let access = self.account_access.clone();
        self.exec.job(move || AppEvent::FeedReplied {
            generation,
            result: match &to {
                ReplyTo::Entry(entry) => access.feed_reply(entry, &text, &id),
                ReplyTo::Session { machine, session } => {
                    access.session_message(machine, session, &text, &id)
                }
            },
        });
    }

    pub(in crate::app) fn on_feed_replied(
        &mut self,
        generation: u64,
        result: Result<ReplyWrite, String>,
    ) {
        let AppMode::FeedReply(dialog) = &mut self.mode else {
            return;
        };
        if !dialog.busy {
            return;
        }
        dialog.busy = false;
        let written = match result {
            Ok(written) => written,
            Err(_) => {
                dialog.error_message = Some("The account service isn't running.".into());
                return;
            }
        };
        let failure = match written.status {
            ReplyWriteStatus::Sent => None,
            ReplyWriteStatus::SignedOut => Some("You're signed out: sign in again to reply."),
            ReplyWriteStatus::Off => Some("The inbox isn't on for your account yet."),
            ReplyWriteStatus::Invalid => Some("rakumux.com refused it."),
            ReplyWriteStatus::Unavailable | ReplyWriteStatus::Unknown => {
                Some("Couldn't reach rakumux.com. Try again.")
            }
        };
        if let Some(failure) = failure {
            dialog.error_message = Some(failure.into());
            return;
        }
        let target_entry = match &dialog.to {
            ReplyTo::Entry(entry) => Some(entry.clone()),
            ReplyTo::Session { .. } => None,
        };
        let place = match &dialog.machine {
            None => format!("Sent: it goes into {}.", dialog.session_name),
            Some(machine) => format!(
                "Sent to {machine}: it goes into {} there.",
                dialog.session_name
            ),
        };
        self.mode = AppMode::Normal;
        if generation == self.feed.request_generation {
            if let Some(reply) = written.reply {
                self.feed.take_reply(reply);
            }
            if self.focus == Focus::List {
                self.feed.mark_read_current();
            } else if let Some(entry) = target_entry {
                self.feed.mark_entry_read_exact(&entry);
            }
        }
        self.set_status(place);
    }

    pub(in crate::app) fn on_feed_suggestion(
        &mut self,
        generation: u64,
        request: String,
        entry: String,
        result: Option<String>,
    ) {
        if request.starts_with("live:") {
            let matches_pending = self
                .live_suggestion_pending
                .as_ref()
                .is_some_and(|(held, held_entry)| held == &request && held_entry == &entry);
            if !matches_pending {
                return;
            }
            self.live_suggestion_pending = None;
            if generation != self.feed.request_generation
                || !matches!(self.account, AccountStatus::SignedIn(_))
            {
                return;
            }
            let Some(suggestion) = result else {
                return;
            };
            if suggestion.trim().is_empty() {
                return;
            }
            if self.live_suggestion_target().as_deref() != Some(entry.as_str()) {
                return;
            }
            self.live_suggestion_shown = Some((entry, suggestion));
            return;
        }
        let AppMode::FeedReply(dialog) = &mut self.mode else {
            return;
        };
        if dialog.suggestion_request.as_deref() != Some(request.as_str()) {
            return;
        }
        dialog.suggestion_request = None;
        let Some(suggestion) = result else {
            return;
        };
        if generation != self.feed.request_generation
            || !matches!(self.account, AccountStatus::SignedIn(_))
            || dialog.busy
            || !dialog.input.value().is_empty()
            || !self.feed_reply_untouched
        {
            return;
        }
        if !matches!(&dialog.to, ReplyTo::Entry(id) if id == &entry) {
            return;
        }
        let feed = &self.feed;
        let still_replyable = feed.all_cards().into_iter().any(|card| match card {
            Card::Entry(feed_entry) => {
                feed_entry.id == entry && feed.reply_to(card) == Some(ReplyTo::Entry(entry.clone()))
            }
            _ => false,
        });
        if !still_replyable {
            return;
        }
        dialog.suggestion = Some(suggestion);
    }
}
