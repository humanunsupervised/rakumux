//! What the session list is grouped and filtered by: the tabs on its top
//! row. Workspaces (a section per workspace), Status (a section per state, as
//! the user reads it), Agent (a section per agent or program) and Machines
//! (one per host). Pins lead each machine on Machines and share a Pin section
//! on the other three tabs. One tab is active at a time: it decides the section
//! headers and the only filter that applies. Each tab keeps its own filter
//! while another one is active; none is saved.
//!
//! Everything here is derived from a `SessionView` alone; nothing draws.

use std::collections::HashMap;
use std::path::Path;

use session_core::activity::ActivityPhase;
use session_core::ids::{MachineId, WorkspaceId};
use session_core::model::{Lifecycle, ScopeRoot, SessionStatus, SessionView};

use super::session_list::PINNED_ORDER;
use super::workspaces::NO_WORKSPACE;

/// A tab of the list's top row: what the list is grouped and filtered by.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Grouping {
    /// A section per folder, its linked worktrees under it: no longer a tab,
    /// but the folders' order, which the session tab bar (Tabs) follows.
    Folder,
    /// A section per workspace: each named workspace, plus `No workspace` for
    /// unassigned sessions ([`WorkspaceKey`]).
    Workspace,
    /// A section per app (the Agent tab): the agent or program a session runs.
    App,
    /// A section per host while a peer is online.
    Machine,
    /// A section per status: what a session is doing; where the list
    /// starts.
    #[default]
    Status,
}

impl Grouping {
    /// Machines keeps pins with their hosts. Folders uses the folder's own order.
    pub fn has_pin_section(self) -> bool {
        matches!(self, Self::Workspace | Self::App | Self::Status)
    }

    /// Drawing, hit testing and the arrow keys all follow the same visible tabs.
    pub fn tabs(several: bool) -> &'static [Grouping] {
        const ALL: [Grouping; 4] = [
            Grouping::Workspace,
            Grouping::Status,
            Grouping::App,
            Grouping::Machine,
        ];
        if several {
            &ALL
        } else {
            &ALL[..3]
        }
    }

    /// The tab `delta` places along, stopping at either end.
    pub fn step(self, delta: isize, several: bool) -> Grouping {
        let tabs = Self::tabs(several);
        let index = tabs.iter().position(|g| *g == self).unwrap_or(0) as isize;
        tabs[(index + delta).clamp(0, tabs.len() as isize - 1) as usize]
    }

    /// What the tab says while it filters nothing.
    pub fn name(self) -> &'static str {
        match self {
            Grouping::Folder => "Folders",
            Grouping::Workspace => "Workspaces",
            Grouping::App => "Agent",
            Grouping::Machine => "Machines",
            Grouping::Status => "Status",
        }
    }

    /// What its sections are called: `3 apps`.
    pub fn plural(self) -> &'static str {
        match self {
            Grouping::Folder => "folders",
            Grouping::Workspace => "workspaces",
            Grouping::App => "agents",
            Grouping::Machine => "machines",
            Grouping::Status => "statuses",
        }
    }
}

/// The workspace a session belongs to, as the Workspaces tab groups it: its
/// workspace's name (`Some`), or unassigned (`None`, shown as `No workspace`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct WorkspaceKey(Option<String>);

impl WorkspaceKey {
    /// Unassigned: sessions in no workspace (`No workspace`).
    #[cfg(test)]
    pub const UNASSIGNED: WorkspaceKey = WorkspaceKey(None);

    /// The workspace `session` belongs to, looking up its id in `workspaces`.
    pub fn of(session: &SessionView, workspaces: &HashMap<WorkspaceId, String>) -> WorkspaceKey {
        let name = session
            .workspace
            .as_ref()
            .and_then(|id| workspaces.get(id))
            .map(|name| name.trim())
            .filter(|name| !name.is_empty())
            .map(str::to_owned);
        WorkspaceKey(name)
    }

    /// A named workspace.
    pub fn named(name: impl Into<String>) -> WorkspaceKey {
        WorkspaceKey(Some(name.into()))
    }

    /// The workspace's name, or `None` for unassigned sessions.
    pub fn name(&self) -> Option<&str> {
        self.0.as_deref()
    }

