//! Command-line grammar of the `rakumux` subcommands.

use clap::{Args, Parser, Subcommand, ValueEnum};
use session_core::api::{ReadSource, TextFormat, WaitUntil};
use session_core::model::Lifecycle;
use std::path::PathBuf;

/// Subcommand names that make `dispatch` handle the invocation instead of
/// starting the TUI.
pub const SUBCOMMANDS: &[&str] = &[
    "new",
    "ls",
    "attach",
    "rename",
    "pin",
    "unpin",
    "kill",
    "rm",
    "history",
    "restore",
    "heartbeat",
    "heartbeats",
    "workspace",
    "workspaces",
    "folders",
    "projects",
    "daemon",
    "remote",
    "machine",
    "sprite",
    "account",
    "devices",
    "status-service",
    "session",
    "usage-stats",
    "help",
];

#[derive(Parser, Debug)]
#[command(
    name = "rakumux",
    bin_name = "rakumux",
    about = "Sessions for coding agents: terminals grouped by the folder they run in",
    disable_version_flag = true
)]
pub struct CliArgs {
    /// Path to the rakumux-ptyd daemon binary
    #[arg(long, value_name = "PATH", global = true)]
    pub ptyd_path: Option<PathBuf>,

    /// Ignored (legacy launcher option)
    #[arg(long, value_name = "PATH", global = true, hide = true)]
    pub services_path: Option<String>,

    /// Print extra diagnostics on stderr
    #[arg(short, long, global = true)]
    pub debug: bool,

    #[command(subcommand)]
    pub command: Command,
}

#[derive(Subcommand, Debug, PartialEq)]
pub enum Command {
    /// Create a session in this folder and attach to it
    New(NewArgs),
    /// List the sessions of this folder (or of other folders)
    ///
    /// Marks: * the current session, ^ a pinned one.
    Ls(LsArgs),
    /// Attach to a session full-screen
    ///
    /// Keys after the prefix Ctrl-\\: d detach, > / < next / previous running
    /// session, n new session in the current directory, Ctrl-\\ a literal
    /// Ctrl-\\.
    Attach {
        /// Session name or id
        target: String,
    },
    /// Rename a session (the current one when only a name is given)
    Rename {
        /// `<name|id> <new name>`, or just `<new name>` inside a session
        #[arg(value_name = "NAME|ID", required = true, num_args = 1..=2)]
        args: Vec<String>,
    },
    /// Pin a session: it's listed in the Pin section at the top of every tab
    Pin {
        /// Session name or id
        target: String,
    },
    /// Unpin a session
    Unpin {
        /// Session name or id
        target: String,
    },
    /// Terminate a session's process (the record stays)
    Kill {
        /// Session name or id
        target: String,
        /// Also kill the sessions it created, recursively
        #[arg(long)]
        tree: bool,
    },
    /// Delete a session: terminate it and move it to the session history
    /// (kept 90 days; `rakumux restore` brings it back)
    Rm {
        /// Session name or id
        target: String,
    },
    /// Deleted sessions, most recently deleted first (kept 90 days)
    History {
        /// Only those whose name, folder, agent or branch contains this
        query: Option<String>,
        /// Print JSON instead of a table
        #[arg(long)]
        json: bool,
    },
    /// Bring a deleted session back into its folder (dead: attach or Enter
    /// in the list revives it)
    Restore {
        /// Its id, or its name when one deleted session has it
        target: String,
    },
    /// Tasks Rakumux runs on a clock: each due time starts a new session in
    /// the heartbeat's folder and gives its agent the task
    ///
    /// An agent inside a session adds, changes and runs them too: one it adds
    /// complete is on at once, and one it adds without its prompt or schedule
    /// turns on once its `update` saves them. Enabling, pausing and removing
    /// are yours.
    #[command(alias = "heartbeats")]
    Heartbeat {
        #[command(subcommand)]
        command: HeartbeatCommand,
    },
    /// Workspaces: named groups of this machine's sessions. The TUI shows
    /// one at a time (m), or the sessions in none
    #[command(alias = "workspaces")]
    Workspace {
        #[command(subcommand)]
        command: WorkspaceCommand,
    },
    /// List the folders sessions belong to, or add or remove one
    ///
    /// `--json` prints `{"folders": [...], "projects": [...]}`: the same
    /// list twice, `projects` kept for older scripts.
    #[command(alias = "projects", args_conflicts_with_subcommands = true)]
    Folders {
        #[command(subcommand)]
        command: Option<FoldersCommand>,
        /// Print JSON instead of a table
        #[arg(long)]
        json: bool,
    },
    /// Other machines running Rakumux, whose sessions are listed and used here
    ///
    /// A machine is reached through its rakumux-api remote listener: its URL
    /// and its remote token (`rakumux remote token` there).
    Machine {
        #[command(subcommand)]
        command: MachineCommand,
    },
    /// Your own Fly.io Sprite for sessions: set it up and connect to it
    ///
    /// Uses your Sprites token (sprites.dev/account), kept on this computer
    /// only. The Sprite runs Rakumux behind its public URL, reached with a
    /// Rakumux token of its own.
    Sprite {
        #[command(subcommand)]
        command: SpriteCommand,
    },
    /// Manage the rakumux-ptyd daemon
    Daemon {
        #[command(subcommand)]
        command: DaemonCommand,
    },
    /// Remote access for the Rakumux app on your phone, over Tailscale
    ///
    /// Off until `rakumux remote on`. rakumux-api then also listens on
    /// this machine's Tailscale addresses (port 7337), for requests that
    /// carry the remote token.
    Remote {
        #[command(subcommand)]
        command: RemoteCommand,
    },
    /// Your Rakumux account: sign in for AI session titles and the agent feed
    ///
    /// Signed in, a background service titles each agent session in a few
    /// words (a name you gave stays) and keeps the feed.
    Account {
        #[command(subcommand)]
        command: AccountCommand,
    },
    /// Devices that sign what rakumux.com asks of this machine
    ///
    /// This machine carries out replies, new sessions, deletions, renames and
    /// heartbeat pauses from rakumux.com only when a paired device signed
    /// them: until one is paired, none.
    Devices {
        #[command(subcommand)]
        command: DevicesCommand,
    },
    /// Run the account and AI title service for this Rakumux home
    /// (started on demand)
    #[command(hide = true)]
    StatusService,
    /// JSON interface for agents and scripts
    Session {
        #[command(subcommand)]
        command: SessionCommand,
    },
    /// Manage opt-in anonymous usage statistics (off by default)
    UsageStats {
        #[command(subcommand)]
        command: UsageStatsCommand,
    },
}

