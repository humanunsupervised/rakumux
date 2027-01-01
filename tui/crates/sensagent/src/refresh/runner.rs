use std::fmt;
use std::panic::{self, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SendError, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime};

use session_core::api::{
    AgentReply, CallerInfo, CreateSession, ErrorCode, EventEnvelope, QuestionAnswer,
    ResourceSample, SessionEvent, SubscribeRequest, TranscriptCursor, TranscriptPage,
    CAPABILITY_ANSWER, CAPABILITY_HEARTBEATS, CAPABILITY_RESOURCES, CAPABILITY_SUBMIT_BLOCKED,
    CAPABILITY_USAGE,
};
use session_core::client::SessionApi;
use session_core::heartbeat::Heartbeat;
use session_core::ids::{ReplyId, SessionId};
use session_core::model::{SessionStatus, SessionView};
use session_core::workspace::Workspace;
use thiserror::Error;

use super::awake::Awake;
use super::engine::{AIStatus, CaptureWork, Captured, Completed, Dispatch, RefreshState};
use super::renewal::{self, Renewal, RenewalEvent};
use super::schedule::MAX_RUNNING;
use super::sign_in::{self, SignInEvent, SignInFailure, SignInState};
use super::titles::{Retitle, Retitled};
use super::StatusRefresher;
use crate::auth::{
    AccountError, AccountIdentity, AccountSession, AccountWebsite, AuthError, CredentialRevision,
    CredentialStore, WallClock,
};
use crate::cloud::FeatureChange;
use crate::dispatch::{DispatchError, FeaturesCompletion, FeaturesJob, StatusConsentOffer};
use crate::feed::spend::{SpendSync, SpendWork};
use crate::feed::{
    ActionWork, ChatSync, ChatWork, DeletionWork, DeviceView, FeedCompletion, FeedFailure, FeedJob,
    FeedPage, FeedReply, FeedRequest, FeedResult, FeedSync, Fetch, Fetched, HeartbeatAction,
    HeartbeatActionFailure, HeartbeatActionSync, HeartbeatSync, HeartbeatWork, LogSync, MoveWork,
    NewSessionSync, NewSessionWork, PageRead, PairingAction, PairingSync, PairingView, PokeEvent,
    PokeSync, RealtimeToken, RenameWork, ReplySync, ReplyWork, ResourceSync, ResourceWork,
    SessionDeletionSync, SessionMessage, SessionMoveSync, SessionRenameSync, SessionSync, TurnRead,
    Uploads,
};
use crate::feed::{ChangeWork, WorkspaceChangeAction, WorkspaceChangeFailure, WorkspaceChangeSync};
use crate::status::{ConsentRevision, ConsentSnapshot, FolderConsent, StatusStore};

/// How often the owner rechecks jobs and plans refreshes.
const TICK: Duration = Duration::from_secs(1);
/// Requests already out under a name another machine holds are refused too:
/// the name changes at most this often, so they don't change it again.
const RENAME_EVERY: Duration = Duration::from_secs(20);
/// How often the daemon's workspaces are read again at least, while it has
/// them (sooner when a session names one not read yet).
const WORKSPACES_EVERY: Duration = Duration::from_secs(60);
/// How often stream readers check for a stop.
const POLL: Duration = Duration::from_millis(100);
/// First and longest wait before resubscribing to the daemon.
const RECONNECT_MIN: Duration = Duration::from_millis(250);
const RECONNECT_MAX: Duration = Duration::from_secs(5);

/// Static runner failures; never daemon, service or account text.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum RefreshError {
    /// The refresher has stopped.
    #[error("AI-status refreshing has stopped")]
    Stopped,
    /// Only a user SessionApi client may capture sessions.
    #[error("AI-status refreshing requires a user client of the session daemon")]
    NotPermitted,
    /// A refresher thread could not be started.
    #[error("unable to start AI-status refreshing")]
    Thread,
    /// The coordinator refused the control.
    #[error(transparent)]
    Dispatch(#[from] DispatchError),
}

type Reply<T> = Sender<Result<T, DispatchError>>;

enum Command {
    Statuses(Vec<SessionId>, Reply<Vec<AIStatus>>),
    State(Sender<RefreshState>),
    Account(Sender<Option<AccountSession>>),
    Consent(Reply<ConsentSnapshot>),
    ConsentOffer(Reply<StatusConsentOffer>),
    Enable(
        StatusConsentOffer,
        Vec<FolderConsent>,
        Reply<ConsentSnapshot>,
    ),
    Disable(ConsentRevision, Reply<ConsentSnapshot>),
    SetAccountSession(Option<AccountSession>, Reply<()>),
    SignOut(Reply<()>),
    SignInStart(Sender<()>),
    SignInStatus(Sender<SignInState>),
    SignInCancel(Sender<()>),
    Renew(Sender<()>),
    /// After, generation, and whether a TUI shows the feed.
    Feed(Option<u64>, Option<u64>, bool, Sender<FeedPage>),
    Summarize(SessionId, Sender<()>),
    SetFeatures(FeatureChange, Reply<()>),
    FeedTurn(String, Option<u64>, Sender<Result<TurnRead, FeedFailure>>),
    /// A suggested reply for a feed entry (its id).
    FeedSuggestion(String, Sender<Option<String>>),
    FeedOlder(u64, Sender<Result<PageRead, FeedFailure>>),
    /// A reply: entry, text, and its id when the TUI made one.
    FeedReply(
        String,
        String,
        Option<String>,
        Sender<Result<FeedReply, FeedFailure>>,
    ),
    /// A session message: machine, session, text, and its id likewise.
    SessionMessage(
        String,
        String,
        String,
        Option<String>,
        Sender<Result<(), FeedFailure>>,
    ),
    /// Enrol another machine: its id, name and wake URL; answered with its
    /// credential file's contents.
    MachineEnrol(
        String,
        String,
        Option<String>,
        Sender<Result<String, FeedFailure>>,
    ),
    /// Revoke an enrolled machine's credential (its machine id).
    MachineRevoke(String, Sender<Result<(), FeedFailure>>),
    /// What the user did with a pairing; the pairing then (`None` signed out).
    Pairing(PairingAction, Sender<Option<PairingView>>),
    /// The devices paired here, after forgetting the one with this key id.
    Devices(Option<String>, Sender<Vec<DeviceView>>),
}

/// What the daemon announces of what this service uses, read at each
/// (re)subscribe: a daemon restarted since (in place, or replaced) may
/// announce more, or less.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct DaemonFeatures {
    /// It can refuse a bulk deletion if the session has since restarted.
    delete_exited: bool,
    /// It answers `resource_usage` (capability `resources`), for rtop.
    resources: bool,
    /// It refuses to type into an agent that asks something (capability
    /// `session.submit.blocked`): replies go in mid-turn only then.
    guards_prompts: bool,
    /// It answers agents' questions in their own dialogs (capability
    /// `session.answer`): answers from rakumux.com are taken only then.
    answers: bool,
    /// Which agents beyond Claude Code it answers the questions of
    /// (`wire::AGENT_ANSWERS`, in order).
    agent_answers: [bool; crate::feed::AGENT_ANSWERS.len()],
    /// It reads agents' prompts with numbered options and picks their
    /// options (capability `session.choose`): picks from rakumux.com are
    /// taken only then.
    choices: bool,
    models: bool,
    reasoning: bool,
    /// It runs heartbeats (capability `heartbeats`): they're uploaded, and
    /// actions on them taken, only then.
    heartbeats: bool,
    /// It has workspaces (capability `workspaces`): they're listed, and
    /// sessions moved between them, only then.
    workspaces: bool,
    /// It renames workspaces (capability `workspaces.rename`): with
    /// `workspaces`, they're renamed and deleted from rakumux.com only then.
    workspaces_rename: bool,
    /// It reports usage (capability `usage`): usage is read only then.
    usage: bool,
}

impl DaemonFeatures {
    /// From the capabilities the daemon announced; none when they aren't known.
    fn of(capabilities: Option<&[String]>) -> Self {
        let has = |wanted: &str| {
            capabilities.is_some_and(|names| names.iter().any(|name| name == wanted))
        };
        Self {
            delete_exited: has(session_core::api::CAPABILITY_DELETE_EXITED),
            resources: has(CAPABILITY_RESOURCES),
            guards_prompts: has(CAPABILITY_SUBMIT_BLOCKED),
            answers: has(CAPABILITY_ANSWER),
            agent_answers: crate::feed::AGENT_ANSWERS
                .map(|(daemon, _)| has(CAPABILITY_ANSWER) && has(daemon)),
            choices: has(session_core::api::CAPABILITY_CHOOSE),
            models: has(session_core::api::CAPABILITY_SESSION_MODEL),
            reasoning: has(session_core::api::CAPABILITY_SESSION_REASONING),
            heartbeats: has(CAPABILITY_HEARTBEATS),
            workspaces: has(session_core::api::CAPABILITY_WORKSPACES),
            workspaces_rename: has(session_core::api::CAPABILITY_WORKSPACES_RENAME),
            usage: has(CAPABILITY_USAGE),
        }
    }
}

enum Message {
    /// A fresh list: every session the daemon has, dead ones too, and what
    /// the daemon announces of what this service uses.
    Resync(Vec<SessionView>, DaemonFeatures),
    Event(Box<EventEnvelope>),
    Disconnected,
    Captured(Box<Captured>),
    Completed(Completed),
    /// A session was named after its title (or wasn't).
    Retitled(Retitled),
    FeaturesRead(FeaturesCompletion),
    FeedDone(FeedCompletion),
    /// A chat read from the daemon, or why it couldn't be.
    Transcript(SessionId, Result<TranscriptPage, ErrorCode>),
    /// A chat upload finished.
    ChatDone(FeedCompletion),
    /// The session list's upload finished.
    SessionsDone(FeedCompletion),
    /// What the daemon said everything uses now (rtop), or why it couldn't.
    Resources(Result<ResourceSample, ErrorCode>),
    /// A reading's upload finished.
    ResourcesDone(FeedCompletion),
    /// What the account spent now, or why it couldn't be read.
    SpendRead(Option<Box<session_core::usage::UsageReport>>),
    /// A spend upload finished.
    SpendDone(FeedCompletion),
    /// This machine's logs' upload finished.
    LogsDone(FeedCompletion),
    /// The realtime token request finished.
    RealtimeDone(FeedCompletion),
    /// What realtime connection `generation` did.
    Poke(u64, PokeEvent),
    /// A replies read or a reply's status report finished.
    ReplyDone(FeedCompletion),
    /// A reply was typed into its session, or the daemon refused it.
    ReplySubmitted(String, Result<(), ErrorCode>),
    /// The daemon gave an answer (its reply's id) to its agent's question, or didn't.
    AnswerGiven(String, Result<(), ErrorCode>),
    /// One of a reply's files was fetched and saved (or wasn't), for the
    /// account of that revision.
    Fetched(CredentialRevision, String, Fetched),
    /// A reply written in a TUI was stored (or not), for the TUI waiting on it.
    ReplyWritten(
        Result<FeedReply, FeedFailure>,
        Sender<Result<FeedReply, FeedFailure>>,
    ),
    /// A session message written in a TUI was stored (or not), likewise.
    MessageWritten(
        Result<SessionMessage, FeedFailure>,
        Sender<Result<(), FeedFailure>>,
    ),
    /// The daemon was told to capture replies or not (or refused: an older one).
    CaptureSet(bool),
    /// Replies the daemon kept, for catching up.
    Replies(Vec<AgentReply>),
    /// The daemon started the session a request from rakumux.com (its id)
    /// asked for, or refused.
    NewSessionCreated(String, Result<SessionView, ErrorCode>),
    /// A new session's status report finished.
    NewSessionReported(FeedCompletion),
    /// The daemon deleted the session a request from rakumux.com (its id)
    /// named, or refused.
    SessionDeleted(String, Result<(), ErrorCode>),
    /// A deletion's status report finished.
    SessionDeletionReported(FeedCompletion),
    /// A pairing's opening or report finished.
    Paired(FeedCompletion),
    /// The daemon renamed the session a request from rakumux.com (its id)
    /// named, or refused.
    SessionRenamed(String, Result<(), ErrorCode>),
    /// A rename's status report finished.
    SessionRenameReported(FeedCompletion),
    /// The daemon moved the session a request from rakumux.com (its id)
    /// named, or refused.
    SessionMoved(String, Result<(), ErrorCode>),
    /// A move's status report finished.
    SessionMoveReported(FeedCompletion),
    /// The daemon's workspaces, as read (or why not).
    Workspaces(Result<Vec<Workspace>, ErrorCode>),
    /// The daemon renamed or deleted the workspace a request from
    /// rakumux.com (its id) named, or didn't.
    WorkspaceChanged(String, Result<(), WorkspaceChangeFailure>),
    /// A workspace change's status report finished.
    WorkspaceChangeReported(FeedCompletion),
    /// The daemon's heartbeats, as read (or why not).
    Heartbeats(Result<Vec<Heartbeat>, ErrorCode>),
    /// The heartbeats' upload finished.
    HeartbeatsDone(FeedCompletion),
    /// The daemon carried out a heartbeat action from rakumux.com (its id),
    /// or didn't: the run's session for a run.
    HeartbeatActed(String, Result<Option<String>, HeartbeatActionFailure>),
    /// A heartbeat action's status report finished.
    HeartbeatActionReported(FeedCompletion),
    SignIn(u64, SignInEvent),
    Renewed(RenewalEvent),
    /// An enrolled machine's sign-in with its credential finished.
    EnrolledSignIn(Result<AccountSession, AccountError>),
    Command(Command),
    Stop,
}

