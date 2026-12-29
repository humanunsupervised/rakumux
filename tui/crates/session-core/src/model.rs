//! Session domain model as seen on the wire.
//!
//! A session is a durable record (owned by the daemon's registry) plus, while
//! it runs, a live terminal. Sessions are grouped by scope: the canonical
//! folder Rakumux was launched from. Sessions have no git knowledge.

use crate::ids::{MachineId, SessionId};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Canonical absolute folder that groups sessions. Clients only ever see the
/// sessions of one scope.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ScopeRoot(PathBuf);

impl ScopeRoot {
    /// Canonicalize `dir` (resolving symlinks) to form a scope.
    pub fn resolve(dir: &Path) -> std::io::Result<Self> {
        Ok(Self(std::fs::canonicalize(dir)?))
    }

    /// Wrap an already-canonical path (registry, wire).
    pub fn from_canonical(path: PathBuf) -> Self {
        Self(path)
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

/// Whether the session's terminal exists.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionStatus {
    /// Terminal running.
    Live,
    /// Process ended; final screen and scrollback retained.
    Exited,
    /// Record exists but the terminal is gone (reboot, daemon restart).
    Dead,
    #[serde(other)]
    Unknown,
}

/// What the program in the session (usually a coding agent) is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Lifecycle {
    Working,
    /// Waiting for the user (permission prompt, question).
    Blocked,
    /// Finished a turn and nobody has looked yet.
    Done,
    Idle,
    /// An agent is running but its state can't be determined.
    #[default]
    Unknown,
    /// No agent detected (plain shell).
    None,
}

/// Who created a session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Creator {
    User,
    Session { id: SessionId },
}

/// Coding agent detected or reported in a session.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct AgentInfo {
    /// The agent as detected or as its hooks name it: "claude", "codex",
    /// "opencode", "copilot", "cursor-agent", "pi", "grok", "kimi", "droid",
    /// "amp", "antigravity", or another agent detection knows ("gemini",
    /// "aider", …).
    pub kind: String,
    /// The agent's own session/conversation id, when reported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_session_path: Option<String>,
}

/// State a session reported about itself (`session.report`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reported {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<Lifecycle>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<ReportResult>,
    /// Unix seconds.
    pub at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReportResult {
    pub summary: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<String>,
}

/// How to bring a session's program back after its terminal is lost.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResumeSpec {
    pub argv: Vec<String>,
    pub source: ResumeSource,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResumeSource {
    StartupCommand,
    /// The daemon found the conversation of an agent it knows (Claude Code,
    /// Codex, OpenCode); the command resumes it.
    KnownAgent,
    ReportedByAgent,
    /// The program the session last ran in the foreground (not an agent the
    /// daemon can resume). A revive types it at the prompt without running
    /// it.
    LastCommand,
    #[serde(other)]
    Unknown,
}

impl ResumeSource {
    /// A revive runs the command (`false`: it is only typed).
    pub fn runs(self) -> bool {
        self != ResumeSource::LastCommand
    }
}

/// What a session runs. `argv: None` means the user's login shell.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct LaunchSpec {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub argv: Option<Vec<String>>,
    /// Typed into the shell after it starts.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub startup_cmds: Vec<String>,
}

/// A live agent's current turn, as `SessionView::agent_turn` shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentTurn {
    /// Tells this turn from the next one (opaque).
    pub id: u64,
    /// The messages the agent wrote in it: reasoning, replies, tool calls.
    pub messages: u32,
    /// The agent's own conversation the turn belongs to, when known: one
    /// chat, for its one automatic AI summary.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conversation_id: Option<String>,
}