    /// Its display label: the workspace's name, or `No workspace`.
    pub fn label(&self) -> &str {
        self.0.as_deref().unwrap_or(NO_WORKSPACE)
    }
}

/// The linked git worktree a session works in when it isn't its folder's
/// own working tree (one inside the repo, like `worktrees/feature`, or one
/// elsewhere): that worktree's root. Under the Folders tab such sessions
/// go under a header for their worktree, inside their folder. Follows the
/// session's git context, so it moves with the agent.
pub fn linked_worktree(session: &SessionView) -> Option<&Path> {
    let git = session.git.as_ref()?;
    git.worktree.as_ref()?;
    (!session.scope.path().starts_with(&git.repo_root)).then_some(git.repo_root.as_path())
}

/// How a worktree's header names `root` inside `folder`: its path there
/// (`worktrees/feature`), or for one elsewhere its own directory's name.
pub fn worktree_label(folder: &ScopeRoot, root: &Path) -> String {
    match root.strip_prefix(folder.path()) {
        Ok(inside) if !inside.as_os_str().is_empty() => inside.display().to_string(),
        _ => root.file_name().map_or_else(
            || root.display().to_string(),
            |name| name.to_string_lossy().into_owned(),
        ),
    }
}

/// Programs the list shows as "shell", and the App tab groups as `shell`.
const SHELLS: &[&str] = &[
    "sh", "bash", "zsh", "fish", "dash", "ksh", "mksh", "tcsh", "csh", "nu", "xonsh", "elvish",
];

/// Whether `program` is a shell (`bash`, `zsh`, …).
pub fn is_shell(program: &str) -> bool {
    SHELLS.contains(&program)
}

/// The app a session runs, as the App tab groups it, in lowercase: the
/// agent the daemon detected or the session reported (`agent.kind`); else,
/// while it runs, the program in its foreground unless that's a shell; else
/// the program it was started with (`launch.argv`) unless that's a shell;
/// else `shell`. An ended session keeps its agent, so a dead Claude Code
/// session stays under `claude` (reviving it resumes the conversation).
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct AppKey(String);

impl AppKey {
    /// What a session that runs nothing else is grouped as.
    pub const SHELL: &'static str = "shell";

    /// The app `session` runs (see [`AppKey`]).
    pub fn of(session: &SessionView) -> AppKey {
        let agent = session
            .agent
            .as_ref()
            .map(|agent| agent.kind.trim())
            .filter(|kind| !kind.is_empty());
        let foreground = session
            .terminal
            .as_ref()
            .filter(|_| session.status == SessionStatus::Live)
            .and_then(|terminal| terminal.foreground_process.as_deref())
            .filter(|program| !program.is_empty() && !is_shell(program));
        let launched = session
            .launch
            .argv
            .as_ref()
            .and_then(|argv| argv.first())
            .map(|program| program.rsplit('/').next().unwrap_or(program))
            .filter(|program| !program.is_empty() && !is_shell(program));
        AppKey::new(agent.or(foreground).or(launched).unwrap_or(Self::SHELL))
    }

    /// The app called `name` (any case).
    pub fn new(name: &str) -> AppKey {
        AppKey(name.to_lowercase())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// What a session is doing as the user reads it: the Status tab's
/// sections, in the order they're shown (what wants the user first,
/// unread replies among it, then what's busy, then what's over, and ready
/// sessions last). Derived from a running session's
/// lifecycle, with the agent's activity phase telling a wait for the model
/// apart from other work; else its status.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum StatusGroup {
    /// `Blocked`: a question or a permission prompt.
    WaitingForYou,
    /// `Done`: a finished turn nobody has looked at (an unread reply).
    Unread,
    /// `Working`, running a tool included.
    Working,
    /// `Working`, waiting for the model's response.
    WaitingForResponse,
    /// Live with nothing to say (no agent, or one whose state can't be
    /// told): a shell or another program.
    Running,
    Exited,
    Dead,
    Unknown,
    /// Ready: `Idle`, nothing to do until the user says so (a reply that's
    /// been read). Listed by when each was last read, not in an order the
    /// user sets ([`StatusGroup::by_last_read`]).
    Ready,
}

impl StatusGroup {
    /// Every status, in display order.
    pub const ALL: [StatusGroup; 9] = [
        StatusGroup::WaitingForYou,
        StatusGroup::Unread,
        StatusGroup::Working,
        StatusGroup::WaitingForResponse,
        StatusGroup::Running,
        StatusGroup::Exited,
        StatusGroup::Dead,
        StatusGroup::Unknown,
        StatusGroup::Ready,
    ];