enum Work<A, C> {
    Capture(CaptureWork),
    Dispatch(Dispatch<A, C>),
    /// Name a session after the title a request brought.
    Retitle(Retitle),
    Features(FeaturesJob<A, C>),
    Feed(FeedJob<A, C>),
    /// Read a session's chat after a cursor.
    /// Read a chat after a cursor, with its subagents' messages when asked.
    Transcript(SessionId, Option<TranscriptCursor>, bool),
    /// Upload a chat's messages.
    ChatUpload(FeedJob<A, C>),
    /// Read a turn for a TUI, answered straight to it.
    Turn(FeedJob<A, C>, Sender<Result<TurnRead, FeedFailure>>),
    Older(FeedJob<A, C>, Sender<Result<PageRead, FeedFailure>>),
    /// Read replies, or report one's status.
    ReplyRequest(FeedJob<A, C>),
    /// Upload this machine's session list.
    SessionsUpload(FeedJob<A, C>),
    /// Ask the daemon what everything uses now (rtop).
    ReadResources,
    /// Upload what this machine uses.
    ResourcesUpload(FeedJob<A, C>),
    /// Read what the account spent.
    ReadSpend(session_core::usage::UsageQuery),
    /// Upload this machine's spend.
    SpendUpload(FeedJob<A, C>),
    /// Upload this machine's warnings and errors.
    LogsUpload(FeedJob<A, C>),
    /// Ask where to connect to be poked.
    Realtime(FeedJob<A, C>),
    /// Type a reply (its id) into a session while the program seen in its
    /// foreground is still there.
    Submit(
        String,
        SessionId,
        String,
        Option<String>,
        Option<session_core::model::SessionModel>,
    ),
    /// Give a reply's answers (its id) to the question (its call) a session's
    /// agent asks in its own dialog.
    Answer(String, SessionId, String, Vec<QuestionAnswer>),
    /// Pick a reply's option (its id; the prompt's key, the option's
    /// number) of the prompt a session's agent shows.
    Choose(String, SessionId, String, u8),
    /// Fetch one of a reply's files and save it.
    Fetch(FeedJob<A, C>, Fetch, Uploads),
    /// Remove a reply's saved files.
    Discard(Uploads, String),
    /// Remove replies' files kept long enough.
    CleanUploads(Uploads),
    /// Store a reply written in a TUI, then answer it.
    WriteReply(FeedJob<A, C>, Sender<Result<FeedReply, FeedFailure>>),
    /// Store a session message written in a TUI, then answer it.
    WriteMessage(FeedJob<A, C>, Sender<Result<(), FeedFailure>>),
    /// Enrol machine (its id) of this account, answering with its credential.
    Enrol(
        FeedJob<A, C>,
        String,
        AccountIdentity,
        Sender<Result<String, FeedFailure>>,
    ),
    /// Revoke an enrolled machine's credential, then answer.
    Revoke(FeedJob<A, C>, Sender<Result<(), FeedFailure>>),
    /// Turn the daemon's reply capture on or off.
    ReplyCapture(bool),
    /// Read the replies the daemon kept after this one (all of them for `None`).
    Replies(Option<ReplyId>),
    /// Start the session a request from rakumux.com (its id) asks for.
    CreateSession(String, CreateSession),
    /// Report a new session's status.
    NewSessionReport(FeedJob<A, C>),
    /// Delete the session a request from rakumux.com (its id) names.
    DeleteSession(String, SessionId),
    DeleteExited(String, Vec<SessionId>),
    /// Report a deletion's status.
    SessionDeletionReport(FeedJob<A, C>),
    /// Open a pairing at rakumux.com, or report a proposal.
    Pairing(FeedJob<A, C>),
    /// Name the session a request from rakumux.com (its id) names.
    RenameSession(String, SessionId, String),
    /// Report a rename's status.
    SessionRenameReport(FeedJob<A, C>),
    /// Apply a signed workspace or pin change to the named session.
    MoveSession(String, SessionId, crate::feed::MoveTarget),
    /// Report a move's status.
    SessionMoveReport(FeedJob<A, C>),
    /// Rename or delete the workspace a request from rakumux.com (its id)
    /// names.
    ChangeWorkspace(String, String, WorkspaceChangeAction),
    /// Report a workspace change's status.
    WorkspaceChangeReport(FeedJob<A, C>),
    /// Ask the daemon for its workspaces.
    ReadWorkspaces,
    /// Ask the daemon for its heartbeats.
    ReadHeartbeats,
    /// Upload this machine's heartbeats.
    HeartbeatsUpload(FeedJob<A, C>),
    /// Carry out a heartbeat action from rakumux.com (its id, the heartbeat).
    HeartbeatAct(String, String, HeartbeatAction),
    /// Report a heartbeat action's status.
    HeartbeatActionReport(FeedJob<A, C>),
}

/// Where the owner sends work. Replies being typed in and replies or session
/// messages written in a TUI have a worker of their own, so they never wait
/// behind the shared workers' file downloads (up to a minute each), AI
/// descriptions and chat uploads: a TUI waits 30 s for its answer, and gives
/// up on one the cloud then stores all the same. Reading rakumux.com (the
/// replies read, which brings replies and every request to carry out), the
/// reports of what was done, pairing, the realtime token and rtop's readings
/// have another, so a slow rakumux.com answering titles or uploads never holds
/// back what the user asked there, and an rtop upload never holds back typing.
struct Workers<A, C> {
    shared: Sender<Work<A, C>>,
    replies: Sender<Work<A, C>>,
    polls: Sender<Work<A, C>>,
}

impl<A, C> Workers<A, C> {
    fn send(&self, work: Work<A, C>) -> Result<(), SendError<Work<A, C>>> {
        match work {
            Work::Submit(..)
            | Work::Answer(..)
            | Work::Choose(..)
            | Work::WriteReply(..)
            | Work::WriteMessage(..)
            | Work::Enrol(..)
            | Work::Revoke(..)
            | Work::CreateSession(..)
            | Work::DeleteSession(..)
            | Work::DeleteExited(..)
            | Work::RenameSession(..)
            | Work::MoveSession(..)
            | Work::ChangeWorkspace(..)
            | Work::ReadWorkspaces
            | Work::ReadHeartbeats
            | Work::HeartbeatAct(..) => self.replies.send(work),
            Work::ReadSpend(..) | Work::SpendUpload(..) => self.shared.send(work),
            Work::ReplyRequest(..)
            | Work::Realtime(..)
            | Work::Pairing(..)
            | Work::NewSessionReport(..)
            | Work::SessionDeletionReport(..)
            | Work::SessionRenameReport(..)
            | Work::SessionMoveReport(..)
            | Work::WorkspaceChangeReport(..)
            | Work::HeartbeatActionReport(..)
            | Work::ReadResources
            | Work::ResourcesUpload(..) => self.polls.send(work),
            work => self.shared.send(work),
        }
    }
}

/// The current device sign-in, held by the owner thread.
struct SignIn {
    attempt: u64,
    cancel: Arc<AtomicBool>,
    state: SignInState,
}

/// Runs a [`StatusRefresher`] for one Rakumux home: an owner thread holding the
/// coordinator, a thread following the daemon's sessions, two workers for
/// captures and requests, one for replies being typed in and written in a
/// TUI, and one reading rakumux.com and reporting back ([`Workers`]). Not an installed service or an IPC boundary: the embedding
/// process owns it and must keep controls user-only. Dropping it stops the owner at
/// once. The source thread and workers end on their own: a worker blocked in a request
/// at the request's deadline, submitting nothing more.
pub struct RefreshRunner {
    messages: Sender<Message>,
    stop: Arc<AtomicBool>,
    owner: Option<JoinHandle<()>>,
}

/// Account, consent and status controls for a running refresher. Cloneable; every
/// call is answered by the owner thread in order.
#[derive(Clone)]
pub struct RefreshClient {
    messages: Sender<Message>,
}

impl RefreshRunner {
    /// Start following `api`'s sessions (it must be a user client: session callers
    /// can't capture replies). Refreshing starts once the
    /// first session list arrives, and only under the coordinator's confirmed consent.
    pub fn spawn<S, A, C>(
        refresher: StatusRefresher<S, A, C>,
        api: Arc<dyn SessionApi>,
    ) -> Result<Self, RefreshError>
    where
        S: StatusStore + 'static,
        A: CredentialStore + 'static,
        C: WallClock + 'static,
    {
        Self::spawn_with_website(refresher, api, None)
    }

    /// Like `spawn`; sign-in prompts also carry `website`'s sign-in-then-approve link.
    pub fn spawn_with_website<S, A, C>(
        refresher: StatusRefresher<S, A, C>,
        api: Arc<dyn SessionApi>,
        website: Option<AccountWebsite>,
    ) -> Result<Self, RefreshError>
    where
        S: StatusStore + 'static,
        A: CredentialStore + 'static,
        C: WallClock + 'static,
    {
        if !matches!(api.caller(), CallerInfo::User) {
            return Err(RefreshError::NotPermitted);
        }
        let (messages, inbox) = mpsc::channel();
        let (shared, queue) = mpsc::channel::<Work<A, C>>();
        let queue = Arc::new(Mutex::new(queue));
        let (replies, reply_queue) = mpsc::channel::<Work<A, C>>();
        let reply_queue = Mutex::new(reply_queue);
        let (polls, poll_queue) = mpsc::channel::<Work<A, C>>();
        let poll_queue = Mutex::new(poll_queue);
        let work = Workers {
            shared,
            replies,
            polls,
        };
        let stop = Arc::new(AtomicBool::new(false));
        let mut runner = Self {
            messages: messages.clone(),
            stop: stop.clone(),
            owner: None,
        };
        for _ in 0..MAX_RUNNING {
            let (queue, api, messages) = (queue.clone(), api.clone(), messages.clone());
            spawn("rakumux-status-work", move || {
                perform(&queue, &*api, &messages)
            })?;
        }
        let (reply_api, reply_messages) = (api.clone(), messages.clone());
        spawn("rakumux-status-reply", move || {
            perform(&reply_queue, &*reply_api, &reply_messages)
        })?;
        let (poll_api, poll_messages) = (api.clone(), messages.clone());
        spawn("rakumux-status-poll", move || {
            perform(&poll_queue, &*poll_api, &poll_messages)
        })?;
        let owner_messages = messages.clone();
        runner.owner = Some(spawn("rakumux-status-owner", move || {
            own(refresher, &inbox, &work, &owner_messages, website.as_ref())
        })?);
        // Not joined: a daemon request can block for its whole timeout. The thread ends
        // at its next check of `stop`, or once the owner is gone.
        let source = api.clone();
        spawn("rakumux-status-source", move || {
            follow(&*source, &messages, &stop)
        })?;
        Ok(runner)
    }

    /// A control client for this refresher.
    pub fn client(&self) -> RefreshClient {
        RefreshClient {
            messages: self.messages.clone(),
        }
    }

    /// Stop and wait for the owner thread; outstanding jobs are canceled.
    pub fn stop(mut self) {
        self.shutdown();
    }

    fn shutdown(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = self.messages.send(Message::Stop);
        if let Some(owner) = self.owner.take() {
            let _ = owner.join();
        }
    }
}

impl Drop for RefreshRunner {
    fn drop(&mut self) {
        self.shutdown();
    }
}

impl RefreshClient {
    /// Status for each session, in order.
    pub fn statuses(&self, sessions: Vec<SessionId>) -> Result<Vec<AIStatus>, RefreshError> {
        self.call(|reply| Command::Statuses(sessions, reply))
    }

    pub fn state(&self) -> Result<RefreshState, RefreshError> {
        let (reply, answer) = mpsc::channel();
        self.send(Command::State(reply))?;
        answer.recv().map_err(|_| RefreshError::Stopped)
    }

    /// The adopted account view, for display.
    pub fn account(&self) -> Result<Option<AccountSession>, RefreshError> {
        let (reply, answer) = mpsc::channel();
        self.send(Command::Account(reply))?;
        answer.recv().map_err(|_| RefreshError::Stopped)
    }

    pub fn consent(&self) -> Result<ConsentSnapshot, RefreshError> {
        self.call(Command::Consent)
    }

    /// The exact account, consent and destination a trusted user control must show.
    pub fn consent_offer(&self) -> Result<StatusConsentOffer, RefreshError> {
        self.call(Command::ConsentOffer)
    }

    /// Confirm a user's explicit choice for `offer`.
    pub fn enable(
        &self,
        offer: StatusConsentOffer,
        folders: Vec<FolderConsent>,
    ) -> Result<ConsentSnapshot, RefreshError> {
        self.call(|reply| Command::Enable(offer, folders, reply))
    }

    pub fn disable(&self, expected: ConsentRevision) -> Result<ConsentSnapshot, RefreshError> {
        self.call(|reply| Command::Disable(expected, reply))
    }

    pub fn set_account_session(&self, session: Option<AccountSession>) -> Result<(), RefreshError> {
        self.call(|reply| Command::SetAccountSession(session, reply))
    }

    pub fn sign_out(&self) -> Result<(), RefreshError> {
        self.call(Command::SignOut)
    }

    /// Start a device sign-in, replacing any unfinished one. Follow it with
    /// `sign_in_status`; on success the account is adopted and summaries follow the
    /// account's switch.
    pub fn sign_in_start(&self) -> Result<(), RefreshError> {
        let (reply, answer) = mpsc::channel();
        self.send(Command::SignInStart(reply))?;
        answer.recv().map_err(|_| RefreshError::Stopped)
    }

    /// Where the current sign-in is up to.
    pub fn sign_in_status(&self) -> Result<SignInState, RefreshError> {
        let (reply, answer) = mpsc::channel();
        self.send(Command::SignInStatus(reply))?;
        answer.recv().map_err(|_| RefreshError::Stopped)
    }

    /// Renew the account's access token now rather than when it's due.
    pub fn renew(&self) -> Result<(), RefreshError> {
        let (reply, answer) = mpsc::channel();
        self.send(Command::Renew(reply))?;
        answer.recv().map_err(|_| RefreshError::Stopped)
    }

    /// Abandon an unfinished sign-in; an existing account stays signed in.
    pub fn sign_in_cancel(&self) -> Result<(), RefreshError> {
        let (reply, answer) = mpsc::channel();
        self.send(Command::SignInCancel(reply))?;
        answer.recv().map_err(|_| RefreshError::Stopped)
    }

    /// Make a new title (and description) of `session` now (the ↻ or `s`): it
    /// renames the session whatever its name.
    pub fn summarize(&self, session: SessionId) -> Result<(), RefreshError> {
        let (reply, answer) = mpsc::channel();
        self.send(Command::Summarize(session, reply))?;
        answer.recv().map_err(|_| RefreshError::Stopped)
    }

    /// Change the account's feature switches; `state` shows them changed at once,
    /// and saving them to the account follows (see `StatusRefresher::change_features`).
    pub fn set_features(&self, change: FeatureChange) -> Result<(), RefreshError> {
        let (reply, answer) = mpsc::channel();
        self.send(Command::SetFeatures(change, reply))?;
        Ok(answer.recv().map_err(|_| RefreshError::Stopped)??)
    }

    /// Write `text` back to feed entry `entry`: stored on rakumux.com for the
    /// entry's machine to type into its session (here at once when it runs here).
    /// `id`, a ULID, names the reply (one is made without it), so the same id
    /// written again stores nothing more.
    pub fn feed_reply(
        &self,
        entry: String,
        text: String,
        id: Option<String>,
    ) -> Result<Result<FeedReply, FeedFailure>, RefreshError> {
        let (reply, answer) = mpsc::channel();
        self.send(Command::FeedReply(entry, text, id, reply))?;
        answer.recv().map_err(|_| RefreshError::Stopped)
    }

