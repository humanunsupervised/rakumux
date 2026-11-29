use std::cell::RefCell;
use std::rc::Rc;

use super::*;

const A: &str = "01M8KDCSXRQ5GMVZHZRJ50G5X7";
const B: &str = "01M8KDBD1EK95GEX3GJY4SWXS4";

fn id(text: &str) -> SessionId {
    SessionId::from_string(text)
}

/// A sync whose watchers are recorded, not started.
fn sync() -> (ScreenSync, Rc<RefCell<Vec<(SessionId, Arc<Shared>)>>>) {
    let started = Rc::new(RefCell::new(Vec::new()));
    let record = started.clone();
    let outbox = Outbox::default();
    let mut sync = ScreenSync::new(
        outbox,
        Box::new(move |id, shared| {
            record.borrow_mut().push((id.clone(), shared));
            true
        }),
    );
    sync.set_enabled(true);
    sync.connection(true);
    (sync, started)
}

fn live(_: &SessionId) -> Target {
    Target::Watch { card: true }
}

fn reasons(outbox: &Outbox) -> Vec<String> {
    outbox
        .take()
        .iter()
        .map(|message| {
            let value: serde_json::Value = serde_json::from_str(message).expect("json");
            format!(
                "{} {}",
                value["session"].as_str().unwrap_or(""),
                value["reason"].as_str().unwrap_or("")
            )
        })
        .collect()
}

#[test]
fn a_wanted_session_is_watched_until_it_leaves_the_set() {
    let (mut sync, started) = sync();
    let now = Duration::from_secs(10);
    sync.wanted(&[id(A), id(B)], &[], now);
    sync.follow(now, &live);
    assert_eq!(sync.watching(), [id(B), id(A)]);
    assert_eq!(started.borrow().len(), 2);

    sync.wanted(&[id(A)], &[], now);
    sync.follow(now, &live);
    assert_eq!(sync.watching(), [id(A)]);
    let stopped = started
        .borrow()
        .iter()
        .find(|(watched, _)| *watched == id(B))
        .map(|(_, shared)| shared.clone());
    assert!(stopped.expect("b").stop.load(Ordering::SeqCst));
    // Following again starts nothing new.
    sync.follow(now, &live);
    assert_eq!(started.borrow().len(), 2);
}

#[test]
fn nothing_said_for_half_a_minute_stops_every_watcher() {
    let (mut sync, started) = sync();
    sync.wanted(&[id(A)], &[], Duration::from_secs(10));
    sync.follow(Duration::from_secs(10), &live);
    sync.follow(Duration::from_secs(39), &live);
    assert_eq!(sync.watching(), [id(A)]);
    sync.follow(Duration::from_secs(40), &live);
    assert!(sync.watching().is_empty());
    assert!(started.borrow()[0].1.stop.load(Ordering::SeqCst));
}

#[test]
fn a_private_or_ended_session_is_told_once_and_never_watched() {
    let (mut sync, started) = sync();
    let now = Duration::from_secs(1);
    sync.wanted(&[id(A), id(B)], &[], now);
    let target = |session: &SessionId| {
        if *session == id(A) {
            Target::Private
        } else {
            Target::NotLive
        }
    };
    sync.follow(now, &target);
    sync.follow(now, &target);
    assert!(started.borrow().is_empty());
    let mut told = reasons(sync.outbox());
    told.sort();
    assert_eq!(told, [format!("{B} not_live"), format!("{A} private")]);
    // A viewer that came again (resync) is told again.
    sync.wanted(&[id(A), id(B)], &[id(A)], now);
    sync.follow(now, &target);
    assert_eq!(reasons(sync.outbox()), [format!("{A} private")]);
}

#[test]
fn a_session_turning_private_stops_its_watcher() {
    let (mut sync, started) = sync();
    let now = Duration::from_secs(1);
    sync.wanted(&[id(A)], &[], now);
    sync.follow(now, &live);
    sync.follow(now, &|_: &SessionId| Target::Private);
    assert!(started.borrow()[0].1.stop.load(Ordering::SeqCst));
    assert_eq!(reasons(sync.outbox()), [format!("{A} private")]);
}

#[test]
fn resync_and_the_card_reach_the_watcher() {
    let (mut sync, started) = sync();
    let now = Duration::from_secs(1);
    sync.wanted(&[id(A)], &[], now);
    sync.follow(now, &|_: &SessionId| Target::Watch { card: false });
    let shared = started.borrow()[0].1.clone();
    assert!(!shared.card.load(Ordering::SeqCst));
    sync.wanted(&[id(A)], &[id(A)], now);
    sync.follow(now, &live);
    assert!(shared.resync.load(Ordering::SeqCst));
    assert!(shared.card.load(Ordering::SeqCst));
}

#[test]
fn a_watcher_that_ended_starts_again_a_little_later() {
    let (mut sync, started) = sync();
    sync.wanted(&[id(A)], &[], Duration::from_secs(1));
    sync.follow(Duration::from_secs(1), &live);
    started.borrow()[0].1.done.store(true, Ordering::SeqCst);
    sync.follow(Duration::from_secs(3), &live);
    assert_eq!(started.borrow().len(), 1);
    sync.follow(Duration::from_secs(6), &live);
    assert_eq!(started.borrow().len(), 2);
}

#[test]
fn off_or_a_closed_connection_forgets_everything() {
    let (mut sync, started) = sync();
    sync.wanted(&[id(A)], &[], Duration::from_secs(1));
    sync.follow(Duration::from_secs(1), &live);
    sync.connection(false);
    assert!(started.borrow()[0].1.stop.load(Ordering::SeqCst));
    sync.follow(Duration::from_secs(2), &live);
    assert!(sync.watching().is_empty());
    // Closed, frames go nowhere.
    let epoch = sync.outbox().epoch();
    assert_eq!(sync.outbox().push("x".into()), epoch);
    assert!(sync.outbox().take().is_empty());

    sync.set_enabled(false);
    sync.wanted(&[id(A)], &[], Duration::from_secs(3));
    sync.follow(Duration::from_secs(3), &live);
    assert!(sync.watching().is_empty());
}

#[test]
fn a_full_outbox_drops_what_waits_and_says_so() {
    let outbox = Outbox::default();
    outbox.set_open(true);
    let epoch = outbox.epoch();
    for n in 0..MAX_QUEUED {
        assert_eq!(outbox.push(n.to_string()), epoch);
    }
    assert_ne!(outbox.push("more".into()), epoch);
    assert!(outbox.take().is_empty());
}