/// A session as returned by the API.

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionView {
    pub id: SessionId,
    pub name: String,
    pub scope: ScopeRoot,
    /// True when the caller is this session.
    #[serde(default)]
    pub is_self: bool,
    pub cwd: PathBuf,
    pub status: SessionStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    #[serde(default)]
    pub lifecycle: Lifecycle,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<AgentInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reported: Option<Reported>,
    /// Fresh hook activity. Absent when unavailable, expired or not live.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activity: Option<crate::activity::AgentActivity>,
    /// The agent's latest output as one line (its reasoning, a tool call or
    /// its reply), read by the daemon from the agent's conversation log on
    /// this machine. Live sessions running a known agent only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_output: Option<String>,
    /// What the user last typed to the agent, as one line, read the same
    /// way as `agent_output`. Live sessions running a known agent only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_prompt: Option<String>,
    /// The agent's current turn: which one, and how many messages it has
    /// written since the user's last prompt. Its content is
    /// `session_turn`'s (capability `session.turn`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_turn: Option<AgentTurn>,
    pub created_by: Creator,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_id: Option<SessionId>,
    #[serde(default)]
    pub depth: u8,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<SessionId>,
    pub launch: LaunchSpec,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resume: Option<ResumeSpec>,
    /// The name was generated by Rakumux (no user or agent chose it), so
    /// clients may replace it with an AI-suggested one.
    #[serde(default)]
    pub auto_named: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
    /// Free-form key/value labels, e.g. `{"role": "review"}`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub labels: BTreeMap<String, String>,
    /// Other sessions' agents can see this session's metadata but not read
    /// its output.
    #[serde(default)]
    pub private: bool,
    /// Unix seconds.
    pub created_at: i64,
    /// Unix seconds: when the session was last used (created, revived by
    /// the user, or gone into: `SessionTouch`).
    pub last_active_at: i64,
    /// Unix seconds: when the session's agent conversation last had a
    /// message, the user's prompt or the agent's reasoning, reply or tool
    /// call, by the conversation's own clock. Kept after the agent exits
    /// and across daemon restarts; `None` until one was seen, and from an
    /// older daemon.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_message_at: Option<i64>,
    /// Live terminal details; absent unless `status == Live`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal: Option<TerminalView>,
    /// Pinned by the user: listed first in its project.
    #[serde(default)]
    pub pinned: bool,
    /// Git context of the session's current directory (read from `.git`
    /// files; no git commands). `None` outside a repository.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git: Option<GitInfo>,
    /// Where the session has worked, most recent first (capability
    /// `session.places`): the git working trees where its agent changed
    /// files, as its conversation shows them (its file tools and patches;
    /// not other shell commands' writes). Read by the daemon on this
    /// machine; at most [`MAX_PLACES`]. Earlier daemons also listed trees
    /// only worked in (`edited` false).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub places: Vec<SessionPlace>,
    /// The machine the session runs on, when it isn't this one (capability
    /// `machines`): the daemon lists it from a remote machine it reaches, and
    /// `scope` is then the local folder it's listed under. Absent: this
    /// machine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machine: Option<MachineRef>,
    /// The heartbeat this session is a run of (capability `heartbeats`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub heartbeat: Option<crate::heartbeat::HeartbeatRunRef>,
    /// The heartbeat run this session belongs to: a run's session created
    /// it, or a session of that run did (capability `heartbeats.sessions`).
    /// Lists leave it out unless asked ([`Self::listed_by_default`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub heartbeat_run: Option<crate::heartbeat::HeartbeatRunParent>,
    /// The workspace the session is in; `None` for none (capability
    /// `workspaces`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<crate::ids::WorkspaceId>,
}

impl SessionView {
    /// The session of the heartbeat run this session is or belongs to: its
    /// own id for a run, the run's for a session of one, else `None`.
    pub fn run_session(&self) -> Option<&SessionId> {
        match (&self.heartbeat, &self.heartbeat_run) {
            (Some(_), _) => Some(&self.id),
            (None, Some(parent)) => Some(&parent.session),
            (None, None) => None,
        }
    }

    /// Whether a list shows this session when nobody asked for every
    /// session: a session a heartbeat run started only to a caller of that
    /// same run (`viewer_run`: the caller's own [`Self::run_session`]), so
    /// the run's agent sees the sessions it started.
    ///
    /// ```text
    /// plain session                    listed
    /// "fixer #3" (a run)               listed
    /// "WID-24 fix" (fixer #3's)        left out, but for fixer #3 and its sessions
    /// ```
    pub fn listed_by_default(&self, viewer_run: Option<&SessionId>) -> bool {
        match &self.heartbeat_run {
            None => true,
            Some(parent) => viewer_run == Some(&parent.session),
        }
    }
}

/// A deleted session in the session history (`session_history`): its
/// record and saved output are kept on this machine for
/// [`HISTORY_RETENTION_DAYS`](crate::api::HISTORY_RETENTION_DAYS), and
/// `session_restore` brings it back as a dead session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeletedSession {
    pub id: SessionId,
    pub name: String,
    pub scope: ScopeRoot,
    pub cwd: PathBuf,
    /// The agent it ran, as its view last said.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<AgentInfo>,
    /// Its git context when it was deleted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git: Option<GitInfo>,
    /// Unix seconds.
    pub created_at: i64,
    /// Unix seconds, as [`SessionView::last_active_at`].
    pub last_active_at: i64,
    /// Unix seconds, as [`SessionView::last_message_at`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_message_at: Option<i64>,
    /// Unix seconds: when it was deleted.
    pub deleted_at: i64,
}