    /// Write `text` to session `session` of `machine` itself (a session
    /// message): stored on rakumux.com for that machine to type into the
    /// session once an agent there waits (here at once when it runs here).
    /// `id` as [`RefreshClient::feed_reply`]'s.
    pub fn session_message(
        &self,
        machine: String,
        session: String,
        text: String,
        id: Option<String>,
    ) -> Result<Result<(), FeedFailure>, RefreshError> {
        let (reply, answer) = mpsc::channel();
        self.send(Command::SessionMessage(machine, session, text, id, reply))?;
        answer.recv().map_err(|_| RefreshError::Stopped)
    }

    /// Enrol machine `machine_id` of this account as `name`, woken at
    /// `wake_url`: the contents of its credential file
    /// ([`crate::enrolment::CREDENTIAL_FILE`]), holding its secret.
    pub fn machine_enrol(
        &self,
        machine_id: String,
        name: String,
        wake_url: Option<String>,
    ) -> Result<Result<String, FeedFailure>, RefreshError> {
        let (reply, answer) = mpsc::channel();
        self.send(Command::MachineEnrol(machine_id, name, wake_url, reply))?;
        answer.recv().map_err(|_| RefreshError::Stopped)
    }

    /// Do `action` with this machine's pairing; the pairing then, `None`
    /// while signed out or when there's none.
    pub fn pairing(&self, action: PairingAction) -> Result<Option<PairingView>, RefreshError> {
        let (reply, answer) = mpsc::channel();
        self.send(Command::Pairing(action, reply))?;
        answer.recv().map_err(|_| RefreshError::Stopped)
    }

    /// The devices paired with this machine, after forgetting the one with
    /// `remove` when given.
    pub fn devices(&self, remove: Option<String>) -> Result<Vec<DeviceView>, RefreshError> {
        let (reply, answer) = mpsc::channel();
        self.send(Command::Devices(remove, reply))?;
        answer.recv().map_err(|_| RefreshError::Stopped)
    }

    /// Revoke enrolled machine `machine_id`'s credential.
    pub fn machine_revoke(
        &self,
        machine_id: String,
    ) -> Result<Result<(), FeedFailure>, RefreshError> {
        let (reply, answer) = mpsc::channel();
        self.send(Command::MachineRevoke(machine_id, reply))?;
        answer.recv().map_err(|_| RefreshError::Stopped)
    }

    /// The turn feed entry `entry` finished, from rakumux.com, past `after`
    /// when given.
    pub fn feed_turn(
        &self,
        entry: String,
        after: Option<u64>,
    ) -> Result<Result<TurnRead, FeedFailure>, RefreshError> {
        let (reply, answer) = mpsc::channel();
        self.send(Command::FeedTurn(entry, after, reply))?;
        answer.recv().map_err(|_| RefreshError::Stopped)
    }

    /// A suggested reply for feed entry `entry`, when the feed is active.
    /// `None` when there is none: invalid entry, signed out, busy, failed or
    /// timed out.
    pub fn feed_suggestion(&self, entry: String) -> Result<Option<String>, RefreshError> {
        let (reply, answer) = mpsc::channel();
        self.send(Command::FeedSuggestion(entry, reply))?;
        answer.recv().map_err(|_| RefreshError::Stopped)
    }

    /// An older page of feed entries before `before` (50 at a time), from rakumux.com.
    pub(crate) fn feed_older(
        &self,
        before: u64,
    ) -> Result<Result<PageRead, FeedFailure>, RefreshError> {
        let (reply, answer) = mpsc::channel();
        self.send(Command::FeedOlder(before, reply))?;
        answer.recv().map_err(|_| RefreshError::Stopped)
    }

    /// The feed entries that changed after `after` for a TUI of `generation`.
    /// Asking while `shown` says a TUI shows the feed, so it is read more often.
    pub fn feed(
        &self,
        after: Option<u64>,
        generation: Option<u64>,
        shown: bool,
    ) -> Result<FeedPage, RefreshError> {
        let (reply, answer) = mpsc::channel();
        self.send(Command::Feed(after, generation, shown, reply))?;
        answer.recv().map_err(|_| RefreshError::Stopped)
    }

    fn call<T>(&self, command: impl FnOnce(Reply<T>) -> Command) -> Result<T, RefreshError> {
        let (reply, answer) = mpsc::channel();
        self.send(command(reply))?;
        Ok(answer.recv().map_err(|_| RefreshError::Stopped)??)
    }

    fn send(&self, command: Command) -> Result<(), RefreshError> {
        self.messages
            .send(Message::Command(command))
            .map_err(|_| RefreshError::Stopped)
    }
}

impl fmt::Debug for RefreshRunner {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("RefreshRunner")
    }
}

impl fmt::Debug for RefreshClient {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("RefreshClient")
    }
}

fn spawn(name: &str, body: impl FnOnce() + Send + 'static) -> Result<JoinHandle<()>, RefreshError> {
    thread::Builder::new()
        .name(name.into())
        .spawn(body)
        .map_err(|_| RefreshError::Thread)
}

