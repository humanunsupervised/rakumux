//! Background work for the TUI. `SessionApi` is blocking, so every call runs
//! off the UI thread and reports back as an [`AppEvent`] on one tokio
//! channel; attach and event streams are pumped from their blocking channels
//! into the same channel by small threads. The event loop `select!`s on it.
//!
//! [`ExecMode::Inline`] runs jobs immediately and polls streams on demand,
//! so tests are deterministic.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use session_core::api::{ApiError, EventEnvelope, ReadResult};
use session_core::client::{AttachEvent, AttachStream, EventStream, SessionApi};
use session_core::ids::SessionId;
use session_core::model::{ProjectView, SessionView};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};

use super::folders::SyncResult;
use super::types::{AutoUpdateMessage, UpgradeMessage};

/// How long pump threads block before checking for cancellation.
const PUMP_POLL: Duration = Duration::from_millis(100);

/// Everything that happens outside the UI thread.
pub enum AppEvent {
    Machines {
        generation: u64,
        result: Result<Vec<session_core::model::MachineView>, ApiError>,
    },
    /// A new session should run on the Sprite, but none is set up yet: a
    /// Sprites token found on this computer, and where, if any.
    SpriteNeeded {
        folder: session_core::model::ScopeRoot,
        found: Option<(String, &'static str)>,
    },
    /// The Sprite's setup reached a step.
    SpriteStep(crate::sprites::Step),
    /// The Sprite's setup finished.
    SpriteSetUp(Result<crate::sprites::Connected, String>),
    ProfileScan(
        u64,
        Result<Vec<crate::sprites::provision::Installed>, String>,
    ),
    SpriteReview(Result<Box<super::sprite::Changes>, String>),
    TaskRemoved(Result<String, String>),
    ProjectReview {
        folder: session_core::model::ScopeRoot,
        review: Box<super::project::Review>,
    },
    /// Its `.env` files couldn't be copied; the session is made without.
    SpriteEnvFailed(String),
    PanelAttached {
        generation: u64,
        result: Result<session_core::client::TerminalStream, ApiError>,
    },
    PanelAttach {
        generation: u64,
        event: AttachEvent,
    },
    Connected(Arc<dyn SessionApi>),
    ConnectFailed(ApiError),
    /// The old daemon was stopped after a protocol mismatch.
    DaemonRestarted(Result<super::types::ServerRestart, String>),
    /// The account service and the local API restarted after the server (`S`): why
    /// those that failed did.
    ServicesRestarted {
        restart: super::types::ServerRestart,
        failed: Vec<String>,
    },
    /// Folders loaded, subscription opened and the list loaded (subscribe
    /// first, so no change is missed).
    Synced {
        generation: u64,
        result: Result<SyncResult, ApiError>,
    },
    /// The daemon's folders, refreshed for the Folders modal and new
    /// folders' headers.
    FoldersLoaded {
        result: Result<Vec<ProjectView>, ApiError>,
    },
    /// A folder typed in the Folders modal was added.
    FolderAdded {
        result: Result<ProjectView, ApiError>,
    },
    Pinned {
        id: SessionId,
        pinned: bool,
        result: Result<SessionView, ApiError>,
    },
    SessionEvent {
        generation: u64,
        event: EventEnvelope,
    },
    SubscriptionLost {
        generation: u64,
        error: String,
    },
    Attached {
        generation: u64,
        result: Result<AttachStream, ApiError>,
    },
    Attach {
        generation: u64,
        event: AttachEvent,
    },
    SavedScreen {
        generation: u64,
        result: Result<ReadResult, ApiError>,
    },
    Created {
        result: Result<SessionView, ApiError>,
    },
    Renamed {
        id: SessionId,
        result: Result<SessionView, ApiError>,
        automatic: bool,
    },
    Deleted {
        id: SessionId,
        result: Result<(), ApiError>,
    },
    ExitedDeleted {
        deleted: Vec<SessionId>,
        failed: usize,
    },
    Killed {
        id: SessionId,
        result: Result<Vec<SessionId>, ApiError>,
    },
    Revived {
        id: SessionId,
        result: Result<SessionView, ApiError>,
    },
    /// The session history, read as its modal opened.
    History {
        result: Result<Vec<session_core::model::DeletedSession>, ApiError>,
    },
    /// A deleted session brought back (dead).
    Restored {
        result: Result<SessionView, ApiError>,
    },
    /// The daemon's workspaces, read as the workspaces modal opened.
    Workspaces {
        result: Result<Vec<session_core::workspace::Workspace>, ApiError>,
    },
    /// A workspace made from the workspaces modal, for `purpose`.
    WorkspaceCreated {
        purpose: super::workspaces::WorkspacePurpose,
        result: Result<session_core::workspace::Workspace, ApiError>,
    },
    /// A workspace renamed from the workspaces modal.
    WorkspaceRenamed {
        result: Result<session_core::workspace::Workspace, ApiError>,
    },
    /// A workspace forgotten.
    WorkspaceDeleted {
        result: Result<session_core::workspace::Workspace, ApiError>,
    },
    /// A session moved to another workspace (or none).
    WorkspaceSet {
        result: Result<SessionView, ApiError>,
    },
    /// Result of marking a session as used (failures become a status).
    Touched {
        result: Result<(), ApiError>,
    },
    NameSuggested {
        id: SessionId,
        /// The name when naming started; the suggestion is dropped if the
        /// session was renamed meanwhile.
        expected_name: String,
        result: Result<Option<String>, String>,
    },
    Upgrade {
        generation: u64,
        message: UpgradeMessage,
    },
    /// A check or install of the automatic update finished.
    AutoUpdate(AutoUpdateMessage),
    /// Phone access checked at startup: whether it's on, and whether to
    /// offer it.
    PhoneChecked {
        enabled: bool,
        offer: bool,
    },
    /// Phone access turned on, or how to pair read (`None`: it's off).
    PhonePairing(Result<Option<crate::remote_access::Pairing>, String>),
    /// Phone access turned off.
    PhoneOff(Result<(), String>),
    /// Who is signed in (`None`: signed out).
    AccountChecked(Result<Option<crate::account::Account>, String>),
    /// A sign-in started, or where it is up to.
    SignIn(Result<rakumux_sensagent::owner::protocol::SignInView, String>),
    /// The devices paired with this machine, as read (or after one was forgotten).
    Devices(Result<Vec<rakumux_sensagent::feed::DeviceView>, String>),
    /// A device pairing started, was answered, or where it is up to.
    DevicePairing(Result<Option<rakumux_sensagent::feed::PairingView>, String>),
    /// An unfinished sign-in was abandoned.
    SignInCancelled(Result<(), String>),
    SignedOut(Result<crate::account::RevocationView, String>),
    /// The sessions' AI status: which have a title being made.
    Statuses {
        generation: u64,
        result: Result<Vec<rakumux_sensagent::owner::protocol::StatusLine>, String>,
    },
    /// A new AI title of `session` was asked for.
    TitleAsked {
        session: session_core::ids::SessionId,
        result: Result<(), String>,
    },
    /// A feed entry's turn, from its start or after what was held.
    FeedTurn {
        generation: u64,
        entry: String,
        appended: bool,
        result: Result<rakumux_sensagent::feed::FeedTurn, String>,
    },
    /// An older page of feed entries fetched as the user scrolled down.
    FeedOlder {
        generation: u64,
        result: Result<rakumux_sensagent::feed::FeedOlder, String>,
    },
    /// A reply written back to a feed entry was stored, or not.
    FeedReplied {
        generation: u64,
        result: Result<rakumux_sensagent::feed::ReplyWrite, String>,
    },
    /// A suggested reply for a feed entry, when the account service has one.
    FeedSuggestion {
        generation: u64,
        request: String,
        entry: String,
        result: Option<String>,
    },
    /// The feed entries that changed since this window last asked.
    Feed {
        generation: u64,
        result: Result<rakumux_sensagent::feed::FeedPage, String>,
    },
    /// A sample for Top (`generation`: the opening it was asked for).
    Resources {
        generation: u64,
        result: Result<session_core::api::ResourceSample, ApiError>,
    },
    /// The heartbeats for the Heartbeats tab (`generation`: the showing it was
    /// asked for).
    Heartbeats {
        generation: u64,
        result: Result<Vec<session_core::heartbeat::Heartbeat>, ApiError>,
        /// The run record of the heartbeat read whole.
        runs: Option<(
            session_core::ids::HeartbeatId,
            Result<super::heartbeats::RunRecord, ApiError>,
        )>,
    },
    /// A heartbeat change this window asked for: what to say.
    HeartbeatDone {
        result: Result<String, ApiError>,
    },
    /// The heartbeat the form made or changed.
    HeartbeatForm {
        submit: super::heartbeat_form::Submit,
        result: Result<session_core::heartbeat::Heartbeat, ApiError>,
    },
    /// Background `config.json` write completed (`Some(message)` on failure).
    SettingsSaved(Option<String>),
    /// Background anonymous usage statistics flush completed.
    UsageFlushed,
    /// A background job panicked or couldn't run.
    JobFailed(String),
}

/// What an attachment needs to stop its pump.
pub type CancelFlag = Arc<AtomicBool>;

pub fn cancel_flag() -> CancelFlag {
    Arc::new(AtomicBool::new(false))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExecMode {
    /// Production: `spawn_blocking` jobs, pump threads.
    Threaded,
    /// Tests: jobs run at once; streams are drained by `poll_inline`.
    #[cfg(test)]
    Inline,
}

#[derive(Clone)]
enum TerminalTarget {
    Detail,
    Panel,
}

#[cfg(test)]
struct InlineAttach {
    generation: u64,
    target: TerminalTarget,
    stream: AttachStream<()>,
    cancel: CancelFlag,
}

#[cfg(test)]
struct InlineEvents {
    generation: u64,
    stream: EventStream,
    cancel: CancelFlag,
}

pub struct Exec {
    mode: ExecMode,
    tx: UnboundedSender<AppEvent>,
    #[cfg(test)]
    inline_attach: Vec<InlineAttach>,
    #[cfg(test)]
    inline_events: Vec<InlineEvents>,
}

impl Exec {
    pub fn new(mode: ExecMode) -> (Self, UnboundedReceiver<AppEvent>) {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        (
            Self {
                mode,
                tx,
                #[cfg(test)]
                inline_attach: Vec::new(),
                #[cfg(test)]
                inline_events: Vec::new(),
            },
            rx,
        )
    }

    /// Where a job may send events of its own while it runs (progress).
    pub fn events(&self) -> tokio::sync::mpsc::UnboundedSender<AppEvent> {
        self.tx.clone()
    }

    /// Run a blocking job; its result arrives as an event.
    pub fn job<F>(&self, job: F)
    where
        F: FnOnce() -> AppEvent + Send + 'static,
    {
        match self.mode {
            #[cfg(test)]
            ExecMode::Inline => {
                let _ = self.tx.send(job());
            }
            ExecMode::Threaded => {
                let tx = self.tx.clone();
                match tokio::runtime::Handle::try_current() {
                    Ok(handle) => {
                        handle.spawn(async move {
                            let event = match tokio::task::spawn_blocking(job).await {
                                Ok(event) => event,
                                Err(err) => AppEvent::JobFailed(err.to_string()),
                            };
                            let _ = tx.send(event);
                        });
                    }
                    Err(_) => {
                        let _ = tx.send(AppEvent::JobFailed("no async runtime".into()));
                    }
                }
            }
        }
    }

    /// Forward an attach stream's events until it closes or `cancel` is
    /// set. Dropping the stream detaches.
    pub fn pump_attach(&mut self, generation: u64, stream: AttachStream, cancel: CancelFlag) {
        self.pump_terminal(
            generation,
            stream.into_events(),
            cancel,
            TerminalTarget::Detail,
        );
    }

    pub fn pump_panel(
        &mut self,
        generation: u64,
        stream: session_core::client::TerminalStream,
        cancel: CancelFlag,
    ) {
        self.pump_terminal(
            generation,
            stream.into_events(),
            cancel,
            TerminalTarget::Panel,
        );
    }

    fn pump_terminal(
        &mut self,
        generation: u64,
        stream: AttachStream<()>,
        cancel: CancelFlag,
        target: TerminalTarget,
    ) {
        match self.mode {
            #[cfg(test)]
            ExecMode::Inline => self.inline_attach.push(InlineAttach {
                generation,
                target,
                stream,
                cancel,
            }),
            ExecMode::Threaded => {
                let tx = self.tx.clone();
                let failure_target = target.clone();
                let spawned = std::thread::Builder::new()
                    .name("rakumux-attach".into())
                    .spawn(move || {
                        while !cancel.load(Ordering::Relaxed) {
                            let Some(event) = stream.recv_timeout(PUMP_POLL) else {
                                continue;
                            };
                            let closed = matches!(event, AttachEvent::Closed(_));
                            if !forward_attach(&tx, generation, &target, event) || closed {
                                break;
                            }
                        }
                    });
                if let Err(err) = spawned {
                    forward_attach(
                        &self.tx,
                        generation,
                        &failure_target,
                        AttachEvent::Closed(Some(format!("can't start reader: {err}"))),
                    );
                }
            }
        }
    }

    /// Forward subscription events until the stream fails or `cancel` is set.
    pub fn pump_events(&mut self, generation: u64, stream: EventStream, cancel: CancelFlag) {
        match self.mode {
            #[cfg(test)]
            ExecMode::Inline => self.inline_events.push(InlineEvents {
                generation,
                stream,
                cancel,
            }),
            ExecMode::Threaded => {
                let tx = self.tx.clone();
                let spawned = std::thread::Builder::new()
                    .name("rakumux-events".into())
                    .spawn(move || {
                        while !cancel.load(Ordering::Relaxed) {
                            match stream.recv_timeout(PUMP_POLL) {
                                None => continue,
                                Some(Ok(event)) => {
                                    if tx
                                        .send(AppEvent::SessionEvent { generation, event })
                                        .is_err()
                                    {
                                        break;
                                    }
                                }
                                Some(Err(error)) => {
                                    if !cancel.load(Ordering::Relaxed) {
                                        let _ = tx
                                            .send(AppEvent::SubscriptionLost { generation, error });
                                    }
                                    break;
                                }
                            }
                        }
                    });
                if let Err(err) = spawned {
                    let _ = self.tx.send(AppEvent::SubscriptionLost {
                        generation,
                        error: format!("can't start reader: {err}"),
                    });
                }
            }
        }
    }

    /// Inline mode: move whatever the streams hold into the event channel.
    #[cfg(test)]
    pub fn poll_inline(&mut self) {
        let tx = &self.tx;
        self.inline_attach.retain(|entry| {
            if entry.cancel.load(Ordering::Relaxed) {
                return false;
            }
            while let Some(event) = entry.stream.try_recv() {
                let closed = matches!(event, AttachEvent::Closed(_));
                forward_attach(tx, entry.generation, &entry.target, event);
                if closed {
                    return false;
                }
            }
            true
        });
        self.inline_events.retain(|entry| {
            if entry.cancel.load(Ordering::Relaxed) {
                return false;
            }
            while let Some(item) = entry.stream.try_recv() {
                match item {
                    Ok(event) => {
                        let _ = tx.send(AppEvent::SessionEvent {
                            generation: entry.generation,
                            event,
                        });
                    }
                    Err(error) => {
                        let _ = tx.send(AppEvent::SubscriptionLost {
                            generation: entry.generation,
                            error,
                        });
                        return false;
                    }
                }
            }
            true
        });
    }
}

fn forward_attach(
    tx: &UnboundedSender<AppEvent>,
    generation: u64,
    target: &TerminalTarget,
    event: AttachEvent,
) -> bool {
    let event = match target {
        TerminalTarget::Detail => AppEvent::Attach { generation, event },
        TerminalTarget::Panel => AppEvent::PanelAttach { generation, event },
    };
    tx.send(event).is_ok()
}