/// Where a session from another machine runs (`SessionView::machine`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MachineRef {
    pub id: MachineId,
    pub name: String,
    /// The session's folder on that machine.
    pub scope: PathBuf,
}

/// A remote machine the daemon reaches (`machine_add`, `machine_list`): one
/// running Rakumux, through its `rakumux-api` remote listener. Never carries
/// the machine's token.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MachineView {
    pub id: MachineId,
    pub name: String,
    /// Base URL of the machine's `rakumux-api` remote listener.
    pub url: String,
    #[serde(default)]
    pub state: MachineState,
    /// The machine's Rakumux version, as its daemon last said.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// Why the last connection failed, while `Unreachable`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Unix seconds.
    pub added_at: i64,
}

/// The daemon's connection to a remote machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MachineState {
    /// Connected: its sessions are live.
    Connected,
    /// Being connected to.
    Connecting,
    /// Not connected now; connects when something needs it. Its sessions
    /// show as last seen.
    Idle,
    /// The last connection failed (`MachineView::error`).
    Unreachable,
    #[default]
    #[serde(other)]
    Unknown,
}

/// The most places a session lists: the most recently worked in.
pub const MAX_PLACES: usize = 32;

/// A place a session worked in: a git working tree (a repository's main
/// worktree or a linked one) where it changed files. Earlier daemons also
/// listed directories outside any repository, without `git`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionPlace {
    /// The working tree's top (`GitInfo::repo_root`). Canonical.
    pub path: PathBuf,
    /// Its git context when the session last worked there: the branch, and
    /// the linked worktree, or the commit of a detached HEAD. `None` only
    /// from an older daemon, outside any repository.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git: Option<GitInfo>,
    /// Unix seconds: when the session last worked there, by the agent's own
    /// clock for what its conversation shows.
    pub last_at: i64,
    /// Files there were changed (written, edited or patched): always, from a
    /// daemon that lists only such places.
    #[serde(default)]
    pub edited: bool,
}

/// Where a directory sits in git: its branch, and the linked worktree when
/// it's not the repository's main one.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct GitInfo {
    /// Top of the working tree (the directory holding `.git`).
    pub repo_root: PathBuf,
    /// Checked-out branch; `None` when HEAD is detached.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    /// Short commit id when HEAD is detached.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detached_at: Option<String>,
    /// Name of the linked worktree (`.git/worktrees/<name>`); `None` in the
    /// main worktree.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree: Option<String>,
    /// The repository's name, for display: its `origin` remote's (the URL's
    /// last path component without `.git`), else its main working tree's
    /// folder name. `None` from an older daemon, or when the repository's
    /// files can't be read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo: Option<String>,
    /// The `origin` remote's URL, without any user or password in it, for
    /// cloning the repository elsewhere. `None` without one, or from an
    /// older daemon.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<String>,
}

/// A project: a directory sessions belong to (the wire calls it `scope`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectView {
    pub path: ScopeRoot,
    /// Display name: the directory's own name.
    pub name: String,
    /// Sessions in the project (any status).
    pub sessions: u32,
    /// Of those, how many are running.
    pub live: u32,
    /// Unix seconds of the most recent session activity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_active_at: Option<i64>,
    /// Unix seconds when the project was first seen.
    pub added_at: i64,
    /// Git context of the project directory itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git: Option<GitInfo>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalView {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub foreground_process: Option<String>,
    #[serde(default)]
    pub title: String,
    pub cols: u16,
    pub rows: u16,
    /// A client currently holds input control.
    #[serde(default)]
    pub controlled: bool,
    #[serde(default)]
    pub alternate_screen: bool,
    /// The prompt its agent shows on screen to be answered by picking one
    /// of its numbered options (capability `session.choose`): Claude Code's
    /// prompts for permission and its plan to approve. Absent otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub choice: Option<ChoicePrompt>,
    /// The model shown by the running coding agent, when identifiable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_model: Option<String>,
    /// Current reasoning level reported by the foreground agent, if shown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_reasoning: Option<String>,
    /// Unanswered questions in this terminal's current agent conversation.
    /// A Codex question may still be open while its agent works.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub questions: Vec<QuestionPreview>,
    /// Items answered in this conversation, including submissions queued by
    /// the agent while a tool runs. The transcript supplies the answer text.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub answered_questions: Vec<QuestionItemId>,
}

