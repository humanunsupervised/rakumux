//! The tabs on the session list's top row (Workspaces, Status, Agent and Machines;
//! `grouping`) and the Workspaces, App and Status modals. ←/→, or a click, switch tabs;
//! Enter on the top row, or a click on the active tab, opens the active
//! tab's modal (the Folders modal for Folders, `folders.rs`). Choosing
//! one gives the list the keys back from the feed (`feed/pane.rs`).
//! The Workspaces, App and Status modals list All workspaces (All agents, All statuses), then each
//! workspace (app, status) with its sessions; typing narrows the rows, Tab (Space, while
//! nothing is typed) ticks several, Enter shows the one under the cursor
//! (after ticking, the ticked ones) and makes the tab active, Esc closes
//! without changes.

use std::time::{Duration, Instant};

use session_core::api::{ApiError, CAPABILITY_MACHINES};
use session_core::model::{MachineState, MachineView};

use super::grouping::{sort_sections, Grouping, MachineKey, Section, StatusGroup};
use super::runtime::AppEvent;
use super::session_list::Selection;
use super::types::{AppMode, SectionPicker, SectionRow};
use super::App;

impl App {
    pub fn grouping_tabs(&self) -> &'static [Grouping] {
        Grouping::tabs(!self.online_peers.is_empty())
    }

    /// A machine can connect with no sessions, or go away without any session
    /// being deleted. Read the daemon's connection states off the UI thread.
    pub(super) fn refresh_machines(&mut self) {
        self.machines_due = None;
        let Some(api) = self.api() else { return };
        if !api
            .daemon_capabilities()
            .is_some_and(|caps| caps.iter().any(|c| c == CAPABILITY_MACHINES))
        {
            self.apply_peers(Vec::new());
            return;
        }
        let generation = self.sync_generation;
        self.exec.job(move || AppEvent::Machines {
            generation,
            result: api.machines(),
        });
    }

    pub(super) fn machine_timers(&mut self, now: Instant) {
        if self.machines_due.is_some_and(|due| now >= due) {
            self.refresh_machines();
        }
    }

    pub(super) fn on_machines(&mut self, result: Result<Vec<MachineView>, ApiError>) {
        self.machines_due = Some(Instant::now() + Duration::from_secs(10));
        let Ok(machines) = result else { return };
        if machines.iter().any(|m| m.state == MachineState::Connecting) {
            self.machines_due = Some(Instant::now() + Duration::from_secs(1));
        }
        self.apply_peers(
            machines
                .into_iter()
                .filter(|m| m.state == MachineState::Connected)
                .map(|m| MachineKey::Remote {
                    id: m.id,
                    name: m.name,
                })
                .collect(),
        );
    }

    fn apply_peers(&mut self, peers: Vec<MachineKey>) {
        if self.online_peers == peers {
            return;
        }
        self.online_peers = peers;
        if self.online_peers.is_empty() {
            if matches!(&self.mode, AppMode::Sections(p) if p.grouping == Grouping::Machine) {
                self.mode = AppMode::Normal;
            }
            self.list.set_section_filter(Grouping::Machine, Vec::new());
            if self.list.grouping() == Grouping::Machine {
                self.list.set_grouping(Grouping::Status);
                self.reconcile_detail();
            }
        }
    }

    /// What a tab of the top row says. The active one names its filter:
    /// Workspaces, `Launch` or `2 workspaces`; Agent, `claude` or `2 agents`; Status,
    /// `working` or `2 statuses`. The others say what the list shows of them
    /// while they're inactive: Workspaces, Status, Agent.
    pub fn tab_label(&self, grouping: Grouping) -> String {
        if self.list.grouping() != grouping {
            return grouping.name().into();
        }
        match grouping {
            Grouping::Folder => self.folder_label(),
            Grouping::Workspace | Grouping::App | Grouping::Machine | Grouping::Status => {
                match self.list.section_filter(grouping).as_slice() {
                    [] => grouping.name().into(),
                    [only] => only.label().into(),
                    many => format!("{} {}", many.len(), grouping.plural()),
                }
            }
        }
    }

    /// The active tab's label: what the list shows (the Tabs layout's
    /// selector says it).
    pub fn filter_label(&self) -> String {
        self.tab_label(self.list.grouping())
    }

    /// Space on a section's header: collapse it, or open it again.
    pub fn toggle_selected_section(&mut self) {
        if let Selection::SectionHeader(section) = self.list.selection().clone() {
            self.list.toggle_collapsed(&section);
            self.reconcile_detail();
        }
    }

    /// ←/→ (`h`/`l` on the top row): the previous or next tab.
    pub fn switch_tab(&mut self, delta: isize) {
        self.show_tab(
            self.list
                .grouping()
                .step(delta, !self.online_peers.is_empty()),
        );
    }

    /// Make `grouping`'s tab active: its sections and filter apply, and the
    /// list has the keys.
    pub fn show_tab(&mut self, grouping: Grouping) {
        if grouping == Grouping::Machine && self.online_peers.is_empty() {
            return;
        }
        self.show_sessions_tab();
        if grouping != self.list.grouping() {
            let feature = match grouping {
                Grouping::App => Some(crate::usage::Feature::AppTab),
                Grouping::Status => Some(crate::usage::Feature::StatusTab),
                Grouping::Workspace => Some(crate::usage::Feature::WorkspaceTab),
                Grouping::Folder | Grouping::Machine => None,
            };
            if let Some(feature) = feature {
                self.record_feature(feature);
            }
            self.list.set_grouping(grouping);
            self.reconcile_detail();
        }
    }

    /// Enter on the top row, or a click on the active tab: its modal.
    pub fn open_tab_picker(&mut self) {
        match self.list.grouping() {
            Grouping::Folder => self.open_folder_picker(),
            grouping => self.open_section_picker(grouping, None),
        }
    }

    /// The Workspaces, App or Status modal, ticked like its filter, the cursor
    /// on `focus` (else the filter's first, else All).
    pub fn open_section_picker(&mut self, grouping: Grouping, focus: Option<Section>) {
        match grouping {
            Grouping::Folder => return self.open_folder_picker(),
            Grouping::Machine if self.online_peers.is_empty() => return,
            Grouping::Workspace | Grouping::App | Grouping::Machine | Grouping::Status => {}
        }
        let filter = self.list.section_filter(grouping);
        let focus = match focus.or_else(|| filter.first().cloned()) {
            Some(section) => SectionRow::Section(section),
            None => SectionRow::All,
        };
        self.mode = AppMode::Sections(SectionPicker::new(grouping, filter));
        self.refilter_section_picker(Some(&focus));
    }

    /// What the modal lists: every workspace (app, status) that has sessions
    /// and the filter's, in display order. Status lists every status but
    /// `unknown`, sessions or not, so one that nothing is in yet can be
    /// picked (to see sessions as they get there).
    pub fn picker_sections(&self, grouping: Grouping) -> Vec<Section> {
        let mut sections: Vec<Section> = match grouping {
            Grouping::Status => StatusGroup::ALL
                .iter()
                .filter(|status| **status != StatusGroup::Unknown)
                .copied()
                .map(Section::Status)
                .collect(),
            Grouping::Machine => std::iter::once(MachineKey::Local)
                .chain(self.online_peers.iter().cloned())
                .map(Section::Machine)
                .collect(),
            Grouping::Folder | Grouping::Workspace | Grouping::App => Vec::new(),
        };
        let listed = self
            .list
            .sessions()
            .iter()
            .filter_map(|s| self.list.section_of(grouping, s));
        for section in listed.chain(self.list.section_filter(grouping)) {
            if !sections.contains(&section) {
                sections.push(section);
            }
        }
        sort_sections(&mut sections, self.list.sessions());
        sections
    }

    /// Rows for the query: All (while "all apps" or "all statuses" matches
    /// it), then the apps or statuses whose name has it. The cursor goes to
    /// `focus` when it's listed, else to the first row.
    fn refilter_section_picker(&mut self, focus: Option<&SectionRow>) {
        let AppMode::Sections(picker) = &self.mode else {
            return;
        };
        let grouping = picker.grouping;
        let needle = picker.query.value().trim().to_lowercase();
        let all = format!("all {}", grouping.plural());
        let mut rows = Vec::new();
        if all.contains(&needle) {
            rows.push(SectionRow::All);
        }
        rows.extend(
            self.picker_sections(grouping)
                .into_iter()
                .filter(|section| section.label().to_lowercase().contains(&needle))
                .map(SectionRow::Section),
        );
        let AppMode::Sections(picker) = &mut self.mode else {
            return;
        };
        picker.cursor = focus
            .and_then(|f| rows.iter().position(|r| r == f))
            .unwrap_or(0);
        picker.rows = rows;
    }

    /// The query changed: filter again from the top.
    pub(super) fn section_query_changed(&mut self) {
        self.refilter_section_picker(None);
    }

    pub(super) fn move_section_cursor(&mut self, delta: isize) {
        if let AppMode::Sections(picker) = &mut self.mode {
            let last = picker.rows.len().saturating_sub(1) as isize;
            picker.cursor = (picker.cursor as isize + delta).clamp(0, last) as usize;
        }
    }

    /// Tab or Space: tick or untick the row under the cursor; on All, clear
    /// the ticks (All is ticked when nothing else is).
    pub(super) fn toggle_section_tick(&mut self) {
        let AppMode::Sections(picker) = &mut self.mode else {
            return;
        };
        match picker.current_row().cloned() {
            Some(SectionRow::All) => {
                if picker.checked.is_empty() {
                    return;
                }
                picker.checked.clear();
            }
            Some(SectionRow::Section(section)) => {
                if picker.checked.contains(&section) {
                    picker.checked.retain(|s| s != &section);
                } else {
                    picker.checked.push(section);
                }
            }
            None => return,
        }
        picker.ticks_changed = true;
    }

    /// Enter: All clears the filter; an app or a status is shown alone, or
    /// once ticks were changed with the ticked ones. Either way its tab is
    /// the active one.
    pub(super) fn section_picker_enter(&mut self) {
        let AppMode::Sections(picker) = &self.mode else {
            return;
        };
        let grouping = picker.grouping;
        let sections = match picker.current_row() {
            Some(SectionRow::All) => Vec::new(),
            Some(SectionRow::Section(section)) => picker.sections_for(section),
            // Nothing matches what's typed: nothing to show.
            None => return,
        };
        self.mode = AppMode::Normal;
        self.show_sections(grouping, sections);
    }

    /// A click on a row of the modal: like Enter on it.
    pub(super) fn click_section_row(&mut self, row: usize) {
        let AppMode::Sections(picker) = &mut self.mode else {
            return;
        };
        if row < picker.rows.len() {
            picker.cursor = row;
            self.section_picker_enter();
        }
    }

    /// Show these apps or statuses (none: all of them) under their tab,
    /// which becomes the active one.
    pub fn show_sections(&mut self, grouping: Grouping, sections: Vec<Section>) {
        self.show_sessions_tab();
        self.list.set_grouping(grouping);
        self.list.set_section_filter(grouping, sections);
        self.reconcile_detail();
        let shown = match self.list.section_filter(grouping).as_slice() {
            [] => format!("all {}", grouping.plural()),
            _ => self.tab_label(grouping),
        };
        self.set_status(format!("Showing {shown}"));
    }
}
