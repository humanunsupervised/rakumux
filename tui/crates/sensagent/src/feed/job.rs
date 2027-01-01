use std::fmt;
use std::sync::Arc;

use crate::auth::{
    AccessTokenLease, AccountService, CredentialRevision, CredentialStore, SystemClock, WallClock,
};
use crate::cloud::{Cancellation, CloudAIClient, CloudAIError, FeedHttp};

use super::cache::FeedReply;
use super::chats::ChatRefresh;
use super::wire::{self, Download, FeedFailure, FeedRequest, PageRead, RepliesRead, TurnRead};

/// One feed request, run off the owner thread. It borrows the bearer only for
/// the one request, like a features read.
pub struct FeedJob<A, C = SystemClock> {
    pub(crate) account: Arc<AccountService<A, C>>,
    pub(crate) cloud: Arc<CloudAIClient>,
    pub(crate) lease: AccessTokenLease,
    pub(crate) revision: CredentialRevision,
    pub(crate) request: FeedRequest,
}

/// What a feed request brought back.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum FeedResult {
    /// The seq of each uploaded id.
    Accepted(Vec<(String, u64)>),
    /// A page read.
    Page(PageRead),
    /// A chat's messages were stored.
    Stored,
    /// A turn read.
    Turn(TurnRead),
    /// A reply as stored (after an upload or a status change).
    Reply(FeedReply),
    /// A session message as stored (after a status change).
    Message(wire::SessionMessage),
    /// The account's changed replies.
    Replies(RepliesRead),
    /// The account's changed replies, with a chat to refresh.
    RepliesWithRefresh(RepliesRead, ChatRefresh),
    /// This machine's session list was stored: how many sessions it holds,
    /// and what more the cloud takes.
    SessionsStored(wire::SessionsStored),
    /// What this machine uses was stored; whether rakumux.com still wants it.
    ResourcesStored(bool),
    /// What this machine spent was stored.
    SpendStored,
    /// This machine's logs were stored; whether rakumux.com still wants them.
    LogsStored(bool),
    /// Where to connect to be poked.
    Realtime(wire::RealtimeToken),
    /// A file attached to a reply, or that it's gone.
    Download(Download),
    /// The enrolled machine's secret, given once.
    Enrolled(String),
    /// The enrolled machine's credential is gone.
    Revoked,
    /// rakumux.com took a new session's status.
    NewSessionReported,
    /// A session deletion's status was taken.
    SessionDeletionReported,
    /// A pairing was opened, or (`taken`) another machine's holds its id.
    PairingOpened {
        taken: bool,
    },
    /// A pairing's report was taken.
    PairingReported,
    /// A session rename's status was taken.
    SessionRenameReported,
    SessionMoveReported,
    /// A workspace change's status was taken.
    WorkspaceChangeReported,
    /// This machine's heartbeats were stored.
    HeartbeatsStored,
    /// A heartbeat action's status was taken.
    HeartbeatActionReported,
}

/// A finished feed request, tagged with the account revision it was made for.
pub struct FeedCompletion {
    pub(crate) revision: CredentialRevision,
    pub(crate) outcome: Result<FeedResult, FeedFailure>,
}