/// A session-only model change. The user selects an identifier, never
/// terminal input. The target includes the agent and the current chat.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionModel {
    pub agent: String,
    /// Omit the name to adjust reasoning without reselecting a model.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<String>,
    pub conversation_id: Option<String>,
}

impl SessionModel {
    /// A model, an effort level, or both for this prompt.
    pub fn valid_change(&self) -> bool {
        match self.reasoning.as_deref() {
            None => Self::valid_name(&self.agent, &self.name),
            Some(level) => {
                Self::levels(&self.agent).contains(&level)
                    && (self.name.is_empty() || Self::valid_name(&self.agent, &self.name))
            }
        }
    }

    /// Known effort identifiers. The running agent makes the final choice.
    pub fn levels(agent: &str) -> &'static [&'static str] {
        match agent {
            "codex" => &[
                "none",
                "minimal",
                "low",
                "medium",
                "high",
                "xhigh",
                "max",
                "ultra",
                "persistent",
            ],
            "claude-code" => &["low", "medium", "high", "xhigh", "max"],
            "opencode" => &[
                "default", "none", "minimal", "low", "medium", "high", "xhigh", "max",
            ],
            _ => &[],
        }
    }

    /// The same small vocabulary on both sides of the daemon boundary.
    pub fn valid_name(agent: &str, name: &str) -> bool {
        if agent == "claude-code" {
            return matches!(name, "opus" | "sonnet" | "haiku" | "fable");
        }
        matches!(agent, "codex" | "opencode")
            && name.len() <= 64
            && name
                .as_bytes()
                .first()
                .is_some_and(u8::is_ascii_alphanumeric)
            && !name.ends_with(' ')
            && name.bytes().all(|ch| {
                ch.is_ascii_alphanumeric()
                    || matches!(ch, b'.' | b'_' | b'-')
                    || agent == "opencode" && matches!(ch, b' ' | b'+')
            })
    }
}

/// Enough to identify and display one pending item, without tool inputs,
/// options, answers or any authority to send input to the terminal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuestionPreview {
    pub call_id: String,
    pub index: usize,
    pub question: String,
    /// Stays open independently of a dialog in the terminal.
    #[serde(default)]
    pub asynchronous: bool,
}

/// An item in a question call. Scoped to one agent conversation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuestionItemId {
    pub call_id: String,
    pub index: usize,
}

impl QuestionItemId {
    /// Does this identify the given question in the same conversation?
    pub fn matches(&self, item: &QuestionPreview) -> bool {
        self.index == item.index && self.call_id == item.call_id
    }
}

impl From<&QuestionPreview> for QuestionItemId {
    fn from(item: &QuestionPreview) -> Self {
        Self {
            call_id: item.call_id.clone(),
            index: item.index,
        }
    }
}

/// A prompt an agent shows on its screen that is answered by picking one of
/// its numbered options (`TerminalView::choice`, `session_choose`), as read
/// from the screen: what it's about, its question and its options.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChoicePrompt {
    /// Names this prompt as the screen shows it: the same while it shows,
    /// another for any other prompt (what it asks about, its question or
    /// its options differ). `session_choose` answers only the prompt it
    /// names.
    pub key: String,
    /// Its heading (`Bash command`, `Edit file`, `Ready to code?`), if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// What it shows between its heading and its question (the command,
    /// the file and its changes, the plan), as far as the screen shows it:
    /// lines of at most [`MAX_CHOICE_DETAIL_CHARS`] characters in all.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// Its question (`Do you want to proceed?`).
    pub question: String,
    /// The options it offers that are picked as they are, in order (one that
    /// opens a field to type in isn't among them).
    pub options: Vec<ChoiceOption>,
}

/// One option of a [`ChoicePrompt`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChoiceOption {
    /// Its number on screen, the key that picks it (1–9).
    pub number: u8,
    /// Its label, as one line.
    pub label: String,
}

