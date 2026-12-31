use super::*;
use serde_json::Value;
use std::collections::{BTreeSet, VecDeque};

const SESSION_ID: &str = "01ARZ3NDEKTSV4RRFFQ69G5FAV";
const REFRESH_ID: &str = "01ARZ3NDEKTSV4RRFFQ69G5FAW";
const CONVERSATION_ID: &str = "123e4567-e89b-12d3-a456-426614174000";
const OTHER_CONVERSATION_ID: &str = "123e4567-e89b-12d3-a456-426614174001";
const MACHINE: &str = "synthetic-machine";
const CROCKFORD: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

fn session_id() -> SessionId {
    SessionId::from_string(SESSION_ID.to_owned())
}

fn ulid_for(index: usize) -> String {
    assert!(index < 32 * 32, "ULID test suffix out of range");
    let mut id = String::from("01ARZ3NDEKTSV4RRFFQ69G5F");
    id.push(CROCKFORD[index / 32] as char);
    id.push(CROCKFORD[index % 32] as char);
    id
}

fn cursor(offset: u64) -> TranscriptCursor {
    TranscriptCursor {
        conversation: CONVERSATION_ID.to_owned(),
        offset,
        key: None,
        subagents: Vec::new(),
    }
}

fn message(id: String, position: u64, text: String) -> TranscriptMessage {
    TranscriptMessage {
        id,
        position,
        role: TranscriptRole::Assistant,
        at: None,
        parts: vec![TranscriptPart::Text {
            text,
            truncated: false,
        }],
        subagent: None,
    }
}

fn transcript_page(messages: Vec<TranscriptMessage>, offset: u64, more: bool) -> TranscriptPage {
    TranscriptPage {
        agent: "claude-code".to_owned(),
        conversation_id: CONVERSATION_ID.to_owned(),
        messages,
        cursor: cursor(offset),
        more,
    }
}

fn refresh_request(session: &SessionId) -> ChatRefresh {
    ChatRefresh {
        id: REFRESH_ID.to_owned(),
        session_id: session.as_str().to_owned(),
        agent: "claude-code".to_owned(),
        conversation_id: CONVERSATION_ID.to_owned(),
    }
}

fn enabled_sync(session: &SessionId, private: bool, now: Duration) -> ChatSync {
    let mut view = crate::source::fake::live_view(session, "/synthetic", 1);
    view.private = private;
    let mut sync = ChatSync::new(MACHINE.to_owned(), None);
    sync.set_enabled(true, now);
    sync.connected(std::slice::from_ref(&view));
    sync
}

fn upload_summary(request: FeedRequest) -> (Vec<String>, Option<Value>) {
    let body = match request {
        FeedRequest::Messages { body } => body,
        _ => panic!("expected an upload request"),
    };
    let body: Value = serde_json::from_slice(&body).expect("upload body is JSON");
    let ids = body
        .get("messages")
        .and_then(Value::as_array)
        .expect("upload body has messages")
        .iter()
        .map(|message| {
            message
                .get("id")
                .and_then(Value::as_str)
                .expect("uploaded message has an id")
                .to_owned()
        })
        .collect();
    (ids, body.get("refresh").cloned())
}

fn finish_ordinary(sync: &mut ChatSync, session: &SessionId, now: Duration) -> TranscriptCursor {
    match sync.next_work(now) {
        Some(ChatWork::Read {
            session: read_session,
            after,
            ..
        }) => {
            assert_eq!(&read_session, session);
            assert_eq!(after, None);
        }
        other => panic!("expected the ordinary read, got {other:?}"),
    }
    let ordinary_cursor = cursor(4_096);
    let ordinary_id = ulid_for(900);
    let page = transcript_page(
        vec![message(ordinary_id.clone(), 1, "ordinary".to_owned())],
        ordinary_cursor.offset,
        false,
    );
    sync.read_done(session.clone(), Ok(page), now);
    match sync.next_work(now) {
        Some(ChatWork::Upload(request)) => {
            let (ids, refresh) = upload_summary(request);
            assert_eq!(ids, vec![ordinary_id]);
            assert!(refresh.is_none());
        }
        other => panic!("expected the ordinary upload, got {other:?}"),
    }
    sync.upload_done(true, Ok(()), now);
    assert_eq!(sync.cursors.get(session), Some(ordinary_cursor.clone()));
    ordinary_cursor
}