impl<A: CredentialStore, C: WallClock> FeedJob<A, C> {
    /// Make at most one request.
    pub fn run(self) -> FeedCompletion {
        let cancel = Cancellation::new();
        let query = match &self.request {
            FeedRequest::Read { after } => FeedRequest::query(*after),
            FeedRequest::Older { before } => FeedRequest::older_query(*before),
            FeedRequest::Turn { entry, after } => FeedRequest::turn_query(entry, *after),
            FeedRequest::Replies {
                after,
                machine,
                answers,
                choices,
            } => FeedRequest::replies_query(*after, machine, *answers, *choices),
            FeedRequest::Upload { .. }
            | FeedRequest::Messages { .. }
            | FeedRequest::ReplyUpload { .. }
            | FeedRequest::ReplyStatus { .. }
            | FeedRequest::Sessions { .. }
            | FeedRequest::Resources { .. }
            | FeedRequest::Spend { .. }
            | FeedRequest::Logs { .. }
            | FeedRequest::Attachment { .. }
            | FeedRequest::Realtime
            | FeedRequest::MachineEnrol { .. }
            | FeedRequest::MachineRevoke { .. }
            | FeedRequest::NewSessionStatus { .. }
            | FeedRequest::SessionDeletionStatus { .. }
            | FeedRequest::SessionRenameStatus { .. }
            | FeedRequest::SessionMoveStatus { .. }
            | FeedRequest::WorkspaceChangeStatus { .. }
            | FeedRequest::Heartbeats { .. }
            | FeedRequest::HeartbeatActionStatus { .. }
            | FeedRequest::PairingOpen { .. }
            | FeedRequest::PairingStatus { .. } => String::new(),
        };
        let http = match &self.request {
            FeedRequest::Upload { body, .. } => FeedHttp::Upload(body),
            FeedRequest::Read { .. } | FeedRequest::Older { .. } => FeedHttp::Page(&query),
            FeedRequest::Messages { body } => FeedHttp::Messages(body),
            FeedRequest::Turn { .. } => FeedHttp::Turn(&query),
            FeedRequest::ReplyUpload { body } => FeedHttp::ReplyUpload(body),
            FeedRequest::Replies { .. } => FeedHttp::Replies(&query),
            FeedRequest::ReplyStatus { body } => FeedHttp::ReplyStatus(body),
            FeedRequest::Sessions { body } => FeedHttp::Sessions(body),
            FeedRequest::Resources { body } => FeedHttp::Resources(body),
            FeedRequest::Spend { body } => FeedHttp::Spend(body),
            FeedRequest::Logs { body } => FeedHttp::Logs(body),
            FeedRequest::Attachment { id, size } => FeedHttp::Attachment { id, size: *size },
            FeedRequest::Realtime => FeedHttp::Realtime,
            FeedRequest::MachineEnrol { body } => FeedHttp::MachineEnrol(body),
            FeedRequest::MachineRevoke { machine } => FeedHttp::MachineRevoke(machine),
            FeedRequest::NewSessionStatus { body } => FeedHttp::NewSessionStatus(body),
            FeedRequest::SessionDeletionStatus { body } => FeedHttp::SessionDeletionStatus(body),
            FeedRequest::SessionRenameStatus { body } => FeedHttp::SessionRenameStatus(body),
            FeedRequest::SessionMoveStatus { body } => FeedHttp::SessionMoveStatus(body),
            FeedRequest::WorkspaceChangeStatus { body } => FeedHttp::WorkspaceChangeStatus(body),
            FeedRequest::Heartbeats { body } => FeedHttp::Heartbeats(body),
            FeedRequest::HeartbeatActionStatus { body } => FeedHttp::HeartbeatActionStatus(body),
            FeedRequest::PairingOpen { body } => FeedHttp::PairingOpen(body),
            FeedRequest::PairingStatus { body } => FeedHttp::PairingStatus(body),
        };
        let outcome = self
            .account
            .consume_access_token(self.lease, |token| self.cloud.feed(token, http, &cancel))
            .map_err(|_| FeedFailure::Unauthorized)
            .and_then(|result| match result {
                Some(Ok(reply)) => match &self.request {
                    FeedRequest::Upload { .. } => wire::accepted(&reply).map(FeedResult::Accepted),
                    FeedRequest::Read { .. } | FeedRequest::Older { .. } => {
                        wire::page(&reply).map(FeedResult::Page)
                    }
                    FeedRequest::Messages { .. } => {
                        wire::stored(&reply).map(|_| FeedResult::Stored)
                    }
                    FeedRequest::Turn { .. } => wire::turn(&reply).map(FeedResult::Turn),
                    FeedRequest::ReplyUpload { .. } | FeedRequest::ReplyStatus { .. } => {
                        wire::reply(&reply).map(|received| match received {
                            wire::Received::Reply(reply) => FeedResult::Reply(reply),
                            wire::Received::Message(message) => FeedResult::Message(message),
                        })
                    }
                    FeedRequest::Replies { .. } => {
                        wire::replies(&reply).map(|read| match chat_refresh(&reply.body) {
                            Some(refresh) => FeedResult::RepliesWithRefresh(read, refresh),
                            None => FeedResult::Replies(read),
                        })
                    }
                    FeedRequest::Sessions { .. } => {
                        wire::sessions_stored(&reply).map(FeedResult::SessionsStored)
                    }
                    FeedRequest::Resources { .. } => {
                        wire::resources_stored(&reply).map(FeedResult::ResourcesStored)
                    }
                    FeedRequest::Spend { .. } => {
                        wire::spend_stored(&reply).map(|()| FeedResult::SpendStored)
                    }
                    FeedRequest::Logs { .. } => {
                        wire::logs_stored(&reply).map(FeedResult::LogsStored)
                    }
                    FeedRequest::Attachment { size, .. } => {
                        wire::download(reply, *size).map(FeedResult::Download)
                    }
                    FeedRequest::Realtime => wire::realtime(&reply).map(FeedResult::Realtime),
                    FeedRequest::MachineEnrol { .. } => {
                        crate::enrolment::enrolled(&reply).map(FeedResult::Enrolled)
                    }
                    FeedRequest::MachineRevoke { .. } => {
                        crate::enrolment::revoked(&reply).map(|()| FeedResult::Revoked)
                    }
                    FeedRequest::NewSessionStatus { .. } => super::new_sessions::reported(&reply)
                        .map(|()| FeedResult::NewSessionReported),
                    FeedRequest::SessionDeletionStatus { .. } => {
                        super::session_deletions::reported(&reply)
                            .map(|()| FeedResult::SessionDeletionReported)
                    }
                    FeedRequest::SessionRenameStatus { .. } => {
                        super::session_renames::reported(&reply)
                            .map(|()| FeedResult::SessionRenameReported)
                    }
                    FeedRequest::SessionMoveStatus { .. } => super::session_moves::reported(&reply)
                        .map(|()| FeedResult::SessionMoveReported),
                    FeedRequest::WorkspaceChangeStatus { .. } => {
                        super::workspace_changes::reported(&reply)
                            .map(|()| FeedResult::WorkspaceChangeReported)
                    }
                    FeedRequest::Heartbeats { .. } => {
                        super::heartbeats::stored(&reply).map(|()| FeedResult::HeartbeatsStored)
                    }
                    FeedRequest::HeartbeatActionStatus { .. } => {
                        super::heartbeat_actions::reported(&reply)
                            .map(|()| FeedResult::HeartbeatActionReported)
                    }
                    FeedRequest::PairingOpen { .. } => super::pairings::opened(&reply)
                        .map(|taken| FeedResult::PairingOpened { taken }),
                    FeedRequest::PairingStatus { .. } => {
                        super::pairings::reported(&reply).map(|()| FeedResult::PairingReported)
                    }
                },
                Some(Err(error)) => Err(transport(error)),
                // The sign-in changed meanwhile; the owner fences this completion.
                None => Err(FeedFailure::Unavailable(None)),
            });
        FeedCompletion {
            revision: self.revision,
            outcome,
        }
    }