impl Command {
    /// Static allow-listed subcommand name for local `cli_daily` counts.
    /// Never includes arguments, flags, session names, or paths.
    pub fn usage_name(&self) -> Option<&'static str> {
        match self {
            Command::New(_) => Some("new"),
            Command::Ls(_) => Some("ls"),
            Command::Attach { .. } => Some("attach"),
            Command::Rename { .. } => Some("rename"),
            Command::Pin { .. } => Some("pin"),
            Command::Unpin { .. } => Some("unpin"),
            Command::Kill { .. } => Some("kill"),
            Command::Rm { .. } => Some("rm"),
            Command::History { .. } => Some("history"),
            Command::Restore { .. } => Some("restore"),
            Command::Heartbeat { .. } => Some("heartbeat"),
            Command::Workspace { .. } => Some("workspace"),
            Command::Folders { .. } => Some("folders"),
            Command::Machine { .. } => Some("machine"),
            Command::Sprite { .. } => Some("sprite"),
            Command::Daemon { .. } => Some("daemon"),
            Command::Remote { .. } => Some("remote"),
            Command::Account { .. } => Some("account"),
            Command::Devices { .. } => Some("devices"),
            Command::Session { .. } => Some("session"),
            Command::UsageStats { .. } | Command::StatusService => None,
        }
    }
}

#[derive(Subcommand, Debug, PartialEq)]
pub enum UsageStatsCommand {
    /// Turn anonymous usage statistics on
    On,
    /// Turn anonymous usage statistics off, deleting the install id and queued events
    Off,
    /// Show whether anonymous usage statistics are on or off
    Status {
        /// Print JSON
        #[arg(long)]
        json: bool,
    },
    /// Print the current consent state and any queued usage events as JSON
    Show,
}

#[derive(Args, Debug, PartialEq, Default)]
pub struct LsArgs {
    /// Print JSON instead of a table; each session has `folder` (and `scope`,
    /// the same path)
    #[arg(long)]
    pub json: bool,
    /// List this folder instead of the current one; repeatable
    #[arg(
        long = "folder",
        alias = "project",
        value_name = "DIR",
        conflicts_with = "all"
    )]
    pub folders: Vec<PathBuf>,
    /// List every folder, and the sessions heartbeat runs started (each
    /// marked with its heartbeat and run)
    #[arg(short, long)]
    pub all: bool,
    /// Include dead sessions
    #[arg(long)]
    pub dead: bool,
}

#[derive(Subcommand, Debug, PartialEq)]
pub enum SpriteCommand {
    /// Set up your Sprite (created when missing) and connect to it
    Connect {
        /// Your Sprites token; `-` reads it from stdin. Default: one found on
        /// this computer (SPRITES_TOKEN, a saved one, the sprite CLI's)
        #[arg(long)]
        token: Option<String>,
        /// The Sprite's name (default: rakumux)
        #[arg(long)]
        sprite: Option<String>,
        /// Accepted and ignored: replies from rakumux.com are typed into a
        /// signed-in Sprite's agents (scripts written for 0.1.32 and earlier
        /// still pass these)
        #[arg(long, hide = true)]
        replies: bool,
        /// Accepted and ignored, likewise
        #[arg(long, hide = true)]
        no_replies: bool,
    },
    /// Which Sprite sessions go to, and whether it's reachable
    Status,
    /// Forget the Sprite and the Sprites token here, revoking its feed
    /// credential (the Sprite stays)
    Disconnect,
}