#[test]
fn refresh_replays_fresh_latest_tail_and_marks_final_batch() {
    let session = session_id();
    let now = Duration::from_secs(30);
    let mut sync = enabled_sync(&session, false, now);
    let ordinary_cursor = finish_ordinary(&mut sync, &session, now);
    assert!(sync.next_work(now).is_none());

    sync.request_refresh(refresh_request(&session));

    let text = "x".repeat(128 * 1024);
    let mut pages = VecDeque::new();
    pages.push_back(transcript_page(
        (1..=40)
            .map(|index| message(ulid_for(index), index as u64, text.clone()))
            .collect(),
        100,
        true,
    ));
    pages.push_back(transcript_page(
        (41..=80)
            .map(|index| message(ulid_for(index), index as u64, text.clone()))
            .collect(),
        200,
        true,
    ));
    let mut last: Vec<TranscriptMessage> = (81..=105)
        .map(|index| message(ulid_for(index), index as u64, text.clone()))
        .collect();
    last.push(message(ulid_for(106), 106, String::new()));
    last.push(message(ulid_for(50), 50, text.clone()));
    pages.push_back(transcript_page(last, 300, false));

    let mut first_read = true;
    let mut uploads = Vec::new();
    let mut now = now;
    while let Some(work) = sync.next_work(now) {
        match work {
            ChatWork::Read {
                session: read_session,
                after,
                ..
            } => {
                assert_eq!(&read_session, &session);
                if first_read {
                    assert_eq!(after, None, "refresh must read from a fresh cursor");
                    first_read = false;
                }
                let page = pages.pop_front().expect("refresh read too many pages");
                sync.read_done(session.clone(), Ok(page), now);
            }
            ChatWork::Upload(request) => {
                uploads.push(upload_summary(request));
                sync.upload_done(true, Ok(()), now);
            }
        }
        now += Duration::from_secs(1);
    }
    assert!(!first_read, "refresh did not read the transcript");
    assert!(pages.is_empty(), "refresh did not read every page");
    assert!(
        uploads.len() > 1,
        "refresh should span more than one upload"
    );

    let expected: BTreeSet<String> = (6..=105).map(ulid_for).collect();
    let mut uploaded = Vec::new();
    for (position, (ids, refresh)) in uploads.iter().enumerate() {
        uploaded.extend(ids.iter().cloned());
        if position + 1 == uploads.len() {
            let refresh = refresh.as_ref().expect("final upload has refresh");
            assert_eq!(refresh.get("id").and_then(Value::as_str), Some(REFRESH_ID));
            let marker_ids: Vec<String> = refresh
                .get("ids")
                .and_then(Value::as_array)
                .expect("refresh has ids")
                .iter()
                .map(|id| id.as_str().expect("refresh id is a string").to_owned())
                .collect();
            let marker_set: BTreeSet<String> = marker_ids.iter().cloned().collect();
            assert_eq!(marker_ids.len(), 100, "refresh ids must be distinct");
            assert_eq!(&marker_set, &expected, "refresh ids must cover the tail");
        } else {
            assert!(
                refresh.is_none(),
                "refresh marker appeared before the final upload"
            );
        }
    }
    let uploaded_set: BTreeSet<String> = uploaded.iter().cloned().collect();
    assert_eq!(
        uploaded.len(),
        100,
        "only the latest 100 distinct messages upload"
    );
    assert_eq!(uploaded_set, expected);
    assert_eq!(sync.cursors.get(&session), Some(ordinary_cursor));
}

#[test]
fn refresh_refuses_private_session() {
    let session = session_id();
    let now = Duration::from_secs(30);
    let mut sync = enabled_sync(&session, true, now);
    assert!(sync.next_work(now).is_none());
    sync.request_refresh(refresh_request(&session));
    assert!(sync.next_work(now).is_none());
    assert!(sync.next_work(now + READ_EVERY).is_none());
}

#[test]
fn refresh_refuses_unknown_session_and_mismatched_page() {
    let session = session_id();
    let now = Duration::from_secs(30);

    let mut sync = enabled_sync(&session, false, now);
    finish_ordinary(&mut sync, &session, now);
    let mut unknown = refresh_request(&session);
    unknown.session_id = ulid_for(500);
    sync.request_refresh(unknown);
    assert!(sync.next_work(now).is_none());
    assert!(sync.next_work(now + READ_EVERY).is_none());

    for (agent, conversation_id) in [
        ("claude-code", OTHER_CONVERSATION_ID),
        ("other-agent", CONVERSATION_ID),
    ] {
        let mut sync = enabled_sync(&session, false, now);
        finish_ordinary(&mut sync, &session, now);
        sync.request_refresh(refresh_request(&session));
        match sync.next_work(now) {
            Some(ChatWork::Read {
                session: read_session,
                after,
                ..
            }) => {
                assert_eq!(&read_session, &session);
                assert_eq!(after, None);
            }
            other => panic!("expected the refresh read, got {other:?}"),
        }
        let mut page = transcript_page(
            vec![message(ulid_for(700), 1, "mismatch".to_owned())],
            500,
            false,
        );
        page.agent = agent.to_owned();
        page.conversation_id = conversation_id.to_owned();
        sync.read_done(session.clone(), Ok(page), now);
        assert!(sync.next_work(now).is_none());
        assert!(sync.next_work(now + READ_RETRY).is_none());
    }
}
