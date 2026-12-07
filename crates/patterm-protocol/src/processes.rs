//! Shells and commands, and the requests that start, change and end them.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "kebab-case")]
#[ts(export_to = "processes.ts")]
pub enum ProcessKind {
    Command,
    Agent,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "kebab-case")]
#[ts(export_to = "processes.ts")]
pub enum ProcessStatus {
    Running,
    /// Ended by itself, with exit code 0 or none.
    Exited,
    /// Ended by itself with a non-zero exit code.
    Failed,
    /// Ended by a stop request.
    Stopped,
    /// Closed by the user or its parent; no longer listed.
    Closed,
}

/// What a process is doing. Terminals are `working` while they print and
/// `idle` otherwise; agents use the rest.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "kebab-case")]
#[ts(export_to = "processes.ts")]
pub enum Activity {
    Working,
    Thinking,
    Idle,
    Permission,
    Question,
    Error,
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "processes.ts")]
pub struct Process {
    pub id: String,
    pub parent_process_id: Option<String>,
    pub kind: ProcessKind,
    pub name: String,
    /// The command a shell runs, or "" for an interactive shell.
    pub command: String,
    pub cwd: Option<String>,
    pub argv: Vec<String>,
    pub status: ProcessStatus,
    pub activity: Activity,
    /// The terminal to subscribe to while it runs.
    pub pty_process_id: Option<String>,
    /// The worktree it started in, while the project keeps it.
    pub worktree_id: Option<String>,
    pub auto_restart: bool,
    pub exited_at: Option<String>,
    #[ts(type = "number | null")]
    pub exit_code: Option<i64>,
    /// The paired host that runs it; absent for this host's own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub host: Option<String>,
}

/// Starts a shell, or `command` through the shell.
#[derive(Clone, Debug, Default, Serialize, Deserialize, TS)]
#[ts(export_to = "processes.ts")]
pub struct CreateProcess {
    pub project_id: String,
    #[serde(default)]
    #[ts(optional)]
    pub parent_process_id: Option<String>,
    #[serde(default)]
    #[ts(optional)]
    pub name: Option<String>,
    /// Run through the user's shell; empty or absent starts the shell itself.
    #[serde(default)]
    #[ts(optional)]
    pub command: Option<String>,
    /// Defaults to the worktree's directory, else the project's.
    #[serde(default)]
    #[ts(optional)]
    pub cwd: Option<String>,
    /// One of the project's worktrees, to start in.
    #[serde(default)]
    #[ts(optional)]
    pub worktree_id: Option<String>,
    #[serde(default)]
    #[ts(optional)]
    pub auto_restart: Option<bool>,
}

#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "processes.ts")]
pub struct CreatedProcess {
    pub process_id: String,
    pub pty_process_id: String,
}

/// Changes a process. A running process restarts when its command or
/// directory changes.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "processes.ts")]
pub struct UpdateProcess {
    pub name: String,
    /// Absent keeps the command.
    #[serde(default)]
    #[ts(optional)]
    pub command: Option<String>,
    /// Absent keeps the directory; "" clears it.
    #[serde(default)]
    #[ts(optional)]
    pub cwd: Option<String>,
    #[serde(default)]
    pub auto_restart: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "processes.ts")]
pub struct UpdatedProcess {
    pub process_id: String,
    pub pty_process_id: Option<String>,
    pub restarted: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "processes.ts")]
pub struct RenameProcess {
    pub name: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "processes.ts")]
pub struct StoppedProcess {
    pub process_id: String,
    pub status: ProcessStatus,
}

#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "processes.ts")]
pub struct ClosedProcesses {
    /// The process and every descendant it closed.
    pub closed: Vec<String>,
}

impl ProcessStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Exited => "exited",
            Self::Failed => "failed",
            Self::Stopped => "stopped",
            Self::Closed => "closed",
        }
    }
}

impl Activity {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Working => "working",
            Self::Thinking => "thinking",
            Self::Idle => "idle",
            Self::Permission => "permission",
            Self::Question => "question",
            Self::Error => "error",
            Self::Unknown => "unknown",
        }
    }
}
