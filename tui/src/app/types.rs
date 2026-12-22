//! Modes, dialogs and small shared types of the TUI.

use std::path::{Path, PathBuf};

use session_core::ids::SessionId;
use session_core::model::ScopeRoot;

use super::grouping::{Grouping, MachineKey, Section};
use super::path_complete::DirSuggestion;
use super::text_input::TextInput;
use crate::help::{ModalState, ModalTab};
use crate::updater::InstallMethod;

/// What the event loop should do after handling input.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AppResult {
    Continue,
    Exit,
    /// Quit and let the shell wrapper `cd` into this directory.
    SwitchDirectory(String),
}

/// Keyboard target when no dialog is open: Rakumux, the selected session,
/// or the independent terminal panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Focus {
    /// Rakumux mode: keys drive Rakumux (the list or tab bar); the
    /// detail pane observes the selected session.
    #[default]
    List,
    /// Session mode: keys go to the selected session, which this client
    /// controls, except the Rakumux key.
    Session,
    /// Keys go to the independent shell underneath the main detail pane.
    Terminal,
}

/// One launch at a time. A Sprite is never the default for the next session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Destination {
    Local,
    Peer(usize),
    Sprite,
}

#[derive(Debug, Clone)]
pub struct NewSessionDialog {
    pub destination: Destination,
    /// Snapshot the rows so a connection change cannot retarget a click or Enter.
    pub peers: Vec<MachineKey>,
    pub folder: ScopeRoot,
    pub cwd: Option<PathBuf>,
}

impl NewSessionDialog {
    pub fn choices(&self) -> impl Iterator<Item = Destination> {
        std::iter::once(Destination::Local)
            .chain((0..self.peers.len()).map(Destination::Peer))
            .chain(std::iter::once(Destination::Sprite))
    }

    pub fn selected_index(&self) -> usize {
        match self.destination {
            Destination::Local => 0,
            Destination::Peer(index) => index + 1,
            Destination::Sprite => self.peers.len() + 1,
        }
    }

    pub fn step(&mut self, delta: isize, wrap: bool) {
        let len = self.peers.len() as isize + 2;
        let next = self.selected_index() as isize + delta;
        let index = if wrap {
            next.rem_euclid(len)
        } else {
            next.clamp(0, len - 1)
        };
        if let Some(choice) = self.choices().nth(index as usize) {
            self.destination = choice;
        }
    }
}

/// The Sprite dialog (`AppMode::Sprite`).
#[derive(Debug, Clone)]
pub struct SpriteDialog {
    pub folder: ScopeRoot,
    pub state: SpriteState,
}

#[derive(Debug, Clone)]
pub enum SpriteState {
    /// A Sprites token was found on this computer: use it?
    Found {
        token: String,
        source: &'static str,
    },
    /// No token: where to get one, and the field to paste it in.
    Paste {
        input: TextInput,
        error: Option<String>,
    },
    /// Setting up; the step it's at.
    Working {
        step: crate::sprites::Step,
    },
    Failed {
        message: String,
    },
    /// Set up: what's there and what's left to do in its first session.
    Ready {
        sprite: String,
        /// The programs the card names that it has.
        tools: Vec<String>,
        feed: crate::sprites::FeedSetUp,
    },
    Profile(Box<super::profiles::Wizard>),
    Project(Box<super::project::Review>),
    Target(super::sprite::Targets),
    RemoveTask(crate::sprites::tasks::Task),
    Preparing(&'static str),
    Changes(Box<super::sprite::Changes>),
    Problem(String),
}

#[derive(Debug, Clone)]
pub struct RenameDialog {
    pub session_id: SessionId,
    pub current_name: String,
    pub input: TextInput,
    pub error_message: Option<String>,
    /// The rename request is in flight.
    pub busy: bool,
}

/// Writing back to a feed entry, or to the session of a prompt still waiting
/// for its answer (`r` in the Feed): typed into the session on its machine
/// once its agent can take it.
#[derive(Debug, Clone)]
pub struct FeedReplyDialog {
    pub to: super::feed::ReplyTo,
    /// Where it goes: the entry's session and machine (`None`: this one).
    pub session_name: String,
    pub machine: Option<String>,
    /// The start of what's answered.
    pub answering: String,
    pub input: TextInput,
    pub error_message: Option<String>,
    /// The reply is being stored.
    pub busy: bool,
    /// The id and text of the last send: sending the same text again (after
    /// a time-out, say, when rakumux.com may have stored it all the same)
    /// reuses the id, so it's stored and typed in once.
    pub sent: Option<(String, String)>,
}

/// Actions that need a yes/no confirmation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfirmAction {
    /// Reload only this UI, leaving the daemon and sessions running.
    RestartUi,
    /// Terminate, then move it to the session history.
    DeleteSession { id: SessionId, name: String },
    /// Terminate the process; the record stays (Exited, restartable).
    CloseSession { id: SessionId, name: String },
}

