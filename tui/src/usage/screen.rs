//! Pure screen derivation from `App` state for `screen_viewed` events.
//!
//! Instead of instrumenting every mode/focus mutation across the codebase,
//! [`derive_screen`] maps the current `AppMode`, `Focus`, `SessionLayout`,
//! active panel, and list `Grouping` to a fixed `snake_case` screen identifier.

use crate::app::drawer::Panel;
use crate::app::grouping::Grouping;
use crate::app::types::{AppMode, ConfirmAction, Focus};
use crate::app::App;
use crate::help::ModalTab;
use crate::layout::SessionLayout;

/// Fixed allow-listed screen identifiers (`snake_case`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Screen {
    ListStatus,
    ListWorkspaces,
    ListAgent,
    ListMachines,
    ListFolders,
    Tabs,
    Session,
    TerminalPanel,
    Inbox,
    Heartbeats,
    Rtop,
    FoldersModal,
    AgentModal,
    MachinesModal,
    StatusModal,
    HistoryModal,
    WorkspacesModal,
    RenameDialog,
    HeartbeatForm,
    FeedReplyDialog,
    ConfirmRestartUi,
    ConfirmDeleteSession,
    ConfirmCloseSession,
    DaemonRestartDialog,
    Settings,
    HelpOverview,
    HelpSessions,
    HelpLayouts,
    HelpAgentsCli,
    HelpLicense,
    UpgradeDialog,
    LinkDialog,
    Welcome,
    PhoneOffer,
    UsageOffer,
    PairingDialog,
    AccountDialog,
    DevicesDialog,
    NewSessionDialog,
    SpriteDialog,
}

impl Screen {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ListStatus => "list_status",
            Self::ListWorkspaces => "list_workspaces",
            Self::ListAgent => "list_agent",
            Self::ListMachines => "list_machines",
            Self::ListFolders => "list_folders",
            Self::Tabs => "tabs",
            Self::Session => "session",
            Self::TerminalPanel => "terminal_panel",
            Self::Inbox => "inbox",
            Self::Heartbeats => "heartbeats",
            Self::Rtop => "rtop",
            Self::FoldersModal => "folders_modal",
            Self::AgentModal => "agent_modal",
            Self::MachinesModal => "machines_modal",
            Self::StatusModal => "status_modal",
            Self::HistoryModal => "history_modal",
            Self::WorkspacesModal => "workspaces_modal",
            Self::RenameDialog => "rename_dialog",
            Self::HeartbeatForm => "heartbeat_form",
            Self::FeedReplyDialog => "feed_reply_dialog",
            Self::ConfirmRestartUi => "confirm_restart_ui",
            Self::ConfirmDeleteSession => "confirm_delete_session",
            Self::ConfirmCloseSession => "confirm_close_session",
            Self::DaemonRestartDialog => "daemon_restart_dialog",
            Self::Settings => "settings",
            Self::HelpOverview => "help_overview",
            Self::HelpSessions => "help_sessions",
            Self::HelpLayouts => "help_layouts",
            Self::HelpAgentsCli => "help_agents_cli",
            Self::HelpLicense => "help_license",
            Self::UpgradeDialog => "upgrade_dialog",
            Self::LinkDialog => "link_dialog",
            Self::Welcome => "welcome",
            Self::PhoneOffer => "phone_offer",
            Self::UsageOffer => "usage_offer",
            Self::PairingDialog => "pairing_dialog",
            Self::AccountDialog => "account_dialog",
            Self::DevicesDialog => "devices_dialog",
            Self::NewSessionDialog => "new_session_dialog",
            Self::SpriteDialog => "sprite_dialog",
        }
    }
}

/// Derive the current screen from `app`. Disabled `Auth*` modes map to `None`.
pub fn derive_screen(app: &App) -> Option<Screen> {
    match &app.mode {
        AppMode::Normal => match app.focus {
            Focus::Session => Some(Screen::Session),
            Focus::Terminal => Some(Screen::TerminalPanel),
            Focus::List => match app.keys_panel() {
                Some(Panel::Feed) => Some(Screen::Inbox),
                Some(Panel::Beats) => Some(Screen::Heartbeats),
                Some(Panel::Rtop) => Some(Screen::Rtop),
                None => match app.session_layout() {
                    SessionLayout::Tabs => Some(Screen::Tabs),
                    SessionLayout::Sidebar => Some(match app.list.grouping() {
                        Grouping::Status => Screen::ListStatus,
                        Grouping::Workspace => Screen::ListWorkspaces,
                        Grouping::App => Screen::ListAgent,
                        Grouping::Machine => Screen::ListMachines,
                        Grouping::Folder => Screen::ListFolders,
                    }),
                },
            },
        },
        AppMode::Folders(_) => Some(Screen::FoldersModal),
        AppMode::Sections(picker) => Some(match picker.grouping {
            Grouping::App => Screen::AgentModal,
            Grouping::Machine => Screen::MachinesModal,
            Grouping::Status => Screen::StatusModal,
            Grouping::Workspace => Screen::WorkspacesModal,
            Grouping::Folder => Screen::FoldersModal,
        }),
        AppMode::History(_) => Some(Screen::HistoryModal),
        AppMode::Workspaces(_) => Some(Screen::WorkspacesModal),
        AppMode::Renaming(_) => Some(Screen::RenameDialog),
        AppMode::NewHeartbeat(_) => Some(Screen::HeartbeatForm),
        AppMode::FeedReply(_) => Some(Screen::FeedReplyDialog),
        AppMode::Confirm(dialog) => Some(match dialog.action {
            ConfirmAction::RestartUi => Screen::ConfirmRestartUi,
            ConfirmAction::DeleteSession { .. } => Screen::ConfirmDeleteSession,
            ConfirmAction::CloseSession { .. } => Screen::ConfirmCloseSession,
        }),
        AppMode::DaemonRestart(_) => Some(Screen::DaemonRestartDialog),
        AppMode::Modal { state, .. } => Some(match state.tab {
            ModalTab::Settings => Screen::Settings,
            ModalTab::Overview => Screen::HelpOverview,
            ModalTab::Sessions => Screen::HelpSessions,
            ModalTab::Layouts => Screen::HelpLayouts,
            ModalTab::AgentsCli => Screen::HelpAgentsCli,
            ModalTab::License => Screen::HelpLicense,
        }),
        AppMode::Upgrade(_) => Some(Screen::UpgradeDialog),
        AppMode::Link(_) => Some(Screen::LinkDialog),
        AppMode::Welcome(_) => Some(Screen::Welcome),
        AppMode::PhoneOffer => Some(Screen::PhoneOffer),
        AppMode::UsageOffer => Some(Screen::UsageOffer),
        AppMode::Pairing(_) => Some(Screen::PairingDialog),
        AppMode::Account(_) => Some(Screen::AccountDialog),
        AppMode::Devices(_) => Some(Screen::DevicesDialog),
        AppMode::NewSession(_) => Some(Screen::NewSessionDialog),
        AppMode::Sprite(_) => Some(Screen::SpriteDialog),
        AppMode::Auth(_) | AppMode::AuthEmail(_) | AppMode::AuthCode(_) => None,
    }
}