/// The owner thread: every coordinator call happens here.
fn own<S, A, C>(
    mut refresher: StatusRefresher<S, A, C>,
    inbox: &Receiver<Message>,
    work: &Workers<A, C>,
    messages: &Sender<Message>,
    website: Option<&AccountWebsite>,
) where
    S: StatusStore,
    A: CredentialStore + 'static,
    C: WallClock + 'static,
{
    let origin = Instant::now();
    let mut next_tick = Duration::ZERO;
    let mut sign_in = SignIn {
        attempt: 0,
        cancel: Arc::new(AtomicBool::new(false)),
        state: SignInState::Idle,
    };
    let mut renewal = Renewal::default();
    // Only one suggested reply runs at a time, on a thread of its own.
    let suggestion_running = Arc::new(AtomicBool::new(false));
    let mut identity = refresher.take_machine();
    let mut machine = identity.name();
    let mut renamed_at: Option<Duration> = None;
    let mut feed = FeedSync::new(machine.clone());
    if refresher.machine_tokens().is_some() {
        feed = feed.without_reads();
    }
    let mut enrolled = EnrolledSignIn::default();
    let mut awake = Awake::new();
    let mut last_tick = origin.elapsed();
    let mut chats = ChatSync::new(machine.clone(), refresher.chat_cursors());
    let mut replies = ReplySync::new(machine.clone(), refresher.reply_state());
    let mut new_sessions = NewSessionSync::new(machine.clone(), refresher.new_session_state());
    // The devices paired here check what rakumux.com asks, for every sync.
    let guard: crate::signing::SharedGuard = std::rc::Rc::new(std::cell::RefCell::new(
        crate::signing::Guard::from_env(crate::signing::PairedDevices::load(
            refresher.paired_devices(),
        ))
        .with_log(
            refresher
                .paired_devices()
                .map(|path| path.with_file_name(crate::signing::log::FILE_NAME)),
        )
        .for_machine(identity.id()),
    ));
    let mut pairings = PairingSync::new(machine.clone(), guard.clone());
    replies = replies.signing(guard.clone());
    new_sessions = new_sessions.signing(guard.clone());
    let mut deletions =
        SessionDeletionSync::new(machine.clone(), refresher.session_deletion_state())
            .signing(guard.clone());
    let mut renames = SessionRenameSync::new(machine.clone(), refresher.session_rename_state())
        .signing(guard.clone());
    let mut moves = SessionMoveSync::new(machine.clone(), refresher.session_move_state())
        .signing(guard.clone());
    let mut workspace_changes =
        WorkspaceChangeSync::new(machine.clone(), refresher.workspace_change_state())
            .signing(guard.clone());
    // The daemon renames and deletes workspaces (`workspaces.rename`).
    let mut daemon_workspace_edit = false;
    // The daemon has workspaces (capability `workspaces`), and when they're
    // read next.
    let mut daemon_workspaces = false;
    let mut workspaces_read = WorkspaceRead::default();
    let mut heartbeats = HeartbeatSync::new(machine.clone(), std::env::var("HOME").ok());
    let mut heartbeat_actions =
        HeartbeatActionSync::new(machine.clone(), refresher.heartbeat_action_state())
            .signing(guard.clone());
    // The daemon runs heartbeats (capability `heartbeats`).
    let mut daemon_heartbeats = false;
    // The daemon reports usage (capability `usage`).
    let mut daemon_usage = false;
    let uploads = refresher.uploads().map(Uploads::new);
    let terminal_layout = refresher.paired_devices().and_then(|path| {
        path.parent()?
            .parent()
            .map(|home| session_core::paths::Layout::with_home(home.to_owned()))
    });
    let mut sessions = SessionSync::new(machine.clone(), uploads.is_some())
        .with_terminal_layout(terminal_layout)
        .handling(crate::feed::NEW_SESSIONS)
        .handling(crate::feed::NEW_SESSION_AGENTS)
        .handling(crate::feed::NEW_SESSION_ANTIGRAVITY)
        .handling(crate::feed::NEW_SESSION_ARGS)
        .handling(crate::feed::DELETE_SESSIONS)
        .handling(crate::feed::RENAME_SESSIONS)
        .handling(crate::signing::SIGNED_COMMANDS)
        .handling(crate::signing::SIGNED_ONLY)
        .with_version(refresher.version());
    sessions.set_signing(pairings.listed());
    let mut next_pairing_read = Duration::ZERO;
    let mut resources = ResourceSync::new();
    let mut spend = SpendSync::default();
    let mut logs = refresher.log_files().map(|(directory, state)| {
        let version = refresher.version().unwrap_or_default();
        LogSync::new(directory, state, machine.clone(), &version)
    });
    let mut pokes = PokeSync::new();
    // The running realtime connection's stop, if one runs.
    let mut poke_stop: Option<Arc<AtomicBool>> = None;
    let uploads = uploads.as_ref();
    let mut next_clean = Duration::ZERO;
    loop {
        let now = origin.elapsed();
        if now >= next_tick {
            // Paused (a Sprite woken by a request to its URL) or asleep: stay up
            // a while, read replies at once and connect to be poked again.
            if Awake::woke(last_tick, now) {
                awake.hold(now);
                replies.poked(now);
                if let Some(stop) = poke_stop.take() {
                    stop.store(true, Ordering::SeqCst);
                    pokes.closed(now);
                    replies.set_pushed(false, now);
                }
            }
            last_tick = now;
            awake.tick(now);
            renew(&refresher, &mut renewal, messages);
            sign_in_enrolled(&refresher, &mut enrolled, messages, now);
            if now >= next_clean {
                if let Some(uploads) = uploads {
                    let _ = work.send(Work::CleanUploads(uploads.clone()));
                }
                next_clean = now.saturating_add(crate::feed::CLEAN_EVERY);
            }
            for capture in refresher.tick(now) {
                // Workers outlive the owner, so the queue only closes with it.
                let _ = work.send(Work::Capture(capture));
            }
            if let Some(job) = refresher.features_job(now) {
                let _ = work.send(Work::Features(job));
            }
            follow_feed(&refresher, &mut feed, work, now);
            follow_chats(&refresher, &mut chats, replies.watched(), work, now);
            follow_replies(
                &refresher,
                &mut replies,
                sessions.confirmed(),
                uploads,
                work,
                now,
            );
            follow_sessions(&refresher, &mut sessions, work, now);
            follow_resources(&refresher, &mut resources, &sessions, work, now);
            follow_spend(&refresher, &mut spend, daemon_usage, &sessions, work, now);
            if let Some(logs) = logs.as_mut() {
                follow_logs(&refresher, logs, &sessions, work, now);
            }
            let confirmed = sessions.confirmed();
            follow_new_sessions(&refresher, &mut new_sessions, confirmed, work, now);
            follow_deletions(&refresher, &mut deletions, confirmed, work, now);
            follow_renames(&refresher, &mut renames, confirmed, work, now);
            follow_moves(&refresher, &mut moves, confirmed, work, now);
            follow_workspace_changes(
                &refresher,
                &mut workspace_changes,
                confirmed && daemon_workspace_edit,
                work,
                now,
            );
            if daemon_workspaces && now >= workspaces_read.next {
                workspaces_read.ask(work, now);
            }
            follow_pairings(&refresher, &mut pairings, confirmed, work, now);
            // A pairing waits for its device: read its proposal soon.
            if pairings.waiting() && now >= next_pairing_read {
                replies.poked(now);
                next_pairing_read = now + crate::feed::PAIRING_READ_EVERY;
            }
            sessions.set_signing(pairings.listed());
            follow_heartbeats(
                &refresher,
                &mut heartbeats,
                &sessions,
                daemon_heartbeats,
                work,
                now,
            );
            follow_heartbeat_actions(
                &refresher,
                &mut heartbeat_actions,
                confirmed && daemon_heartbeats,
                work,
                now,
            );
            follow_pokes(
                &refresher,
                &mut pokes,
                &mut poke_stop,
                &mut replies,
                confirmed,
                work,
                now,
            );
            next_tick = now.saturating_add(TICK);
        }
        let message = match inbox.recv_timeout(next_tick.saturating_sub(origin.elapsed())) {
            Ok(message) => message,
            Err(RecvTimeoutError::Timeout) => continue,
            Err(RecvTimeoutError::Disconnected) => return,
        };
        let now = origin.elapsed();
        match message {
            Message::Stop => {
                if let Some(stop) = poke_stop.take() {
                    stop.store(true, Ordering::SeqCst);
                }
                return;
            }
            Message::RealtimeDone(completion) => {
                let current = refresher.is_current(completion.revision);
                let outcome = completion.outcome.and_then(|result| match result {
                    FeedResult::Realtime(token) => Ok(token),
                    _ => Err(FeedFailure::Invalid),
                });
                if let Some((token, generation)) = pokes.token_done(current, outcome, now) {
                    poke_stop = Some(start_listening(token, generation, messages));
                }
            }
            Message::Poke(generation, event) => {
                if pokes.current(generation) {
                    match event {
                        PokeEvent::Connected => {
                            pokes.connected();
                            replies.set_pushed(true, now);
                        }
                        PokeEvent::Poked => replies.poked(now),
                        PokeEvent::Closed => {
                            pokes.closed(now);
                            poke_stop = None;
                            replies.set_pushed(false, now);
                        }
                    }
                    follow_replies(
                        &refresher,
                        &mut replies,
                        sessions.confirmed(),
                        uploads,
                        work,
                        now,
                    );
                }
            }
            Message::Resync(views, daemon) => {
                sessions.set_capability(crate::feed::DELETE_EXITED, daemon.delete_exited);
                sessions.set_resources(daemon.resources);
                sessions.set_answers(daemon.answers);
                sessions.set_agent_answers(&daemon.agent_answers);
                sessions.set_choices(daemon.choices);
                sessions.set_capability("session_models", daemon.models);
                sessions.set_capability("session_reasoning", daemon.models && daemon.reasoning);
                sessions.set_heartbeats(daemon.heartbeats);
                daemon_heartbeats = daemon.heartbeats;
                daemon_usage = daemon.usage;
                sessions.set_workspaces(daemon.workspaces);
                daemon_workspaces = daemon.workspaces;
                daemon_workspace_edit = daemon.workspaces && daemon.workspaces_rename;
                sessions.set_workspace_edit(daemon_workspace_edit);
                if daemon_workspaces {
                    workspaces_read.ask(work, now);
                }
                heartbeats.connected(now);
                replies.set_answers(daemon.answers);
                replies.set_choices(daemon.choices);
                // Every session the daemon has: what's kept of others goes.
                refresher.keep_only(views.iter().map(|view| &view.id));
                let views: Vec<SessionView> = views
                    .into_iter()
                    .filter(|view| view.status != SessionStatus::Dead)
                    .collect();
                let _ = refresher.resync(&views, now);
                let after = feed.connected(&views);
                chats.connected(&views);
                replies.connected(&views, daemon.guards_prompts);
                sessions.connected(&views);
                resources.connected();
                new_sessions.connected(&views);
                deletions.connected(&views);
                renames.connected(&views);
                moves.connected(&views);
                let _ = work.send(Work::Replies(after));
            }
            Message::Event(event) => {
                match &event.event {
                    SessionEvent::Reply { reply } => {
                        let reply_to = replies.answered(reply);
                        feed.reply(reply.clone(), reply_to);
                    }
                    SessionEvent::Created { session } | SessionEvent::Updated { session } => {
                        feed.observe(session);
                        chats.observe(session);
                        replies.observe(session);
                        sessions.observe(session);
                        new_sessions.observe(session);
                        deletions.observe(session);
                        renames.observe(session);
                        moves.observe(session);
                        if daemon_workspaces && !sessions.knows_workspace(session) {
                            workspaces_read.ask(work, now);
                        }
                    }
                    SessionEvent::Removed => {
                        feed.forget(&event.session_id);
                        chats.forget(&event.session_id);
                        replies.forget(&event.session_id);
                        sessions.forget(&event.session_id);
                        new_sessions.forget(&event.session_id);
                        deletions.forget(&event.session_id);
                        renames.forget(&event.session_id);
                        moves.forget(&event.session_id);
                    }
                    _ => {}
                }
                let _ = refresher.apply_event(&event, now);
                follow_chats(&refresher, &mut chats, replies.watched(), work, now);
                follow_replies(
                    &refresher,
                    &mut replies,
                    sessions.confirmed(),
                    uploads,
                    work,
                    now,
                );
                follow_sessions(&refresher, &mut sessions, work, now);
            }
            Message::SessionsDone(completion) => {
                let current = refresher.is_current(completion.revision);
                let taken = current && machine_taken(&completion.outcome);
                let outcome = completion.outcome.and_then(|result| match result {
                    FeedResult::SessionsStored(stored) => Ok(stored),
                    _ => Err(FeedFailure::Invalid),
                });
                sessions.done(current, outcome, now);
                chats.set_subagents(sessions.subagents(), now);
                follow_heartbeats(
                    &refresher,
                    &mut heartbeats,
                    &sessions,
                    daemon_heartbeats,
                    work,
                    now,
                );
                if taken && renamed_at.is_none_or(|at| now.saturating_sub(at) >= RENAME_EVERY) {
                    renamed_at = Some(now);
                    machine = identity.rename();
                    rename(
                        &machine,
                        &mut feed,
                        &mut chats,
                        &mut replies,
                        &mut sessions,
                        &mut new_sessions,
                        &mut deletions,
                        &mut pairings,
                        &mut renames,
                        &mut moves,
                        &mut workspace_changes,
                        &mut heartbeats,
                        &mut heartbeat_actions,
                        now,
                    );
                }
            }
            Message::Resources(result) => {
                // An older daemon after all: the session list stops saying it reports.
                if result.as_ref().err() == Some(&ErrorCode::Unsupported) {
                    sessions.set_resources(false);
                }
                let listed = |id: &SessionId| sessions.lists(id);
                resources.read_done(result, &machine, &listed, now);
                follow_resources(&refresher, &mut resources, &sessions, work, now);
            }
            Message::ResourcesDone(completion) => {
                let current = refresher.is_current(completion.revision);
                let outcome = completion.outcome.and_then(|result| match result {
                    FeedResult::ResourcesStored(wanted) => Ok(wanted),
                    _ => Err(FeedFailure::Invalid),
                });
                resources.done(current, outcome, now);
                follow_resources(&refresher, &mut resources, &sessions, work, now);
            }
            Message::SpendRead(report) => {
                spend.read(report.map(|v| *v), &machine, |id| sessions.lists(id), now);
                follow_spend(&refresher, &mut spend, daemon_usage, &sessions, work, now);
            }
            Message::SpendDone(completion) => {
                spend.done(
                    refresher.is_current(completion.revision)
                        && matches!(completion.outcome, Ok(FeedResult::SpendStored)),
                    now,
                );
                follow_spend(&refresher, &mut spend, daemon_usage, &sessions, work, now);
            }
            Message::LogsDone(completion) => {
                let current = refresher.is_current(completion.revision);
                let outcome = completion.outcome.and_then(|result| match result {
                    FeedResult::LogsStored(wanted) => Ok(wanted),
                    _ => Err(FeedFailure::Invalid),
                });
                if let Some(logs) = logs.as_mut() {
                    logs.done(current, outcome, now);
                }
            }
            Message::ReplyDone(mut completion) => {
                let current = refresher.is_current(completion.revision);
                let mut refresh = None;
                if matches!(&completion.outcome, Ok(FeedResult::RepliesWithRefresh(..))) {
                    let outcome = std::mem::replace(
                        &mut completion.outcome,
                        Err(FeedFailure::Unavailable(None)),
                    );
                    match outcome {
                        Ok(FeedResult::RepliesWithRefresh(read, chat_refresh)) => {
                            refresh = Some(chat_refresh);
                            completion.outcome = Ok(FeedResult::Replies(read));
                        }
                        outcome => completion.outcome = outcome,
                    }
                }
                // New sessions asked of this machine come with its replies read.
                if let Ok(FeedResult::Replies(read)) = &mut completion.outcome {
                    new_sessions.read(current, std::mem::take(&mut read.new_sessions));
                    deletions.read(current, std::mem::take(&mut read.session_deletions));
                    pairings.read(current, &read.pairings, crate::signing::now_ms());
                    renames.read(current, std::mem::take(&mut read.session_renames));
                    moves.read(current, std::mem::take(&mut read.session_moves));
                    workspace_changes.read(current, std::mem::take(&mut read.workspace_changes));
                    heartbeat_actions.read(current, std::mem::take(&mut read.heartbeat_actions));
                    // So does the newest release.
                    if let Some(release) = read.release.take().filter(|_| current) {
                        feed.set_release(release);
                    }
                }
                let taken = current && machine_taken(&completion.outcome);
                // Someone has rtop open on rakumux.com: send what this machine uses.
                if current
                    && matches!(&completion.outcome, Ok(FeedResult::Replies(read)) if read.resources_wanted)
                {
                    resources.wanted(now);
                }
                feed.merge_replies(replies.request_done(current, completion.outcome, now));
                if taken && renamed_at.is_none_or(|at| now.saturating_sub(at) >= RENAME_EVERY) {
                    renamed_at = Some(now);
                    machine = identity.rename();
                    rename(
                        &machine,
                        &mut feed,
                        &mut chats,
                        &mut replies,
                        &mut sessions,
                        &mut new_sessions,
                        &mut deletions,
                        &mut pairings,
                        &mut renames,
                        &mut moves,
                        &mut workspace_changes,
                        &mut heartbeats,
                        &mut heartbeat_actions,
                        now,
                    );
                }
                follow_replies(
                    &refresher,
                    &mut replies,
                    sessions.confirmed(),
                    uploads,
                    work,
                    now,
                );
                follow_resources(&refresher, &mut resources, &sessions, work, now);
                follow_new_sessions(
                    &refresher,
                    &mut new_sessions,
                    sessions.confirmed(),
                    work,
                    now,
                );
                follow_deletions(&refresher, &mut deletions, sessions.confirmed(), work, now);
                follow_renames(&refresher, &mut renames, sessions.confirmed(), work, now);
                follow_moves(&refresher, &mut moves, sessions.confirmed(), work, now);
                follow_workspace_changes(
                    &refresher,
                    &mut workspace_changes,
                    sessions.confirmed() && daemon_workspace_edit,
                    work,
                    now,
                );
                follow_heartbeat_actions(
                    &refresher,
                    &mut heartbeat_actions,
                    sessions.confirmed() && daemon_heartbeats,
                    work,
                    now,
                );
                if let Some(refresh) = refresh {
                    if current && sessions.confirmed() {
                        chats.request_refresh(refresh);
                        follow_chats(&refresher, &mut chats, replies.watched(), work, now);
                    }
                }
            }
            Message::NewSessionCreated(id, result) => {
                if let Ok(view) = &result {
                    // Followed at once, before its event: its first prompt
                    // (a session message) may be read before that arrives.
                    feed.observe(view);
                    chats.observe(view);
                    replies.observe(view);
                    sessions.observe(view);
                    // On a Sprite, stay up for that prompt.
                    awake.hold(now);
                }
                new_sessions.created(&id, result);
                follow_new_sessions(
                    &refresher,
                    &mut new_sessions,
                    sessions.confirmed(),
                    work,
                    now,
                );
            }
            Message::NewSessionReported(completion) => {
                let current = refresher.is_current(completion.revision);
                let outcome = completion.outcome.and_then(|result| match result {
                    FeedResult::NewSessionReported => Ok(()),
                    _ => Err(FeedFailure::Invalid),
                });
                new_sessions.reported(current, outcome, now);
                follow_new_sessions(
                    &refresher,
                    &mut new_sessions,
                    sessions.confirmed(),
                    work,
                    now,
                );
            }
            Message::SessionDeleted(id, result) => {
                deletions.deleted(&id, result);
                follow_deletions(&refresher, &mut deletions, sessions.confirmed(), work, now);
            }
            Message::Paired(completion) => {
                let current = refresher.is_current(completion.revision);
                match completion.outcome {
                    Ok(FeedResult::PairingOpened { taken }) => {
                        pairings.opened(current, Ok(taken), now, crate::signing::now_ms())
                    }
                    Ok(FeedResult::PairingReported) => pairings.reported(current, Ok(()), now),
                    Ok(_) => pairings.reported(current, Err(FeedFailure::Invalid), now),
                    Err(failure) => {
                        // Whichever was out: both back off alike.
                        pairings.opened(current, Err(failure), now, crate::signing::now_ms());
                        pairings.reported(current, Err(failure), now);
                    }
                }
                follow_pairings(&refresher, &mut pairings, sessions.confirmed(), work, now);
            }
            Message::Command(Command::Pairing(action, answer)) => {
                let signed_in = refresher.account().is_some();
                let view = signed_in
                    .then(|| pairings.act(action, crate::signing::now_ms()))
                    .flatten();
                let _ = answer.send(view);
                follow_pairings(&refresher, &mut pairings, sessions.confirmed(), work, now);
                sessions.set_signing(pairings.listed());
            }
            Message::Command(Command::Devices(remove, answer)) => {
                if let Some(key_id) = remove {
                    pairings.remove(&key_id);
                }
                let _ = answer.send(pairings.devices());
                sessions.set_signing(pairings.listed());
            }
            Message::SessionDeletionReported(completion) => {
                let current = refresher.is_current(completion.revision);
                let outcome = completion.outcome.and_then(|result| match result {
                    FeedResult::SessionDeletionReported => Ok(()),
                    _ => Err(FeedFailure::Invalid),
                });
                deletions.reported(current, outcome, now);
                follow_deletions(&refresher, &mut deletions, sessions.confirmed(), work, now);
            }
            Message::SessionMoved(id, result) => {
                moves.moved(&id, result);
                // Its workspace may be a new one: read them at once.
                if daemon_workspaces {
                    workspaces_read.ask(work, now);
                }
                follow_moves(&refresher, &mut moves, sessions.confirmed(), work, now);
            }
            Message::SessionMoveReported(completion) => {
                let current = refresher.is_current(completion.revision);
                let outcome = completion.outcome.and_then(|result| match result {
                    FeedResult::SessionMoveReported => Ok(()),
                    _ => Err(FeedFailure::Invalid),
                });
                moves.reported(current, outcome, now);
                follow_moves(&refresher, &mut moves, sessions.confirmed(), work, now);
            }
            Message::WorkspaceChanged(id, result) => {
                workspace_changes.changed(&id, result);
                // Its name changed, or it's gone: read them at once.
                if daemon_workspaces {
                    workspaces_read.ask(work, now);
                }
                follow_workspace_changes(
                    &refresher,
                    &mut workspace_changes,
                    sessions.confirmed() && daemon_workspace_edit,
                    work,
                    now,
                );
            }
            Message::WorkspaceChangeReported(completion) => {
                let current = refresher.is_current(completion.revision);
                let outcome = completion.outcome.and_then(|result| match result {
                    FeedResult::WorkspaceChangeReported => Ok(()),
                    _ => Err(FeedFailure::Invalid),
                });
                workspace_changes.reported(current, outcome, now);
                follow_workspace_changes(
                    &refresher,
                    &mut workspace_changes,
                    sessions.confirmed() && daemon_workspace_edit,
                    work,
                    now,
                );
            }
            Message::Workspaces(result) => {
                workspaces_read.answered(work, now);
                // An older daemon after all: the list stops saying it has them.
                match result {
                    Ok(list) => {
                        spend.set_workspaces(&list);
                        sessions.set_workspace_list(list);
                    }
                    Err(ErrorCode::Unsupported) => {
                        daemon_workspaces = false;
                        daemon_workspace_edit = false;
                        sessions.set_workspaces(false);
                        sessions.set_workspace_edit(false);
                    }
                    Err(_) => {}
                }
                follow_sessions(&refresher, &mut sessions, work, now);
            }
            Message::Heartbeats(result) => {
                heartbeats.read_done(result, now);
                follow_heartbeats(
                    &refresher,
                    &mut heartbeats,
                    &sessions,
                    daemon_heartbeats,
                    work,
                    now,
                );
            }
            Message::HeartbeatsDone(completion) => {
                let current = refresher.is_current(completion.revision);
                let outcome = completion.outcome.and_then(|result| match result {
                    FeedResult::HeartbeatsStored => Ok(()),
                    _ => Err(FeedFailure::Invalid),
                });
                heartbeats.done(current, outcome, now);
                follow_heartbeats(
                    &refresher,
                    &mut heartbeats,
                    &sessions,
                    daemon_heartbeats,
                    work,
                    now,
                );
            }
            Message::HeartbeatActed(id, result) => {
                heartbeat_actions.acted(&id, result);
                // What changed goes up at once.
                heartbeats.changed(now);
                follow_heartbeats(
                    &refresher,
                    &mut heartbeats,
                    &sessions,
                    daemon_heartbeats,
                    work,
                    now,
                );
                follow_heartbeat_actions(
                    &refresher,
                    &mut heartbeat_actions,
                    sessions.confirmed() && daemon_heartbeats,
                    work,
                    now,
                );
            }
            Message::HeartbeatActionReported(completion) => {
                let current = refresher.is_current(completion.revision);
                let outcome = completion.outcome.and_then(|result| match result {
                    FeedResult::HeartbeatActionReported => Ok(()),
                    _ => Err(FeedFailure::Invalid),
                });
                heartbeat_actions.reported(current, outcome, now);
                follow_heartbeat_actions(
                    &refresher,
                    &mut heartbeat_actions,
                    sessions.confirmed() && daemon_heartbeats,
                    work,
                    now,
                );
            }
            Message::SessionRenamed(id, result) => {
                renames.renamed(&id, result);
                follow_renames(&refresher, &mut renames, sessions.confirmed(), work, now);
            }
            Message::SessionRenameReported(completion) => {
                let current = refresher.is_current(completion.revision);
                let outcome = completion.outcome.and_then(|result| match result {
                    FeedResult::SessionRenameReported => Ok(()),
                    _ => Err(FeedFailure::Invalid),
                });
                renames.reported(current, outcome, now);
                follow_renames(&refresher, &mut renames, sessions.confirmed(), work, now);
            }
            Message::Fetched(revision, reply, fetched) => {
                let current = refresher.is_current(revision);
                replies.fetched(current, reply, fetched, now);
                follow_replies(
                    &refresher,
                    &mut replies,
                    sessions.confirmed(),
                    uploads,
                    work,
                    now,
                );
            }
            Message::ReplySubmitted(reply, result) => {
                // Typed in: stay up until the daemon holds the Sprite for the
                // agent's turn.
                if replies.daemon_answered(reply, result, now, wall_ms()) {
                    awake.hold(now);
                }
                follow_replies(
                    &refresher,
                    &mut replies,
                    sessions.confirmed(),
                    uploads,
                    work,
                    now,
                );
            }
            Message::AnswerGiven(reply, result) => {
                // Given: stay up while the agent works on.
                if result.is_ok() {
                    awake.hold(now);
                }
                replies.answer_done(reply, result, now);
                follow_replies(
                    &refresher,
                    &mut replies,
                    sessions.confirmed(),
                    uploads,
                    work,
                    now,
                );
            }
            Message::ReplyWritten(outcome, answer) => {
                if let Ok(reply) = &outcome {
                    replies.written(reply, now);
                    feed.merge_replies(vec![reply.clone()]);
                }
                let _ = answer.send(outcome);
                follow_replies(
                    &refresher,
                    &mut replies,
                    sessions.confirmed(),
                    uploads,
                    work,
                    now,
                );
            }
            Message::MessageWritten(outcome, answer) => {
                if let Ok(message) = &outcome {
                    replies.written_message(message, now);
                }
                let _ = answer.send(outcome.map(|_| ()));
                follow_replies(
                    &refresher,
                    &mut replies,
                    sessions.confirmed(),
                    uploads,
                    work,
                    now,
                );
            }
            Message::Transcript(session, result) => {
                chats.read_done(session, result, now);
                follow_chats(&refresher, &mut chats, replies.watched(), work, now);
            }
            Message::ChatDone(completion) => {
                let current = refresher.is_current(completion.revision);
                let taken = current && machine_taken(&completion.outcome);
                let outcome = completion.outcome.map(|_| ());
                chats.upload_done(current, outcome, now);
                if taken && renamed_at.is_none_or(|at| now.saturating_sub(at) >= RENAME_EVERY) {
                    renamed_at = Some(now);
                    machine = identity.rename();
                    rename(
                        &machine,
                        &mut feed,
                        &mut chats,
                        &mut replies,
                        &mut sessions,
                        &mut new_sessions,
                        &mut deletions,
                        &mut pairings,
                        &mut renames,
                        &mut moves,
                        &mut workspace_changes,
                        &mut heartbeats,
                        &mut heartbeat_actions,
                        now,
                    );
                }
                follow_chats(&refresher, &mut chats, replies.watched(), work, now);
            }
            Message::FeedDone(completion) => {
                let current = refresher.is_current(completion.revision);
                let taken = current && machine_taken(&completion.outcome);
                feed.completed(current, completion.outcome, now);
                if taken && renamed_at.is_none_or(|at| now.saturating_sub(at) >= RENAME_EVERY) {
                    renamed_at = Some(now);
                    machine = identity.rename();
                    rename(
                        &machine,
                        &mut feed,
                        &mut chats,
                        &mut replies,
                        &mut sessions,
                        &mut new_sessions,
                        &mut deletions,
                        &mut pairings,
                        &mut renames,
                        &mut moves,
                        &mut workspace_changes,
                        &mut heartbeats,
                        &mut heartbeat_actions,
                        now,
                    );
                }
            }
            Message::CaptureSet(enabled) => feed.capture_changed(enabled),
            Message::Replies(captured) => {
                for reply in captured {
                    let reply_to = replies.answered(&reply);
                    feed.reply(reply, reply_to);
                }
            }
            Message::Disconnected => refresher.disconnected(),
            Message::Captured(captured) => {
                if let Some(dispatch) = refresher.captured(*captured, now) {
                    let _ = work.send(Work::Dispatch(dispatch));
                }
            }
            Message::Completed(completed) => {
                if let Some(retitle) = refresher.completed(completed, now) {
                    let _ = work.send(Work::Retitle(retitle));
                }
            }
            Message::Retitled(retitled) => refresher.retitled(retitled),
            Message::FeaturesRead(completion) => refresher.features_read(completion, now),
            // A replaced attempt's progress is ignored; its login was fenced anyway.
            Message::SignIn(attempt, event) if attempt == sign_in.attempt => {
                sign_in.state = match event {
                    SignInEvent::Prompt(prompt) => SignInState::Waiting(prompt),
                    SignInEvent::SignedIn(session) => {
                        match refresher.set_account_session(Some(session)) {
                            Ok(()) => SignInState::SignedIn,
                            Err(_) => SignInState::Failed(SignInFailure::Failed),
                        }
                    }
                    SignInEvent::Failed(failure) => SignInState::Failed(failure),
                };
            }
            Message::SignIn(..) => {}
            Message::EnrolledSignIn(outcome) => {
                let signed_in = match outcome {
                    Ok(session) => refresher.set_account_session(Some(session)).is_ok(),
                    Err(error) => {
                        enrolled.revoked =
                            matches!(error, AccountError::Provider(AuthError::InvalidGrant));
                        // Static codes only (see `AccountError`).
                        eprintln!(
                            "rakumux-status: signing in with this machine's credential failed: {error:?}"
                        );
                        false
                    }
                };
                enrolled.finished(signed_in, now);
            }
            Message::Renewed(event) => {
                let succeeded = match event {
                    RenewalEvent::Renewed(Some(session)) => {
                        refresher.set_account_session(Some(session)).is_ok()
                    }
                    // The account changed meanwhile: the new one is planned afresh.
                    RenewalEvent::Renewed(None) => true,
                    RenewalEvent::Failed(error) => {
                        // Static codes only (see `AccountError`).
                        eprintln!("rakumux-status: renewing the sign-in failed: {error:?}");
                        false
                    }
                };
                renewal.finished(succeeded, SystemTime::now());
            }
            Message::Command(Command::Feed(after, generation, shown, reply)) => {
                let _ = reply.send(feed.page(after, generation, shown, now));
                follow_feed(&refresher, &mut feed, work, now);
            }
            Message::Command(Command::FeedReply(entry, text, id, answer)) => {
                // The TUI's id, sent again with a retry: rakumux.com answers
                // a repeated id with the reply it stored, so it's typed once.
                let id = id.map_or_else(ReplyId::generate, ReplyId::from_string);
                let upload = crate::feed::is_entry_id(&entry)
                    .then(|| crate::feed::reply_upload(id.as_str(), &entry, &text, &machine))
                    .flatten();
                match upload.map(|request| refresher.feed_job(request)) {
                    Some(Some(job)) => {
                        let _ = work.send(Work::WriteReply(job, answer));
                    }
                    Some(None) => {
                        let _ = answer.send(Err(FeedFailure::Unauthorized));
                    }
                    None => {
                        let _ = answer.send(Err(FeedFailure::Invalid));
                    }
                }
            }
            Message::Command(Command::SessionMessage(target, session, text, id, answer)) => {
                let id = id.map_or_else(ReplyId::generate, ReplyId::from_string);
                let upload = crate::feed::session_message_upload(
                    id.as_str(),
                    &target,
                    &session,
                    &text,
                    &machine,
                );
                match upload.map(|request| refresher.feed_job(request)) {
                    Some(Some(job)) => {
                        let _ = work.send(Work::WriteMessage(job, answer));
                    }
                    Some(None) => {
                        let _ = answer.send(Err(FeedFailure::Unauthorized));
                    }
                    None => {
                        let _ = answer.send(Err(FeedFailure::Invalid));
                    }
                }
            }
            Message::Command(Command::MachineEnrol(machine_id, name, wake_url, answer)) => {
                let account = refresher.account().map(|session| session.account().clone());
                let body = crate::enrolment::enrol_body(&machine_id, &name, wake_url.as_deref());
                match (account, body) {
                    (Some(account), Some(body)) => {
                        match refresher.feed_job(FeedRequest::MachineEnrol { body }) {
                            Some(job) => {
                                let _ = work.send(Work::Enrol(job, machine_id, account, answer));
                            }
                            None => {
                                let _ = answer.send(Err(FeedFailure::Unauthorized));
                            }
                        }
                    }
                    (None, _) => {
                        let _ = answer.send(Err(FeedFailure::Unauthorized));
                    }
                    (Some(_), None) => {
                        let _ = answer.send(Err(FeedFailure::Invalid));
                    }
                }
            }
            Message::Command(Command::MachineRevoke(machine, answer)) => {
                if !crate::feed::is_entry_id(&machine) {
                    let _ = answer.send(Err(FeedFailure::Invalid));
                } else {
                    match refresher.feed_job(FeedRequest::MachineRevoke { machine }) {
                        Some(job) => {
                            let _ = work.send(Work::Revoke(job, answer));
                        }
                        None => {
                            let _ = answer.send(Err(FeedFailure::Unauthorized));
                        }
                    }
                }
            }
            Message::Command(Command::FeedTurn(entry, after, reply)) => {
                match refresher.feed_job(FeedRequest::Turn { entry, after }) {
                    Some(job) => {
                        let _ = work.send(Work::Turn(job, reply));
                    }
                    None => {
                        let _ = reply.send(Err(FeedFailure::Unauthorized));
                    }
                }
            }
            Message::Command(Command::FeedSuggestion(entry, reply)) => {
                if !crate::feed::is_entry_id(&entry) {
                    let _ = reply.send(None);
                } else {
                    match refresher.feed_job(FeedRequest::Turn { entry, after: None }) {
                        Some(job) => {
                            if suggestion_running.swap(true, Ordering::AcqRel) {
                                let _ = reply.send(None);
                            } else {
                                let fallback = reply.clone();
                                let running = suggestion_running.clone();
                                let started = spawn("rakumux-status-suggestion", move || {
                                    suggest(job, reply, running);
                                });
                                if started.is_err() {
                                    suggestion_running.store(false, Ordering::Release);
                                    let _ = fallback.send(None);
                                }
                            }
                        }
                        None => {
                            let _ = reply.send(None);
                        }
                    }
                }
            }
            Message::Command(Command::FeedOlder(before, reply)) => {
                match refresher.feed_job(FeedRequest::Older { before }) {
                    Some(job) => {
                        let _ = work.send(Work::Older(job, reply));
                    }
                    None => {
                        let _ = reply.send(Err(FeedFailure::Unauthorized));
                    }
                }
            }
            Message::Command(command) => control(
                &mut refresher,
                command,
                now,
                &mut sign_in,
                &mut renewal,
                messages,
                website,
            ),
        }
    }
}