#[derive(Subcommand, Debug, PartialEq)]
pub enum MachineCommand {
    /// Add a machine: its name here, its rakumux-api URL and remote token
    Add {
        name: String,
        /// e.g. https://box.example or http://100.64.0.2:7337
        url: String,
        /// Its remote token; `-` reads it from stdin
        #[arg(long)]
        token: String,
    },
    /// List the machines added
    Ls {
        /// Print JSON
        #[arg(long)]
        json: bool,
    },
    /// Forget a machine and the sessions listed from it (nothing there changes)
    Rm {
        /// Machine name or id
        target: String,
    },
}

#[derive(Subcommand, Debug, PartialEq)]
pub enum WorkspaceCommand {
    /// Every workspace, with how many sessions it has
    Ls {
        /// Print JSON instead of a table
        #[arg(long)]
        json: bool,
    },
    /// Make a workspace
    Add {
        /// One line of at most 64 characters, unique on this machine
        name: String,
    },
    /// Forget a workspace; its sessions are then in none
    Rm {
        /// Its name or id
        workspace: String,
    },
    /// Give a workspace another name
    Rename {
        /// Its name or id
        workspace: String,
        /// The new name
        name: String,
    },
    /// Move a session to a workspace (made when there's none of that
    /// name), or out of any with --none
    Move {
        /// Session name or id
        target: String,
        /// The workspace's name or id
        #[arg(required_unless_present = "none", conflicts_with = "none")]
        workspace: Option<String>,
        /// Out of any workspace
        #[arg(long)]
        none: bool,
    },
}

#[derive(Subcommand, Debug, PartialEq)]
pub enum HeartbeatCommand {
    /// The heartbeats of this folder, of another, or of every folder
    Ls {
        /// Print JSON instead of a table
        #[arg(long)]
        json: bool,
        /// This folder instead of the current one
        #[arg(long, value_name = "DIR", conflicts_with = "all")]
        folder: Option<PathBuf>,
        /// Every folder
        #[arg(short, long)]
        all: bool,
    },
    /// One heartbeat in full: its task, command and schedule
    Show {
        /// Its name (in this folder, else the only one so named) or `hb_` id
        target: String,
        /// Print JSON
        #[arg(long)]
        json: bool,
    },
    /// Make a heartbeat in this folder; it runs once it has a task and a
    /// schedule (paused with `--paused`)
    ///
    /// Without `--command`, its command is the agent you last ran in the
    /// folder, with the flags it ran with (`--agent` picks which).
    Add(HeartbeatAddArgs),
    /// Change a heartbeat; what you don't name stays
    Update(HeartbeatUpdateArgs),
    /// Run it on its schedule
    #[command(alias = "resume", alias = "approve")]
    Enable {
        /// Its name or `hb_` id
        target: String,
    },
    /// Stop running it on its schedule
    Pause {
        /// Its name or `hb_` id
        target: String,
    },
    /// Start a run now, whatever its schedule (paused too)
    Run {
        /// Its name or `hb_` id
        target: String,
    },
    /// Every run of a heartbeat, newest first: when, what became of it,
    /// its session, and the sessions it started under it
    Runs {
        /// Its name or `hb_` id
        target: String,
        /// At most this many (default 50)
        #[arg(short = 'n', long, value_name = "N", default_value_t = 50)]
        limit: u32,
        /// Print JSON
        #[arg(long)]
        json: bool,
    },
    /// Forget a heartbeat; its runs and their sessions stay as sessions
    #[command(alias = "remove")]
    Rm {
        /// Its name or `hb_` id
        target: String,
    },
}

/// When a heartbeat runs: one of `--every`, `--daily`, or `--days` with
/// `--at`.
#[derive(Args, Debug, PartialEq, Default)]
pub struct ScheduleArgs {
    /// Every so long: `30m`, `2h`, `1d` (at least 5 minutes)
    #[arg(long, value_name = "INTERVAL", conflicts_with_all = ["daily", "days"])]
    pub every: Option<String>,
    /// Every day at this time, `HH:MM` (local time)
    #[arg(long, value_name = "HH:MM", conflicts_with = "days")]
    pub daily: Option<String>,
    /// On these days (`mon,wed,fri`, `weekdays`, `weekends`), with `--at`
    #[arg(long, value_name = "DAYS", requires = "at")]
    pub days: Option<String>,
    /// The time of day for `--days`, `HH:MM`
    #[arg(long, value_name = "HH:MM", requires = "days")]
    pub at: Option<String>,
}

