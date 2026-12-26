use serde::{Deserialize, Serialize};

/// Client-visible data that a change can affect. Clients update or refetch
/// only the views that depend on a changed topic. Workbench changes reach
/// clients as versioned snapshot patches; the other topics are refetch
/// signals.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ChangeTopic {
    Workbench,
    Context,
    Settings,
    McpServers,
    Routines,
    History,
    Updates,
    Browser,
    Secrets,
    Layout,
    Feed,
    Sandboxes,
}