    /// Ask for one suggestion on this turn, once, with the turn's lease.
    /// Only a `200` for the exact entry with a safe suggestion is returned;
    /// every other status, failure or malformed body gives no suggestion.
    pub(crate) fn run_suggestion(self) -> Option<String> {
        let entry = match &self.request {
            FeedRequest::Turn { entry, after: None } => entry,
            _ => return None,
        };
        if !crate::feed::is_entry_id(entry) {
            return None;
        }
        let entry = entry.clone();
        let cancel = Cancellation::new();
        let reply = self
            .account
            .consume_access_token(self.lease, |token| {
                self.cloud
                    .feed(token, FeedHttp::Suggestion(&entry), &cancel)
            })
            .ok()?
            .and_then(Result::ok)?;
        if reply.status != 200 {
            return None;
        }
        parse_suggestion(&entry, &reply.body)
    }
}

/// The replies page's optional chat refresh, parsed only when its key is
/// present so ordinary replies pages cost no more.
fn chat_refresh(body: &[u8]) -> Option<ChatRefresh> {
    const MARKER: &[u8] = br#""chat_refresh""#;
    if !body.windows(MARKER.len()).any(|window| window == MARKER) {
        return None;
    }
    #[derive(serde::Deserialize)]
    struct Aux {
        #[serde(default)]
        chat_refresh: Option<ChatRefresh>,
    }
    serde_json::from_slice::<Aux>(body).ok()?.chat_refresh
}

const MAX_SUGGESTION_BODY_BYTES: usize = 8 * 1024;
const MAX_SUGGESTION_CHARS: usize = 120;

/// Parse a suggestion reply for `entry`: exactly the two fields `entry` and
/// `suggestion` (a string or null), for this same entry, with a short,
/// trimmed, single-line suggestion free of control, bidi and question marks.
pub(crate) fn parse_suggestion(entry: &str, body: &[u8]) -> Option<String> {
    if body.len() > MAX_SUGGESTION_BODY_BYTES {
        return None;
    }
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Wire {
        entry: String,
        suggestion: serde_json::Value,
    }
    let wire: Wire = serde_json::from_slice(body).ok()?;
    if wire.entry != entry {
        return None;
    }
    match wire.suggestion {
        serde_json::Value::Null => None,
        serde_json::Value::String(text) => clean_suggestion(&text),
        _ => None,
    }
}

fn clean_suggestion(text: &str) -> Option<String> {
    if text.is_empty()
        || text.trim() != text
        || text.chars().count() > MAX_SUGGESTION_CHARS
        || text.chars().any(forbidden_suggestion_char)
    {
        return None;
    }
    Some(text.to_owned())
}