#[derive(Debug, Clone)]
pub struct ConfirmDialog {
    pub title: String,
    pub message: String,
    pub action: ConfirmAction,
}

/// What the Folders modal is doing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PickerStage {
    /// Typing a filter or a folder path and moving through the rows.
    Browse,
    /// Enter on "+ Create folder": asking before creating this folder.
    Creating(PathBuf),
}

/// A folder typed in the Folders modal that the daemon doesn't know yet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NewFolder {
    /// An existing folder (canonical).
    Existing(PathBuf),
    /// A folder to create: its parent exists (canonical parent + name).
    Create(PathBuf),
}

impl NewFolder {
    pub fn path(&self) -> &Path {
        match self {
            NewFolder::Existing(path) | NewFolder::Create(path) => path,
        }
    }
}

/// One row of the Folders modal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PickerRow {
    /// All folders: no filter.
    All,
    /// A folder: the filter can show it.
    Folder(ScopeRoot),
    /// Add the typed folder (creating it if needed), then show it.
    Add(NewFolder),
    /// A folder that completes the typed path: Tab puts it in, Enter adds
    /// it (or shows it when the daemon knows it already).
    Suggestion(DirSuggestion),
}

/// The Folders modal (Enter on the folder filter, `P`, a click on it): All
/// folders, then the folders that have sessions (and those in the filter),
/// narrowed by what's typed; a typed folder path can be added. Enter shows
/// the folder under the cursor alone, All folders clears the filter, and
/// once ticks were changed (Tab, Space) Enter shows the ticked folders.
#[derive(Debug, Clone)]
pub struct FolderPicker {
    /// What's typed: a filter, or a folder path (`/`, `~`, `.`, or with a
    /// `/` in it).
    pub query: TextInput,
    /// The rows for the query, top to bottom: for a path, the typed folder
    /// (to add, or the folder it already is), the folders completing it,
    /// then the listed folders inside it; otherwise All folders and the
    /// matching folders.
    pub rows: Vec<PickerRow>,
    /// The first row is the typed folder.
    pub typed_folder: bool,
    /// Why the typed folder can't be added, when it looks like a path.
    pub folder_note: Option<String>,
    /// What Tab puts in when no suggestion is chosen: the typed path
    /// completed as far as the matching folders agree.
    pub completion: Option<String>,
    /// Matching folders not listed.
    pub more_folders: usize,
    /// Ticked folders, in the order they were ticked; none means All
    /// folders. At first the filter's.
    pub checked: Vec<ScopeRoot>,
    /// Ticks were changed with Tab or Space: Enter shows the ticked
    /// folders (and the one under the cursor).
    pub ticks_changed: bool,
    /// Row under the cursor.
    pub cursor: usize,
    pub stage: PickerStage,
    pub error: Option<String>,
    /// An add request is in flight.
    pub busy: bool,
}

impl FolderPicker {
    /// A modal ticked like `filter`, with nothing typed yet.
    pub fn new(filter: Vec<ScopeRoot>) -> Self {
        Self {
            query: TextInput::default(),
            rows: Vec::new(),
            typed_folder: false,
            folder_note: None,
            completion: None,
            more_folders: 0,
            checked: filter,
            ticks_changed: false,
            cursor: 0,
            stage: PickerStage::Browse,
            error: None,
            busy: false,
        }
    }

    /// The row under the cursor.
    pub fn current_row(&self) -> Option<&PickerRow> {
        self.rows.get(self.cursor)
    }