    /// The status `session` is in (see [`StatusGroup`]).
    pub fn of(session: &SessionView) -> StatusGroup {
        match session.status {
            SessionStatus::Live => {
                let phase = session.activity.as_ref().map(|activity| activity.phase);
                match session.lifecycle {
                    Lifecycle::Working if phase == Some(ActivityPhase::WaitingForResponse) => {
                        StatusGroup::WaitingForResponse
                    }
                    Lifecycle::Working => StatusGroup::Working,
                    Lifecycle::Blocked => StatusGroup::WaitingForYou,
                    Lifecycle::Done => StatusGroup::Unread,
                    Lifecycle::Idle => StatusGroup::Ready,
                    Lifecycle::Unknown | Lifecycle::None => StatusGroup::Running,
                }
            }
            SessionStatus::Exited => StatusGroup::Exited,
            SessionStatus::Dead => StatusGroup::Dead,
            SessionStatus::Unknown => StatusGroup::Unknown,
        }
    }

    /// Whether its sessions are listed by when each was last read
    /// (`last_active_at`, which going into a session sets), most recent
    /// first, instead of in an order the user sets: ready.
    pub fn by_last_read(self) -> bool {
        self == StatusGroup::Ready
    }

    /// How its order is saved (`sessions.section_order`): the name it had
    /// when orders were first saved, so renaming it keeps them.
    pub fn saved_name(self) -> &'static str {
        match self {
            StatusGroup::Unread => "done",
            StatusGroup::Ready => "idle",
            status => status.label(),
        }
    }

    /// The words the list uses for it.
    pub fn label(self) -> &'static str {
        match self {
            StatusGroup::WaitingForYou => "waiting for you",
            StatusGroup::Unread => "unread",
            StatusGroup::Working => "working",
            StatusGroup::WaitingForResponse => "waiting for response",
            StatusGroup::Ready => "ready",
            StatusGroup::Running => "running",
            StatusGroup::Exited => "exited",
            StatusGroup::Dead => "dead",
            StatusGroup::Unknown => "unknown",
        }
    }
}

/// Ready's sub-sections under Status, in order: by when each session was
/// last read, most recent first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ReadPeriod {
    /// Within the last hour.
    LastHour,
    /// Within the last 2 hours (and not the last hour).
    Last2Hours,
    /// Within the last 4 hours.
    Last4Hours,
    /// Within the last 8 hours.
    Last8Hours,
    /// Within the last 12 hours.
    Last12Hours,
    /// Within the last 24 hours.
    Last24Hours,
    /// Longer ago.
    Older,
}

impl ReadPeriod {
    /// The period, at `now`, of a session last read at `last_read` (both
    /// in seconds); a clock behind the read counts it as just now.
    pub fn of(now: i64, last_read: i64) -> ReadPeriod {
        const HOUR: i64 = 3_600;
        match now.saturating_sub(last_read) {
            age if age <= HOUR => ReadPeriod::LastHour,
            age if age <= 2 * HOUR => ReadPeriod::Last2Hours,
            age if age <= 4 * HOUR => ReadPeriod::Last4Hours,
            age if age <= 8 * HOUR => ReadPeriod::Last8Hours,
            age if age <= 12 * HOUR => ReadPeriod::Last12Hours,
            age if age <= 24 * HOUR => ReadPeriod::Last24Hours,
            _ => ReadPeriod::Older,
        }
    }

    /// The sub-section of `session` at `now` when it's ready, by its last
    /// read (`last_active_at`, which going in sets); `None` for any other
    /// status.
    pub fn of_done(now: i64, session: &SessionView) -> Option<ReadPeriod> {
        StatusGroup::of(session)
            .by_last_read()
            .then(|| ReadPeriod::of(now, session.last_active_at))
    }