/// The most characters [`ChoicePrompt::detail`] holds.
pub const MAX_CHOICE_DETAIL_CHARS: usize = 2_000;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_enum_values_deserialize_to_fallbacks() {
        let status: SessionStatus = serde_json::from_str("\"hibernating\"").unwrap();
        assert_eq!(status, SessionStatus::Unknown);
        let source: ResumeSource = serde_json::from_str("\"magic\"").unwrap();
        assert_eq!(source, ResumeSource::Unknown);
    }

    #[test]
    fn session_view_round_trips_with_optional_fields_omitted() {
        let view = SessionView {
            pinned: false,
            git: None,
            auto_named: false,
            description: None,
            notes: None,
            labels: Default::default(),
            private: false,
            id: SessionId::from_string("01J0000000000000000000000A"),
            name: "shell".into(),
            scope: ScopeRoot::from_canonical("/repo".into()),
            is_self: false,
            cwd: "/repo".into(),
            status: SessionStatus::Live,
            exit_code: None,
            lifecycle: Lifecycle::None,
            agent: None,
            reported: None,
            activity: None,
            created_by: Creator::User,
            parent_id: None,
            depth: 0,
            children: vec![],
            launch: LaunchSpec::default(),
            resume: None,
            created_at: 1,
            last_active_at: 2,
            last_message_at: None,
            terminal: None,
            agent_output: None,
            user_prompt: None,
            agent_turn: None,
            places: vec![],
            machine: None,
            heartbeat: None,
            heartbeat_run: None,
            workspace: None,
        };
        let json = serde_json::to_string(&view).unwrap();
        assert!(!json.contains("exit_code"));
        assert!(!json.contains("heartbeat_run"));
        assert!(!json.contains("activity"));
        assert!(!json.contains("places"));
        assert!(
            !json.contains("machine"),
            "this machine's sessions say nothing"
        );
        assert!(json.contains(r#""created_by":{"kind":"user"}"#));
        let back: SessionView = serde_json::from_str(&json).unwrap();
        assert_eq!(back, view);

        let remote = SessionView {
            machine: Some(MachineRef {
                id: MachineId::from_string("01J0000000000000000000000M"),
                name: "Sprite".into(),
                scope: "/home/sprite/web".into(),
            }),
            ..view
        };
        let json = serde_json::to_string(&remote).unwrap();
        assert!(json.contains(
            r#""machine":{"id":"01J0000000000000000000000M","name":"Sprite","scope":"/home/sprite/web"}"#
        ));
        assert_eq!(serde_json::from_str::<SessionView>(&json).unwrap(), remote);

        // A run and a session it started: listed by default only to their run.
        let run_id = SessionId::from_string("01J0000000000000000000000R");
        let run = SessionView {
            id: run_id.clone(),
            heartbeat: Some(crate::heartbeat::HeartbeatRunRef {
                heartbeat: crate::ids::HeartbeatId::from_string("01J000000000000000000000HB"),
                run: 3,
            }),
            machine: None,
            ..remote
        };
        let started = SessionView {
            id: SessionId::from_string("01J0000000000000000000000C"),
            heartbeat: None,
            heartbeat_run: Some(crate::heartbeat::HeartbeatRunParent {
                heartbeat: crate::ids::HeartbeatId::from_string("01J000000000000000000000HB"),
                run: 3,
                session: run_id.clone(),
            }),
            ..run.clone()
        };
        assert_eq!(run.run_session(), Some(&run_id));
        assert_eq!(started.run_session(), Some(&run_id));
        assert!(run.listed_by_default(None));
        assert!(!started.listed_by_default(None));
        assert!(started.listed_by_default(Some(&run_id)));
        let other = SessionId::from_string("01J0000000000000000000000O");
        assert!(!started.listed_by_default(Some(&other)));
        let json = serde_json::to_string(&started).unwrap();
        assert!(json.contains(
            r#""heartbeat_run":{"heartbeat":"01J000000000000000000000HB","run":3,"session":"01J0000000000000000000000R"}"#
        ));
        assert_eq!(serde_json::from_str::<SessionView>(&json).unwrap(), started);
    }

    #[test]
    fn machine_views_read_unknown_states_and_never_hold_a_token() {
        let view: MachineView = serde_json::from_str(
            r#"{"id":"m","name":"Sprite","url":"https://s.example","state":"asleep","added_at":5}"#,
        )
        .unwrap();
        assert_eq!(view.state, MachineState::Unknown);
        assert_eq!(view.version, None);
        let view = MachineView {
            state: MachineState::Idle,
            ..view
        };
        let json = serde_json::to_string(&view).unwrap();
        assert!(json.contains(r#""state":"idle""#));
        assert!(!json.contains("token"));
        assert!(!json.contains("error"));
    }
}
