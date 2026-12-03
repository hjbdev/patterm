//! The workbench: everything the client's sidebar and tabs show.

use serde::Serialize;
use ts_rs::TS;

use crate::projects::Project;
use crate::settings::SidebarState;

#[derive(Clone, Debug, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "workbench.ts")]
pub struct WorkbenchSnapshot {
    /// The server instance. A restarted server has a new one.
    pub epoch: String,
    /// Counts changes within an epoch.
    #[ts(type = "number")]
    pub version: u64,
    pub projects: Vec<ProjectWorkbench>,
    pub sidebar_state: SidebarState,
}

#[derive(Clone, Debug, Serialize, TS)]
#[ts(export, export_to = "workbench.ts")]
pub struct ProjectWorkbench {
    pub project: Project,
}
