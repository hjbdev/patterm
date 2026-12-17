//! The workbench: every listed project with what runs in it, versioned so a
//! client that holds one version fetches only what changed since.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use ts_rs::TS;

use crate::harnesses::HarnessInstallation;
use crate::processes::Process;
use crate::projects::Project;
use crate::settings::SidebarState;
use crate::status_labels::StatusLabelColor;
use crate::timers::Timer;
use crate::worktrees::Worktree;

#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "workbench.ts")]
pub struct WorkbenchSnapshot {
    pub projects: Vec<ProjectWorkbench>,
    /// Agent CLIs as the last discovery found them.
    pub harnesses: Vec<HarnessInstallation>,
    pub sidebar_state: SidebarState,
    /// Whether the terminal host is connected.
    pub terminal_available: bool,
}

/// A project and what clients show inside it.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "workbench.ts")]
pub struct ProjectWorkbench {
    pub project: WorkbenchProject,
    /// Agent sessions running, ended within the last day, or behind a
    /// running agent, oldest first.
    #[serde(default)]
    pub project_sessions: Vec<SessionDto>,
    /// Shells and commands running, or ended within the last day.
    pub processes: Vec<Process>,
    pub worktrees: Vec<Worktree>,
    /// Pending and paused timers that call back this project's processes.
    pub timers: Vec<Timer>,
}

#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "workbench.ts")]
pub struct WorkbenchProject {
    #[serde(flatten)]
    pub project: Project,
    /// Counts writes to the project's context: todos, scratchpads, links
    /// and worktrees. Clients key cached context reads by it.
    #[ts(type = "number")]
    pub context_revision: i64,
    /// Paired hosts' projects linked to this one, whose records it shows.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(as = "Option<Vec<RemoteProject>>", optional)]
    pub remotes: Vec<RemoteProject>,
    /// The paired host that owns this project, by its permanent ID. Names
    /// can be renamed or reused; clients key anything they keep by this.
    /// Absent for this host's own projects.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub host_id: Option<String>,
    /// Set on a paired host's records when that host announces its history
    /// changes here, so its history reads can be cached.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub shares_history: Option<bool>,
}

/// A paired host's project linked to one of this host's.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "workbench.ts")]
pub struct RemoteProject {
    pub host: String,
    /// The paired host's permanent ID, which outlives renames.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub host_id: Option<String>,
    /// Qualified with the host's name.
    pub project_id: String,
    #[ts(type = "number")]
    pub context_revision: i64,
    /// Set when the paired host announces its history changes here, so its
    /// history reads can be cached.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub shares_history: Option<bool>,
}

/// `GET /api/workbench`: the version a client holds, if any.
#[derive(Clone, Debug, Default, Deserialize, TS)]
#[ts(export_to = "workbench.ts")]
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
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[serde(untagged)]
#[ts(export_to = "workbench.ts")]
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
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "workbench.ts")]
pub struct WorkbenchPatch {
    pub epoch: String,
    #[ts(type = "number")]
    pub from: u64,
    #[ts(type = "number")]
    pub to: u64,
    pub changes: WorkbenchChanges,
}

/// New projects arrive whole; changed ones carry list patches only.
#[derive(Clone, Debug, Default, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "workbench.ts")]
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

#[derive(Clone, Debug, Default, Serialize, Deserialize, TS)]
#[ts(export_to = "workbench.ts")]
pub struct ProjectsPatch {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(as = "Option<Vec<String>>", optional)]
    pub remove: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(as = "Option<Vec<Placed>>", optional)]
    pub add: Vec<Placed>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(as = "Option<Vec<ProjectPatch>>", optional)]
    pub change: Vec<ProjectPatch>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub order: Option<Vec<String>>,
}

/// A changed project: its summary when that changed, and a patch for each
/// list that changed.
#[derive(Clone, Debug, Default, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "workbench.ts")]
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
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "workbench.ts")]
pub struct KeyedPatch {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(as = "Option<Vec<String>>", optional)]
    pub remove: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(as = "Option<Vec<Placed>>", optional)]
    pub upsert: Vec<Placed>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub order: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "unknown[]")]
    pub replace: Option<Vec<Value>>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "workbench.ts")]
pub struct Placed {
    #[ts(type = "unknown")]
    pub item: Value,
    pub after: Option<String>,
}

/// `GET /api/workbench/record`: a process the snapshot may no longer list.
#[derive(Clone, Debug, Deserialize, TS)]
#[ts(export_to = "workbench.ts")]
pub struct WorkbenchRecordQuery {
    pub project_id: String,
    #[serde(default)]
    #[ts(optional)]
    pub session_id: Option<String>,
    #[serde(default)]
    #[ts(optional)]
    pub process_id: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "workbench.ts")]
pub struct WorkbenchRecord {
    pub session: Option<SessionDto>,
    pub process: Option<Process>,
}

/// An agent session as the workbench shows it, with what its process is
/// doing. Field names are the TypeScript `SessionDto`'s.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "workbench.ts")]
pub struct SessionDto {
    /// The process's latest automatic recap.
    pub summary: Option<crate::auto_summaries::AutoSummaryDto>,
    /// The agent asked to be closed and is waiting for the user's answer.
    pub close_request: Option<CloseRequestDto>,
    /// Snoozed until its next message, or woken with a reminder still to
    /// dismiss. Only a running agent sleeps.
    pub snooze: Option<crate::snooze::AgentSnooze>,
    pub id: String,
    /// The session of the agent that spawned this one.
    pub parent_id: Option<String>,
    /// The parent agent's process, which may sit in another project.
    pub parent_process_id: Option<String>,
    pub process_id: Option<String>,
    pub process_status: Option<String>,
    pub worktree_id: Option<String>,
    pub harness: Option<String>,
    pub session_role: String,
    pub bot_id: Option<String>,
    /// The bot whose session started this one.
    pub owner_bot_id: Option<String>,
    pub resume_status: String,
    /// Native conversation held by a running session, scoped to this host and harness.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub resume_id: Option<String>,
    pub activity: String,
    #[ts(type = "number")]
    pub background_tasks: i64,
    /// Native children for family navigation. Excludes transcript and task output.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(optional, as = "Option<Vec<crate::conversation::Task>>")]
    pub native_agents: Vec<crate::conversation::Task>,
    /// The status of the agent's open native goal.
    pub goal_status: Option<String>,
    /// When the process last changed activity, status or name.
    pub activity_at: Option<String>,
    /// What an agent waiting on the user asks, in one line.
    pub asking: Option<String>,
    /// The label pinned on a running agent; a deleted label reads as none.
    pub status_label: Option<SessionStatusLabel>,
    pub last_title: Option<String>,
    pub display_name: Option<String>,
    /// The name to show: chosen, then generated, then native.
    pub title: Option<String>,
    pub model: Option<String>,
    pub reasoning: Option<String>,
    pub started_at: String,
    pub exited_at: Option<String>,
    /// The paired host that runs it; absent for this host's own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub host: Option<String>,
}

/// Shown once the turn that asked has finished.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "workbench.ts")]
pub struct CloseRequestDto {
    pub summary: String,
    pub requested_at: String,
}

/// A status label as a session shows it, with who pinned it and when.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "workbench.ts")]
pub struct SessionStatusLabel {
    pub id: String,
    pub name: String,
    pub color: StatusLabelColor,
    pub set_by: StatusLabelSetter,
    pub set_at: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export_to = "workbench.ts")]
pub enum StatusLabelSetter {
    Agent,
    User,
}