#[derive(Args, Debug, PartialEq, Default)]
pub struct HeartbeatAddArgs {
    /// Its name (default: `Heartbeat`, `Heartbeat 2`, …)
    pub name: Option<String>,
    #[command(flatten)]
    pub schedule: ScheduleArgs,
    /// The agent to run (`claude`, `codex`, …)
    #[arg(long)]
    pub agent: Option<String>,
    /// The command each run types to start the agent, flags included
    #[arg(long, value_name = "COMMAND")]
    pub command: Option<String>,
    /// The task (`-` reads it from stdin); or give it after `--`
    #[arg(long, value_name = "TEXT")]
    pub prompt: Option<String>,
    /// Make it paused
    #[arg(long)]
    pub paused: bool,
    /// Its folder (default: this one)
    #[arg(long, value_name = "DIR")]
    pub folder: Option<PathBuf>,
    /// Print the heartbeat as JSON
    #[arg(long)]
    pub json: bool,
    /// The task, as words after `--`
    #[arg(last = true, value_name = "PROMPT")]
    pub words: Vec<String>,
}

#[derive(Args, Debug, PartialEq, Default)]
pub struct HeartbeatUpdateArgs {
    /// Its name or `hb_` id
    pub target: String,
    /// A new name
    #[arg(long)]
    pub name: Option<String>,
    #[command(flatten)]
    pub schedule: ScheduleArgs,
    /// The agent to run; without `--command`, its command becomes the one
    /// you last ran that agent with here
    #[arg(long)]
    pub agent: Option<String>,
    /// The command each run types to start the agent, flags included
    #[arg(long, value_name = "COMMAND")]
    pub command: Option<String>,
    /// The task (`-` reads it from stdin); or give it after `--`
    #[arg(long, value_name = "TEXT")]
    pub prompt: Option<String>,
    /// Print the heartbeat as JSON
    #[arg(long)]
    pub json: bool,
    /// The task, as words after `--`
    #[arg(last = true, value_name = "PROMPT")]
    pub words: Vec<String>,
}

#[derive(Subcommand, Debug, PartialEq)]
pub enum FoldersCommand {
    /// Add a folder: it is listed even before it has sessions
    Add {
        /// The folder
        dir: PathBuf,
    },
    /// Forget a folder that has no sessions (the folder itself is untouched)
    #[command(alias = "remove")]
    Rm {
        /// The folder
        dir: PathBuf,
    },
}

#[derive(Args, Debug, PartialEq, Default)]
pub struct NewArgs {
    /// Session name (default: generated)
    #[arg(long)]
    pub name: Option<String>,
    /// Working directory (default: this folder); outside this folder it is
    /// the session's own folder (inside a session: only from a heartbeat
    /// run's, into a linked worktree of its folder's repository)
    #[arg(long, value_name = "DIR")]
    pub cwd: Option<PathBuf>,
    /// Command typed into the shell after it starts; repeatable
    #[arg(long = "cmd", value_name = "COMMAND")]
    pub cmds: Vec<String>,
    /// Create the session without attaching
    #[arg(long)]
    pub detach: bool,
    /// Run it on another machine (`rakumux machine ls`), in a folder named
    /// like this one in its home folder
    #[arg(long, value_name = "NAME|ID", conflicts_with = "cwd")]
    pub machine: Option<String>,
    /// Run it on your Sprite (`rakumux sprite connect` sets it up)
    #[arg(long, conflicts_with_all = ["cwd", "machine"])]
    pub sprite: bool,
    /// Program to run instead of the login shell
    #[arg(last = true, value_name = "ARGV")]
    pub argv: Vec<String>,
}

#[derive(Subcommand, Debug, PartialEq)]
pub enum DaemonCommand {
    /// Show whether the daemon runs, and its statistics
    Status {
        /// Print JSON
        #[arg(long)]
        json: bool,
    },
    /// Stop the daemon (ends every running session; they don't come back
    /// on the next start)
    Stop {
        /// Don't ask before ending running sessions
        #[arg(short, long)]
        yes: bool,
    },
    /// Start the daemon if it isn't running
    Start,
    /// Replace the daemon with a new one. Running sessions keep running
    /// (an older daemon that can't hand them over is stopped instead, after
    /// asking)
    Restart {
        /// Don't ask before ending running sessions
        #[arg(short, long)]
        yes: bool,
    },
    /// Print the daemon log
    Logs {
        /// Number of lines to show
        #[arg(short = 'n', long, default_value_t = 50)]
        lines: usize,
        /// Keep printing new lines
        #[arg(short, long)]
        follow: bool,
    },
}

