use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// Client-visible data that a change can affect. Clients update or refetch
/// only the views that depend on a changed topic. Workbench changes reach
/// clients as versioned snapshot patches; the other topics are refetch
/// signals.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "kebab-case")]
#[ts(export_to = "changes.ts")]
pub enum ChangeTopic {
    Workbench,
    Context,
    Settings,
    McpServers,
    Routines,
    History,
    Updates,
    SemanticSearch,
    Browser,
    Secrets,
    Layout,
    Sandboxes,
}
