//! Allow-listed usage statistics events and bounded in-memory queue.
//!
//! Every event property is constructed from a closed enum, a bounded integer,
//! or a version string. Never terminal output, prompts, commands, session
//! names, folder names, file paths, hostnames, or API keys.

use std::collections::{BTreeMap, VecDeque};

use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use session_core::model::SessionView;

use crate::app::grouping::AppKey;
use crate::help::KeyAction;
use crate::layout::{self, SessionLayout};
use crate::updater::InstallMethod;

use super::screen::Screen;

/// Maximum events retained in memory; oldest events are dropped when full.
pub const MAX_QUEUE_LEN: usize = 500;
/// Maximum events sent in a single PostHog `/batch/` request.
pub const MAX_BATCH_EVENTS: usize = 100;
/// Events older than this are dropped before sending.
pub const MAX_EVENT_AGE_DAYS: i64 = 7;

pub const PRODUCT_NAME: &str = "rakumux";
pub const SURFACE_NAME: &str = "tui";

/// Allow-listed CLI subcommand names accepted in `cli_daily` counts.
pub const ALLOWED_CLI_COMMANDS: &[&str] = &[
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
    "workspace",
    "folders",
    "daemon",
    "remote",
    "machine",
    "sprite",
    "account",
    "devices",
    "session",
    "usage-stats",
];

/// Terminal width classification for `app_started`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WidthClass {
    Phone,
    Narrow,
    Wide,
}

impl WidthClass {
    pub fn from_cols(cols: u16) -> Self {
        if cols < layout::PHONE_BELOW {
            Self::Phone
        } else if cols < layout::SINGLE_PANE_BELOW {
            Self::Narrow
        } else {
            Self::Wide
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Phone => "phone",
            Self::Narrow => "narrow",
            Self::Wide => "wide",
        }
    }
}

/// How a named `KeyAction` was invoked (`action_used.via`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActionVia {
    Key,
    Click,
    Settings,
}

impl ActionVia {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Key => "key",
            Self::Click => "click",
            Self::Settings => "settings",
        }
    }
}

/// Closed allow-list of agent buckets for `active_day`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum AgentKindBucket {
    Claude,
    Codex,
    Opencode,
    Pi,
    Other,
    Shell,
}

impl AgentKindBucket {
    pub const ALL: [AgentKindBucket; 6] = [
        AgentKindBucket::Claude,
        AgentKindBucket::Codex,
        AgentKindBucket::Opencode,
        AgentKindBucket::Pi,
        AgentKindBucket::Other,
        AgentKindBucket::Shell,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
            Self::Opencode => "opencode",
            Self::Pi => "pi",
            Self::Other => "other",
            Self::Shell => "shell",
        }
    }

    /// Classify a session strictly into one of the six allow-listed buckets.
    /// Never retains arbitrary binary or process names.
    pub fn from_session(session: &SessionView) -> Self {
        if let Some(agent) = session
            .agent
            .as_ref()
            .map(|a| a.kind.trim().to_ascii_lowercase())
            .filter(|k| !k.is_empty())
        {
            return match agent.as_str() {
                "claude" | "claude-code" => Self::Claude,
                "codex" => Self::Codex,
                "opencode" => Self::Opencode,
                "pi" => Self::Pi,
                _ => Self::Other,
            };
        }
        match AppKey::of(session).as_str() {
            "shell" => Self::Shell,
            "claude" | "claude-code" => Self::Claude,
            "codex" => Self::Codex,
            "opencode" => Self::Opencode,
            "pi" => Self::Pi,
            _ => Self::Other,
        }
    }
}

/// Allow-listed product features for once-per-day `feature_used` events.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Feature {
    Tabs,
    TerminalPanel,
    PhoneAccess,
    FolderFilter,
    AppTab,
    StatusTab,
    WorkspaceTab,
    PinnedTab,
    Inbox,
    Heartbeats,
    Rtop,
    Workspaces,
    SessionHistory,
    AiNaming,
    Update,
    ServerRestart,
    Sprite,
    Devices,
}

impl Feature {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Tabs => "tabs",
            Self::TerminalPanel => "terminal_panel",
            Self::PhoneAccess => "phone_access",
            Self::FolderFilter => "folder_filter",
            Self::AppTab => "app_tab",
            Self::StatusTab => "status_tab",
            Self::WorkspaceTab => "workspace_tab",
            Self::PinnedTab => "pinned_tab",
            Self::Inbox => "inbox",
            Self::Heartbeats => "heartbeats",
            Self::Rtop => "rtop",
            Self::Workspaces => "workspaces",
            Self::SessionHistory => "session_history",
            Self::AiNaming => "ai_naming",
            Self::Update => "update",
            Self::ServerRestart => "server_restart",
            Self::Sprite => "sprite",
            Self::Devices => "devices",
        }
    }
}

/// Properties for `app_started`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppStartedProps {
    pub version: String,
    pub daemon_version: Option<String>,
    pub os: &'static str,
    pub arch: &'static str,
    pub install_method: InstallMethod,
    pub over_ssh: bool,
    pub width_class: WidthClass,
    pub first_run: bool,
}

/// Properties for `active_day`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveDayProps {
    pub live_sessions: u32,
    pub folders: u32,
    pub sessions_by_agent: BTreeMap<AgentKindBucket, u32>,
}

/// A single allow-listed usage event ready to be queued and sent to PostHog.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageEvent {
    pub event: String,
    pub timestamp: String,
    pub properties: BTreeMap<String, Value>,
}