fn forbidden_suggestion_char(ch: char) -> bool {
    ch.is_control()
        || matches!(
            ch,
            '\u{00ad}'
                | '\u{061c}'
                | '\u{200b}'..='\u{200f}'
                | '\u{2028}'..='\u{202e}'
                | '\u{2060}'..='\u{2064}'
                | '\u{2066}'..='\u{206f}'
                | '\u{feff}'
                | '\u{fff9}'..='\u{fffb}'
                | '?'
                | '\u{00bf}'
                | '\u{061f}'
                | '\u{2047}'..='\u{2049}'
                | '\u{fe16}'
                | '\u{fe56}'
                | '\u{ff1f}'
        )
}

fn transport(error: CloudAIError) -> FeedFailure {
    match error {
        CloudAIError::Network(_) | CloudAIError::HttpStatus(_) | CloudAIError::Canceled => {
            FeedFailure::Unavailable(None)
        }
        _ => FeedFailure::Invalid,
    }
}

impl<A, C> fmt::Debug for FeedJob<A, C> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("FeedJob { bindings: [REDACTED] }")
    }
}

impl fmt::Debug for FeedCompletion {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("FeedCompletion")
            .field("ok", &self.outcome.is_ok())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{json, Value};

    use super::*;

    const ENTRY: &str = "entry-1";

    fn reply(suggestion: Value) -> Option<String> {
        let body = serde_json::to_vec(&json!({
            "entry": ENTRY,
            "suggestion": suggestion,
        }))
        .expect("encode reply");
        parse_suggestion(ENTRY, &body)
    }

    #[test]
    fn accepts_matching_entry_with_single_line_text() {
        assert_eq!(
            reply(json!("Try this next.")),
            Some("Try this next.".to_owned())
        );
    }

    #[test]
    fn rejects_null_and_mismatched_entry() {
        assert_eq!(reply(json!(null)), None);
        let body = serde_json::to_vec(&json!({
            "entry": "other-entry",
            "suggestion": "Try this next.",
        }))
        .expect("encode reply");
        assert_eq!(parse_suggestion(ENTRY, &body), None);
    }

    #[test]
    fn rejects_extraneous_fields() {
        let body = serde_json::to_vec(&json!({
            "entry": ENTRY,
            "suggestion": "Try this next.",
            "extra": true,
        }))
        .expect("encode reply");
        assert_eq!(parse_suggestion(ENTRY, &body), None);
    }

    #[test]
    fn rejects_bidi_text() {
        for suggestion in ["ok\u{202e}", "ok\u{200f}", "ok\u{2066}"] {
            assert_eq!(reply(json!(suggestion)), None, "{suggestion:?}");
        }
    }

    #[test]
    fn rejects_control_characters() {
        for suggestion in ["ok\u{0007}", "ok\t"] {
            assert_eq!(reply(json!(suggestion)), None, "{suggestion:?}");
        }
    }

    #[test]
    fn rejects_multiline_text() {
        assert_eq!(reply(json!("first\nsecond")), None);
    }

    #[test]
    fn rejects_questions() {
        for suggestion in ["next?", "next\u{00bf}", "next\u{ff1f}"] {
            assert_eq!(reply(json!(suggestion)), None, "{suggestion:?}");
        }
    }

    #[test]
    fn enforces_suggestion_length_boundary_and_trimming() {
        let max = "a".repeat(MAX_SUGGESTION_CHARS);
        assert_eq!(reply(json!(&max)), Some(max.clone()));
        let over = "a".repeat(MAX_SUGGESTION_CHARS + 1);
        assert_eq!(reply(json!(over)), None);
        assert_eq!(reply(json!("")), None);
        assert_eq!(reply(json!(" padded")), None);
    }

    #[test]
    fn enforces_body_size_boundary() {
        let mut body = serde_json::to_vec(&json!({
            "entry": ENTRY,
            "suggestion": "ok",
        }))
        .expect("encode reply");
        body.resize(MAX_SUGGESTION_BODY_BYTES, b' ');
        assert_eq!(parse_suggestion(ENTRY, &body), Some("ok".to_owned()));
        body.push(b' ');
        assert_eq!(parse_suggestion(ENTRY, &body), None);
    }

    #[test]
    fn rejects_malformed_or_mistyped_replies() {
        assert_eq!(parse_suggestion(ENTRY, b""), None);
        assert_eq!(parse_suggestion(ENTRY, b"{"), None);
        assert_eq!(parse_suggestion(ENTRY, br#"{"entry":"entry-1"}"#), None);
        assert_eq!(reply(json!(42)), None);
    }
}