fn control<S, A, C>(
    refresher: &mut StatusRefresher<S, A, C>,
    command: Command,
    now: Duration,
    sign_in: &mut SignIn,
    renewal: &mut Renewal,
    messages: &Sender<Message>,
    website: Option<&AccountWebsite>,
) where
    S: StatusStore,
    A: CredentialStore + 'static,
    C: WallClock + 'static,
{
    // A caller that stopped waiting is not an error.
    match command {
        Command::Statuses(sessions, reply) => {
            let statuses = sessions
                .iter()
                .map(|session| refresher.status(session))
                .collect();
            let _ = reply.send(statuses);
        }
        Command::State(reply) => {
            let _ = reply.send(refresher.state(now));
        }
        Command::Account(reply) => {
            let _ = reply.send(refresher.account().cloned());
        }
        Command::Consent(reply) => {
            let _ = reply.send(refresher.consent());
        }
        Command::ConsentOffer(reply) => {
            let _ = reply.send(refresher.consent_offer());
        }
        Command::Enable(offer, folders, reply) => {
            let _ = reply.send(refresher.enable(&offer, folders));
        }
        Command::Disable(expected, reply) => {
            let _ = reply.send(refresher.disable(expected));
        }
        Command::SetAccountSession(session, reply) => {
            let _ = reply.send(refresher.set_account_session(session));
        }
        Command::SignOut(reply) => {
            replace_sign_in(sign_in, SignInState::Idle);
            let _ = reply.send(refresher.sign_out());
        }
        Command::SignInStart(reply) => {
            replace_sign_in(sign_in, SignInState::Starting);
            let attempt = sign_in.attempt;
            let owner = messages.clone();
            let started = sign_in::spawn(
                refresher.account_service(),
                website.cloned(),
                sign_in.cancel.clone(),
                move |event| {
                    let _ = owner.send(Message::SignIn(attempt, event));
                },
            );
            if started.is_err() {
                sign_in.state = SignInState::Failed(SignInFailure::Failed);
            }
            let _ = reply.send(());
        }
        Command::SignInStatus(reply) => {
            let _ = reply.send(sign_in.state.clone());
        }
        Command::Renew(reply) => {
            renewal.request();
            let _ = reply.send(());
        }
        // Answered by the owner loop, which holds the feed.
        Command::Feed(..)
        | Command::FeedTurn(..)
        | Command::FeedSuggestion(..)
        | Command::FeedOlder(..)
        | Command::FeedReply(..)
        | Command::SessionMessage(..)
        | Command::MachineEnrol(..)
        | Command::MachineRevoke(..)
        | Command::Pairing(..)
        | Command::Devices(..) => {}
        Command::Summarize(session, reply) => {
            refresher.request(&session);
            let _ = reply.send(());
        }
        Command::SetFeatures(change, reply) => {
            let _ = reply.send(refresher.change_features(change, now));
        }
        Command::SignInCancel(reply) => {
            let state = match sign_in.state {
                SignInState::Starting | SignInState::Waiting(_) => {
                    SignInState::Failed(SignInFailure::Canceled)
                }
                ref other => other.clone(),
            };
            replace_sign_in(sign_in, state);
            let _ = reply.send(());
        }
    }
}

