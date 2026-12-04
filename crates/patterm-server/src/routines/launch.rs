//! What a routine needs from agent launching (M4) and bots (M7), one
//! function each. Until those land, each says it can't, and the routine
//! does what the TypeScript server did when that dependency failed: a run
//! that can't start fails with the reason, and a report a bot can't take
//! reaches the owner as a notification instead.

use crate::mcp::refused;

/// A run's agent, as `HarnessLauncher.launch` took it.
#[derive(Clone, Debug)]
pub struct Launch {
    pub harness: String,
    pub preset: Option<String>,
    pub model: Option<String>,
    pub reasoning: Option<String>,
    pub service_tier: Option<String>,
    /// The routine's project, or the assistant's for a workspace routine.
    pub project_id: String,
    /// A workspace routine's directory; a project routine's runs start in
    /// its worktree or the project's directory.
    pub cwd: Option<String>,
    pub worktree_id: Option<String>,
    /// `routine` for a workspace routine, which reads across projects;
    /// `orchestrator` otherwise.
    pub session_role: &'static str,
    pub name: String,
    pub initial_prompt: String,
}

/// The run's agent.
#[derive(Clone, Debug)]
pub struct Started {
    pub process_id: String,
    pub session_id: String,
}

/// Starts a run's agent, with no actor and no parent: the scheduler is its
/// parent, and its `report_to_parent` comes to [`super::Routines::report`].
///
/// M4 wires this to `agents::launch` with the plan above.
pub async fn start(_launch: Launch) -> laravel::Result<Started> {
    Err(refused(
        "this server can't start agents yet; agent launching arrives with M4",
    ))
}

/// Stops a run's agent once it has reported and stayed idle. M4 wires this
/// to stopping an Integrated agent.
pub async fn stop(_process_id: &str) -> laravel::Result<()> {
    Err(refused(
        "this server can't stop agents yet; agent launching arrives with M4",
    ))
}

/// Whether `reference`, a preset's ID or name in any case, names one of
/// `harness`'s presets, as `findPresetByRef` read the harness preset
/// settings. M4 wires this to `harness::presets::read`.
pub async fn preset_exists(_harness: &str, _reference: &str) -> laravel::Result<bool> {
    Err(refused(
        "this server can't read harness presets yet, so a routine can't name one; choose a model or the harness default",
    ))
}

/// How a bot took a report.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Handoff {
    Delivered,
    /// The acknowledgement was lost, so it may or may not have arrived.
    Uncertain,
}

/// What a bot is told about the report it filters.
#[derive(Clone, Debug)]
pub struct Report {
    pub run_id: String,
    pub routine_name: String,
    pub project_id: Option<String>,
    pub report: String,
}

/// Gives a run's report to a bot, or the assistant, as an agent message
/// from the run's agent. Errs when that bot isn't running. The bots work
/// wires this to `BotRelay`'s agent messages.
pub async fn hand_to_bot(
    _bot_id: &str,
    _process_id: &str,
    _text: &str,
    _report: Report,
) -> laravel::Result<Handoff> {
    Err(refused("this server can't run bots yet"))
}