    /// Whether the row shows a tick: All folders when nothing else is
    /// ticked, a folder when it's ticked.
    pub fn is_ticked(&self, row: &PickerRow) -> bool {
        match row {
            PickerRow::All => self.checked.is_empty(),
            PickerRow::Folder(folder) => self.checked.contains(folder),
            PickerRow::Add(_) | PickerRow::Suggestion(_) => false,
        }
    }

    /// The folders Enter on `folder` shows: it alone, or once ticks were
    /// changed the ticked folders and it.
    pub fn folders_for(&self, folder: &ScopeRoot) -> Vec<ScopeRoot> {
        if !self.ticks_changed {
            return vec![folder.clone()];
        }
        let mut folders = self.checked.clone();
        if !folders.contains(folder) {
            folders.push(folder.clone());
        }
        folders
    }

    /// Whether any suggestion rows are listed.
    pub fn has_suggestions(&self) -> bool {
        self.rows
            .iter()
            .any(|row| matches!(row, PickerRow::Suggestion(_)))
    }
}

/// One row of the App or Status modal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SectionRow {
    /// All apps (statuses): no filter.
    All,
    /// An app or a status the filter can show.
    Section(Section),
}

/// The App or Status modal (Enter on the tabs with that tab active, a
/// click on the active tab, Enter on one of its headers): All apps (All
/// statuses), then each app (status), narrowed by what's typed. Enter shows
/// the one under the cursor alone, All clears the filter, and once ticks
/// were changed (Tab, Space) Enter shows the ticked ones.
#[derive(Debug, Clone)]
pub struct SectionPicker {
    /// `Grouping::App` or `Grouping::Status` (never Folders).
    pub grouping: Grouping,
    /// What's typed: narrows the rows by name.
    pub query: TextInput,
    /// The rows for the query, top to bottom: All (while it matches), then
    /// the matching apps or statuses.
    pub rows: Vec<SectionRow>,
    /// Ticked apps or statuses, in the order they were ticked; none means
    /// all. At first the filter's.
    pub checked: Vec<Section>,
    /// Ticks were changed with Tab or Space: Enter shows the ticked ones
    /// (and the one under the cursor).
    pub ticks_changed: bool,
    /// Row under the cursor.
    pub cursor: usize,
}

impl SectionPicker {
    /// A modal for `grouping`, ticked like `filter`, with nothing typed yet.
    pub fn new(grouping: Grouping, filter: Vec<Section>) -> Self {
        Self {
            grouping,
            query: TextInput::default(),
            rows: Vec::new(),
            checked: filter,
            ticks_changed: false,
            cursor: 0,
        }
    }

    /// The row under the cursor.
    pub fn current_row(&self) -> Option<&SectionRow> {
        self.rows.get(self.cursor)
    }

    /// Whether the row shows a tick: All when nothing else is ticked, an
    /// app or a status when it's ticked.
    pub fn is_ticked(&self, row: &SectionRow) -> bool {
        match row {
            SectionRow::All => self.checked.is_empty(),
            SectionRow::Section(section) => self.checked.contains(section),
        }
    }

    /// What Enter on `section` shows: it alone, or once ticks were changed
    /// the ticked ones and it.
    pub fn sections_for(&self, section: &Section) -> Vec<Section> {
        if !self.ticks_changed {
            return vec![section.clone()];
        }
        let mut sections = self.checked.clone();
        if !sections.contains(section) {
            sections.push(section.clone());
        }
        sections
    }
}

/// The session history modal (Settings → Session history, `H`): deleted
/// sessions, most recently deleted first, narrowed by what's typed; Enter
/// brings the one under the cursor back and goes into it.
#[derive(Debug, Clone, Default)]
pub struct HistoryPicker {
    /// What's typed: narrows the rows by name, folder, agent or branch.
    pub query: TextInput,
    /// Every deleted session the daemon gave, most recently deleted first.
    pub sessions: Vec<session_core::model::DeletedSession>,
    /// The sessions shown for the query (indices into `sessions`).
    pub rows: Vec<usize>,
    /// Row under the cursor.
    pub cursor: usize,
    /// The history is being read.
    pub loading: bool,
    /// Reading it failed.
    pub error: Option<String>,
}

