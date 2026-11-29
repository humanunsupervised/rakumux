use std::net::TcpListener;
use std::sync::mpsc;
use std::thread;

use super::*;

const NOW: Duration = Duration::from_secs(100);

fn token(url: &str) -> RealtimeToken {
    RealtimeToken {
        url: url.into(),
        token: "v1.synthetic-claims.synthetic-signature".into(),
    }
}

#[test]
fn a_token_is_asked_for_once_on_and_a_connection_follows() {
    let mut pokes = PokeSync::new();
    assert!(!pokes.next_request(NOW), "not before the feed is on");
    assert!(!pokes.set_enabled(true, NOW));
    assert!(pokes.next_request(NOW));
    assert!(!pokes.next_request(NOW), "one request at a time");
    let (got, generation) = pokes
        .token_done(true, Ok(token("wss://realtime.example/v1/connect")), NOW)
        .unwrap();
    assert_eq!(got.url, "wss://realtime.example/v1/connect");
    assert!(pokes.current(generation));
    assert!(!pokes.next_request(NOW), "not while connected");
    pokes.connected();
    // Closed: connected again a second later, then backing off.
    pokes.closed(NOW);
    assert!(!pokes.current(generation));
    assert!(!pokes.next_request(NOW));
    assert!(pokes.next_request(NOW + RETRY_MIN));
    let (_, again) = pokes
        .token_done(true, Ok(token("wss://realtime.example/v1/connect")), NOW)
        .unwrap();
    assert!(again > generation);
    pokes.closed(NOW);
    assert!(!pokes.next_request(NOW + RETRY_MIN));
    assert!(pokes.next_request(NOW + 2 * RETRY_MIN));
}

#[test]
fn a_cloud_without_pokes_is_asked_again_much_later() {
    let mut pokes = PokeSync::new();
    pokes.set_enabled(true, NOW);
    assert!(pokes.next_request(NOW));
    assert_eq!(pokes.token_done(true, Err(FeedFailure::Invalid), NOW), None);
    assert!(!pokes.next_request(NOW + RETRY_MAX));
    assert!(pokes.next_request(NOW + NOT_OFFERED_WAIT));
}

#[test]
fn turning_off_stops_the_connection_and_its_events_count_no_more() {
    let mut pokes = PokeSync::new();
    pokes.set_enabled(true, NOW);
    pokes.next_request(NOW);
    let (_, generation) = pokes
        .token_done(true, Ok(token("wss://realtime.example/v1/connect")), NOW)
        .unwrap();
    assert!(
        pokes.set_enabled(false, NOW),
        "the running connection stops"
    );
    assert!(!pokes.current(generation));
    assert!(!pokes.next_request(NOW));
    // A token asked for by an account signed out since is dropped.
    pokes.set_enabled(true, NOW);
    pokes.next_request(NOW);
    assert_eq!(
        pokes.token_done(false, Ok(token("wss://realtime.example/v1/connect")), NOW),
        None
    );
}

