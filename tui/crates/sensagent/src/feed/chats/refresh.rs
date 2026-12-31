//! Manual chat refresh replays: read the tail of a chat, keep its latest 100
//! main messages and upload them in batches, marking the final batch.

use super::super::agents::feed_agent;
use super::super::wire::{self, FeedRequest};
use super::*;

/// A manual chat refresh request from rakumux.com.
#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize)]
pub(crate) struct ChatRefresh {
    pub(crate) id: String,
    pub(crate) session_id: String,
    pub(crate) agent: String,
    pub(crate) conversation_id: String,
}

const REPLAY_MESSAGES: usize = 100;

enum Phase {
    Read,
    Upload { ids: Vec<String> },
}

struct Replay {
    id: String,
    session: SessionId,
    agent: &'static str,
    conversation_id: String,
    cursor: Option<TranscriptCursor>,
    messages: VecDeque<UploadMessage>,
    phase: Phase,
    sent: usize,
}

/// The one manual refresh being replayed, and the latest request taken up.
#[derive(Default)]
pub(super) struct Refresh {
    replay: Option<Replay>,
    handled: Option<String>,
}

impl Refresh {
    /// Take a request if none is active and this one wasn't already handled.
    pub(super) fn request(&mut self, request: ChatRefresh) {
        if self.replay.is_some() || self.handled.as_deref() == Some(request.id.as_str()) {
            return;
        }
        if !is_ulid(&request.id) || !is_ulid(&request.session_id) {
            return;
        }
        let Some(agent) = feed_agent(&request.agent) else {
            return;
        };
        if !wire::conversation_id(&request.conversation_id) {
            return;
        }
        let session = SessionId::from_string(request.session_id.clone());
        self.handled = Some(request.id.clone());
        self.replay = Some(Replay {
            id: request.id,
            session,
            agent,
            conversation_id: request.conversation_id,
            cursor: None,
            messages: VecDeque::new(),
            phase: Phase::Read,
            sent: 0,
        });
    }

    pub(super) fn cancel(&mut self) {
        self.replay = None;
    }

    pub(super) fn forget(&mut self, session: &SessionId) {
        if self
            .replay
            .as_ref()
            .is_some_and(|replay| replay.session == *session)
        {
            self.replay = None;
        }
    }

    pub(super) fn next_work(
        &mut self,
        machine: &str,
        sessions: &HashMap<SessionId, Followed>,
    ) -> Option<ChatWork> {
        let mut replay = self.replay.take()?;
        let followed = sessions.get(&replay.session)?;
        if !followed.live || followed.private {
            return None;
        }
        match &replay.phase {
            Phase::Read => {
                let session = replay.session.clone();
                let after = replay.cursor.clone();
                self.replay = Some(replay);
                Some(ChatWork::Read {
                    session,
                    after,
                    subagents: false,
                })
            }
            Phase::Upload { ids } => {
                let chat = ChatName {
                    agent: replay.agent.to_owned(),
                    conversation_id: replay.conversation_id.clone(),
                    session_id: replay.session.as_str().to_owned(),
                    session_name: followed.name.clone(),
                    folder: followed.folder.clone(),
                };
                let (mut request, sent) = wire::chat_upload(machine, &chat, &replay.messages)?;
                if sent == 0 || sent > replay.messages.len() {
                    return None;
                }
                if sent == replay.messages.len() && !add_refresh(&mut request, &replay.id, ids) {
                    return None;
                }
                replay.sent = sent;
                self.replay = Some(replay);
                Some(ChatWork::Upload(request))
            }
        }
    }

    pub(super) fn read_done(
        &mut self,
        session: SessionId,
        result: Result<TranscriptPage, ErrorCode>,
    ) {
        let Some(mut replay) = self.replay.take() else {
            return;
        };
        if replay.session != session || !matches!(&replay.phase, Phase::Read) {
            self.replay = Some(replay);
            return;
        }
        let Ok(page) = result else {
            return;
        };
        let Some(agent) = feed_agent(&page.agent) else {
            return;
        };
        if agent != replay.agent || page.conversation_id != replay.conversation_id {
            return;
        }
        if page.more && replay.cursor.as_ref() == Some(&page.cursor) {
            return;
        }
        for message in page.messages {
            if message.subagent.is_some() || message.id.is_empty() {
                continue;
            }
            let Some(message) = upload_message(message) else {
                continue;
            };
            remember(&mut replay.messages, message);
        }
        if page.more {
            replay.cursor = Some(page.cursor);
            self.replay = Some(replay);
            return;
        }
        if replay.messages.is_empty() {
            return;
        }
        let ids: Vec<String> = replay
            .messages
            .iter()
            .map(|message| message.id.clone())
            .collect();
        replay.cursor = Some(page.cursor);
        replay.phase = Phase::Upload { ids };
        self.replay = Some(replay);
    }

    pub(super) fn upload_done(&mut self, success: bool) {
        let Some(mut replay) = self.replay.take() else {
            return;
        };
        if !matches!(&replay.phase, Phase::Upload { .. }) {
            self.replay = Some(replay);
            return;
        }
        if !success {
            return;
        }
        let sent = replay.sent;
        if sent == 0 || sent > replay.messages.len() {
            return;
        }
        replay.messages.drain(..sent);
        replay.sent = 0;
        if replay.messages.is_empty() {
            return;
        }
        self.replay = Some(replay);
    }
}

fn remember(messages: &mut VecDeque<UploadMessage>, message: UploadMessage) {
    if let Some(index) = messages.iter().position(|m| m.id == message.id) {
        messages.remove(index);
    }
    let at = messages
        .iter()
        .position(|m| {
            m.position > message.position || (m.position == message.position && m.id > message.id)
        })
        .unwrap_or(messages.len());
    messages.insert(at, message);
    while messages.len() > REPLAY_MESSAGES {
        messages.pop_front();
    }
}

fn add_refresh(request: &mut FeedRequest, id: &str, ids: &[String]) -> bool {
    let FeedRequest::Messages { body, .. } = request else {
        return false;
    };
    let Ok(mut value) = serde_json::from_slice::<serde_json::Value>(body.as_slice()) else {
        return false;
    };
    let Some(object) = value.as_object_mut() else {
        return false;
    };
    object.insert(
        "refresh".to_owned(),
        serde_json::json!({
            "id": id,
            "ids": ids,
        }),
    );
    let Ok(bytes) = serde_json::to_vec(&value) else {
        return false;
    };
    *body = bytes;
    true
}

fn is_ulid(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() == 26
        && matches!(bytes[0], b'0'..=b'7')
        && bytes.iter().all(|byte| {
            matches!(
                *byte,
                b'0'..=b'9'
                    | b'A'..=b'H'
                    | b'J'
                    | b'K'
                    | b'M'
                    | b'N'
                    | b'P'..=b'T'
                    | b'V'..=b'Z'
            )
        })
}
