//! Starting an Integrated agent from what a user or agent asked for: the
//! preset, the installed CLI, the working directory, then the launch and
//! its first prompt (TypeScript `HarnessLauncher.launch`).

use axum::http::StatusCode;
use patterm_protocol::harnesses::{AgentCapabilities, HarnessId};

use super::launch::{self, HandoffPlan, Launched, Plan, Resume};
use super::prompts::Resolved;
use crate::app::App;
use crate::database::Database;
use crate::error::{AppError, AppResult};
use crate::harnesses::presets::{self, LaunchRequest, LaunchSelection};

/// A launch as its caller asked for it.
#[derive(Clone, Debug, Default)]
pub struct Request {
    pub harness: Option<HarnessId>,
    pub preset: Option<String>,
    pub model: Option<String>,
    pub reasoning: Option<String>,
    pub service_tier: Option<String>,
    pub project_id: String,
    pub worktree_id: Option<String>,
    /// Overrides the worktree's or project's directory.
    pub cwd: Option<String>,
    pub actor_id: Option<String>,
    pub parent_process_id: Option<String>,
    pub session_role: String,
    pub bot_id: Option<String>,
    pub name: Option<String>,
    pub initial_prompt: Option<String>,
    /// Whether the owner wrote the first prompt (`Resolved::from_owner`).
    pub prompt_from_owner: bool,
    /// Uploads sent with the first prompt.
    pub initial_attachments: Vec<patterm_protocol::agents::AgentAttachment>,
    pub resume: Option<Resume>,
    pub handoff: Option<HandoffPlan>,
}

/// Launches the agent and sends its first prompt. Closing a parent can drop
/// the MCP call that started its child, so the launch owns its cleanup.
pub async fn start(app: &App, request: Request) -> AppResult<Launched> {
    let app = app.clone();
    tokio::spawn(async move { start_agent(&app, request).await })
        .await
        .map_err(AppError::internal)?
}

async fn start_agent(app: &App, request: Request) -> AppResult<Launched> {
    let role = request.session_role.as_str();
    if role == "bot" && request.bot_id.is_none() {
        return Err(AppError::refused(
            "bot sessions, and only they and the assistant, have a bot_id",
        ));
    }
    if role != "bot" && role != "assistant" && request.bot_id.is_some() {
        return Err(AppError::refused(
            "bot sessions, and only they and the assistant, have a bot_id",
        ));
    }
    let selection = selection(&app.db, &request).await?;
    let harness = selection.harness;
    if selection.service_tier.is_some() && !AgentCapabilities::of(harness).features.service_tier {
        return Err(AppError::refused(format!(
            "{} does not support service tier overrides",
            harness.label()
        )));
    }
    let executable = crate::harnesses::executable(&app.db, harness)
        .await?
        .ok_or_else(|| AppError::refused(format!("harness not available: {}", harness.as_str())))?;
    // Checked before the launch, so a missing upload never leaves an agent
    // behind. References need the agent's directory; attachments don't.
    let (_, attachments) = if request.initial_attachments.is_empty() {
        (Vec::new(), Vec::new())
    } else {
        super::files::resolve(app, "", &[], &request.initial_attachments).await?
    };
    let cwd = match request.cwd.clone() {
        Some(cwd) => cwd,
        None => directory(&app.db, &request.project_id, request.worktree_id.as_deref()).await?,
    };

    // Held until the agent is tracked, so removing the project either
    // waits for it or finds it live and stops it.
    let entry = crate::processes::enter(app, &request.project_id)?;
    let (launched, _info) = launch::launch(
        app,
        Plan {
            harness: harness.as_str().to_owned(),
            executable,
            model: selection.model,
            reasoning: selection.reasoning,
            service_tier: selection.service_tier,
            project_id: request.project_id.clone(),
            worktree_id: request.worktree_id.clone(),
            cwd,
            actor_id: request.actor_id.clone(),
            parent_process_id: request.parent_process_id.clone(),
            session_role: request.session_role.clone(),
            bot_id: request.bot_id.clone(),
            name: request.name.clone(),
            resume: request.resume.clone(),
            replacing: None,
            sandbox: None,
            handoff: request.handoff.clone(),
        },
    )
    .await?;

    // Followed before the first prompt, so its turn is tracked even when
    // nobody opens the conversation.
    if let Err(error) = app.agents.track(app, &launched.session_id).await {
        abandon(app, &launched, &error.to_string()).await;
        return Err(error);
    }
    // A close that found the agent before it was followed ended its rows
    // but had no CLI to stop. Its rows are ended before that close stops
    // anything, so a close either stops the followed agent or is seen here.
    let ended = match launch::ended_meanwhile(&app.db, &launched.session_id).await {
        Ok(ended) => ended,
        Err(error) => {
            abandon(app, &launched, &error.to_string()).await;
            return Err(error);
        }
    };
    if ended {
        if let Err(error) = app.agents.stop(app, &launched.process_id).await {
            tracing::warn!(%error, process = launched.process_id, "an agent closed while it started would not stop");
        }
        return Err(AppError::http(
            StatusCode::CONFLICT,
            format!("process {} closed while it started", launched.process_id),
        ));
    }
    drop(entry);
    let prompt = request
        .initial_prompt
        .as_deref()
        .map(str::trim)
        .unwrap_or_default();
    if !prompt.is_empty() || !attachments.is_empty() {
        let sent = app
            .agents
            .send(
                app,
                &launched.process_id,
                Resolved {
                    text: prompt.to_owned(),
                    attachments,
                    from_owner: request.prompt_from_owner,
                    ..Resolved::default()
                },
            )
            .await;
        if let Err(error) = sent {
            abandon(app, &launched, &error.to_string()).await;
            return Err(error);
        }
    }
    Ok(launched)
}

