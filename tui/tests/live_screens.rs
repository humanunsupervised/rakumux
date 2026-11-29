//! Live screens, end to end: the real daemon, the real account service
//! (signed in as an enrolled machine), a local rakumux.com
//! (`mid_turn/fake_cloud.rs`) and a local realtime worker (here). While the
//! worker says a session is watched (`screen_wanted`), the service sends what
//! its terminal shows (`contracts/feed/` `screen`): a whole frame, then only
//! the rows that changed, masked, with Claude Code's card while it works (the
//! stand-in of `mid_turn/claude.sh`); it reads as an observer, so the session
//! keeps its size and nobody's control; a controller's resize sends the whole
//! screen again; a session no longer wanted sends nothing more; one that ends
//! says so (`screen_end`). Temp dirs only; no network beyond 127.0.0.1.
#![cfg(target_os = "linux")]

#[path = "mid_turn/certs.rs"]
mod certs;
#[allow(dead_code)]
#[path = "mid_turn/fake_cloud.rs"]
mod fake_cloud;

use std::collections::BTreeMap;
use std::net::TcpListener;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use fake_cloud::{ulid, FakeCloud, Machine};
use serde_json::{json, Value};
use session_core::api::{AttachRequest, CreateSession, Role};
use session_core::client::{AuthMode, Client, ClientConfig, SessionApi};
use session_core::ids::SessionId;
use session_core::model::{Lifecycle, ScopeRoot, SessionView};
use session_core::paths::{Layout, Registration};

const TUI: &str = env!("CARGO_BIN_EXE_tui");
const MACHINE: &str = "e2e-screens";
const CONVERSATION: &str = "5c1d8b63-af2e-4071-9d3c-6e8fa02b3c4d";
const TOKEN: &str = "v1.e2e-realtime-claims.e2e-realtime-signature";
/// A secret the logs session prints, which never leaves the machine.
const SECRET: &str = "ghp_aBcDeFgHiJkLmNoPqRsTuVwXyZ0123456789";
const BOUND: Duration = Duration::from_secs(45);

struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        // SAFETY: kill(2) on our own child's pid.
        unsafe {
            libc::kill(self.0.id() as libc::pid_t, libc::SIGTERM);
        }
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            if let Ok(Some(_)) = self.0.try_wait() {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn private(path: &Path, value: &Value) {
    std::fs::write(path, value.to_string()).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).unwrap();
}

/// Claude Code's folder for a project's conversations.
fn project_slug(folder: &Path) -> String {
    folder
        .display()
        .to_string()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect()
}

/// The screen of a detection fixture (`crates/ptyd/tests/fixtures/detect/`).
fn fixture_screen(name: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("crates/ptyd/tests/fixtures/detect")
        .join(format!("{name}.txt"));
    let text = std::fs::read_to_string(path).unwrap();
    text.split_once("\n---\n").unwrap().1.to_string()
}

fn ptyd_binary() -> PathBuf {
    let path = Path::new(TUI).with_file_name("rakumux-ptyd");
    assert!(
        path.is_file(),
        "build the workspace first: {}",
        path.display()
    );
    path
}

/// A local realtime worker: admits the machine with [`TOKEN`], keeps what it
/// sends, and sends it `screen_wanted` (again every 5 s, as the real one does
/// at least every 10 s while someone watches).
struct Worker {
    url: String,
    heard: Arc<Mutex<Vec<Value>>>,
    outgoing: Arc<Mutex<Option<mpsc::Sender<String>>>>,
    wanted: Arc<Mutex<Option<String>>>,
    refused: Arc<Mutex<usize>>,
}

