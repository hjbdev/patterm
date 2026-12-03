//! The workbench: every listed project with what runs in it, versioned so a
//! client that holds one version fetches only what changed since.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use ts_rs::TS;

use crate::processes::Process;
use crate::projects::Project;
use crate::settings::SidebarState;

#[derive(Clone, Debug, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "workbench.ts")]
pub struct WorkbenchSnapshot {
    pub projects: Vec<ProjectWorkbench>,
    /// Installed agent CLIs. Empty until M4.
    #[ts(type = "unknown[]")]
    pub harnesses: Vec<Value>,
    pub sidebar_state: SidebarState,
    /// Whether the terminal host is connected.
    pub terminal_available: bool,
}

/// A project and what clients show inside it. `projectSessions` (M4),
/// `worktrees` and `timers` (M3) stay empty until their milestones.
#[derive(Clone, Debug, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "workbench.ts")]
pub struct ProjectWorkbench {
    pub project: WorkbenchProject,
    #[ts(type = "unknown[]")]
    pub project_sessions: Vec<Value>,
    /// Shells and commands running, or ended within the last day.
    pub processes: Vec<Process>,
    #[ts(type = "unknown[]")]
    pub worktrees: Vec<Value>,
    #[ts(type = "unknown[]")]
    pub timers: Vec<Value>,
}

#[derive(Clone, Debug, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "workbench.ts")]
pub struct WorkbenchProject {
    #[serde(flatten)]
    pub project: Project,
    /// Counts writes to the project's context: todos, scratchpads, links
    /// and worktrees. Clients key cached context reads by it.
    #[ts(type = "number")]
    pub context_revision: i64,
}

/// `GET /api/workbench`: the version a client holds, if any.
#[derive(Clone, Debug, Default, Deserialize, TS)]
#[ts(export, export_to = "workbench.ts")]
pub struct WorkbenchSince {
    #[serde(default)]
    #[ts(optional)]
    pub epoch: Option<String>,
    #[serde(default)]
    #[ts(optional, type = "number")]
    pub version: Option<u64>,
}

/// What a client lacks: nothing, the patches it missed, or the whole
/// snapshot when the server restarted or no longer keeps those patches.
#[derive(Clone, Debug, Serialize, TS)]
#[serde(untagged)]
#[ts(export, export_to = "workbench.ts")]
pub enum WorkbenchRead {
    Current {
        epoch: String,
        #[ts(type = "number")]
        version: u64,
        current: bool,
    },
    Patches {
        epoch: String,
        #[ts(type = "number")]
        version: u64,
        patches: Vec<WorkbenchPatch>,
    },
    Snapshot {
        #[serde(flatten)]
        snapshot: WorkbenchSnapshot,
        epoch: String,
        #[ts(type = "number")]
        version: u64,
    },
}

/// One workbench change. `epoch` names one server run; versions restart
/// with each.
#[derive(Clone, Debug, Serialize, TS)]
#[ts(export, export_to = "workbench.ts")]
pub struct WorkbenchPatch {
    pub epoch: String,
    #[ts(type = "number")]
    pub from: u64,
    #[ts(type = "number")]
    pub to: u64,
    pub changes: WorkbenchChanges,
}

/// New projects arrive whole; changed ones carry list patches only.
#[derive(Clone, Debug, Default, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "workbench.ts")]
pub struct WorkbenchChanges {
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub projects: Option<ProjectsPatch>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub harnesses: Option<KeyedPatch>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "unknown")]
    pub sidebar_state: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub terminal_available: Option<bool>,
}

#[derive(Clone, Debug, Default, Serialize, TS)]
#[ts(export, export_to = "workbench.ts")]
pub struct ProjectsPatch {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    #[ts(as = "Option<Vec<String>>", optional)]
    pub remove: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    #[ts(as = "Option<Vec<Placed>>", optional)]
    pub add: Vec<Placed>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    #[ts(as = "Option<Vec<ProjectPatch>>", optional)]
    pub change: Vec<ProjectPatch>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub order: Option<Vec<String>>,
}

/// A changed project: its summary when that changed, and a patch for each
/// list that changed.
#[derive(Clone, Debug, Default, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "workbench.ts")]
pub struct ProjectPatch {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "unknown")]
    pub project: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub project_sessions: Option<KeyedPatch>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub processes: Option<KeyedPatch>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub worktrees: Option<KeyedPatch>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub timers: Option<KeyedPatch>,
}

/// Changes to one list keyed by `id`. `upsert` holds new and changed items
/// in their final order, each placed after the key in `after`, or first
/// when null. `order` lists every key, sent only when kept items moved.
/// `replace` is the whole list, sent when keys are not unique.
#[derive(Clone, Debug, Default, PartialEq, Serialize, TS)]
#[ts(export, export_to = "workbench.ts")]
pub struct KeyedPatch {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    #[ts(as = "Option<Vec<String>>", optional)]
    pub remove: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    #[ts(as = "Option<Vec<Placed>>", optional)]
    pub upsert: Vec<Placed>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub order: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "unknown[]")]
    pub replace: Option<Vec<Value>>,
}

#[derive(Clone, Debug, PartialEq, Serialize, TS)]
#[ts(export, export_to = "workbench.ts")]
pub struct Placed {
    #[ts(type = "unknown")]
    pub item: Value,
    pub after: Option<String>,
}

/// `GET /api/workbench/record`: a process the snapshot may no longer list.
#[derive(Clone, Debug, Deserialize, TS)]
#[ts(export, export_to = "workbench.ts")]
pub struct WorkbenchRecordQuery {
    pub project_id: String,
    #[serde(default)]
    #[ts(optional)]
    pub session_id: Option<String>,
    #[serde(default)]
    #[ts(optional)]
    pub process_id: Option<String>,
}

#[derive(Clone, Debug, Serialize, TS)]
#[ts(export, export_to = "workbench.ts")]
pub struct WorkbenchRecord {
    /// Always null until M4.
    #[ts(type = "null")]
    pub session: Option<Value>,
    pub process: Option<Process>,
}
