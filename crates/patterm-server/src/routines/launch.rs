//! What a routine needs from agents and bots, one function each. Bots
//! aren't ported yet, so a report a bot can't take reaches the owner as a
//! notification instead, as the TypeScript server did when a bot was down.

use patterm_protocol::harnesses::HarnessId;

use crate::agents;
use crate::app::App;
use crate::database::Database;
use crate::error::{AppError, AppResult};
use crate::harnesses::presets;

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

/// Starts a run's agent with its first prompt, with no actor and no parent:
/// the scheduler is its parent, and its `report_to_parent` comes to
/// [`super::Routines::report`].
pub async fn start(app: &App, launch: Launch) -> AppResult<Started> {
    let harness = HarnessId::parse(&launch.harness)
        .ok_or_else(|| AppError::refused(format!("unknown harness: {}", launch.harness)))?;
    let launched = agents::start::start(
        app,
        agents::start::Request {
            harness: Some(harness),
            preset: launch.preset,
            model: launch.model,
            reasoning: launch.reasoning,
            service_tier: launch.service_tier,
            project_id: launch.project_id,
            worktree_id: launch.worktree_id,
            cwd: launch.cwd,
            actor_id: None,
            parent_process_id: None,
            session_role: launch.session_role.to_owned(),
            bot_id: None,
            name: Some(launch.name),
            initial_prompt: Some(launch.initial_prompt),
            prompt_from_owner: false,
            initial_attachments: Vec::new(),
            resume: None,
            handoff: None,
        },
    )
    .await?;
    Ok(Started {
        process_id: launched.process_id,
        session_id: launched.session_id,
    })
}

/// Stops a run's agent once it has reported and stayed idle.
pub async fn stop(app: &App, process_id: &str) -> AppResult<()> {
    app.agents.stop(app, process_id).await
}

/// Whether `reference`, a preset's ID or name in any case, names one of
/// `harness`'s presets.
pub async fn preset_exists(db: &Database, harness: &str, reference: &str) -> AppResult<bool> {
    let settings = presets::read(db).await?;
    Ok(presets::find_by_ref(&settings, reference, HarnessId::parse(harness)).is_some())
}

/// How a bot took a report.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Handoff {
    Delivered,
    /// Held by Focus mode; it reaches the bot when focus ends.
    Queued,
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

/// How a routine report reaches its owner when a bot can no longer take it.
/// It rides with a scoped prompt so a held or woken prompt can still fall
/// back after the source project is revoked.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Fallback {
    pub run_id: String,
    pub process_id: String,
    pub title: String,
    pub body: String,
}

/// Gives a run's report to a bot, or the assistant, as an agent message
/// from the run's agent. A Focus hold returns [`Handoff::Queued`]; a bot
/// that isn't running errs so the caller falls back to the user.
pub async fn hand_to_bot(
    app: &App,
    bot_id: &str,
    process_id: &str,
    text: &str,
    report: Report,
) -> AppResult<Handoff> {
    app.bots_relay
        .deliver_routine_report(app, bot_id, &report, process_id, text)
        .await
}