impl HistoryPicker {
    /// The deleted session under the cursor.
    pub fn current(&self) -> Option<&session_core::model::DeletedSession> {
        self.rows
            .get(self.cursor)
            .and_then(|index| self.sessions.get(*index))
    }
}

/// Shown when the running daemon speaks another protocol version.
#[derive(Debug, Clone)]
pub struct DaemonRestartDialog {
    /// Version from the daemon's registration file, when readable.
    pub daemon_version: Option<String>,
    /// The daemon restarts in place (`daemon.restart`): sessions keep
    /// running.
    pub in_place: bool,
    pub detail: String,
    /// What this Rakumux shows that the running (older, compatible)
    /// daemon can't, e.g. "git branches and worktrees"; empty when the
    /// daemon speaks another protocol.
    pub missing: Vec<String>,
    pub restarting: bool,
    pub error: Option<String>,
    /// Asked for (`S`, Settings) rather than offered: nothing is missing,
    /// and declining just closes it.
    pub requested: bool,
}

/// How this TUI just restarted the server (the next connection says so).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServerRestart {
    /// In place: the sessions kept running.
    InPlace,
    /// Stopped and started anew: the running sessions ended.
    Replaced,
}

/// The settings listed in Settings, before the actions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsItem {
    Layout,
    /// Plain, emoji or Nerd Font marks for folders and branches.
    Icons,
    /// A tip in the footer, one a day.
    Tips,
    /// Option/Alt+↑/↓ also switch sessions inside a session.
    CycleInSessions,
    /// New releases install by themselves; the UI reloads once idle.
    AutoUpdate,
    /// Install a new release and restart only this UI.
    Update,
    /// Reload this UI with the latest build (`R`).
    RestartUi,
    /// Restart the server in place with this build (`S`).
    RestartServer,
    /// Independent shell below or beside the main detail pane.
    TerminalPanel,
    /// Where `T` opens it: below or beside the session.
    TerminalPlacement,
    /// The workspace shown, and the workspaces modal.
    Workspace,
    /// rtop: what this machine, Rakumux and every session's processes use
    /// now, in the drawer.
    Rtop,
    /// Deleted sessions, to bring one back.
    SessionHistory,
    /// Sign in to the Rakumux account (AI session titles, the agent feed).
    Account,
    /// The devices that sign what rakumux.com asks of this machine.
    Devices,
    Profiles,
    TaskSprites,
    /// Opt-in anonymous usage statistics (`usage-stats.json`).
    UsageStats,
}

impl SettingsItem {
    /// In Settings' order: signing in first, then the rest.
    pub const ALL: [SettingsItem; 18] = [
        SettingsItem::Account,
        SettingsItem::Devices,
        SettingsItem::Profiles,
        SettingsItem::TaskSprites,
        SettingsItem::Layout,
        SettingsItem::Icons,
        SettingsItem::Tips,
        SettingsItem::CycleInSessions,
        SettingsItem::AutoUpdate,
        SettingsItem::UsageStats,
        SettingsItem::Update,
        SettingsItem::RestartUi,
        SettingsItem::RestartServer,
        SettingsItem::Workspace,
        SettingsItem::Rtop,
        SettingsItem::SessionHistory,
        SettingsItem::TerminalPanel,
        SettingsItem::TerminalPlacement,
    ];

    /// The heading Settings lists it under.
    pub fn section(self) -> &'static str {
        match self {
            SettingsItem::Layout | SettingsItem::Icons | SettingsItem::Tips => "Appearance",
            SettingsItem::CycleInSessions => "Keyboard",
            SettingsItem::AutoUpdate
            | SettingsItem::UsageStats
            | SettingsItem::Update
            | SettingsItem::RestartUi
            | SettingsItem::RestartServer
            | SettingsItem::Workspace
            | SettingsItem::Rtop
            | SettingsItem::SessionHistory
            | SettingsItem::TerminalPanel
            | SettingsItem::TerminalPlacement => "App",
            SettingsItem::Account | SettingsItem::Devices => "Account",
            SettingsItem::Profiles | SettingsItem::TaskSprites => "Development",
        }
    }

    /// Its row in Settings.
    #[cfg(test)]
    pub fn index(self) -> usize {
        Self::ALL.iter().position(|item| *item == self).unwrap_or(0)
    }
}