impl UsageEvent {
    fn base_properties() -> BTreeMap<String, Value> {
        let mut props = BTreeMap::new();
        props.insert("product".into(), json!(PRODUCT_NAME));
        props.insert("surface".into(), json!(SURFACE_NAME));
        props
    }

    pub fn app_started(input: AppStartedProps, now: DateTime<Utc>) -> Self {
        let mut props = Self::base_properties();
        props.insert("version".into(), json!(input.version));
        if let Some(daemon_version) = input.daemon_version {
            props.insert("daemon_version".into(), json!(daemon_version));
        }
        props.insert("os".into(), json!(input.os));
        props.insert("arch".into(), json!(input.arch));
        props.insert(
            "install_method".into(),
            json!(input.install_method.as_str()),
        );
        props.insert("over_ssh".into(), json!(input.over_ssh));
        props.insert("width_class".into(), json!(input.width_class.as_str()));
        props.insert("first_run".into(), json!(input.first_run));
        Self {
            event: "app_started".into(),
            timestamp: now.to_rfc3339(),
            properties: props,
        }
    }

    pub fn active_day(input: ActiveDayProps, now: DateTime<Utc>) -> Self {
        let mut props = Self::base_properties();
        props.insert("live_sessions".into(), json!(input.live_sessions.min(1000)));
        props.insert("folders".into(), json!(input.folders.min(1000)));
        let mut agents = serde_json::Map::new();
        for bucket in AgentKindBucket::ALL {
            let count = input.sessions_by_agent.get(&bucket).copied().unwrap_or(0);
            agents.insert(bucket.as_str().to_string(), json!(count.min(1000)));
        }
        props.insert("sessions_by_agent".into(), Value::Object(agents));
        Self {
            event: "active_day".into(),
            timestamp: now.to_rfc3339(),
            properties: props,
        }
    }

    pub fn screen_viewed(screen: Screen, layout: SessionLayout, now: DateTime<Utc>) -> Self {
        let mut props = Self::base_properties();
        props.insert("screen".into(), json!(screen.as_str()));
        let layout_str = match layout {
            SessionLayout::Sidebar => "sidebar",
            SessionLayout::Tabs => "tabs",
        };
        props.insert("layout".into(), json!(layout_str));
        Self {
            event: "screen_viewed".into(),
            timestamp: now.to_rfc3339(),
            properties: props,
        }
    }

    pub fn action_used(action: KeyAction, via: ActionVia, now: DateTime<Utc>) -> Self {
        let mut props = Self::base_properties();
        props.insert("action".into(), json!(action.id()));
        props.insert("via".into(), json!(via.as_str()));
        Self {
            event: "action_used".into(),
            timestamp: now.to_rfc3339(),
            properties: props,
        }
    }

    pub fn feature_used(feature: Feature, now: DateTime<Utc>) -> Self {
        let mut props = Self::base_properties();
        props.insert("feature".into(), json!(feature.as_str()));
        Self {
            event: "feature_used".into(),
            timestamp: now.to_rfc3339(),
            properties: props,
        }
    }

    /// Build a `cli_daily` event from locally recorded subcommand counts.
    /// Drops any key not in [`ALLOWED_CLI_COMMANDS`].
    pub fn cli_daily(
        day: String,
        counts: &BTreeMap<String, u64>,
        now: DateTime<Utc>,
    ) -> Option<Self> {
        let mut filtered = serde_json::Map::new();
        for (cmd, count) in counts {
            if *count > 0 && ALLOWED_CLI_COMMANDS.contains(&cmd.as_str()) {
                filtered.insert(cmd.clone(), json!((*count).min(100_000)));
            }
        }
        if filtered.is_empty() {
            return None;
        }
        let mut props = Self::base_properties();
        props.insert("day".into(), json!(day));
        props.insert("counts".into(), Value::Object(filtered));
        Some(Self {
            event: "cli_daily".into(),
            timestamp: now.to_rfc3339(),
            properties: props,
        })
    }

    /// Whether this event is still within [`MAX_EVENT_AGE_DAYS`] of `now`.
    pub fn is_fresh(&self, now: DateTime<Utc>) -> bool {
        let Ok(ts) = DateTime::parse_from_rfc3339(&self.timestamp) else {
            return false;
        };
        let age = now.signed_duration_since(ts.with_timezone(&Utc));
        age <= Duration::days(MAX_EVENT_AGE_DAYS)
    }
}

/// Bounded in-memory FIFO event queue (max [`MAX_QUEUE_LEN`], drops oldest).
#[derive(Debug, Default, Clone)]
pub struct Queue {
    events: VecDeque<UsageEvent>,
}

impl Queue {
    pub fn push(&mut self, event: UsageEvent) {
        while self.events.len() >= MAX_QUEUE_LEN {
            self.events.pop_front();
        }
        self.events.push_back(event);
    }

    pub fn extend(&mut self, events: impl IntoIterator<Item = UsageEvent>) {
        for event in events {
            self.push(event);
        }
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.events.len()
    }

    pub fn is_empty(&self) -> bool {
        self.events.is_empty()
    }

    pub fn clear(&mut self) {
        self.events.clear();
    }

    /// Drop events older than [`MAX_EVENT_AGE_DAYS`].
    pub fn prune_expired(&mut self, now: DateTime<Utc>) {
        self.events.retain(|event| event.is_fresh(now));
    }

    /// Drain up to `max` fresh events for sending.
    pub fn drain_batch(&mut self, max: usize, now: DateTime<Utc>) -> Vec<UsageEvent> {
        self.prune_expired(now);
        let take = self.events.len().min(max);
        self.events.drain(..take).collect()
    }

    pub fn snapshot(&self) -> Vec<UsageEvent> {
        self.events.iter().cloned().collect()
    }
}