/// Validates a handoff target harness, resolved model/reasoning/service-tier
/// selection, installed CLI, and OpenCode `provider/model` format before a live
/// handoff stops its source agent.
pub(super) async fn validate_handoff_target(
    db: &Database,
    harness: HarnessId,
    model: Option<String>,
    reasoning: Option<String>,
    service_tier: Option<String>,
) -> AppResult<LaunchSelection> {
    let probe = Request {
        harness: Some(harness),
        model,
        reasoning,
        service_tier,
        // `handoff` is `Some` in `start::selection` only to bypass the default
        // preset when an explicit model is supplied; mirror that rule here.
        ..Request::default()
    };
    let explicit_reasoning = probe
        .reasoning
        .as_deref()
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(str::to_owned);
    let selection = if probe
        .model
        .as_deref()
        .map(str::trim)
        .is_some_and(|v| !v.is_empty())
    {
        LaunchSelection {
            harness,
            model: probe.model.clone(),
            reasoning: explicit_reasoning,
            service_tier: probe.service_tier.clone(),
            preset_id: None,
            preset_name: None,
        }
    } else {
        let mut resolved = selection(db, &probe).await?;
        if let Some(reasoning) = explicit_reasoning {
            resolved.reasoning = Some(reasoning);
        }
        resolved
    };
    if selection.service_tier.is_some()
        && !AgentCapabilities::of(selection.harness)
            .features
            .service_tier
    {
        return Err(AppError::refused(format!(
            "{} does not support service tier overrides",
            selection.harness.label()
        )));
    }
    if selection.harness == HarnessId::OpenCode
        && let Some(model) = selection.model.as_deref()
        && !model
            .split_once('/')
            .is_some_and(|(provider, id)| !provider.is_empty() && !id.is_empty())
    {
        return Err(AppError::refused(format!(
            "OpenCode model must be provider/model, got '{model}'"
        )));
    }
    crate::harnesses::executable(db, selection.harness)
        .await?
        .ok_or_else(|| {
            AppError::refused(format!(
                "{} is not installed or available on this host",
                launch::display_name(selection.harness.as_str())
            ))
        })?;
    Ok(selection)
}

/// Fresh launches fall back to the harness's default preset. A resumed
/// conversation or a bot keeps its own settings unless a preset is named.
async fn selection(db: &Database, request: &Request) -> AppResult<LaunchSelection> {
    let given = |value: &Option<String>| {
        value
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
    };
    if (request.resume.is_some()
        || request.bot_id.is_some()
        || (request.handoff.is_some() && given(&request.model).is_some()))
        && given(&request.preset).is_none()
    {
        let harness = request
            .harness
            .ok_or_else(|| AppError::refused("harness or preset is required"))?;
        return Ok(LaunchSelection {
            harness,
            model: given(&request.model),
            reasoning: given(&request.reasoning),
            service_tier: given(&request.service_tier),
            preset_id: None,
            preset_name: None,
        });
    }
    let mut resolved = presets::launch_selection(
        db,
        &LaunchRequest {
            harness: request.harness,
            preset: request.preset.clone(),
            model: request.model.clone(),
            reasoning: request.reasoning.clone(),
            service_tier: request.service_tier.clone(),
        },
    )
    .await?;
    if request.handoff.is_some()
        && let Some(reasoning) = given(&request.reasoning)
    {
        resolved.reasoning = Some(reasoning);
    }
    Ok(resolved)
}

/// The worktree's directory, else the project's.
async fn directory(
    db: &Database,
    project_id: &str,
    worktree_id: Option<&str>,
) -> AppResult<String> {
    if let Some(worktree_id) = worktree_id {
        let path: Option<String> =
            sqlx::query_scalar("select worktree_path from worktrees where id = ?")
                .bind(worktree_id)
                .fetch_optional(db.read())
                .await?;
        return path.ok_or_else(|| AppError::refused(format!("unknown worktree: {worktree_id}")));
    }
    let path: Option<String> = sqlx::query_scalar("select path from projects where id = ?")
        .bind(project_id)
        .fetch_optional(db.read())
        .await?;
    match path.filter(|path| !path.is_empty()) {
        Some(path) => Ok(path),
        None => std::env::current_dir()
            .map(|dir| dir.to_string_lossy().into_owned())
            .map_err(|error| {
                AppError::http(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("no working directory: {error}"),
                )
            }),
    }
}

/// Ends an agent whose start failed after its CLI came up.
async fn abandon(app: &App, launched: &Launched, error: &str) {
    // Marked failed first: the stop then leaves the status alone.
    if let Err(end) = launch::ended(app, launched, "failed", Some(error)).await {
        tracing::warn!(%end, process = launched.process_id, "a failed agent's rows could not be ended");
    }
    if let Err(stop) = app.agents.stop(app, &launched.process_id).await {
        tracing::debug!(%stop, process = launched.process_id, "a failed agent could not be stopped");
    }
}