    /// Its name in its header.
    pub fn label(self) -> &'static str {
        match self {
            ReadPeriod::LastHour => "last hour",
            ReadPeriod::Last2Hours => "last 2 hours",
            ReadPeriod::Last4Hours => "last 4 hours",
            ReadPeriod::Last8Hours => "last 8 hours",
            ReadPeriod::Last12Hours => "last 12 hours",
            ReadPeriod::Last24Hours => "last 24 hours",
            ReadPeriod::Older => "older",
        }
    }
}

/// Keep local sessions distinct even when a linked host has the same display name.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum MachineKey {
    Local,
    Remote { id: MachineId, name: String },
}

impl MachineKey {
    fn of(session: &SessionView) -> Self {
        match &session.machine {
            None => Self::Local,
            Some(machine) => Self::Remote {
                id: machine.id.clone(),
                name: machine.name.clone(),
            },
        }
    }

    pub fn label(&self) -> &str {
        match self {
            Self::Local => {
                static NAME: std::sync::OnceLock<String> = std::sync::OnceLock::new();
                NAME.get_or_init(rakumux_sensagent::feed::machine_name)
            }
            Self::Remote { name, .. } => name,
        }
    }
}

/// A header in the session list. Machines keep pins under their own host.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Section {
    /// Pinned sessions, shown at the top of every tab.
    Pin,
    Workspace(WorkspaceKey),
    App(AppKey),
    Machine(MachineKey),
    Status(StatusGroup),
}

impl Section {
    /// Whether its sessions are listed by when each was last read
    /// ([`StatusGroup::by_last_read`]), so they can't be moved.
    pub fn by_last_read(&self) -> bool {
        matches!(self, Section::Status(status) if status.by_last_read())
    }

    /// Pinned sessions lead their machine, before its status subgroups.
    pub fn subgroup(&self, session: &SessionView) -> Option<StatusGroup> {
        (self.has_status_subgroups() && !session.pinned).then(|| StatusGroup::of(session))
    }

    pub fn has_status_subgroups(&self) -> bool {
        matches!(
            self,
            Section::Workspace(_) | Section::App(_) | Section::Machine(_)
        )
    }

    /// How the order of its sessions is saved (`sessions.section_order`):
    /// `pinned`, `workspace:Launch`, `workspace:`, `app:claude`, `status:working`.
    pub fn key(&self) -> String {
        match self {
            Section::Pin => PINNED_ORDER.to_owned(),
            Section::Workspace(ws) => format!("workspace:{}", ws.name().unwrap_or("")),
            Section::App(app) => format!("app:{}", app.as_str()),
            Section::Machine(MachineKey::Local) => "machine:local".to_owned(),
            Section::Machine(MachineKey::Remote { id, .. }) => format!("machine:{id}"),
            Section::Status(status) => format!("status:{}", status.saved_name()),
        }
    }

    /// The underlying section `session` belongs to under `grouping` (ignoring
    /// whether it is pinned, so filters and modals keep working); `None` under
    /// Folders, whose sections are folders.
    pub fn of(
        grouping: Grouping,
        session: &SessionView,
        workspaces: &HashMap<WorkspaceId, String>,
    ) -> Option<Section> {
        match grouping {
            Grouping::Folder => None,
            Grouping::Workspace => Some(Section::Workspace(WorkspaceKey::of(session, workspaces))),
            Grouping::App => Some(Section::App(AppKey::of(session))),
            Grouping::Machine => Some(Section::Machine(MachineKey::of(session))),
            Grouping::Status => Some(Section::Status(StatusGroup::of(session))),
        }
    }

    /// The tab it belongs to; `None` for [`Section::Pin`], which appears at
    /// the top of every tab.
    pub fn grouping(&self) -> Option<Grouping> {
        match self {
            Section::Pin => None,
            Section::Workspace(_) => Some(Grouping::Workspace),
            Section::App(_) => Some(Grouping::App),
            Section::Machine(_) => Some(Grouping::Machine),
            Section::Status(_) => Some(Grouping::Status),
        }
    }

    /// Its name in the header, the modal and the tab: `Pin`, `Launch`,
    /// `No workspace`, `claude`, `working`.
    pub fn label(&self) -> &str {
        match self {
            Section::Pin => "Pin",
            Section::Workspace(ws) => ws.label(),
            Section::App(app) => app.as_str(),
            Section::Machine(machine) => machine.label(),
            Section::Status(status) => status.label(),
        }
    }
}

