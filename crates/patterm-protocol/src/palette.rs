//! The command palette: `GET /api/commands` lists what the palette offers
//! where the client is, and `POST /api/commands/run` runs one.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// Where the client is. Integrated agents have no terminal, so the routed
/// session or process, not the terminal, names the current item.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct CommandContext {
    #[serde(default)]
    pub active_project_id: Option<String>,
    #[serde(default)]
    pub active_terminal_id: Option<String>,
    #[serde(default)]
    pub active_tab: Option<String>,
    #[serde(default)]
    pub active_session_id: Option<String>,
    #[serde(default)]
    pub active_process_id: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct CommandList {
    pub commands: Vec<Command>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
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
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum CommandKind {
    Backend,
    Navigate,
    Renderer,
    Page,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Command {
    pub id: String,
    pub label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
    /// Asked before running; the run then carries `confirmed: true`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub confirmation: Option<String>,
    /// Completes "Press Enter again to …" while the confirmation is armed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub confirm_verb: Option<String>,
    pub group: CommandGroup,
    pub kind: CommandKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input: Option<CommandInput>,
    /// The process or project the row stands for.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target: Option<CommandTarget>,
    /// What Enter does on a row named after its target, such as Restart.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub primary: Option<String>,
    /// Further actions for the row, opened with Tab.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub actions: Vec<Command>,
    /// Shown in the current item's section; the rest sit under More actions.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub inline: bool,
    /// Project pages, such as `worktrees`, where the row is suggested.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub pages: Vec<String>,
    /// Run by the client without a round trip.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<CommandResult>,
}

#[derive(Clone, Debug, Serialize)]
pub struct CommandInput {
    /// `text` or `process-form`.
    #[serde(rename = "type")]
    pub kind: String,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub placeholder: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CommandTarget {
    /// `process` or `project`.
    pub kind: String,
    pub project_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub process_id: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CommandResult {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub navigate: Option<Navigate>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub renderer_action: Option<RendererAction>,
    /// The text to copy.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// The client reloads its views.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub refresh: bool,
    /// Shown once the command has run.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Navigate {
    pub project_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tab: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub terminal_process_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub process_id: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum RendererAction {
    Settings,
    WorkspaceSearch,
    TerminalSearch,
    PickProjectDirectory,
    Quit,
    Copy,
}

#[derive(Clone, Debug, Deserialize)]
pub struct RunCommand {
    pub id: String,
    #[serde(default)]
    pub context: CommandContext,
    /// What the command's input asked for, and `confirmed` once confirmed.
    #[serde(default)]
    pub input: Map<String, Value>,
}