/// Keep the feed in step with the account: tell the daemon whether to capture,
/// catch up on what it kept once the feed turns on, and start the request due.
fn follow_feed<S, A, C>(
    refresher: &StatusRefresher<S, A, C>,
    feed: &mut FeedSync,
    work: &Workers<A, C>,
    now: Duration,
) where
    S: StatusStore,
    A: CredentialStore + 'static,
    C: WallClock + 'static,
{
    if feed.set_account(refresher.account().is_some(), refresher.feed_switch(), now) {
        // Replies an earlier service had the daemon capture.
        let _ = work.send(Work::Replies(None));
    }
    if let Some(enabled) = feed.capture_change() {
        let _ = work.send(Work::ReplyCapture(enabled));
    }
    if let Some(request) = feed.next_request(now) {
        match refresher.feed_job(request) {
            Some(job) => {
                let _ = work.send(Work::Feed(job));
            }
            None => feed.not_started(now),
        }
    }
}

/// Ask for a realtime token when one is due: only while signed in with the
/// account's feed on and this machine's name confirmed. Turned off,
/// the running connection stops and replies are read at rakumux.com's pace.
#[allow(clippy::too_many_arguments)]
fn follow_pokes<S, A, C>(
    refresher: &StatusRefresher<S, A, C>,
    pokes: &mut PokeSync,
    poke_stop: &mut Option<Arc<AtomicBool>>,
    replies: &mut ReplySync,
    confirmed: bool,
    work: &Workers<A, C>,
    now: Duration,
) where
    S: StatusStore,
    A: CredentialStore + 'static,
    C: WallClock + 'static,
{
    let enabled =
        refresher.account().is_some() && refresher.feed_switch() == Some(true) && confirmed;
    if pokes.set_enabled(enabled, now) {
        if let Some(stop) = poke_stop.take() {
            stop.store(true, Ordering::SeqCst);
        }
        replies.set_pushed(false, now);
    }
    if pokes.next_request(now) {
        match refresher.feed_job(FeedRequest::Realtime) {
            Some(job) => {
                let _ = work.send(Work::Realtime(job));
            }
            None => pokes.not_started(now),
        }
    }
}

/// Hold the realtime connection `token` opens on a thread of its own (it
/// blocks for hours), telling the owner what it does; returns its stop.
fn start_listening(
    token: RealtimeToken,
    generation: u64,
    messages: &Sender<Message>,
) -> Arc<AtomicBool> {
    let stop = Arc::new(AtomicBool::new(false));
    let (stopped, events) = (stop.clone(), messages.clone());
    let started = spawn("rakumux-status-poke", move || {
        crate::feed::listen(&token, &stopped, |event| {
            events.send(Message::Poke(generation, event)).is_ok()
        });
    });
    if started.is_err() {
        let _ = messages.send(Message::Poke(generation, PokeEvent::Closed));
    }
    stop
}

/// Whether rakumux.com refused a request because another machine of the
/// account holds this one's name.
fn machine_taken<T>(outcome: &Result<T, FeedFailure>) -> bool {
    matches!(outcome, Err(FeedFailure::MachineTaken))
}

/// This machine goes by `machine` in the feed from now on.
fn rename(
    machine: &str,
    feed: &mut FeedSync,
    chats: &mut ChatSync,
    replies: &mut ReplySync,
    sessions: &mut SessionSync,
    new_sessions: &mut NewSessionSync,
    deletions: &mut SessionDeletionSync,
    pairings: &mut PairingSync,
    renames: &mut SessionRenameSync,
    moves: &mut SessionMoveSync,
    workspace_changes: &mut WorkspaceChangeSync,
    heartbeats: &mut HeartbeatSync,
    heartbeat_actions: &mut HeartbeatActionSync,
    now: Duration,
) {
    eprintln!(
        "rakumux-status: another machine of the account uses this name; this one takes another"
    );
    feed.rename(machine.to_owned(), now);
    chats.rename(machine.to_owned(), now);
    replies.rename(machine.to_owned(), now);
    sessions.rename(machine.to_owned(), now);
    new_sessions.rename(machine.to_owned());
    deletions.rename(machine.to_owned());
    pairings.rename(machine.to_owned());
    renames.rename(machine.to_owned());
    moves.rename(machine.to_owned());
    workspace_changes.rename(machine.to_owned());
    heartbeats.rename(machine.to_owned(), now);
    heartbeat_actions.rename(machine.to_owned());
}

/// Start the next chat read or upload, when one is due: only while signed in
/// with the account's feed on.
fn follow_chats<S, A, C>(
    refresher: &StatusRefresher<S, A, C>,
    chats: &mut ChatSync,
    watched: bool,
    work: &Workers<A, C>,
    now: Duration,
) where
    S: StatusStore,
    A: CredentialStore + 'static,
    C: WallClock + 'static,
{
    let enabled = refresher.account().is_some() && refresher.feed_switch() == Some(true);
    chats.set_enabled(enabled, now);
    chats.set_watched(watched, now);
    match chats.next_work(now) {
        Some(ChatWork::Read {
            session,
            after,
            subagents,
        }) => {
            let _ = work.send(Work::Transcript(session, after, subagents));
        }
        Some(ChatWork::Upload(request)) => match refresher.feed_job(request) {
            Some(job) => {
                let _ = work.send(Work::ChatUpload(job));
            }
            None => chats.upload_done(false, Err(FeedFailure::Unauthorized), now),
        },
        None => {}
    }
}

/// Start what replies need next: reports, fetching files and typing pending
/// ones into their sessions, reads. Only while signed in with the account's
/// feed on and rakumux.com `confirmed` this machine's name (it took a
/// session list under it), but for removing files no longer needed.
fn follow_replies<S, A, C>(
    refresher: &StatusRefresher<S, A, C>,
    replies: &mut ReplySync,
    confirmed: bool,
    uploads: Option<&Uploads>,
    work: &Workers<A, C>,
    now: Duration,
) where
    S: StatusStore,
    A: CredentialStore + 'static,
    C: WallClock + 'static,
{
    let enabled =
        refresher.account().is_some() && refresher.feed_switch() == Some(true) && confirmed;
    replies.set_enabled(enabled, now);
    // Typing is local and needn't wait; requests go one at a time.
    for _ in 0..16 {
        match replies.next_work(now) {
            Some(ReplyWork::Request(request)) => match refresher.feed_job(request) {
                Some(job) => {
                    let _ = work.send(Work::ReplyRequest(job));
                }
                None => {
                    replies.request_done(false, Err(FeedFailure::Unauthorized), now);
                    return;
                }
            },
            Some(ReplyWork::Submit {
                reply,
                session,
                text,
                foreground,
                model,
            }) => {
                let _ = work.send(Work::Submit(reply, session, text, foreground, model));
            }
            Some(ReplyWork::Answer {
                reply,
                session,
                call_id,
                answers,
            }) => {
                let _ = work.send(Work::Answer(reply, session, call_id, answers));
            }
            Some(ReplyWork::Choose {
                reply,
                session,
                key,
                option,
            }) => {
                let _ = work.send(Work::Choose(reply, session, key, option));
            }
            Some(ReplyWork::Fetch(fetch)) => {
                // Nowhere to save files: a reply never goes in without them.
                let Some(uploads) = uploads else {
                    replies.fetched(true, fetch.reply, Fetched::Unsaved, now);
                    continue;
                };
                match refresher.feed_job(fetch.request()) {
                    Some(job) => {
                        let _ = work.send(Work::Fetch(job, fetch, uploads.clone()));
                    }
                    None => {
                        let failed = Fetched::Failed(FeedFailure::Unauthorized);
                        replies.fetched(true, fetch.reply, failed, now);
                        return;
                    }
                }
            }
            Some(ReplyWork::Discard(reply)) => {
                if let Some(uploads) = uploads {
                    let _ = work.send(Work::Discard(uploads.clone(), reply));
                }
            }
            None => return,
        }
    }
}

/// Start what new sessions asked for on rakumux.com need next: start one (or
/// decide it can't be), then report. Only while signed in with the account's
/// feed on and rakumux.com `confirmed` this machine's name, as replies.
fn follow_new_sessions<S, A, C>(
    refresher: &StatusRefresher<S, A, C>,
    new_sessions: &mut NewSessionSync,
    confirmed: bool,
    work: &Workers<A, C>,
    now: Duration,
) where
    S: StatusStore,
    A: CredentialStore + 'static,
    C: WallClock + 'static,
{
    let enabled =
        refresher.account().is_some() && refresher.feed_switch() == Some(true) && confirmed;
    new_sessions.set_enabled(enabled, now);
    // One start and one report out at a time: a few rounds at most.
    for _ in 0..4 {
        match new_sessions.next_work(now) {
            Some(NewSessionWork::Create { id, request }) => {
                let _ = work.send(Work::CreateSession(id, request));
            }
            Some(NewSessionWork::Report(request)) => match refresher.feed_job(request) {
                Some(job) => {
                    let _ = work.send(Work::NewSessionReport(job));
                }
                None => {
                    new_sessions.reported(false, Err(FeedFailure::Unauthorized), now);
                    return;
                }
            },
            None => return,
        }
    }
}

/// Start what sessions asked on rakumux.com to be deleted need next: delete
/// one (or decide it can't be), then report. Only while signed in with the
/// account's feed on and rakumux.com `confirmed` this machine's name.
fn follow_deletions<S, A, C>(
    refresher: &StatusRefresher<S, A, C>,
    deletions: &mut SessionDeletionSync,
    confirmed: bool,
    work: &Workers<A, C>,
    now: Duration,
) where
    S: StatusStore,
    A: CredentialStore + 'static,
    C: WallClock + 'static,
{
    let enabled =
        refresher.account().is_some() && refresher.feed_switch() == Some(true) && confirmed;
    deletions.set_enabled(enabled, now);
    // One deletion and one report out at a time: a few rounds at most.
    for _ in 0..4 {
        match deletions.next_work(now) {
            Some(DeletionWork::Delete { id, session }) => {
                let _ = work.send(Work::DeleteSession(id, session));
            }
            Some(DeletionWork::DeleteExited { id, sessions }) => {
                let _ = work.send(Work::DeleteExited(id, sessions));
            }
            Some(DeletionWork::Report(request)) => match refresher.feed_job(request) {
                Some(job) => {
                    let _ = work.send(Work::SessionDeletionReport(job));
                }
                None => {
                    deletions.reported(false, Err(FeedFailure::Unauthorized), now);
                    return;
                }
            },
            None => return,
        }
    }
}

/// Open this machine's pairing at rakumux.com, or report its proposal, when
/// due. Only while signed in with the account's feed on and rakumux.com
/// `confirmed` this machine's name.
fn follow_pairings<S, A, C>(
    refresher: &StatusRefresher<S, A, C>,
    pairings: &mut PairingSync,
    confirmed: bool,
    work: &Workers<A, C>,
    now: Duration,
) where
    S: StatusStore,
    A: CredentialStore + 'static,
    C: WallClock + 'static,
{
    let enabled =
        refresher.account().is_some() && refresher.feed_switch() == Some(true) && confirmed;
    pairings.set_enabled(enabled);
    if let Some(request) = pairings.next_work(now, crate::signing::now_ms()) {
        match refresher.feed_job(request) {
            Some(job) => {
                let _ = work.send(Work::Pairing(job));
            }
            None => pairings.reported(false, Err(FeedFailure::Unauthorized), now),
        }
    }
}

/// When the daemon's workspaces are read next, and whether a read is out.
#[derive(Default)]
struct WorkspaceRead {
    next: Duration,
    reading: bool,
    /// Asked while a read was out: that read may have started before what
    /// changed them, so they're read again once it answers.
    again: bool,
}

impl WorkspaceRead {
    /// Read them now, or once the read that's out answers.
    fn ask<A, C>(&mut self, work: &Workers<A, C>, now: Duration) {
        if self.reading {
            self.again = true;
            return;
        }
        self.reading = true;
        self.again = false;
        self.next = now + WORKSPACES_EVERY;
        let _ = work.send(Work::ReadWorkspaces);
    }

    /// The read that was out answered: read again if asked meanwhile.
    fn answered<A, C>(&mut self, work: &Workers<A, C>, now: Duration) {
        self.reading = false;
        if std::mem::take(&mut self.again) {
            self.ask(work, now);
        }
    }
}

/// Start what sessions asked on rakumux.com to move between workspaces need
/// next: move one (or decide it can't be), then report. Only while signed in
/// with the account's feed on and rakumux.com `confirmed` this machine's
/// name.
fn follow_moves<S, A, C>(
    refresher: &StatusRefresher<S, A, C>,
    moves: &mut SessionMoveSync,
    confirmed: bool,
    work: &Workers<A, C>,
    now: Duration,
) where
    S: StatusStore,
    A: CredentialStore + 'static,
    C: WallClock + 'static,
{
    let enabled =
        refresher.account().is_some() && refresher.feed_switch() == Some(true) && confirmed;
    moves.set_enabled(enabled, now);
    // One move and one report out at a time: a few rounds at most.
    for _ in 0..4 {
        match moves.next_work(now) {
            Some(MoveWork::Move {
                id,
                session,
                target,
            }) => {
                let _ = work.send(Work::MoveSession(id, session, target));
            }
            Some(MoveWork::Report(request)) => match refresher.feed_job(request) {
                Some(job) => {
                    let _ = work.send(Work::SessionMoveReport(job));
                }
                None => {
                    moves.reported(false, Err(FeedFailure::Unauthorized), now);
                    return;
                }
            },
            None => return,
        }
    }
}