impl Worker {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!(
            "ws://127.0.0.1:{}/v1/connect",
            listener.local_addr().unwrap().port()
        );
        let worker = Self {
            url,
            heard: Arc::default(),
            outgoing: Arc::default(),
            wanted: Arc::default(),
            refused: Arc::default(),
        };
        let (heard, outgoing, refused) = (
            worker.heard.clone(),
            worker.outgoing.clone(),
            worker.refused.clone(),
        );
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else { continue };
                let (heard, outgoing, refused) = (heard.clone(), outgoing.clone(), refused.clone());
                std::thread::spawn(move || serve(stream, &heard, &outgoing, &refused));
            }
        });
        let (outgoing, wanted) = (worker.outgoing.clone(), worker.wanted.clone());
        std::thread::spawn(move || loop {
            std::thread::sleep(Duration::from_secs(5));
            let message = wanted.lock().unwrap().clone();
            if let (Some(message), Some(out)) = (message, outgoing.lock().unwrap().as_ref()) {
                let _ = out.send(message);
            }
        });
        worker
    }

    /// Say these sessions are watched now, the whole set; `resync` first.
    fn want(&self, sessions: &[&SessionId], resync: &[&SessionId]) {
        let ids = |list: &[&SessionId]| {
            list.iter()
                .map(|id| id.as_str().to_owned())
                .collect::<Vec<_>>()
        };
        let message = json!({"version": 1, "type": "screen_wanted",
            "sessions": ids(sessions), "resync": ids(resync)})
        .to_string();
        let again =
            json!({"version": 1, "type": "screen_wanted", "sessions": ids(sessions)}).to_string();
        *self.wanted.lock().unwrap() = Some(again);
        let out = self.outgoing.lock().unwrap();
        out.as_ref()
            .expect("the machine connected")
            .send(message)
            .unwrap();
    }

    fn heard(&self) -> Vec<Value> {
        self.heard.lock().unwrap().clone()
    }

    /// `session`'s frames, in order.
    fn frames(&self, session: &SessionId) -> Vec<Value> {
        self.heard()
            .into_iter()
            .filter(|message| message["type"] == "screen" && message["session"] == session.as_str())
            .collect()
    }

    /// `session`'s screen as a viewer has it after every frame so far:
    /// `(cols, rows, row texts)`; each delta must follow the frame before it.
    fn screen(&self, session: &SessionId) -> Option<(u64, u64, Vec<String>)> {
        let mut shown: Option<(u64, u64, BTreeMap<u64, String>)> = None;
        let mut seq = None;
        for frame in self.frames(session) {
            let at = frame["seq"].as_u64().unwrap();
            if frame["full"] == true {
                shown = Some((
                    frame["cols"].as_u64().unwrap(),
                    frame["rows"].as_u64().unwrap(),
                    BTreeMap::new(),
                ));
            } else {
                assert_eq!(
                    seq.map(|seq: u64| seq + 1),
                    Some(at),
                    "a delta after a gap: {frame}"
                );
            }
            seq = Some(at);
            let (_, _, rows) = shown.as_mut().expect("a whole frame first");
            for line in frame["lines"].as_array().unwrap() {
                rows.insert(
                    line["row"].as_u64().unwrap(),
                    line["text"].as_str().unwrap().to_owned(),
                );
            }
        }
        shown.map(|(cols, rows, lines)| {
            let texts = (0..rows)
                .map(|row| lines.get(&row).cloned().unwrap_or_default())
                .collect();
            (cols, rows, texts)
        })
    }
}

fn serve(
    stream: std::net::TcpStream,
    heard: &Mutex<Vec<Value>>,
    outgoing: &Mutex<Option<mpsc::Sender<String>>>,
    refused: &Mutex<usize>,
) {
    let mut admitted = false;
    let Ok(mut socket) = tungstenite::accept_hdr(
        stream,
        |request: &tungstenite::handshake::server::Request, response| {
            admitted = request
                .headers()
                .get("authorization")
                .and_then(|value| value.to_str().ok())
                == Some(format!("Bearer {TOKEN}").as_str());
            Ok(response)
        },
    ) else {
        return;
    };
    if !admitted {
        *refused.lock().unwrap() += 1;
        let _ = socket.close(None);
        return;
    }
    let (send, receive) = mpsc::channel();
    *outgoing.lock().unwrap() = Some(send);
    socket
        .get_ref()
        .set_read_timeout(Some(Duration::from_millis(20)))
        .unwrap();
    loop {
        match socket.read() {
            Ok(tungstenite::Message::Text(text)) if text.as_str() != "ping" => {
                heard
                    .lock()
                    .unwrap()
                    .push(serde_json::from_str(text.as_str()).unwrap());
            }
            Ok(tungstenite::Message::Close(_)) => return,
            Ok(_) => {}
            Err(tungstenite::Error::Io(error))
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) => {}
            Err(_) => return,
        }
        while let Ok(message) = receive.try_recv() {
            if socket.send(tungstenite::Message::text(message)).is_err() {
                return;
            }
        }
    }
}

