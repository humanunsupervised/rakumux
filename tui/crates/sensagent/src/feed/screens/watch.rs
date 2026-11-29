//! One watched session, on a thread of its own: attached as an observer
//! (never promoted, never resizing it, so every window showing it is left as
//! it is), its output fed to a passive emulator, and at most every
//! [`FRAME_EVERY`] when the screen changed, a frame in the outbox.

use std::sync::atomic::Ordering;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use session_core::api::{AttachRequest, ErrorCode, Role, StreamEvent};
use session_core::client::{AttachEvent, SessionApi};
use session_core::ids::SessionId;

use super::frame::{self, Ended, Screen};
use super::{Outbox, Shared};

/// Frames go at most this often.
const FRAME_EVERY: Duration = Duration::from_millis(500);
/// How long the stream is waited on before looking up (to stop, or send).
const STEP: Duration = Duration::from_millis(100);
/// The size asked for as an observer; the daemon answers with the terminal's own.
const OBSERVER_COLS: u16 = 80;
const OBSERVER_ROWS: u16 = 24;

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| i64::try_from(elapsed.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

fn decoded(checkpoint: &str) -> Vec<u8> {
    base64::engine::general_purpose::STANDARD
        .decode(checkpoint)
        .unwrap_or_default()
}

fn emulator(rows: u16, cols: u16, checkpoint: &str) -> vt::Emulator {
    let mut emulator = vt::Emulator::passive(rows.max(1), cols.max(1), 0);
    emulator.feed(&decoded(checkpoint));
    emulator
}

/// Watch session `id` until `shared.stop`, or its terminal ends (told as
/// `not_live`) or can't be read (`unavailable`); `shared.done` is set then.
pub(crate) fn watch(api: &dyn SessionApi, id: &SessionId, shared: &Shared, outbox: &Outbox) {
    let ended = follow(api, id, shared, outbox);
    if let Some(why) = ended {
        if !shared.stop.load(Ordering::SeqCst) {
            outbox.push(frame::end(id, why));
        }
    }
    shared.done.store(true, Ordering::SeqCst);
}

fn follow(api: &dyn SessionApi, id: &SessionId, shared: &Shared, outbox: &Outbox) -> Option<Ended> {
    let stream = match api.attach(AttachRequest {
        id: id.clone(),
        role: Role::Observer,
        cols: OBSERVER_COLS,
        rows: OBSERVER_ROWS,
    }) {
        Ok(stream) => stream,
        Err(error) if matches!(error.code, ErrorCode::SessionNotLive | ErrorCode::NotFound) => {
            return Some(Ended::NotLive)
        }
        Err(_) => return Some(Ended::Unavailable),
    };
    let attached = &stream.attached;
    let mut emulator = emulator(attached.rows, attached.cols, &attached.checkpoint);
    let mut sent: Option<Screen> = None;
    let mut seq: u64 = 0;
    let mut epoch = outbox.epoch();
    let mut changed = true;
    let mut card = shared.card.load(Ordering::SeqCst);
    let mut last_frame: Option<Instant> = None;
    loop {
        if shared.stop.load(Ordering::SeqCst) {
            stream.detach();
            return None;
        }
        let mut next = stream.recv_timeout(STEP);
        while let Some(event) = next {
            match event {
                AttachEvent::Output { bytes, .. } => {
                    emulator.feed(&bytes);
                    changed = true;
                }
                AttachEvent::Event(StreamEvent::Resized {
                    cols,
                    rows,
                    checkpoint,
                    ..
                }) => {
                    emulator = self::emulator(rows, cols, &checkpoint);
                    changed = true;
                }
                AttachEvent::Event(StreamEvent::Exited { .. }) => return Some(Ended::NotLive),
                // Output was dropped: what's on screen is no longer known.
                AttachEvent::Event(StreamEvent::Lagged { .. }) | AttachEvent::Closed(_) => {
                    return Some(Ended::Unavailable)
                }
                AttachEvent::Event(_) => {}
            }
            next = stream.try_recv();
        }
        let wants_card = shared.card.load(Ordering::SeqCst);
        if wants_card != card {
            card = wants_card;
            changed = true;
        }
        let resync = shared.resync.swap(false, Ordering::SeqCst) || outbox.epoch() != epoch;
        if resync {
            sent = None;
            changed = true;
        }
        let due = last_frame.is_none_or(|at| at.elapsed() >= FRAME_EVERY);
        if !changed || !due {
            continue;
        }
        let now = Screen::read(emulator.screen(), card);
        changed = false;
        if let Some(message) = frame::frame(id, seq, now_ms(), &now, sent.as_ref()) {
            seq += 1;
            last_frame = Some(Instant::now());
            let went_in = outbox.push(message);
            if went_in == epoch {
                sent = Some(now);
            } else {
                // Dropped (closed, or too many waiting): a whole frame next.
                epoch = went_in;
                sent = None;
                changed = true;
            }
        }
    }
}
