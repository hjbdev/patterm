//! The command palette: `GET /api/commands` lists what the palette offers
//! where the client is, and `POST /api/commands/run` runs one.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use ts_rs::TS;

/// Where the client is. Integrated agents have no terminal, so the routed
/// session or process, not the terminal, names the current item.
#[derive(Clone, Debug, Default, Deserialize, Serialize, TS)]
#[ts(export_to = "palette.ts")]
pub struct CommandContext {
    #[serde(default)]
    pub active_project_id: Option<String>,
    #[serde(default)]
    pub active_terminal_id: Option<String>,
    #[serde(default)]
    pub active_tab: Option<String>,
    #[serde(default)]
    #[ts(optional)]
    pub active_session_id: Option<String>,
    #[serde(default)]
    #[ts(optional)]
    pub active_process_id: Option<String>,
}

#[derive(Clone, Debug, Serialize, TS)]
#[ts(export_to = "palette.ts")]
pub struct CommandList {
    pub commands: Vec<Command>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "kebab-case")]
#[ts(export_to = "palette.ts")]
pub enum CommandGroup {
    Current,
    Agent,
    Process,
    Create,
    Navigation,
    Worktree,
    Project,
    App,
}

/// `backend` runs on the server, `navigate` and `renderer` in the client;
/// a `page` row opens its actions.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "kebab-case")]
#[ts(export_to = "palette.ts")]
pub enum CommandKind {
    Backend,
    Navigate,
    Renderer,
    Page,
}

#[derive(Clone, Debug, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "palette.ts")]
pub struct Command {
    pub id: String,
    pub label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub hint: Option<String>,
    /// Asked before running; the run then carries `confirmed: true`.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub confirmation: Option<String>,
    /// Completes "Press Enter again to …" while the confirmation is armed.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub confirm_verb: Option<String>,
    pub group: CommandGroup,
    pub kind: CommandKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub input: Option<CommandInput>,
    /// The process or project the row stands for.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub target: Option<CommandTarget>,
    /// What Enter does on a row named after its target, such as Restart.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub primary: Option<String>,
    /// Further actions for the row, opened with Tab.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    #[ts(as = "Option<Vec<Command>>", optional)]
    pub actions: Vec<Command>,
    /// Shown in the current item's section; the rest sit under More actions.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    #[ts(as = "Option<bool>", optional)]
    pub inline: bool,
    /// Project pages, such as `worktrees`, where the row is suggested.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    #[ts(as = "Option<Vec<String>>", optional)]
    pub pages: Vec<String>,
    /// Run by the client without a round trip.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub result: Option<CommandResult>,
}

#[derive(Clone, Debug, Serialize, TS)]
#[ts(export_to = "palette.ts")]
pub struct CommandInput {
    /// `text` or `process-form`.
    #[serde(rename = "type")]
    pub kind: String,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub placeholder: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub value: Option<String>,
}

#[derive(Clone, Debug, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "palette.ts")]
pub struct CommandTarget {
    /// `process` or `project`.
    pub kind: String,
    pub project_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub process_id: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "palette.ts")]
pub struct CommandResult {
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub navigate: Option<Navigate>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub renderer_action: Option<RendererAction>,
    /// The text to copy.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub text: Option<String>,
    /// The client reloads its views.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    #[ts(as = "Option<bool>", optional)]
    pub refresh: bool,
    /// Shown once the command has run.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub message: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "palette.ts")]
pub struct Navigate {
    pub project_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub tab: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub terminal_process_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub session_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub process_id: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "palette.ts")]
pub enum RendererAction {
    Settings,
    WorkspaceSearch,
    TerminalSearch,
    PickProjectDirectory,
    Quit,
    Copy,
}

#[derive(Clone, Debug, Deserialize, TS)]
#[ts(export_to = "palette.ts")]
pub struct RunCommand {
    pub id: String,
    #[serde(default)]
    pub context: CommandContext,
    /// What the command's input asked for, and `confirmed` once confirmed.
    #[serde(default)]
    #[ts(type = "Record<string, unknown>", optional)]
    pub input: Map<String, Value>,
}