struct World {
    _dir: tempfile::TempDir,
    root: PathBuf,
    layout: Layout,
    home: PathBuf,
    claude: PathBuf,
    work: PathBuf,
    stand_in: PathBuf,
    ca: PathBuf,
    cloud: FakeCloud,
    worker: Worker,
}

impl World {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let layout = Layout::with_home(root.join("rakumux"));
        let (home, claude, work, stand_in) = (
            root.join("home"),
            root.join("claude"),
            root.join("work"),
            root.join("stand-in"),
        );
        for path in [
            &home,
            &work,
            &claude.join("sessions"),
            &claude.join("projects").join(project_slug(&work)),
            &stand_in.join("screens"),
            &stand_in.join("control"),
            &root.join("bin"),
        ] {
            std::fs::create_dir_all(path).unwrap();
        }
        let certs = certs::TestCerts::new();
        let ca = root.join("ca.pem");
        std::fs::write(&ca, &certs.ca_pem).unwrap();
        let id = ulid();
        let secret = format!("rkm_{}", format!("{}{}", ulid(), ulid()).get(..43).unwrap());
        let sensagent = layout.home.join("sensagent");
        std::fs::create_dir_all(&sensagent).unwrap();
        std::fs::set_permissions(&sensagent, std::fs::Permissions::from_mode(0o700)).unwrap();
        private(
            &sensagent.join("machine-credential.json"),
            &json!({"version": 1, "machine_id": id, "secret": secret,
                "account": {"subject": "user_e2e", "email": "e2e@example.com", "email_verified": true}}),
        );
        private(
            &sensagent.join("machine.json"),
            &json!({"version": 1, "id": id, "base": MACHINE, "renames": 0}),
        );
        let cloud = FakeCloud::start(
            &certs,
            Machine {
                name: MACHINE.into(),
                id,
                secret,
            },
        );
        let worker = Worker::start();
        cloud.state().realtime = Some((worker.url.clone(), TOKEN.into()));
        let world = Self {
            _dir: dir,
            root,
            layout,
            home,
            claude,
            work,
            stand_in,
            ca,
            cloud,
            worker,
        };
        // The stand-in for Claude Code, kept at work (`mid_turn/claude.sh`).
        let script = world.root.join("bin").join("claude");
        std::fs::write(&script, include_str!("mid_turn/claude.sh")).unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let screens = world.stand_in.join("screens");
        let working = fixture_screen("claude_working_model_turn");
        let (top, bottom) = working
            .split_once("✶ Pondering… (34s · ↓ 1.8k tokens)")
            .unwrap();
        std::fs::write(screens.join("working_top.txt"), top).unwrap();
        std::fs::write(screens.join("working_bottom.txt"), bottom).unwrap();
        std::fs::write(
            screens.join("asking.txt"),
            fixture_screen("claude_blocked_bash_permission"),
        )
        .unwrap();
        std::fs::write(
            screens.join("idle.txt"),
            fixture_screen("claude_idle_after_turn"),
        )
        .unwrap();
        world
    }

    fn command(&self, program: &Path) -> Command {
        let mut command = Command::new(program);
        for name in [
            session_core::env::SESSION_ID,
            session_core::env::SESSION_TOKEN,
            session_core::env::SOCKET,
            session_core::env::BIN,
            "XDG_RUNTIME_DIR",
            "RAKUMUX_CLOUD_ORIGIN",
            "RAKUMUX_CLOUD_CA",
        ] {
            command.env_remove(name);
        }
        command
            .env(session_core::env::HOME, &self.layout.home)
            .env("HOME", &self.home)
            .env("CLAUDE_CONFIG_DIR", &self.claude)
            .env("SHELL", "/bin/bash")
            .stdin(Stdio::null())
            .stdout(Stdio::null());
        command
    }

    fn client(&self) -> Client {
        Client::connect(ClientConfig {
            layout: self.layout.clone(),
            client_name: "e2e".into(),
            version: "test".into(),
            auth: AuthMode::User,
            spawn: false,
            ptyd_path: None,
        })
        .unwrap()
    }

    fn create(
        &self,
        client: &Client,
        name: &str,
        argv: Vec<String>,
        env: Vec<(&str, String)>,
    ) -> SessionView {
        let path = std::env::var("PATH").unwrap_or_else(|_| "/usr/bin:/bin".into());
        let mut all = vec![
            ("PATH".to_owned(), path),
            ("HOME".to_owned(), self.home.display().to_string()),
            ("SHELL".to_owned(), "/bin/bash".to_owned()),
        ];
        all.extend(
            env.into_iter()
                .map(|(name, value)| (name.to_owned(), value)),
        );
        client
            .create(CreateSession {
                scope: Some(ScopeRoot::resolve(&self.work).unwrap()),
                name: Some(name.into()),
                cwd: None,
                argv: Some(argv),
                startup_cmds: Vec::new(),
                env: all,
                cols: 80,
                rows: 24,
                machine: None,
                prefill: None,
                first_input: None,
                workspace: None,
            })
            .unwrap()
    }

    fn wait(&self, what: &str, mut check: impl FnMut() -> bool) {
        let deadline = Instant::now() + BOUND;
        while !check() {
            assert!(
                Instant::now() < deadline,
                "waited {BOUND:?} for {what}\n--- heard:\n{}\n--- requests:\n{}\n--- service log:\n{}",
                self.worker.heard().iter().map(Value::to_string).collect::<Vec<_>>().join("\n"),
                self.cloud.state().log.join("\n"),
                std::fs::read_to_string(self.root.join("status-service.log")).unwrap_or_default()
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

#[test]
fn a_watched_sessions_screen_reaches_its_viewers_masked_while_and_only_while_wanted() {
    let world = World::new();
    let daemon = Running(
        world
            .command(&ptyd_binary())
            .arg("serve")
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    );
    let pid = daemon.0.id();
    world.wait("the daemon to register", || {
        Registration::load(&world.layout).is_ok_and(|r| r.pid == pid && r.socket.exists())
    });
    let client = world.client();
    let claude = world.create(
        &client,
        "fix-parser",
        vec![world.root.join("bin/claude").display().to_string()],
        vec![
            ("CLAUDE_CONFIG_DIR", world.claude.display().to_string()),
            ("STAND_IN_DIR", world.stand_in.display().to_string()),
            ("STAND_IN_CONVERSATION", CONVERSATION.into()),
            ("STAND_IN_PROJECT", project_slug(&world.work)),
            ("STAND_IN_ASK_AFTER", "99".into()),
            ("STAND_IN_ANSWER", "Done.".into()),
        ],
    );
    let logs = world.create(
        &client,
        "deploy-logs",
        vec![
            "/bin/bash".into(),
            "-c".into(),
            format!(
                "printf 'deploying web\\nexport GITHUB_TOKEN={SECRET}\\nready\\n'; exec sleep 600"
            ),
        ],
        Vec::new(),
    );
    world.wait("Claude Code at work", || {
        client.get(&claude.id).is_ok_and(|view| {
            view.agent
                .as_ref()
                .is_some_and(|agent| agent.kind == "claude")
                && view.lifecycle == Lifecycle::Working
        })
    });
    let _service = Running(
        world
            .command(Path::new(TUI))
            .arg("status-service")
            .env("RAKUMUX_CLOUD_ORIGIN", &world.cloud.origin)
            .env("RAKUMUX_CLOUD_CA", &world.ca)
            .env("RAKUMUX_CLERK_ISSUER", &world.cloud.origin)
            .env(
                "RAKUMUX_CLERK_DEVICE_PAGE",
                format!("{}/device", world.cloud.origin),
            )
            .stderr(std::fs::File::create(world.root.join("status-service.log")).unwrap())
            .spawn()
            .unwrap(),
    );

    // The session list says it, and so does the hello on the realtime connection.
    world.wait("the session list saying live_screens", || {
        world.cloud.state().sessions.as_ref().is_some_and(|list| {
            list["capabilities"]
                .as_array()
                .is_some_and(|names| names.iter().any(|name| name == "live_screens"))
                && list["sessions"]
                    .as_array()
                    .is_some_and(|sessions| sessions.len() == 2)
        })
    });
    world.wait("the machine's hello", || {
        world.worker.heard().iter().any(|message| {
            *message == json!({"version": 1, "type": "hello", "capabilities": ["live_screens"]})
        })
    });
    assert_eq!(*world.worker.refused.lock().unwrap(), 0);
    std::thread::sleep(Duration::from_secs(1));
    assert!(
        world
            .worker
            .heard()
            .iter()
            .all(|message| message["type"] != "screen"),
        "a screen went before anyone watched"
    );

    // Both watched: each sends its whole screen first.
    world
        .worker
        .want(&[&claude.id, &logs.id], &[&claude.id, &logs.id]);
    world.wait("the logs session's screen", || {
        world
            .worker
            .screen(&logs.id)
            .is_some_and(|(_, _, rows)| rows.iter().any(|row| row == "ready"))
    });
    let (cols, rows, shown) = world.worker.screen(&logs.id).unwrap();
    assert_eq!((cols, rows), (80, 24));
    assert_eq!(shown[0], "deploying web");
    assert!(
        shown[1].starts_with("export ") && shown[1] != format!("export GITHUB_TOKEN={SECRET}"),
        "{shown:?}"
    );
    let everything = world
        .worker
        .heard()
        .iter()
        .map(Value::to_string)
        .collect::<String>();
    assert!(!everything.contains(SECRET), "the secret left the machine");

    world.wait("Claude Code's card while it works", || {
        world.worker.frames(&claude.id).iter().any(|frame| {
            frame["card"]["status"]
                .as_str()
                .is_some_and(|status| status.contains("Pondering…"))
                && frame["card"]["lines"].as_array().is_some_and(|lines| {
                    lines
                        .iter()
                        .any(|line| line == "⏺ Bash(cargo test -p parser)")
                })
        })
    });
    // Its spinner turns: deltas follow, each after the one before (checked as
    // the screen is put together).
    world.wait("deltas of Claude Code's screen", || {
        world
            .worker
            .frames(&claude.id)
            .iter()
            .filter(|frame| frame["full"] == false)
            .count()
            >= 2
    });
    let (_, _, shown) = world.worker.screen(&claude.id).unwrap();
    assert!(
        shown.iter().any(|row| row.contains("Pondering…")),
        "{shown:?}"
    );

    // Read as an observer: nobody controls it, and it keeps its size.
    let view = client.get(&claude.id).unwrap();
    let terminal = view.terminal.as_ref().unwrap();
    assert!(!terminal.controlled, "the service took control");
    assert_eq!((terminal.cols, terminal.rows), (80, 24));

    // A window takes control at another size: the whole screen goes again.
    let before = world.worker.frames(&logs.id).len();
    let window = client
        .attach(AttachRequest {
            id: logs.id.clone(),
            role: Role::Controller,
            cols: 100,
            rows: 30,
        })
        .unwrap();
    world.wait("the logs session's screen at its new size", || {
        world.worker.frames(&logs.id)[before..]
            .iter()
            .any(|frame| frame["full"] == true && frame["cols"] == 100 && frame["rows"] == 30)
    });
    window.detach();
    drop(window);

    // Claude Code no longer watched: it sends nothing more.
    world.worker.want(&[&logs.id], &[]);
    std::thread::sleep(Duration::from_secs(2));
    let sent = world.worker.frames(&claude.id).len();
    std::thread::sleep(Duration::from_secs(2));
    assert_eq!(
        world.worker.frames(&claude.id).len(),
        sent,
        "an unwatched session sent its screen"
    );

    // The logs session ends: its viewers are told.
    client.kill(&logs.id, false).unwrap();
    world.wait("screen_end for the logs session", || {
        world.worker.heard().iter().any(|message| {
            *message == json!({"version": 1, "type": "screen_end", "session": logs.id.as_str(), "reason": "not_live"})
        })
    });
    world.worker.want(&[], &[]);
    drop(daemon);
}