/// Put sections in display order, which activity never changes: `Pin` always
/// first; statuses in [`StatusGroup`]'s order; workspaces by name (ignoring
/// case) with `No workspace` last; apps that are agents (some session's
/// `agent.kind`) first, then other programs, then the shell, each by name.
pub fn sort_sections(sections: &mut [Section], sessions: &[SessionView]) {
    let is_agent = |app: &AppKey| {
        sessions.iter().any(|s| {
            s.agent
                .as_ref()
                .is_some_and(|agent| AppKey::new(agent.kind.trim()) == *app)
        })
    };
    let rank = |section: &Section| match section {
        Section::Pin => 0,
        Section::Workspace(ws) if ws.name().is_none() => 2,
        Section::Workspace(_) => 1,
        Section::App(app) if app.as_str() == AppKey::SHELL => 3,
        Section::App(app) if is_agent(app) => 1,
        Section::App(_) => 2,
        Section::Machine(MachineKey::Local) | Section::Status(_) => 1,
        Section::Machine(MachineKey::Remote { .. }) => 2,
    };
    // Sections of different kinds never share a list (apart from Pin first): by kind, for a total order.
    let kind = |section: &Section| match section {
        Section::Pin => 0,
        Section::Workspace(_) => 1,
        Section::App(_) => 2,
        Section::Status(_) => 3,
        Section::Machine(_) => 4,
    };
    sections.sort_by(|a, b| {
        rank(a).cmp(&rank(b)).then_with(|| match (a, b) {
            (Section::Workspace(a), Section::Workspace(b)) => a
                .label()
                .to_lowercase()
                .cmp(&b.label().to_lowercase())
                .then_with(|| a.cmp(b)),
            (Section::App(a), Section::App(b)) => a.cmp(b),
            (Section::Machine(a), Section::Machine(b)) => a
                .label()
                .to_lowercase()
                .cmp(&b.label().to_lowercase())
                .then_with(|| a.cmp(b)),
            (Section::Status(a), Section::Status(b)) => a.cmp(b),
            (a, b) => kind(a).cmp(&kind(b)),
        })
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::testing::view;
    use session_core::activity::AgentActivity;
    use session_core::model::AgentInfo;

    fn agent(kind: &str) -> Option<AgentInfo> {
        Some(AgentInfo {
            kind: kind.into(),
            ..Default::default()
        })
    }

    fn running(program: &str) -> SessionView {
        let mut session = view("A", "a", 0);
        if let Some(terminal) = session.terminal.as_mut() {
            terminal.foreground_process = Some(program.into());
        }
        session
    }

    #[test]
    fn tabs_step_without_wrapping() {
        // Status is the grouping the list starts with; Workspaces is the first tab.
        assert_eq!(Grouping::default(), Grouping::Status);
        let names: Vec<&str> = Grouping::tabs(false).iter().map(|g| g.name()).collect();
        assert_eq!(names, ["Workspaces", "Status", "Agent"]);
        assert_eq!(Grouping::Workspace.step(-1, false), Grouping::Workspace);
        assert_eq!(Grouping::Workspace.step(1, false), Grouping::Status);
        assert_eq!(Grouping::Status.step(1, false), Grouping::App);
        assert_eq!(Grouping::App.step(1, false), Grouping::App);
        assert_eq!(Grouping::App.step(1, true), Grouping::Machine);
        assert_eq!(Grouping::Machine.step(-1, true), Grouping::App);
        assert_eq!(Grouping::Machine.step(1, true), Grouping::Machine);
        assert_eq!(Grouping::App.step(-1, false), Grouping::Status);
        assert_eq!(Grouping::Status.step(-1, false), Grouping::Workspace);
    }

    #[test]
    fn a_session_is_grouped_under_its_workspace_or_no_workspace_last() {
        let workspaces = HashMap::from([
            (WorkspaceId::from_string("W1"), "Launch".into()),
            (WorkspaceId::from_string("W2"), "api".into()),
        ]);
        let mut session = view("A", "a", 0);
        // Unassigned: No workspace.
        assert_eq!(
            WorkspaceKey::of(&session, &workspaces).label(),
            "No workspace"
        );
        assert_eq!(
            Section::of(Grouping::Workspace, &session, &workspaces)
                .map(|s| s.key())
                .as_deref(),
            Some("workspace:")
        );
        // In a named workspace: grouped by its workspace name.
        session.workspace = Some(WorkspaceId::from_string("W1"));
        assert_eq!(WorkspaceKey::of(&session, &workspaces).label(), "Launch");
        assert_eq!(
            Section::of(Grouping::Workspace, &session, &workspaces)
                .map(|s| s.key())
                .as_deref(),
            Some("workspace:Launch")
        );
        // Named workspaces sort by name (ignoring case), with No workspace last.
        let mut sections = vec![
            Section::Workspace(WorkspaceKey::UNASSIGNED),
            Section::Workspace(WorkspaceKey::named("web")),
            Section::Workspace(WorkspaceKey::named("Api")),
            Section::Workspace(WorkspaceKey::named("Launch")),
        ];
        sort_sections(&mut sections, &[]);
        let names: Vec<&str> = sections.iter().map(|s| s.label()).collect();
        assert_eq!(names, ["Api", "Launch", "web", "No workspace"]);
    }

    #[test]
    fn the_app_is_the_agent_then_the_foreground_program_then_the_command_then_shell() {
        // A shell at its prompt.
        assert_eq!(AppKey::of(&running("zsh")).as_str(), "shell");
        // Another program in the foreground.
        assert_eq!(AppKey::of(&running("htop")).as_str(), "htop");
        // The agent wins over its host process, whatever its case.
        let mut session = running("node");
        session.agent = agent("Claude");
        assert_eq!(AppKey::of(&session).as_str(), "claude");
        // An ended session keeps its agent, not a stale foreground program.
        session.status = SessionStatus::Dead;
        session.terminal = None;
        assert_eq!(AppKey::of(&session).as_str(), "claude");
        let mut ended = running("htop");
        ended.status = SessionStatus::Exited;
        assert_eq!(AppKey::of(&ended).as_str(), "shell");
        // What it was started with, when nothing else says.
        ended.launch.argv = Some(vec!["/usr/local/bin/codex".into(), "--yolo".into()]);
        assert_eq!(AppKey::of(&ended).as_str(), "codex");
        ended.launch.argv = Some(vec!["bash".into()]);
        assert_eq!(AppKey::of(&ended).as_str(), "shell");
        // An empty agent kind says nothing.
        let mut blank = running("vim");
        blank.agent = agent(" ");
        assert_eq!(AppKey::of(&blank).as_str(), "vim");
    }

    #[test]
    fn statuses_follow_the_lifecycle_activity_and_status() {
        let mut session = view("A", "a", 0);
        let status = |s: &SessionView| StatusGroup::of(s);
        assert_eq!(status(&session), StatusGroup::Running);
        for (lifecycle, group) in [
            (Lifecycle::Blocked, StatusGroup::WaitingForYou),
            (Lifecycle::Done, StatusGroup::Unread),
            (Lifecycle::Working, StatusGroup::Working),
            (Lifecycle::Idle, StatusGroup::Ready),
            (Lifecycle::Unknown, StatusGroup::Running),
            (Lifecycle::None, StatusGroup::Running),
        ] {
            session.lifecycle = lifecycle;
            assert_eq!(status(&session), group, "{lifecycle:?}");
        }
        session.lifecycle = Lifecycle::Working;
        for (phase, group) in [
            (
                ActivityPhase::WaitingForResponse,
                StatusGroup::WaitingForResponse,
            ),
            (ActivityPhase::RunningTool, StatusGroup::Working),
            (ActivityPhase::Working, StatusGroup::Working),
        ] {
            session.activity = Some(AgentActivity {
                phase,
                active_subagents: 0,
                updated_at: 1,
            });
            assert_eq!(status(&session), group, "{phase:?}");
        }
        // The phase only tells working apart: a blocked agent waits for you.
        session.lifecycle = Lifecycle::Blocked;
        session.activity.as_mut().unwrap().phase = ActivityPhase::WaitingForResponse;
        assert_eq!(status(&session), StatusGroup::WaitingForYou);
        for (state, group) in [
            (SessionStatus::Exited, StatusGroup::Exited),
            (SessionStatus::Dead, StatusGroup::Dead),
            (SessionStatus::Unknown, StatusGroup::Unknown),
        ] {
            session.status = state;
            assert_eq!(status(&session), group);
        }
        assert_eq!(
            StatusGroup::WaitingForResponse.label(),
            "waiting for response"
        );
    }

    #[test]
    fn done_sessions_fall_in_the_last_hour_the_last_day_or_older() {
        let now = 1_000_000;
        assert_eq!(ReadPeriod::of(now, now), ReadPeriod::LastHour);
        assert_eq!(ReadPeriod::of(now, now - 3_600), ReadPeriod::LastHour);
        assert_eq!(ReadPeriod::of(now, now - 3_601), ReadPeriod::Last2Hours);
        assert_eq!(ReadPeriod::of(now, now - 7_200), ReadPeriod::Last2Hours);
        assert_eq!(ReadPeriod::of(now, now - 7_201), ReadPeriod::Last4Hours);
        assert_eq!(ReadPeriod::of(now, now - 14_401), ReadPeriod::Last8Hours);
        assert_eq!(ReadPeriod::of(now, now - 28_801), ReadPeriod::Last12Hours);
        assert_eq!(ReadPeriod::of(now, now - 43_201), ReadPeriod::Last24Hours);
        assert_eq!(ReadPeriod::of(now, now - 86_400), ReadPeriod::Last24Hours);
        assert_eq!(ReadPeriod::of(now, now - 86_401), ReadPeriod::Older);
        assert_eq!(ReadPeriod::of(now, now + 60), ReadPeriod::LastHour);
        let mut session = view("A", "a", now - 7_200);
        assert_eq!(ReadPeriod::of_done(now, &session), None);
        session.lifecycle = Lifecycle::Idle;
        assert_eq!(
            ReadPeriod::of_done(now, &session),
            Some(ReadPeriod::Last2Hours)
        );
        assert_eq!(ReadPeriod::Last2Hours.label(), "last 2 hours");
    }

    #[test]
    fn unread_and_done_keep_the_orders_saved_as_done_and_idle() {
        assert_eq!(StatusGroup::Unread.label(), "unread");
        assert_eq!(StatusGroup::Ready.label(), "ready");
        assert_eq!(Section::Status(StatusGroup::Unread).key(), "status:done");
        assert_eq!(Section::Status(StatusGroup::Ready).key(), "status:idle");
        assert_eq!(
            Section::Status(StatusGroup::Working).key(),
            "status:working"
        );
        assert_eq!(StatusGroup::ALL.last(), Some(&StatusGroup::Ready));
    }

    #[test]
    fn sections_sort_agents_then_programs_then_the_shell_and_statuses_in_order() {
        let mut claude = running("node");
        claude.agent = agent("claude");
        let mut codex = running("node");
        codex.agent = agent("codex");
        let sessions = vec![claude, codex, running("htop"), running("cargo")];
        let app = |name: &str| Section::App(AppKey::new(name));
        let mut sections = vec![
            app("shell"),
            app("htop"),
            app("codex"),
            app("cargo"),
            app("claude"),
        ];
        sort_sections(&mut sections, &sessions);
        assert_eq!(
            sections,
            [
                app("claude"),
                app("codex"),
                app("cargo"),
                app("htop"),
                app("shell")
            ]
        );
        let mut statuses = vec![
            Section::Status(StatusGroup::Dead),
            Section::Status(StatusGroup::Working),
            Section::Status(StatusGroup::WaitingForYou),
        ];
        sort_sections(&mut statuses, &sessions);
        assert_eq!(
            statuses,
            [
                Section::Status(StatusGroup::WaitingForYou),
                Section::Status(StatusGroup::Working),
                Section::Status(StatusGroup::Dead),
            ]
        );
        let empty = HashMap::new();
        assert_eq!(Section::of(Grouping::Folder, &sessions[0], &empty), None);
        assert_eq!(
            Section::of(Grouping::App, &sessions[0], &empty).map(|s| s.label().to_string()),
            Some("claude".into())
        );
    }
}
