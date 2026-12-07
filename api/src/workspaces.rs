//! Workspace use cases of the API: list (with each one's session count),
//! create, rename and delete, and naming the workspace of the sessions the
//! API returns. Each takes the caller's `SessionApi`; the daemon decides
//! what a caller may do (users and sessions alike make, rename and forget
//! workspaces and move any session of this machine).

use crate::dto::{Session, Unassigned, Workspace, WorkspaceBody, WorkspaceList};
use crate::error::HttpError;
use crate::time::rfc3339;
use session_core::client::SessionApi;
use session_core::ids::WorkspaceId;
use session_core::model::SessionView;
use session_core::workspace::Workspace as DaemonWorkspace;

/// What a `workspace` filter or argument names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Wanted {
    /// The sessions in no workspace.
    None,
    /// The workspace with this id or name.
    Named(String),
}

impl Wanted {
    /// `none` names no workspace; anything else is an id or a name.
    pub fn parse(raw: &str) -> Self {
        match raw.trim() {
            "none" => Wanted::None,
            other => Wanted::Named(other.to_owned()),
        }
    }
}

/// The workspace named `wanted` among `workspaces`: its id (`ws_…` or
/// bare), else its exact name, else its name ignoring case.
pub fn find<'a>(workspaces: &'a [DaemonWorkspace], wanted: &str) -> Option<&'a DaemonWorkspace> {
    let id = WorkspaceId::from_string(wanted.trim());
    workspaces
        .iter()
        .find(|w| w.id == id)
        .or_else(|| workspaces.iter().find(|w| w.name == wanted))
        .or_else(|| {
            let lower = wanted.trim().to_lowercase();
            workspaces.iter().find(|w| w.name.to_lowercase() == lower)
        })
}

/// The workspace `wanted` names, or `404 not_found`.
pub fn resolve(api: &dyn SessionApi, wanted: &str) -> Result<DaemonWorkspace, HttpError> {
    let workspaces = api.workspaces()?;
    find(&workspaces, wanted)
        .cloned()
        .ok_or_else(|| HttpError::not_found(format!("no workspace {wanted:?}")))
}

/// `GET /v1/workspaces`: every workspace, oldest first, with how many of
/// this machine's sessions are in each and in none.
pub fn list(api: &dyn SessionApi) -> Result<WorkspaceList, HttpError> {
    let workspaces = api.workspaces()?;
    let sessions: Vec<SessionView> = api
        .list_all(true)?
        .into_iter()
        .filter(|view| view.machine.is_none())
        .collect();
    let count = |id: Option<&WorkspaceId>| {
        let n = sessions
            .iter()
            .filter(|view| view.workspace.as_ref() == id)
            .count();
        u32::try_from(n).unwrap_or(u32::MAX)
    };
    Ok(WorkspaceList {
        unassigned: Unassigned {
            sessions: count(None),
        },
        workspaces: workspaces
            .iter()
            .map(|w| dto(w, count(Some(&w.id))))
            .collect(),
    })
}

/// `POST /v1/workspaces`.
pub fn create(api: &dyn SessionApi, body: WorkspaceBody) -> Result<Workspace, HttpError> {
    Ok(dto(&api.workspace_create(&body.name)?, 0))
}

/// `PATCH /v1/workspaces/{id}`: another name; its sessions stay in it.
pub fn rename(
    api: &dyn SessionApi,
    wanted: &str,
    body: WorkspaceBody,
) -> Result<Workspace, HttpError> {
    let found = resolve(api, wanted)?;
    let renamed = api.workspace_rename(&found.id, &body.name)?;
    let sessions = api
        .list_all(true)?
        .iter()
        .filter(|view| view.machine.is_none() && view.workspace.as_ref() == Some(&renamed.id))
        .count();
    Ok(dto(&renamed, u32::try_from(sessions).unwrap_or(u32::MAX)))
}

/// `DELETE /v1/workspaces/{id}`: its sessions are then in none.
pub fn delete(api: &dyn SessionApi, wanted: &str) -> Result<(), HttpError> {
    let found = resolve(api, wanted)?;
    Ok(api.workspace_delete(&found.id)?)
}

/// Name each session's workspace, from one read of the workspaces. A
/// daemon that can't list them leaves the names out.
pub fn name_sessions(api: &dyn SessionApi, sessions: &mut [Session]) {
    if sessions.iter().all(|session| session.workspace.is_none()) {
        return;
    }
    let Ok(workspaces) = api.workspaces() else {
        return;
    };
    for session in sessions {
        if let Some(workspace) = session.workspace.as_mut() {
            workspace.name = find(&workspaces, &workspace.id).map(|w| w.name.clone());
        }
    }
}

fn dto(workspace: &DaemonWorkspace, sessions: u32) -> Workspace {
    Workspace {
        id: format!("ws_{}", workspace.id),
        name: workspace.name.clone(),
        created_at: rfc3339(workspace.created_at),
        sessions,
    }
}