#[derive(Subcommand, Debug, PartialEq)]
pub enum RemoteCommand {
    /// Allow paired phones to attach directly to a session through Tailscale Serve
    Terminal {
        #[command(subcommand)]
        action: TerminalAccess,
    },
    /// Turn remote access on (it stays on) and print the URL, the token and
    /// a link that fills them in on the phone
    On {
        /// Port of the remote listener (default 7337, or the one set before)
        #[arg(long, value_parser = clap::value_parser!(u16).range(1..))]
        port: Option<u16>,
    },
    /// Turn remote access off
    Off,
    /// Show the URL, the token, the link and a QR code to pair the phone app
    /// (remote access must be on)
    Pair,
    /// Show whether remote access is on, its URLs and the token's start
    Status {
        /// Print JSON
        #[arg(long)]
        json: bool,
    },
    /// Print the remote token
    Token {
        /// Make a new token (apps paired with the old one must be updated)
        #[arg(long)]
        rotate: bool,
    },
}

#[derive(Subcommand, Debug, PartialEq)]
pub enum TerminalAccess {
    /// Listen on loopback and tell paired phones the Tailscale Serve address
    On {
        /// HTTPS port on Tailscale and HTTP port on 127.0.0.1
        #[arg(long, default_value_t = 7338, value_parser = clap::value_parser!(u16).range(1..))]
        port: u16,
    },
    /// Stop the phone terminal listener and detach its clients
    Off,
}

#[derive(Subcommand, Debug, PartialEq)]
pub enum DevicesCommand {
    /// Pair a browser or the phone app: shows a code, a link and a QR code
    Pair,
    /// List the paired devices
    Ls {
        /// Print JSON
        #[arg(long)]
        json: bool,
    },
    /// Forget a paired device (by name, or key id)
    Rm { device: String },
    /// What became of the commands rakumux.com brought: which device signed
    /// each, or why it was refused
    Log {
        /// Print JSON
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand, Debug, PartialEq)]
pub enum AccountCommand {
    /// Sign in with a code approved in any browser
    Login,
    /// Sign out on this machine (AI titles stop)
    Logout,
    /// Show who is signed in, whether AI session titles are on, and each
    /// live session's AI description
    Status {
        /// Print JSON
        #[arg(long)]
        json: bool,
    },
    /// Restart the account service with this binary's (after an update)
    #[command(hide = true)]
    RestartService,
}

#[derive(Subcommand, Debug, PartialEq)]
pub enum SessionCommand {
    /// Receive agent hook JSON on stdin (advisory; never blocks an agent).
    Hook {
        #[arg(long, value_enum)]
        agent: HookAgent,
        /// The hook's event, for agents whose input doesn't name it
        #[arg(long, value_name = "NAME")]
        event: Option<String>,
    },
    /// Print an agent's hook configuration, to merge into its settings.
    HookConfig {
        #[arg(long, value_enum)]
        agent: HookAgent,
        /// Write it as a file of Rakumux's own the agent loads instead (GitHub Copilot, Grok)
        #[arg(long)]
        install: bool,
    },
    /// List this folder's sessions: {"sessions":[…]}
    List {
        /// Include dead sessions
        #[arg(long)]
        all: bool,
    },
    /// One session: {"session":{…}}
    Get {
        /// Session name or id
        target: String,
    },
    /// Read a session's screen or recent output
    Read {
        /// Session name or id
        target: String,
        #[arg(long, value_enum, default_value_t = SourceArg::Visible)]
        source: SourceArg,
        /// Number of rows for recent sources
        #[arg(long)]
        lines: Option<u32>,
        #[arg(long, value_enum, default_value_t = FormatArg::Text)]
        format: FormatArg,
    },
    /// Block until a session reaches a state (or the timeout passes)
    Wait {
        /// Session name or id
        target: String,
        #[arg(long, value_enum)]
        until: UntilArg,
        /// Substring to wait for with `--until output`
        #[arg(long)]
        pattern: Option<String>,
        /// Milliseconds
        #[arg(long = "timeout", value_name = "MS", default_value_t = 30_000)]
        timeout_ms: u64,
    },
    /// Report this session's own state and result (inside a session only)
    Report(ReportArgs),
    /// Claim agent conversations for this session (inside a session only),
    /// so tools reached through a shared agent service act as this session.
    /// Used by the OpenCode plugin.
    Bind {
        /// Agent kind, e.g. opencode
        #[arg(long)]
        agent: String,
        /// Conversation ids
        #[arg(required = true, value_name = "CONVERSATION")]
        conversations: Vec<String>,
    },
}

#[derive(Args, Debug, PartialEq, Default)]
pub struct ReportArgs {
    /// What the agent in this session is doing
    #[arg(long, value_enum)]
    pub state: Option<StateArg>,
    /// Short status line shown in the session list
    #[arg(long)]
    pub text: Option<String>,
    /// Result summary
    #[arg(long)]
    pub summary: Option<String>,
    /// File the result refers to; repeatable, needs --summary
    #[arg(long = "file", value_name = "PATH", requires = "summary")]
    pub files: Vec<String>,
    /// Agent running in this session, e.g. claude, codex
    #[arg(long)]
    pub agent_kind: Option<String>,
    /// The agent's own session/conversation id
    #[arg(long, requires = "agent_kind")]
    pub agent_session_id: Option<String>,
    /// The agent's own session/transcript path
    #[arg(long, requires = "agent_kind")]
    pub agent_session_path: Option<String>,
    /// Record the command after `--` as this session's resume command
    #[arg(long)]
    pub resume: bool,
    /// Resume command (after `--`)
    #[arg(last = true, value_name = "ARGV")]
    pub resume_argv: Vec<String>,
}