#[derive(Debug, Clone, Default)]
pub struct UpgradeDialog {
    pub current_version: String,
    pub latest_version: Option<String>,
    pub install_method: Option<InstallMethod>,
    pub checking: bool,
    pub installing: bool,
    pub update_available: bool,
    pub error_message: Option<String>,
    pub info_message: Option<String>,
    pub selection: usize,
    /// What's new in `latest_version` (its release notes, Markdown), once read.
    pub notes: Option<String>,
    /// Opened by itself for a newer release (the update modal), not by `U`:
    /// `Later` (or Esc) isn't asked again for that version.
    pub prompted: bool,
    /// `latest_version` is installed already (automatic updates): the
    /// choice is restarting into it now or later.
    pub installed: bool,
}

#[derive(Debug, Clone)]
pub enum UpgradeMessage {
    /// What's new in `version`, read for the dialog.
    Notes {
        version: String,
        notes: Option<String>,
    },
    CheckError(String),
    CheckNoUpdate,
    CheckAvailable {
        latest_version: String,
        method: InstallMethod,
    },
    InstallSuccess {
        launcher: Option<std::path::PathBuf>,
    },
    InstallError(String),
}

/// The automatic update's background work, done (`app/auto_update.rs`).
#[derive(Debug, Clone)]
pub enum AutoUpdateMessage {
    /// The daily check: a newer release and how this app installs it, or
    /// none; an error when the check couldn't be made (offline).
    Checked(Result<Option<(String, InstallMethod)>, String>),
    /// Installing `version` without asking: the launcher to reload through.
    Installed {
        version: String,
        result: Result<Option<std::path::PathBuf>, InstallFailure>,
    },
}

/// Why an automatic install didn't happen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstallFailure {
    /// Another window installs it now (the installation's lock is held).
    Busy,
    /// It failed; the installation is as it was.
    Failed(String),
}

#[derive(Debug, Clone)]
pub struct AuthMenu {
    pub items: Vec<&'static str>,
    pub selected: usize,
}

#[derive(Debug, Clone)]
pub struct AuthEmailDialog {
    pub input: TextInput,
    pub error_message: Option<String>,
}

#[derive(Debug, Clone)]
pub struct AuthCodeDialog {
    pub input: TextInput,
    pub error_message: Option<String>,
}

/// The paired devices dialog.
#[derive(Debug, Clone)]
pub struct DevicesDialog {
    pub state: DevicesState,
    /// The devices paired here, as last read.
    pub devices: Vec<rakumux_sensagent::feed::DeviceView>,
    pub selected: usize,
    /// `d` was pressed once on the selected device: a second forgets it.
    pub removing: bool,
}

/// Where the paired devices dialog is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DevicesState {
    /// Reading the devices.
    Loading,
    /// The devices listed.
    List,
    /// Asking the service for a code.
    Starting,
    /// A pairing: its code, then the device to confirm, then how it ended.
    Pairing(rakumux_sensagent::feed::PairingView),
    Failed(String),
}

impl DevicesDialog {
    /// Waiting for the account service (a spinner shows).
    pub fn busy(&self) -> bool {
        matches!(self.state, DevicesState::Loading | DevicesState::Starting)
    }

    /// A pairing that still waits for a device or the user's answer.
    pub fn pairing_live(&self) -> bool {
        use rakumux_sensagent::signing::pairing::PairingState as Signer;
        matches!(
            &self.state,
            DevicesState::Pairing(view)
                if matches!(view.state, Signer::Open | Signer::Proposed { .. })
        )
    }
}

/// The pairing dialog: what the phone app needs to connect (QR code, URL,
/// token), and turning phone access on or off.
#[derive(Debug, Clone)]
pub struct PairingDialog {
    pub state: PairingState,
}

impl PairingDialog {
    pub fn loading(turning_on: bool) -> Self {
        Self {
            state: PairingState::Loading { turning_on },
        }
    }