/// Start what workspaces asked on rakumux.com to be renamed or deleted need
/// next: carry out one (or decide it can't be), then report. Only while
/// signed in with the account's feed on, rakumux.com `allowed` it (this
/// machine's name confirmed) and the daemon renames workspaces.
fn follow_workspace_changes<S, A, C>(
    refresher: &StatusRefresher<S, A, C>,
    changes: &mut WorkspaceChangeSync,
    allowed: bool,
    work: &Workers<A, C>,
    now: Duration,
) where
    S: StatusStore,
    A: CredentialStore + 'static,
    C: WallClock + 'static,
{
    let enabled = refresher.account().is_some() && refresher.feed_switch() == Some(true) && allowed;
    changes.set_enabled(enabled, now);
    // One change and one report out at a time: a few rounds at most.
    for _ in 0..4 {
        match changes.next_work(now) {
            Some(ChangeWork::Change {
                id,
                workspace,
                action,
            }) => {
                let _ = work.send(Work::ChangeWorkspace(id, workspace, action));
            }
            Some(ChangeWork::Report(request)) => match refresher.feed_job(request) {
                Some(job) => {
                    let _ = work.send(Work::WorkspaceChangeReport(job));
                }
                None => {
                    changes.reported(false, Err(FeedFailure::Unauthorized), now);
                    return;
                }
            },
            None => return,
        }
    }
}

/// Start what sessions asked on rakumux.com to be renamed need next: rename
/// one (or decide it can't be), then report. Only while signed in with the
/// account's feed on and rakumux.com `confirmed` this machine's name.
fn follow_renames<S, A, C>(
    refresher: &StatusRefresher<S, A, C>,
    renames: &mut SessionRenameSync,
    confirmed: bool,
    work: &Workers<A, C>,
    now: Duration,
) where
    S: StatusStore,
    A: CredentialStore + 'static,
    C: WallClock + 'static,
{
    let enabled =
        refresher.account().is_some() && refresher.feed_switch() == Some(true) && confirmed;
    renames.set_enabled(enabled, now);
    // One rename and one report out at a time: a few rounds at most.
    for _ in 0..4 {
        match renames.next_work(now) {
            Some(RenameWork::Rename { id, session, name }) => {
                let _ = work.send(Work::RenameSession(id, session, name));
            }
            Some(RenameWork::Report(request)) => match refresher.feed_job(request) {
                Some(job) => {
                    let _ = work.send(Work::SessionRenameReport(job));
                }
                None => {
                    renames.reported(false, Err(FeedFailure::Unauthorized), now);
                    return;
                }
            },
            None => return,
        }
    }
}

/// Upload the session list when it's due. Only while signed in with the
/// account's feed on.
fn follow_sessions<S, A, C>(
    refresher: &StatusRefresher<S, A, C>,
    sessions: &mut SessionSync,
    work: &Workers<A, C>,
    now: Duration,
) where
    S: StatusStore,
    A: CredentialStore + 'static,
    C: WallClock + 'static,
{
    let enabled = refresher.account().is_some() && refresher.feed_switch() == Some(true);
    sessions.set_enabled(enabled, now);
    let Some(request) = sessions.next_request(now, wall_ms()) else {
        return;
    };
    match refresher.feed_job(request) {
        Some(job) => {
            let _ = work.send(Work::SessionsUpload(job));
        }
        None => sessions.done(false, Err(FeedFailure::Unauthorized), now),
    }
}

/// Start the next read of the daemon's heartbeats or upload of them, when one
/// is due: only signed in with the account's feed on, this machine's name
/// confirmed, rakumux.com taking heartbeats and the daemon running them.
fn follow_heartbeats<S, A, C>(
    refresher: &StatusRefresher<S, A, C>,
    heartbeats: &mut HeartbeatSync,
    sessions: &SessionSync,
    daemon: bool,
    work: &Workers<A, C>,
    now: Duration,
) where
    S: StatusStore,
    A: CredentialStore + 'static,
    C: WallClock + 'static,
{
    let enabled = refresher.account().is_some()
        && refresher.feed_switch() == Some(true)
        && sessions.confirmed()
        && sessions.heartbeats()
        && daemon;
    heartbeats.set_enabled(enabled, now);
    for _ in 0..2 {
        match heartbeats.next_work(now, wall_ms()) {
            Some(HeartbeatWork::Read) => {
                let _ = work.send(Work::ReadHeartbeats);
            }
            Some(HeartbeatWork::Upload(request)) => match refresher.feed_job(request) {
                Some(job) => {
                    let _ = work.send(Work::HeartbeatsUpload(job));
                }
                None => {
                    heartbeats.done(false, Err(FeedFailure::Unauthorized), now);
                    return;
                }
            },
            None => return,
        }
    }
}

/// Start what heartbeat actions asked on rakumux.com need next: carry one out,
/// then report. Only while signed in with the account's feed on, this
/// machine's name `confirmed` and the daemon running heartbeats.
fn follow_heartbeat_actions<S, A, C>(
    refresher: &StatusRefresher<S, A, C>,
    actions: &mut HeartbeatActionSync,
    confirmed: bool,
    work: &Workers<A, C>,
    now: Duration,
) where
    S: StatusStore,
    A: CredentialStore + 'static,
    C: WallClock + 'static,
{
    let enabled =
        refresher.account().is_some() && refresher.feed_switch() == Some(true) && confirmed;
    actions.set_enabled(enabled, now);
    for _ in 0..4 {
        match actions.next_work(now) {
            Some(ActionWork::Act {
                id,
                heartbeat,
                action,
            }) => {
                let _ = work.send(Work::HeartbeatAct(id, heartbeat, action));
            }
            Some(ActionWork::Report(request)) => match refresher.feed_job(request) {
                Some(job) => {
                    let _ = work.send(Work::HeartbeatActionReport(job));
                }
                None => {
                    actions.reported(false, Err(FeedFailure::Unauthorized), now);
                    return;
                }
            },
            None => return,
        }
    }
}

/// Start what usage needs next, when due: only while signed in with the
/// account's feed on, this machine's name confirmed and the daemon supporting
/// usage.
fn follow_spend<S, A, C>(
    refresher: &StatusRefresher<S, A, C>,
    spend: &mut SpendSync,
    daemon: bool,
    sessions: &SessionSync,
    work: &Workers<A, C>,
    now: Duration,
) where
    S: StatusStore,
    A: CredentialStore + 'static,
    C: WallClock + 'static,
{
    let enabled = refresher.account().is_some()
        && refresher.feed_switch() == Some(true)
        && sessions.confirmed()
        && daemon;
    let account = if enabled {
        refresher.account().map(|a| a.revision())
    } else {
        None
    };
    match spend.next(account, now) {
        Some(SpendWork::Read(query)) => {
            let _ = work.send(Work::ReadSpend(query));
        }
        Some(SpendWork::Upload(request)) => match refresher.feed_job(request) {
            Some(job) => {
                let _ = work.send(Work::SpendUpload(job));
            }
            None => spend.done(false, now),
        },
        None => {}
    }
}

/// Start rtop's next reading or upload, when one is due: only while signed
/// in with the account's feed on and this machine's name confirmed,
/// and someone has rtop open on rakumux.com.
fn follow_resources<S, A, C>(
    refresher: &StatusRefresher<S, A, C>,
    resources: &mut ResourceSync,
    sessions: &SessionSync,
    work: &Workers<A, C>,
    now: Duration,
) where
    S: StatusStore,
    A: CredentialStore + 'static,
    C: WallClock + 'static,
{
    let enabled = refresher.account().is_some()
        && refresher.feed_switch() == Some(true)
        && sessions.confirmed();
    resources.set_enabled(enabled, now);
    match resources.next_work(now) {
        Some(ResourceWork::Read) => {
            let _ = work.send(Work::ReadResources);
        }
        Some(ResourceWork::Upload(request)) => match refresher.feed_job(request) {
            Some(job) => {
                let _ = work.send(Work::ResourcesUpload(job));
            }
            None => resources.done(false, Err(FeedFailure::Unauthorized), now),
        },
        None => {}
    }
}

/// Start the upload of this machine's warnings and errors when one is due: only signed in, with
/// its name confirmed, and while the account's features read asks for them.
fn follow_logs<S, A, C>(
    refresher: &StatusRefresher<S, A, C>,
    logs: &mut LogSync,
    sessions: &SessionSync,
    work: &Workers<A, C>,
    now: Duration,
) where
    S: StatusStore,
    A: CredentialStore + 'static,
    C: WallClock + 'static,
{
    let level = if sessions.confirmed() {
        refresher.logs_level()
    } else {
        None
    };
    logs.rename(sessions.machine().to_owned());
    logs.set_level(level, now);
    if let Some(request) = logs.next_work(now) {
        match refresher.feed_job(request) {
            Some(job) => {
                let _ = work.send(Work::LogsUpload(job));
            }
            None => logs.done(false, Err(FeedFailure::Unauthorized), now),
        }
    }
}

/// The wall clock in Unix milliseconds, as replies' times are.
fn wall_ms() -> i64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |since| {
            i64::try_from(since.as_millis()).unwrap_or(i64::MAX)
        })
}

/// Start renewing the adopted account's access token when it's due.
fn renew<S, A, C>(
    refresher: &StatusRefresher<S, A, C>,
    renewal: &mut Renewal,
    messages: &Sender<Message>,
) where
    S: StatusStore,
    A: CredentialStore + 'static,
    C: WallClock + 'static,
{
    let now = SystemTime::now();
    let session = refresher.account();
    renewal.follow(session, now);
    let Some(session) = session.cloned() else {
        return;
    };
    if !renewal.start(now) {
        return;
    }
    let owner = messages.clone();
    let started = renewal::spawn(
        refresher.account_service(),
        session,
        refresher.machine_tokens(),
        move |event| {
            let _ = owner.send(Message::Renewed(event));
        },
    );
    if started.is_err() {
        renewal.finished(false, now);
    }
}

/// An enrolled machine signing in with its credential while it isn't signed
/// in: at the start when rakumux.com couldn't be reached, again with a
/// growing delay; never once its secret was refused (revoked: enrolling it
/// again restarts the service).
#[derive(Default)]
struct EnrolledSignIn {
    running: bool,
    due: Duration,
    failures: u32,
    revoked: bool,
}

impl EnrolledSignIn {
    const FIRST_RETRY: Duration = Duration::from_secs(10);
    const MAX_RETRY: Duration = Duration::from_secs(10 * 60);

    fn finished(&mut self, signed_in: bool, now: Duration) {
        self.running = false;
        if signed_in {
            self.failures = 0;
            return;
        }
        let delay = Self::FIRST_RETRY
            .saturating_mul(2u32.saturating_pow(self.failures))
            .min(Self::MAX_RETRY);
        self.failures = self.failures.saturating_add(1);
        self.due = now + delay;
    }
}

/// Sign an enrolled machine in with its credential when it isn't (see
/// [`EnrolledSignIn`]).
fn sign_in_enrolled<S, A, C>(
    refresher: &StatusRefresher<S, A, C>,
    state: &mut EnrolledSignIn,
    messages: &Sender<Message>,
    now: Duration,
) where
    S: StatusStore,
    A: CredentialStore + 'static,
    C: WallClock + 'static,
{
    let Some(tokens) = refresher.machine_tokens() else {
        return;
    };
    if state.running || state.revoked || refresher.account().is_some() || now < state.due {
        return;
    }
    state.running = true;
    let account = refresher.account_service();
    let owner = messages.clone();
    let started = thread::Builder::new()
        .name("rakumux-status-enrolled".into())
        .spawn(move || {
            let outcome = crate::enrolment::sign_in(&account, &tokens);
            let _ = owner.send(Message::EnrolledSignIn(outcome));
        });
    if started.is_err() {
        state.finished(false, now);
    }
}

/// Cancel the current sign-in thread (if any) and start a new attempt generation.
fn replace_sign_in(sign_in: &mut SignIn, state: SignInState) {
    sign_in.cancel.store(true, Ordering::Release);
    sign_in.cancel = Arc::new(AtomicBool::new(false));
    sign_in.attempt += 1;
    sign_in.state = state;
}

/// Run one suggested reply on its own thread, apart from the ordinary
/// workers. Failures, timeouts and panics answer with no suggestion.
fn suggest<A, C>(job: FeedJob<A, C>, reply: Sender<Option<String>>, running: Arc<AtomicBool>)
where
    A: CredentialStore,
    C: WallClock,
{
    let outcome = panic::catch_unwind(AssertUnwindSafe(|| job.run_suggestion())).unwrap_or(None);
    running.store(false, Ordering::Release);
    let _ = reply.send(outcome);
}