#[test]
fn only_a_poke_is_a_poke() {
    assert!(is_poke(r#"{"version":1,"type":"poke"}"#));
    assert!(!is_poke(r#"{"version":1,"type":"poke","text":"a reply"}"#));
    assert!(!is_poke(r#"{"version":2,"type":"poke"}"#));
    assert!(!is_poke("pong"));
}

#[test]
fn a_connection_hears_pokes_until_the_server_closes_it() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (seen, header) = mpsc::channel();
    let server = thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        let mut socket = tungstenite::accept_hdr(
            stream,
            |request: &tungstenite::handshake::server::Request, response| {
                let authorization = request
                    .headers()
                    .get("authorization")
                    .map(|v| v.to_str().unwrap().to_owned());
                seen.send((request.uri().path().to_owned(), authorization))
                    .unwrap();
                Ok(response)
            },
        )
        .unwrap();
        socket.send(tungstenite::Message::text("pong")).unwrap();
        socket
            .send(tungstenite::Message::text(r#"{"version":1,"type":"poke"}"#))
            .unwrap();
        socket
            .send(tungstenite::Message::text(r#"{"version":1,"type":"poke"}"#))
            .unwrap();
        socket
            .close(Some(tungstenite::protocol::CloseFrame {
                code: tungstenite::protocol::frame::coding::CloseCode::Library(4000),
                reason: "replaced".into(),
            }))
            .unwrap();
        // Until the client answers the close.
        while socket.read().is_ok() {}
    });
    let stop = AtomicBool::new(false);
    let mut events = Vec::new();
    listen(
        &token(&format!("ws://127.0.0.1:{port}/v1/connect")),
        &stop,
        None,
        |event| {
            events.push(event);
            true
        },
    );
    server.join().unwrap();
    assert_eq!(
        header.recv().unwrap(),
        (
            "/v1/connect".to_owned(),
            Some("Bearer v1.synthetic-claims.synthetic-signature".to_owned())
        ),
        "the token goes as the bearer, never in the URL"
    );
    assert_eq!(
        events,
        [
            PokeEvent::Connected,
            PokeEvent::Poked,
            PokeEvent::Poked,
            PokeEvent::Closed
        ]
    );
}

#[test]
fn a_connection_stops_when_asked_and_says_nothing_more() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        let mut socket = tungstenite::accept(stream).unwrap();
        while socket.read().is_ok() {}
    });
    let stop = Arc::new(AtomicBool::new(false));
    let stopper = stop.clone();
    let mut events = Vec::new();
    listen(
        &token(&format!("ws://127.0.0.1:{port}/v1/connect")),
        &stop,
        None,
        |event| {
            events.push(event);
            stopper.store(true, Ordering::SeqCst);
            true
        },
    );
    server.join().unwrap();
    assert_eq!(events, [PokeEvent::Connected, PokeEvent::Closed]);
}

#[test]
fn nowhere_to_connect_is_closed_at_once() {
    let stop = AtomicBool::new(false);
    for url in [
        "ws://realtime.example/v1/connect",
        "https://realtime.example/v1/connect",
    ] {
        let mut events = Vec::new();
        listen(&token(url), &stop, None, |event| {
            events.push(event);
            true
        });
        assert_eq!(events, [PokeEvent::Closed], "{url}");
    }
    // Nothing listens there.
    let port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let mut events = Vec::new();
    listen(
        &token(&format!("ws://127.0.0.1:{port}/v1/connect")),
        &stop,
        None,
        |event| {
            events.push(event);
            true
        },
    );
    assert_eq!(events, [PokeEvent::Closed]);
}

/// Against a realtime worker running on this machine, with a token for it
/// (`RAKUMUX_REALTIME_TEST_URL`, `RAKUMUX_REALTIME_TEST_TOKEN`): poke its
/// account within 30 s of starting. Run with `--ignored`.
#[test]
#[ignore]
fn a_running_worker_pokes() {
    let token = RealtimeToken {
        url: std::env::var("RAKUMUX_REALTIME_TEST_URL").unwrap(),
        token: std::env::var("RAKUMUX_REALTIME_TEST_TOKEN").unwrap(),
    };
    let stop = Arc::new(AtomicBool::new(false));
    let watchdog = stop.clone();
    thread::spawn(move || {
        thread::sleep(Duration::from_secs(30));
        watchdog.store(true, Ordering::SeqCst);
    });
    let mut events = Vec::new();
    listen(&token, &stop, None, |event| {
        if event == PokeEvent::Poked {
            stop.store(true, Ordering::SeqCst);
        }
        events.push(event);
        true
    });
    assert_eq!(
        events,
        [PokeEvent::Connected, PokeEvent::Poked, PokeEvent::Closed]
    );
}

#[test]
fn machines_dropped_together_reconnect_spread_over_ten_seconds() {
    // A deploy closes every machine's connection in the same second: each waits its backoff and
    // a random part of ten seconds more, so they don't all come back in the next one.
    for (point, after) in [(0.0, RETRY_MIN), (0.5, RETRY_MIN + Duration::from_secs(5))] {
        crate::jitter::testing::spread(point, || {
            let mut pokes = PokeSync::new();
            pokes.set_enabled(true, NOW);
            assert!(pokes.next_request(NOW));
            pokes.token_done(true, Ok(token("wss://realtime.example/v1/connect")), NOW);
            pokes.connected();
            pokes.closed(NOW);
            assert!(!pokes.next_request(NOW + after - Duration::from_millis(1)));
            assert!(pokes.next_request(NOW + after));
        });
    }
}

#[test]
fn a_failed_token_request_waits_its_backoff_or_up_to_half_again_never_less() {
    crate::jitter::testing::spread(0.5, || {
        let mut pokes = PokeSync::new();
        pokes.set_enabled(true, NOW);
        assert!(pokes.next_request(NOW));
        pokes.token_done(true, Err(FeedFailure::Unavailable(None)), NOW);
        let wait = RETRY_MIN.mul_f64(1.25);
        assert!(!pokes.next_request(NOW + wait - Duration::from_millis(1)));
        assert!(pokes.next_request(NOW + wait));
        // A wait rakumux.com names is never cut short.
        pokes.token_done(
            true,
            Err(FeedFailure::RateLimited(Some(Duration::from_secs(40)))),
            NOW,
        );
        assert!(!pokes.next_request(NOW + Duration::from_secs(40)));
        assert!(pokes.next_request(NOW + Duration::from_secs(50)));
    });
}

#[test]
fn only_a_screen_wanted_of_session_ids_is_one() {
    let a = "01M8KDCSXRQ5GMVZHZRJ50G5X7";
    let (sessions, resync) = screen_wanted(&format!(
        r#"{{"version":1,"type":"screen_wanted","sessions":["{a}"],"resync":["{a}"]}}"#
    ))
    .expect("wanted");
    assert_eq!(sessions, [SessionId::from_string(a)]);
    assert_eq!(resync, sessions);
    assert_eq!(
        screen_wanted(r#"{"version":1,"type":"screen_wanted","sessions":[]}"#),
        Some((Vec::new(), Vec::new()))
    );
    assert_eq!(
        screen_wanted(r#"{"version":1,"type":"screen_wanted","sessions":["../x"]}"#),
        None
    );
    assert_eq!(screen_wanted(r#"{"version":1,"type":"poke"}"#), None);
}

#[test]
fn with_screens_it_says_hello_hears_what_is_wanted_and_sends_frames() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (heard, received) = mpsc::channel();
    let a = "01M8KDCSXRQ5GMVZHZRJ50G5X7";
    let server = thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        let mut socket = tungstenite::accept(stream).unwrap();
        // The hello comes first.
        let hello = socket.read().unwrap().into_text().unwrap().to_string();
        heard.send(hello).unwrap();
        socket
            .send(tungstenite::Message::text(format!(
                r#"{{"version":1,"type":"screen_wanted","sessions":["{a}"]}}"#
            )))
            .unwrap();
        // A frame the client queued once it heard that.
        loop {
            let message = socket.read().unwrap();
            if let tungstenite::Message::Text(text) = message {
                if text.as_str() != "ping" {
                    heard.send(text.to_string()).unwrap();
                    break;
                }
            }
        }
        let _ = socket.close(None);
        while socket.read().is_ok() {}
    });
    let stop = AtomicBool::new(false);
    let outbox = Outbox::default();
    outbox.set_open(true);
    let mut events = Vec::new();
    listen(
        &token(&format!("ws://127.0.0.1:{port}/v1/connect")),
        &stop,
        Some(&outbox),
        |event| {
            if matches!(event, PokeEvent::ScreenWanted { .. }) {
                outbox.push(r#"{"type":"screen"}"#.into());
            }
            events.push(event);
            true
        },
    );
    server.join().unwrap();
    assert_eq!(
        received.recv().unwrap(),
        r#"{"version":1,"type":"hello","capabilities":["live_screens"]}"#
    );
    assert_eq!(received.recv().unwrap(), r#"{"type":"screen"}"#);
    assert_eq!(
        events,
        [
            PokeEvent::Connected,
            PokeEvent::ScreenWanted {
                sessions: vec![SessionId::from_string(a)],
                resync: Vec::new()
            },
            PokeEvent::Closed
        ]
    );
}