#[derive(ValueEnum, Clone, Copy, Debug, PartialEq, Eq)]
pub enum HookAgent {
    Claude,
    Codex,
    Opencode,
    Copilot,
    CursorAgent,
    Pi,
    Grok,
    Kimi,
    Droid,
    Amp,
    Antigravity,
}

impl HookAgent {
    pub fn name(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
            Self::Opencode => "opencode",
            Self::Copilot => "copilot",
            Self::CursorAgent => "cursor-agent",
            Self::Pi => "pi",
            Self::Grok => "grok",
            Self::Kimi => "kimi",
            Self::Droid => "droid",
            Self::Amp => "amp",
            Self::Antigravity => "antigravity",
        }
    }
}

#[derive(ValueEnum, Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourceArg {
    Visible,
    Recent,
    #[value(alias = "recent_unwrapped")]
    RecentUnwrapped,
}

impl From<SourceArg> for ReadSource {
    fn from(value: SourceArg) -> Self {
        match value {
            SourceArg::Visible => ReadSource::Visible,
            SourceArg::Recent => ReadSource::Recent,
            SourceArg::RecentUnwrapped => ReadSource::RecentUnwrapped,
        }
    }
}

#[derive(ValueEnum, Clone, Copy, Debug, PartialEq, Eq)]
pub enum FormatArg {
    Text,
    Ansi,
}

impl From<FormatArg> for TextFormat {
    fn from(value: FormatArg) -> Self {
        match value {
            FormatArg::Text => TextFormat::Text,
            FormatArg::Ansi => TextFormat::Ansi,
        }
    }
}

#[derive(ValueEnum, Clone, Copy, Debug, PartialEq, Eq)]
pub enum UntilArg {
    Settled,
    Idle,
    Blocked,
    Working,
    Exited,
    Reported,
    Output,
}

impl From<UntilArg> for WaitUntil {
    fn from(value: UntilArg) -> Self {
        match value {
            UntilArg::Settled => WaitUntil::Settled,
            UntilArg::Idle => WaitUntil::Idle,
            UntilArg::Blocked => WaitUntil::Blocked,
            UntilArg::Working => WaitUntil::Working,
            UntilArg::Exited => WaitUntil::Exited,
            UntilArg::Reported => WaitUntil::Reported,
            UntilArg::Output => WaitUntil::Output,
        }
    }
}

#[derive(ValueEnum, Clone, Copy, Debug, PartialEq, Eq)]
pub enum StateArg {
    Working,
    Blocked,
    Done,
    Idle,
}

impl From<StateArg> for Lifecycle {
    fn from(value: StateArg) -> Self {
        match value {
            StateArg::Working => Lifecycle::Working,
            StateArg::Blocked => Lifecycle::Blocked,
            StateArg::Done => Lifecycle::Done,
            StateArg::Idle => Lifecycle::Idle,
        }
    }
}