/// A worker: captures and requests, one at a time, returned to the owner.
fn perform<A, C>(queue: &Mutex<Receiver<Work<A, C>>>, api: &dyn SessionApi, owner: &Sender<Message>)
where
    A: CredentialStore,
    C: WallClock,
{
    loop {
        let next = match queue.lock() {
            Ok(queue) => queue.recv(),
            Err(_) => return,
        };
        let message = match next {
            Err(_) => return,
            Ok(Work::Capture(work)) => Message::Captured(Box::new(work.capture(api))),
            // A panicking request loses its job; the coordinator keeps its slot fenced.
            Ok(Work::Dispatch(dispatch)) => {
                match panic::catch_unwind(AssertUnwindSafe(|| dispatch.run())) {
                    Ok(completed) => Message::Completed(completed),
                    Err(_) => continue,
                }
            }
            Ok(Work::Retitle(retitle)) => Message::Retitled(retitle.apply(api)),
            Ok(Work::Features(job)) => match panic::catch_unwind(AssertUnwindSafe(|| job.run())) {
                Ok(completion) => Message::FeaturesRead(completion),
                Err(_) => continue,
            },
            Ok(Work::Feed(job)) => match panic::catch_unwind(AssertUnwindSafe(|| job.run())) {
                Ok(completion) => Message::FeedDone(completion),
                Err(_) => continue,
            },
            Ok(Work::Transcript(session, after, subagents)) => {
                let bytes = Some(crate::feed::READ_BYTES);
                let result = if subagents {
                    api.transcript_with_subagents(&session, after.as_ref(), bytes)
                } else {
                    api.transcript(&session, after.as_ref(), bytes)
                }
                .map_err(|error| error.code);
                Message::Transcript(session, result)
            }
            Ok(Work::ChatUpload(job)) => {
                let revision = job.revision;
                match panic::catch_unwind(AssertUnwindSafe(|| job.run())) {
                    Ok(completion) => Message::ChatDone(completion),
                    // Its chat is tried again rather than waiting forever.
                    Err(_) => Message::ChatDone(FeedCompletion {
                        revision,
                        outcome: Err(FeedFailure::Unavailable(None)),
                    }),
                }
            }
            Ok(Work::SessionsUpload(job)) => {
                let revision = job.revision;
                match panic::catch_unwind(AssertUnwindSafe(|| job.run())) {
                    Ok(completion) => Message::SessionsDone(completion),
                    Err(_) => Message::SessionsDone(FeedCompletion {
                        revision,
                        outcome: Err(FeedFailure::Unavailable(None)),
                    }),
                }
            }
            Ok(Work::ReadResources) => {
                Message::Resources(api.resources().map_err(|error| error.code))
            }
            Ok(Work::ResourcesUpload(job)) => {
                let revision = job.revision;
                match panic::catch_unwind(AssertUnwindSafe(|| job.run())) {
                    Ok(completion) => Message::ResourcesDone(completion),
                    Err(_) => Message::ResourcesDone(FeedCompletion {
                        revision,
                        outcome: Err(FeedFailure::Unavailable(None)),
                    }),
                }
            }
            Ok(Work::ReadSpend(query)) => Message::SpendRead(api.usage(query).ok().map(Box::new)),
            Ok(Work::SpendUpload(job)) => {
                let revision = job.revision;
                match panic::catch_unwind(AssertUnwindSafe(|| job.run())) {
                    Ok(completion) => Message::SpendDone(completion),
                    Err(_) => Message::SpendDone(FeedCompletion {
                        revision,
                        outcome: Err(FeedFailure::Unavailable(None)),
                    }),
                }
            }
            Ok(Work::LogsUpload(job)) => {
                let revision = job.revision;
                match panic::catch_unwind(AssertUnwindSafe(|| job.run())) {
                    Ok(completion) => Message::LogsDone(completion),
                    Err(_) => Message::LogsDone(FeedCompletion {
                        revision,
                        outcome: Err(FeedFailure::Unavailable(None)),
                    }),
                }
            }
            Ok(Work::Realtime(job)) => {
                let revision = job.revision;
                match panic::catch_unwind(AssertUnwindSafe(|| job.run())) {
                    Ok(completion) => Message::RealtimeDone(completion),
                    Err(_) => Message::RealtimeDone(FeedCompletion {
                        revision,
                        outcome: Err(FeedFailure::Unavailable(None)),
                    }),
                }
            }
            Ok(Work::ReplyRequest(job)) => {
                let revision = job.revision;
                match panic::catch_unwind(AssertUnwindSafe(|| job.run())) {
                    Ok(completion) => Message::ReplyDone(completion),
                    Err(_) => Message::ReplyDone(FeedCompletion {
                        revision,
                        outcome: Err(FeedFailure::Unavailable(None)),
                    }),
                }
            }
            Ok(Work::Submit(reply, session, text, foreground, model)) => {
                // Never while its agent asks something: the Enter would
                // answer it (a daemon without the check submits anyway, so
                // replies go into an agent at work only when it has it:
                // `ReplySync::connected`).
                // A selection is signed with this reply. Never submit the
                // text if the daemon refused it or couldn't confirm it.
                let result = model
                    .as_ref()
                    .map_or(Ok(()), |settings| api.set_model(&session, settings))
                    .and_then(|()| {
                        api.submit_unless_blocked(
                            &session,
                            &text,
                            crate::feed::TYPING_QUIET,
                            foreground.as_deref(),
                        )
                    })
                    .map_err(|error| error.code);
                Message::ReplySubmitted(reply, result)
            }
            Ok(Work::Answer(reply, session, call_id, answers)) => {
                // Only while nobody typed there lately: the daemon checks the
                // question is open and shows before any key.
                let result = api
                    .answer(&session, &call_id, &answers, crate::feed::TYPING_QUIET)
                    .map_err(|error| error.code);
                Message::AnswerGiven(reply, result)
            }
            Ok(Work::Choose(reply, session, key, option)) => {
                // Only while nobody typed there lately: the daemon checks the
                // prompt still shows before the key.
                let result = api
                    .choose(&session, &key, option, crate::feed::TYPING_QUIET)
                    .map_err(|error| error.code);
                Message::AnswerGiven(reply, result)
            }
            Ok(Work::Fetch(job, fetch, uploads)) => {
                let revision = job.revision;
                let fetched = panic::catch_unwind(AssertUnwindSafe(|| {
                    crate::feed::fetch(job, &fetch, &uploads)
                }))
                // Tried again rather than waiting forever.
                .unwrap_or(Fetched::Failed(FeedFailure::Unavailable(None)));
                Message::Fetched(revision, fetch.reply, fetched)
            }
            Ok(Work::Discard(uploads, reply)) => {
                uploads.discard(&reply);
                continue;
            }
            Ok(Work::CleanUploads(uploads)) => {
                uploads.clean(SystemTime::now());
                continue;
            }
            Ok(Work::WriteReply(job, answer)) => {
                let outcome = match panic::catch_unwind(AssertUnwindSafe(|| job.run())) {
                    Ok(completion) => match completion.outcome {
                        Ok(FeedResult::Reply(reply)) => Ok(reply),
                        Ok(_) => Err(FeedFailure::Invalid),
                        Err(failure) => Err(failure),
                    },
                    Err(_) => Err(FeedFailure::Unavailable(None)),
                };
                Message::ReplyWritten(outcome, answer)
            }
            Ok(Work::WriteMessage(job, answer)) => {
                let outcome = match panic::catch_unwind(AssertUnwindSafe(|| job.run())) {
                    Ok(completion) => match completion.outcome {
                        Ok(FeedResult::Message(message)) => Ok(message),
                        // A reply to an entry, for a session message: not the contract.
                        Ok(_) => Err(FeedFailure::Invalid),
                        Err(failure) => Err(failure),
                    },
                    Err(_) => Err(FeedFailure::Unavailable(None)),
                };
                Message::MessageWritten(outcome, answer)
            }
            Ok(Work::Enrol(job, machine, account, answer)) => {
                let outcome = match panic::catch_unwind(AssertUnwindSafe(|| job.run())) {
                    Ok(completion) => match completion.outcome {
                        Ok(FeedResult::Enrolled(secret)) => {
                            crate::enrolment::MachineCredential::new(&machine, &secret, &account)
                                .map(|credential| credential.to_json())
                                .map_err(|_| FeedFailure::Invalid)
                        }
                        Ok(_) => Err(FeedFailure::Invalid),
                        Err(failure) => Err(failure),
                    },
                    Err(_) => Err(FeedFailure::Unavailable(None)),
                };
                let _ = answer.send(outcome);
                continue;
            }
            Ok(Work::Revoke(job, answer)) => {
                let outcome = match panic::catch_unwind(AssertUnwindSafe(|| job.run())) {
                    Ok(completion) => match completion.outcome {
                        Ok(FeedResult::Revoked) => Ok(()),
                        Ok(_) => Err(FeedFailure::Invalid),
                        Err(failure) => Err(failure),
                    },
                    Err(_) => Err(FeedFailure::Unavailable(None)),
                };
                let _ = answer.send(outcome);
                continue;
            }
            Ok(Work::Turn(job, reply)) => {
                let outcome = match panic::catch_unwind(AssertUnwindSafe(|| job.run())) {
                    Ok(completion) => match completion.outcome {
                        Ok(FeedResult::Turn(turn)) => Ok(turn),
                        Ok(_) => Err(FeedFailure::Invalid),
                        Err(failure) => Err(failure),
                    },
                    Err(_) => Err(FeedFailure::Unavailable(None)),
                };
                let _ = reply.send(outcome);
                continue;
            }
            Ok(Work::Older(job, reply)) => {
                let outcome = match panic::catch_unwind(AssertUnwindSafe(|| job.run())) {
                    Ok(completion) => match completion.outcome {
                        Ok(FeedResult::Page(page)) => Ok(page),
                        Ok(_) => Err(FeedFailure::Invalid),
                        Err(failure) => Err(failure),
                    },
                    Err(_) => Err(FeedFailure::Unavailable(None)),
                };
                let _ = reply.send(outcome);
                continue;
            }
            Ok(Work::ReplyCapture(enabled)) => {
                // An older daemon refuses; it isn't asked again until it reconnects.
                let _ = api.set_reply_capture(enabled);
                Message::CaptureSet(enabled)
            }
            Ok(Work::Replies(after)) => {
                let replies = api
                    .replies(after.as_ref())
                    .map(|(replies, _)| replies)
                    .unwrap_or_default();
                Message::Replies(replies)
            }
            Ok(Work::CreateSession(id, request)) => {
                let result = api.create(request).map_err(|error| error.code);
                Message::NewSessionCreated(id, result)
            }
            Ok(Work::DeleteSession(id, session)) => {
                let result = api.delete(&session).map_err(|error| error.code);
                Message::SessionDeleted(id, result)
            }
            Ok(Work::DeleteExited(id, sessions)) => {
                let mut result = Ok(());
                for session in sessions {
                    if let Err(error) = api.delete_exited(&session, true) {
                        result = Err(error.code);
                    }
                }
                Message::SessionDeleted(id, result)
            }
            Ok(Work::RenameSession(id, session, name)) => {
                let result = api
                    .rename(&session, &name)
                    .map(|_| ())
                    .map_err(|error| error.code);
                Message::SessionRenamed(id, result)
            }
            Ok(Work::MoveSession(id, session, target)) => {
                let result = crate::feed::carry_out_session_move(api, &session, target);
                Message::SessionMoved(id, result)
            }
            Ok(Work::ChangeWorkspace(id, workspace, action)) => {
                let result = crate::feed::carry_out_workspace_change(api, &workspace, &action);
                Message::WorkspaceChanged(id, result)
            }
            Ok(Work::WorkspaceChangeReport(job)) => {
                let revision = job.revision;
                match panic::catch_unwind(AssertUnwindSafe(|| job.run())) {
                    Ok(completion) => Message::WorkspaceChangeReported(completion),
                    Err(_) => Message::WorkspaceChangeReported(FeedCompletion {
                        revision,
                        outcome: Err(FeedFailure::Unavailable(None)),
                    }),
                }
            }
            Ok(Work::ReadWorkspaces) => {
                Message::Workspaces(api.workspaces().map_err(|error| error.code))
            }
            Ok(Work::SessionMoveReport(job)) => {
                let revision = job.revision;
                match panic::catch_unwind(AssertUnwindSafe(|| job.run())) {
                    Ok(completion) => Message::SessionMoveReported(completion),
                    Err(_) => Message::SessionMoveReported(FeedCompletion {
                        revision,
                        outcome: Err(FeedFailure::Unavailable(None)),
                    }),
                }
            }
            Ok(Work::ReadHeartbeats) => {
                Message::Heartbeats(api.heartbeats(None).map_err(|error| error.code))
            }
            Ok(Work::HeartbeatsUpload(job)) => {
                let revision = job.revision;
                match panic::catch_unwind(AssertUnwindSafe(|| job.run())) {
                    Ok(completion) => Message::HeartbeatsDone(completion),
                    Err(_) => Message::HeartbeatsDone(FeedCompletion {
                        revision,
                        outcome: Err(FeedFailure::Unavailable(None)),
                    }),
                }
            }
            Ok(Work::HeartbeatAct(id, heartbeat, action)) => {
                let result = crate::feed::carry_out_heartbeat_action(api, &heartbeat, action);
                Message::HeartbeatActed(id, result)
            }
            Ok(Work::HeartbeatActionReport(job)) => {
                let revision = job.revision;
                match panic::catch_unwind(AssertUnwindSafe(|| job.run())) {
                    Ok(completion) => Message::HeartbeatActionReported(completion),
                    Err(_) => Message::HeartbeatActionReported(FeedCompletion {
                        revision,
                        outcome: Err(FeedFailure::Unavailable(None)),
                    }),
                }
            }
            Ok(Work::SessionRenameReport(job)) => {
                let revision = job.revision;
                match panic::catch_unwind(AssertUnwindSafe(|| job.run())) {
                    Ok(completion) => Message::SessionRenameReported(completion),
                    Err(_) => Message::SessionRenameReported(FeedCompletion {
                        revision,
                        outcome: Err(FeedFailure::Unavailable(None)),
                    }),
                }
            }
            Ok(Work::Pairing(job)) => {
                let revision = job.revision;
                match panic::catch_unwind(AssertUnwindSafe(|| job.run())) {
                    Ok(completion) => Message::Paired(completion),
                    Err(_) => Message::Paired(FeedCompletion {
                        revision,
                        outcome: Err(FeedFailure::Unavailable(None)),
                    }),
                }
            }
            Ok(Work::SessionDeletionReport(job)) => {
                let revision = job.revision;
                match panic::catch_unwind(AssertUnwindSafe(|| job.run())) {
                    Ok(completion) => Message::SessionDeletionReported(completion),
                    Err(_) => Message::SessionDeletionReported(FeedCompletion {
                        revision,
                        outcome: Err(FeedFailure::Unavailable(None)),
                    }),
                }
            }
            Ok(Work::NewSessionReport(job)) => {
                let revision = job.revision;
                match panic::catch_unwind(AssertUnwindSafe(|| job.run())) {
                    Ok(completion) => Message::NewSessionReported(completion),
                    Err(_) => Message::NewSessionReported(FeedCompletion {
                        revision,
                        outcome: Err(FeedFailure::Unavailable(None)),
                    }),
                }
            }
        };
        if owner.send(message).is_err() {
            return;
        }
    }
}

/// Follow the daemon: subscribe to every folder, then list (so no change falls between
/// the two), forward events, and start again with backoff when the stream ends.
fn follow(api: &dyn SessionApi, owner: &Sender<Message>, stop: &AtomicBool) {
    let mut delay = RECONNECT_MIN;
    while !stop.load(Ordering::SeqCst) {
        // Replies arrive only while the feed has the daemon capture them.
        let request = SubscribeRequest {
            all: true,
            replies: true,
            ..Default::default()
        };
        if let Ok(stream) = api.subscribe(request) {
            // Dead sessions too, for what's kept of sessions across restarts;
            // the rest of the service follows the others.
            if let Ok(views) = api.list_all(true) {
                // Read again at each subscribe: the daemon may have been
                // restarted on another build since.
                let daemon = DaemonFeatures::of(api.daemon_capabilities().as_deref());
                if owner.send(Message::Resync(views, daemon)).is_err() {
                    return;
                }
                delay = RECONNECT_MIN;
                while !stop.load(Ordering::SeqCst) {
                    match stream.recv_timeout(POLL) {
                        None => {}
                        Some(Ok(event)) => {
                            if owner.send(Message::Event(Box::new(event))).is_err() {
                                return;
                            }
                        }
                        Some(Err(_)) => break,
                    }
                }
            }
        }
        if owner.send(Message::Disconnected).is_err() {
            return;
        }
        let resume = Instant::now() + delay;
        while !stop.load(Ordering::SeqCst) && Instant::now() < resume {
            thread::sleep(POLL.min(resume.saturating_duration_since(Instant::now())));
        }
        delay = delay.saturating_mul(2).min(RECONNECT_MAX);
    }
}

#[cfg(test)]
mod tests;