    /// Waiting for the server (a spinner shows).
    pub fn busy(&self) -> bool {
        matches!(
            self.state,
            PairingState::Loading { .. } | PairingState::TurningOff
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PairingState {
    /// Turning phone access on, or reading how to pair.
    Loading {
        turning_on: bool,
    },
    /// Phone access is on: pair with this (no URLs: nothing to listen on).
    Ready(crate::remote_access::Pairing),
    /// Phone access is off (turned off elsewhere meanwhile).
    Off,
    TurningOff,
    Failed(String),
}

/// The account dialog: signing in to the Rakumux account (a code approved
/// in any browser), who is signed in, and signing out.
#[derive(Debug, Clone)]
pub struct AccountDialog {
    pub state: AccountDialogState,
}

impl AccountDialog {
    /// Waiting for the account service (a spinner shows).
    pub fn busy(&self) -> bool {
        matches!(
            self.state,
            AccountDialogState::Loading
                | AccountDialogState::Starting
                | AccountDialogState::SigningOut
        )
    }

    /// A sign-in is under way (its status is polled).
    pub fn signing_in(&self) -> bool {
        matches!(
            self.state,
            AccountDialogState::Starting | AccountDialogState::Waiting(_)
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AccountDialogState {
    /// Asking the service who is signed in.
    Loading,
    SignedOut,
    /// Asking for a sign-in code.
    Starting,
    /// Waiting for the code to be approved: a `SignInView::Waiting`.
    Waiting(rakumux_sensagent::owner::protocol::SignInView),
    SignedIn(crate::account::Account),
    SigningOut,
    Failed(String),
}

/// Who is signed in, as far as this window knows.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum AccountStatus {
    /// Not checked yet.
    #[default]
    Unknown,
    SignedOut,
    SignedIn(crate::account::Account),
}

/// Where the welcome tour is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WelcomeState {
    /// The card shown, from 0.
    pub card: usize,
    /// The "Don't show this on startup" box (on every card).
    pub dont_show: bool,
}

/// Modal state. `Normal` routes keys by [`Focus`].
#[derive(Debug, Clone)]
pub enum AppMode {
    Normal,
    /// Settings → Paired devices: the devices that sign what rakumux.com
    /// asks of this machine, and pairing one.
    Devices(DevicesDialog),
    NewSession(NewSessionDialog),
    /// Setting up your Sprite for a new session.
    Sprite(SpriteDialog),
    /// The Folders modal: the folder filter.
    Folders(FolderPicker),
    /// The App or Status modal: that tab's filter.
    Sections(SectionPicker),
    /// The session history: deleted sessions to bring back.
    History(HistoryPicker),
    /// The workspaces menu (`w`, `W`).
    Workspaces(super::workspaces::WorkspacePicker),
    Renaming(RenameDialog),
    /// A new heartbeat (Heartbeats' `n` and `+ New heartbeat`).
    NewHeartbeat(super::heartbeat_form::HeartbeatForm),
    /// Writing back to a feed entry.
    FeedReply(FeedReplyDialog),
    Confirm(ConfirmDialog),
    DaemonRestart(DaemonRestartDialog),
    /// The Settings modal (one page: settings, then actions) or the Help
    /// modal (the docs tabs); the tab says which.
    Modal {
        state: ModalState,
        /// Opened from a session (with the prefix) rather than the list.
        in_session: bool,
    },
    Upgrade(UpgradeDialog),
    /// A footer link's dialog: Upgrade to Pro, or Rakumux on GitHub.
    Link(super::links::LinkDialog),
    /// The welcome tour (first start, or `t` in Help).
    Welcome(WelcomeState),
    /// "Use Rakumux from your phone?": offered once, when Tailscale runs
    /// here and phone access was never set up.
    PhoneOffer,
    /// "Share anonymous usage statistics to help improve Rakumux?": asked once.
    UsageOffer,
    /// The pairing dialog (the offer).
    Pairing(PairingDialog),
    /// The account dialog (Settings → Account).
    Account(AccountDialog),
    Auth(AuthMenu),
    AuthEmail(AuthEmailDialog),
    AuthCode(AuthCodeDialog),
}

impl AppMode {
    /// The Settings or Help modal (whichever has `tab`) opened on `tab`;
    /// `settings` are the settings' search text, in order.
    pub fn modal(tab: ModalTab, in_session: bool, settings: Vec<String>) -> Self {
        AppMode::Modal {
            state: ModalState::new(tab, settings),
            in_session,
        }
    }
}