/// Index of the subcommand in `args` (argv[0] first) when the first
/// non-global argument names one; `None` means "start the TUI".
pub fn subcommand_index(args: &[String]) -> Option<usize> {
    let mut i = 1;
    while i < args.len() {
        let arg = args[i].as_str();
        match arg {
            "--ptyd-path" | "--services-path" => i += 2,
            "-d" | "--debug" => i += 1,
            _ if arg.starts_with("--ptyd-path=") || arg.starts_with("--services-path=") => i += 1,
            _ => return SUBCOMMANDS.contains(&arg).then_some(i),
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn argv(line: &str) -> Vec<String> {
        std::iter::once("tui")
            .chain(line.split_whitespace())
            .map(str::to_owned)
            .collect()
    }

    fn parse(line: &str) -> CliArgs {
        CliArgs::try_parse_from(argv(line)).unwrap()
    }

    #[test]
    fn tui_invocations_are_not_subcommands() {
        for line in [
            "",
            "--debug",
            "-d --services-path /x/services.sh",
            "--help",
            "--version",
            "--new-tmux --cmd ls",
            "--ptyd-path /p",
            "something-else",
        ] {
            assert_eq!(subcommand_index(&argv(line)), None, "{line:?}");
        }
    }

    #[test]
    fn global_options_may_precede_the_subcommand() {
        assert_eq!(subcommand_index(&argv("ls")), Some(1));
        assert_eq!(
            subcommand_index(&argv("--services-path /s --ptyd-path /p -d ls")),
            Some(6)
        );
        assert_eq!(
            subcommand_index(&argv("--ptyd-path=/p session list")),
            Some(2)
        );
        let cli = parse("--ptyd-path /p --services-path /s --debug ls --json");
        assert_eq!(cli.ptyd_path, Some(PathBuf::from("/p")));
        assert!(cli.debug);
        assert_eq!(
            cli.command,
            Command::Ls(LsArgs {
                json: true,
                ..LsArgs::default()
            })
        );
        // Global options are accepted after the subcommand too.
        assert!(parse("ls --all -d").debug);
    }

    #[test]
    fn hooks_name_their_agent_and_optionally_the_event() {
        assert_eq!(
            parse("session hook --agent copilot --event agentStop").command,
            Command::Session {
                command: SessionCommand::Hook {
                    agent: HookAgent::Copilot,
                    event: Some("agentStop".into()),
                }
            }
        );
        for name in [
            "claude",
            "codex",
            "opencode",
            "copilot",
            "cursor-agent",
            "pi",
            "grok",
            "kimi",
            "droid",
            "amp",
            "antigravity",
        ] {
            let Command::Session {
                command: SessionCommand::Hook { agent, event },
            } = parse(&format!("session hook --agent {name}")).command
            else {
                panic!("{name}");
            };
            assert_eq!((agent.name(), event), (name, None));
        }
        assert!(CliArgs::try_parse_from(argv("session hook --agent gemini")).is_err());
        assert_eq!(
            parse("session hook-config --agent grok --install").command,
            Command::Session {
                command: SessionCommand::HookConfig {
                    agent: HookAgent::Grok,
                    install: true,
                }
            }
        );
    }

    #[test]
    fn ls_takes_folders_or_all() {
        assert_eq!(
            parse("ls --folder a --folder /b --dead").command,
            Command::Ls(LsArgs {
                folders: vec!["a".into(), "/b".into()],
                dead: true,
                ..LsArgs::default()
            })
        );
        // `--project` is a hidden alias, and the two mix.
        assert_eq!(
            parse("ls --project a --folder /b").command,
            Command::Ls(LsArgs {
                folders: vec!["a".into(), "/b".into()],
                ..LsArgs::default()
            })
        );
        assert_eq!(
            parse("ls -a").command,
            Command::Ls(LsArgs {
                all: true,
                ..LsArgs::default()
            })
        );
        for line in ["ls --all --folder a", "ls --all --project a"] {
            let error = CliArgs::try_parse_from(argv(line)).unwrap_err();
            assert_eq!(error.exit_code(), 2, "{line}");
        }
    }

    #[test]
    fn help_says_folder_and_hides_the_project_aliases() {
        use clap::CommandFactory;
        let mut command = CliArgs::command();
        let help = command.render_long_help().to_string();
        assert!(help.contains("folders"), "{help}");
        assert!(!help.to_lowercase().contains("project"), "{help}");
        let ls = command
            .find_subcommand_mut("ls")
            .unwrap()
            .render_long_help()
            .to_string();
        assert!(ls.contains("--folder <DIR>"), "{ls}");
        assert!(ls.contains("List every folder"), "{ls}");
        assert!(!ls.to_lowercase().contains("project"), "{ls}");
        let folders = command
            .find_subcommand_mut("folders")
            .unwrap()
            .render_long_help()
            .to_string();
        assert!(!folders.contains("alias"), "{folders}");
        assert!(folders.contains(r#"{"folders": [...], "projects": [...]}"#));
    }

    #[test]
    fn folders_pin_and_unpin() {
        for word in ["folders", "projects"] {
            assert_eq!(subcommand_index(&argv(word)), Some(1));
            assert_eq!(
                parse(&format!("{word} --json")).command,
                Command::Folders {
                    command: None,
                    json: true
                },
                "{word}"
            );
            assert_eq!(
                parse(&format!("{word} add ../web")).command,
                Command::Folders {
                    command: Some(FoldersCommand::Add {
                        dir: "../web".into()
                    }),
                    json: false
                },
                "{word}"
            );
            for verb in ["rm", "remove"] {
                assert_eq!(
                    parse(&format!("{word} {verb} /old")).command,
                    Command::Folders {
                        command: Some(FoldersCommand::Rm { dir: "/old".into() }),
                        json: false
                    },
                    "{word} {verb}"
                );
            }
        }
        assert_eq!(
            parse("pin api").command,
            Command::Pin {
                target: "api".into()
            }
        );
        assert_eq!(
            parse("unpin 01ABC").command,
            Command::Unpin {
                target: "01ABC".into()
            }
        );
        for line in [
            "folders add",
            "folders --json add x",
            "projects add",
            "pin",
            "unpin a b",
        ] {
            let error = CliArgs::try_parse_from(argv(line)).unwrap_err();
            assert_eq!(error.exit_code(), 2, "{line:?}");
        }
    }

    #[test]
    fn new_takes_options_and_a_trailing_argv() {
        let cli = parse("new --name web --cwd sub --cmd npm --cmd ls --detach -- bash -l");
        assert_eq!(
            cli.command,
            Command::New(NewArgs {
                name: Some("web".into()),
                cwd: Some("sub".into()),
                cmds: vec!["npm".into(), "ls".into()],
                detach: true,
                argv: vec!["bash".into(), "-l".into()],
                machine: None,
                sprite: false,
            })
        );
        assert_eq!(parse("new").command, Command::New(NewArgs::default()));
    }

    #[test]
    fn rename_takes_one_or_two_names() {
        assert_eq!(
            parse("rename build").command,
            Command::Rename {
                args: vec!["build".into()]
            }
        );
        assert_eq!(
            parse("rename old new").command,
            Command::Rename {
                args: vec!["old".into(), "new".into()]
            }
        );
        assert!(CliArgs::try_parse_from(argv("rename")).is_err());
        assert!(CliArgs::try_parse_from(argv("rename a b c")).is_err());
    }

    #[test]
    fn kill_rm_attach_and_daemon() {
        assert_eq!(
            parse("kill api --tree").command,
            Command::Kill {
                target: "api".into(),
                tree: true
            }
        );
        assert_eq!(
            parse("rm api").command,
            Command::Rm {
                target: "api".into()
            }
        );
        assert_eq!(
            parse("attach 01ABC").command,
            Command::Attach {
                target: "01ABC".into()
            }
        );
        assert_eq!(
            parse("daemon logs -n 5 -f").command,
            Command::Daemon {
                command: DaemonCommand::Logs {
                    lines: 5,
                    follow: true
                }
            }
        );
        assert_eq!(
            parse("daemon stop --yes").command,
            Command::Daemon {
                command: DaemonCommand::Stop { yes: true }
            }
        );
    }

    #[test]
    fn remote_commands_parse() {
        assert_eq!(subcommand_index(&argv("remote on")), Some(1));
        assert_eq!(
            parse("remote on --port 7400").command,
            Command::Remote {
                command: RemoteCommand::On { port: Some(7400) }
            }
        );
        assert_eq!(
            parse("remote on").command,
            Command::Remote {
                command: RemoteCommand::On { port: None }
            }
        );
        assert_eq!(
            parse("remote off").command,
            Command::Remote {
                command: RemoteCommand::Off
            }
        );
        assert_eq!(
            parse("remote status --json").command,
            Command::Remote {
                command: RemoteCommand::Status { json: true }
            }
        );
        assert_eq!(
            parse("remote token --rotate").command,
            Command::Remote {
                command: RemoteCommand::Token { rotate: true }
            }
        );
        for line in [
            "remote",
            "remote on --port 0",
            "remote on --port x",
            "remote up",
        ] {
            let error = CliArgs::try_parse_from(argv(line)).unwrap_err();
            assert_eq!(error.exit_code(), 2, "{line:?}");
        }
    }

    #[test]
    fn session_commands_parse() {
        assert_eq!(
            parse("session read api --source recent-unwrapped --lines 120 --format ansi").command,
            Command::Session {
                command: SessionCommand::Read {
                    target: "api".into(),
                    source: SourceArg::RecentUnwrapped,
                    lines: Some(120),
                    format: FormatArg::Ansi,
                }
            }
        );
        assert!(matches!(
            parse("session read api --source recent_unwrapped").command,
            Command::Session {
                command: SessionCommand::Read {
                    source: SourceArg::RecentUnwrapped,
                    ..
                }
            }
        ));
        assert_eq!(
            parse("session wait api --until output --pattern ok --timeout 5").command,
            Command::Session {
                command: SessionCommand::Wait {
                    target: "api".into(),
                    until: UntilArg::Output,
                    pattern: Some("ok".into()),
                    timeout_ms: 5,
                }
            }
        );
        let report = parse(
            "session report --state done --text t --summary s --file a.rs --file b.rs \
             --agent-kind claude --agent-session-id X --resume -- claude --resume X",
        );
        assert_eq!(
            report.command,
            Command::Session {
                command: SessionCommand::Report(ReportArgs {
                    state: Some(StateArg::Done),
                    text: Some("t".into()),
                    summary: Some("s".into()),
                    files: vec!["a.rs".into(), "b.rs".into()],
                    agent_kind: Some("claude".into()),
                    agent_session_id: Some("X".into()),
                    agent_session_path: None,
                    resume: true,
                    resume_argv: vec!["claude".into(), "--resume".into(), "X".into()],
                })
            }
        );
    }

    #[test]
    fn usage_errors_exit_with_2() {
        for line in [
            "kill",
            "session wait api",
            "session wait api --until never",
            "session report --file a.rs",
            "session report --agent-session-id X",
            "session report --state finished",
            "ls --bogus",
            "daemon",
        ] {
            let error = CliArgs::try_parse_from(argv(line)).unwrap_err();
            assert_eq!(error.exit_code(), 2, "{line:?}");
        }
        assert_eq!(
            CliArgs::try_parse_from(argv("help"))
                .unwrap_err()
                .exit_code(),
            0
        );
    }
}
