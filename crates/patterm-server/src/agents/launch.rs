//! Launching an Integrated agent: its rows, its private files, and its
//! harness's launch on the current harness host (TypeScript
//! `HarnessLauncher`).
//!
//! The process and session rows are written before the CLI starts, so the
//! agent's helper resolves its identity while the CLI is still loading its
//! tools; the TypeScript server reserved launching identities for this. A
//! launch that fails marks both rows ended.

use std::path::{Path, PathBuf};

use axum::http::StatusCode;
use patterm_protocol::bots::ASSISTANT_BOT_ID;
use patterm_protocol::changes::ChangeTopic;
use patterm_protocol::harness_host::{
    AgyLaunch, ClaudeLaunch, ClaudeRemote, CodexInstructions, CodexLaunch, CodexRemote, Launch,
    OpenCodeDaemon, OpenCodeLaunch, REFUSED_UNMATERIALISED_CODEX_THREAD, SessionInfo, Start,
};
use patterm_protocol::harnesses::HarnessId;
use serde::Serialize;
use serde_json::json;
use sqlx::SqliteConnection;

use super::context;
use super::delivery::{Helper, SessionFiles, uses_code_mode};
use crate::app::App;
use crate::config::ServerConfig;
use crate::database::Database;
use crate::error::{AppError, AppResult};
use crate::hosts::child_environment;
use crate::mcp::external::delivery::LaunchEntries;
use crate::time::now_iso;
use crate::timeline::{Actor, ActorKind, TimelineEvent};

/// Remote sandbox attachment passed to `patterm-host` for a sandboxed session.
#[derive(Clone, Debug)]
pub enum SandboxAttach {
    Codex {
        remote: CodexRemote,
        assigned_branch: Option<String>,
    },
    Claude {
        remote: ClaudeRemote,
        assigned_branch: Option<String>,
    },
}

/// What to launch, with the harness, executable and model already chosen.
#[derive(Clone, Debug)]
pub struct Plan {
    pub harness: String,
    pub executable: PathBuf,
    pub model: Option<String>,
    pub reasoning: Option<String>,
    pub service_tier: Option<String>,
    pub project_id: String,
    pub worktree_id: Option<String>,
    pub cwd: String,
    /// Who asked: an agent's session ID, or `user`.
    pub actor_id: Option<String>,
    pub parent_process_id: Option<String>,
    pub session_role: String,
    pub bot_id: Option<String>,
    /// The name the user or agent gave it.
    pub name: Option<String>,
    pub resume: Option<Resume>,
    /// Keeps the process ID and session of an agent being restarted.
    pub replacing: Option<Replacing>,
    /// Remote Sprites sandbox attachment, when `placement == 'sandbox'`.
    pub sandbox: Option<SandboxAttach>,
    /// Cross-harness handoff metadata and compact seed context.
    pub handoff: Option<HandoffPlan>,
}

/// Cross-harness handoff context recorded on the new session and appended to
/// its launch instructions.
#[derive(Clone, Debug)]
pub struct HandoffPlan {
    pub from_session_id: Option<String>,
    /// Verified predecessor session authorised to transfer context (secrets,
    /// open todo assignments, worktree links, scratchpads, references). Kept
    /// separate from `from_session_id` so transcript-only links or kept live
    /// agents never lose ownership of their secrets or todos.
    pub inherit_from_session_id: Option<String>,
    pub from_conversation_id: Option<String>,
    pub meta: patterm_protocol::conversation::HandoffInfo,
    /// Compact deterministic handoff seed appended to the agent's launch context.
    pub seed_context: String,
    /// Preserves sidebar activity ordering when replacing a live agent.
    pub activity_at: Option<String>,
}

/// A conversation to continue.
#[derive(Clone, Debug, Default)]
pub struct Resume {
    pub resume_id: String,
    /// The imported history conversation this resume came from, named in
    /// the session's startup event without storing the provider's native ID.
    pub resumed_conversation_id: Option<String>,
    /// The session it came from, whose todos and links it inherits.
    pub source_session_id: Option<String>,
    /// A restart picks up changed MCP servers.
    pub reconnect_mcp: bool,
    pub restore_saved_settings: bool,
    /// Captured before stopping the predecessor, which updates its exit time.
    pub restart_activity_at: Option<String>,
}

/// The rows a relaunch reuses: the process keeps its ID and place.
#[derive(Clone, Debug)]
pub struct Replacing {
    pub process_id: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct Launched {
    pub session_id: String,
    pub process_id: String,
    pub harness: String,
    pub name: String,
}

pub fn display_name(harness: &str) -> &'static str {
    HarnessId::parse(harness).map_or("Agent", HarnessId::label)
}

/// The context to send and, for a bot, the digest of its base instructions.
async fn context_of(app: &App, plan: &Plan, figures: bool) -> AppResult<(String, Option<String>)> {
    if let Some(attach) = &plan.sandbox {
        let (remote_dir, assigned_branch) = match attach {
            SandboxAttach::Codex {
                remote,
                assigned_branch,
            } => (remote.remote_cwd.as_str(), assigned_branch.as_deref()),
            SandboxAttach::Claude {
                remote,
                assigned_branch,
            } => (remote.remote_cwd.as_str(), assigned_branch.as_deref()),
        };
        return Ok((
            context::sandbox(&plan.project_id, remote_dir, assigned_branch),
            None,
        ));
    }
    let role = plan.session_role.as_str();
    if matches!(role, "assistant" | "bot") {
        let bot_id = plan.bot_id.as_deref().unwrap_or(ASSISTANT_BOT_ID);
        return app.bots.context(&app.db, bot_id, &plan.harness).await;
    }
    let namespaces = if uses_code_mode(&plan.harness) {
        Some(crate::mcp::code_mode::external_namespaces(app).await?)
    } else {
        None
    };
    let mut text = if role == "routine" {
        context::routine(namespaces.as_deref())
    } else {
        context::project(
            &plan.project_id,
            figures,
            namespaces.as_deref(),
            role == "child",
        )
    };
    if let Some(handoff) = &plan.handoff
        && !handoff.seed_context.trim().is_empty()
    {
        text = append_handoff_seed(&text, &handoff.seed_context);
    }
    Ok((text, None))
}

/// The most a launch context holds as JSON (safe inside OpenCode's 8 KiB cap).
const HANDOFF_CONTEXT_BYTES: usize = 7900;

/// Appends a handoff seed to base project context while staying inside
/// `HANDOFF_CONTEXT_BYTES` (JSON-encoded).
fn append_handoff_seed(base: &str, seed: &str) -> String {
    let json_len = |value: &str| serde_json::to_string(value).map_or(usize::MAX, |json| json.len());
    let joined = format!("{base}\n\n{seed}");
    if json_len(&joined) <= HANDOFF_CONTEXT_BYTES {
        return joined;
    }
    let mut chars: Vec<char> = seed.chars().collect();
    while chars.len() > 64 {
        let cut = chars.len().div_ceil(8).max(32);
        chars.truncate(chars.len().saturating_sub(cut));
        let mut clipped: String = chars.iter().collect();
        clipped.push('…');
        let candidate = format!("{base}\n\n{clipped}");
        if json_len(&candidate) <= HANDOFF_CONTEXT_BYTES {
            return candidate;
        }
    }
    base.to_owned()
}

/// Registers a sandboxed session (`placement = 'sandbox'`, `sandbox_id`) and
/// starts it on `patterm-host` with its remote sandbox attachment. Used for
/// native resume of an existing sandboxed workspace (zero local fallback).
pub async fn launch_sandboxed(
    app: &App,
    sandbox_id: &str,
    plan: Plan,
) -> AppResult<(Launched, SessionInfo)> {
    if plan.sandbox.is_none() {
        return Err(AppError::http(
            StatusCode::CONFLICT,
            "Sandboxed launch requires a remote sandbox attachment; refusing local fallback",
        ));
    }
    let identity = format!("mcp_{}", uuid::Uuid::new_v4());
    let name = plan
        .name
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map_or_else(|| display_name(&plan.harness).to_owned(), str::to_owned);
    let registered =
        register_with_placement(app, &plan, &identity, &name, Some(sandbox_id)).await?;
    let indexed = registered.session_id.clone();
    let indexed_app = app.clone();
    tokio::spawn(async move { crate::search::reindex_session(&indexed_app.db, &indexed).await });
    let launched = Launched {
        session_id: registered.session_id.clone(),
        process_id: registered.process_id.clone(),
        harness: plan.harness.clone(),
        name,
    };
    match start_reserved(app, &launched, &identity, &plan).await {
        Ok(info) => {
            if let Some(predecessor) = &registered.predecessor {
                inherit(&app.db, &launched.session_id, &plan.project_id, predecessor).await?;
            }
            Ok((launched, info))
        }
        Err(error) => {
            ended(app, &launched, "failed", Some(&error.to_string())).await?;
            sqlx::query("update sessions set resume_id = null where id = ?")
                .bind(&launched.session_id)
                .execute(app.db.write())
                .await?;
            SessionFiles::existing(&app.config, &launched.session_id).remove();
            Err(error)
        }
    }
}

/// Starts a harness session on `patterm-host` for an already-reserved
/// `session_id` and `process_id` (used by async sandbox provisioning).
pub async fn start_reserved(
    app: &App,
    launched: &Launched,
    identity: &str,
    plan: &Plan,
) -> AppResult<SessionInfo> {
    let config = &app.config;
    let files = SessionFiles::create(config, &launched.session_id)
        .map_err(|error| failed(format!("the agent's files could not be written: {error}")))?;
    let saved = saved_settings(&app.db, plan, &launched.session_id).await?;
    let figures = crate::figures::enabled(&app.db).await?;
    let (context, mut instructions) = context_of(app, plan, figures).await?;
    // Sandboxed agents NEVER receive host-local external MCP servers.
    let external = if plan.sandbox.is_some() {
        match plan.harness.as_str() {
            "claude" => LaunchEntries::Claude(serde_json::Map::new()),
            "codex" => LaunchEntries::Codex {
                overrides: Vec::new(),
                env: Vec::new(),
                headers_helpers: Vec::new(),
            },
            _ => LaunchEntries::Claude(serde_json::Map::new()),
        }
    } else {
        let helper = Helper::of(config);
        crate::mcp::external::delivery::launch_entries(
            app,
            &plan.harness,
            &helper.binary,
            &helper.socket,
            &files.identity_file(),
            Path::new(&plan.cwd),
        )
        .await?
    };
    // Sandboxed sessions keep manual/on-request permissions (never host auto-approval).
    let auto_managed = if plan.sandbox.is_some() {
        false
    } else {
        app.auto_permissions
            .settings(&app.db)
            .await
            .unwrap_or_default()
            .manages_harness(&plan.harness, &plan.session_role)
    };
    let mut launch = assemble(
        config,
        plan,
        &files,
        identity,
        &saved,
        context,
        external,
        auto_managed,
    )?;
    if let Launch::Codex(codex) = &mut launch {
        codex.instructions =
            codex_instructions(&app.db, codex.resume_id.as_deref(), instructions.take()).await?;
    }
    let start = Start {
        session_id: launched.session_id.clone(),
        images: Some(config.transcript_images()),
        launch,
    };
    let info = app
        .harnesses
        .start(&app.supervisor, start)
        .await
        .map_err(launch_failure)?;
    record_started(app, plan, launched, &info).await?;
    Ok(info)
}

/// Registers the agent and starts it. Returns once the harness host holds
/// the session; its first prompt is the caller's to send.
pub async fn launch(app: &App, plan: Plan) -> AppResult<(Launched, SessionInfo)> {
    let config = &app.config;
    let harnesses = &app.harnesses;
    let supervisor = &app.supervisor;
    let identity = format!("mcp_{}", uuid::Uuid::new_v4());
    let name = plan
        .name
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map_or_else(|| display_name(&plan.harness).to_owned(), str::to_owned);
    let registered = register(app, &plan, &identity, &name).await?;
    // Off the launch's path, as the TypeScript launcher's setImmediate was.
    let indexed = registered.session_id.clone();
    let indexed_app = app.clone();
    tokio::spawn(async move { crate::search::reindex_session(&indexed_app.db, &indexed).await });
    let launched = Launched {
        session_id: registered.session_id.clone(),
        process_id: registered.process_id.clone(),
        harness: plan.harness.clone(),
        name,
    };

    let started: Result<SessionInfo, AttemptFailure> = async {
        let files = SessionFiles::create(config, &launched.session_id)
            .map_err(|error| failed(format!("the agent's files could not be written: {error}")))?;
        let saved = saved_settings(&app.db, &plan, &launched.session_id).await?;
        // Agents hear about figure rendering only while figures are on.
        let figures = crate::figures::enabled(&app.db).await?;
        let (context, mut instructions) = context_of(app, &plan, figures).await?;
        // The user's MCP servers, in this harness's form behind Patterm's
        // shims.
        let helper = Helper::of(config);
        let external = crate::mcp::external::delivery::launch_entries(
            app,
            &plan.harness,
            &helper.binary,
            &helper.socket,
            &files.identity_file(),
            Path::new(&plan.cwd),
        )
        .await?;
        let auto_cfg = app
            .auto_permissions
            .settings(&app.db)
            .await
            .unwrap_or_default();
        let auto_managed = auto_cfg.manages_harness(&plan.harness, &plan.session_role);
        let mut launch = assemble(
            config,
            &plan,
            &files,
            &identity,
            &saved,
            context,
            external,
            auto_managed,
        )?;
        if let Launch::Codex(codex) = &mut launch {
            codex.instructions =
                codex_instructions(&app.db, codex.resume_id.as_deref(), instructions.take())
                    .await?;
        }
        // A resumed OpenCode session goes on settling what it was tracking.
        if let (Launch::OpenCode(opencode), Some(resume)) = (&mut launch, &plan.resume) {
            opencode.tracked = super::opencode::tracked(&app.db, &resume.resume_id).await?;
        }
        let start = Start {
            session_id: launched.session_id.clone(),
            images: Some(config.transcript_images()),
            launch,
        };
        if let Some(instructions) = instructions {
            // A host can survive the server as soon as it accepts the launch.
            sqlx::query(
                "update sessions set runtime_state = json_set(
                   coalesce(runtime_state, '{}'), '$.botInstructions', ?) where id = ?",
            )
            .bind(instructions)
            .bind(&launched.session_id)
            .execute(app.db.write())
            .await
            .map_err(AppError::from)?;
        }
        match harnesses.start_checked(supervisor, start).await {
            Ok(info) => Ok(info),
            Err(crate::harness::StartFailure::Failed(error)) => {
                Err(AttemptFailure::failed(launch_failure(error)))
            }
            Err(crate::harness::StartFailure::Uncertain { error, generation }) => {
                Err(AttemptFailure::uncertain(launch_failure(error), generation))
            }
        }
    }
    .await;
    match started {
        Ok(info) => {
            let booked = book_launch(
                app,
                &plan,
                &launched,
                &info,
                registered.predecessor.as_deref(),
            )
            .await;
            match booked {
                Ok(()) => Ok((launched, info)),
                Err(error) => {
                    abandon_started(app, &launched, &error).await;
                    Err(error)
                }
            }
        }
        Err(AttemptFailure {
            error,
            uncertain: Some(generation),
            ..
        }) => {
            // Keep the resume reservation until the host confirms the outcome.
            tracing::warn!(%error, session = %launched.session_id, "a launch acknowledgement was lost; watching for its host session");
            let app = app.clone();
            let predecessor = registered.predecessor;
            let message = error.to_string();
            tokio::spawn(async move {
                settle_uncertain_launch(app, plan, launched, predecessor, generation, message)
                    .await;
            });
            Err(error)
        }
        Err(AttemptFailure { error, .. }) => {
            retire_unstarted(app, &launched, &error.to_string()).await?;
            Err(error)
        }
    }
}

/// A launch error and, when the host might still hold the started CLI, the
/// generation to watch.
struct AttemptFailure {
    error: AppError,
    uncertain: Option<String>,
}

impl AttemptFailure {
    fn failed(error: AppError) -> Self {
        Self {
            error,
            uncertain: None,
        }
    }

    fn uncertain(error: AppError, generation: String) -> Self {
        Self {
            error,
            uncertain: Some(generation),
        }
    }
}

impl From<AppError> for AttemptFailure {
    fn from(error: AppError) -> Self {
        Self::failed(error)
    }
}

/// A launch the host never took: end its rows, release the conversation's
/// reservation and remove its private files.
async fn retire_unstarted(app: &App, launched: &Launched, message: &str) -> AppResult<()> {
    ended(app, launched, "failed", Some(message)).await?;
    // It never held the conversation, so a later resume takes context from
    // the session that did.
    sqlx::query("update sessions set resume_id = null where id = ?")
        .bind(&launched.session_id)
        .execute(app.db.write())
        .await?;
    SessionFiles::existing(&app.config, &launched.session_id).remove();
    Ok(())
}

async fn book_launch(
    app: &App,
    plan: &Plan,
    launched: &Launched,
    info: &SessionInfo,
    predecessor: Option<&str>,
) -> AppResult<()> {
    if let Some(predecessor) = predecessor {
        inherit(&app.db, &launched.session_id, &plan.project_id, predecessor).await?;
    }
    record_started(app, plan, launched, info).await
}

/// Follows a launch whose acknowledgement was lost until either the host
/// lists its session or the generation that held the start is gone.
async fn settle_uncertain_launch(
    app: App,
    plan: Plan,
    launched: Launched,
    predecessor: Option<String>,
    generation: String,
    message: String,
) {
    let Some(harness) = HarnessId::parse(&plan.harness) else {
        retire_logged(
            &app,
            &launched,
            &message,
            "unknown harness while settling a lost start",
        )
        .await;
        return;
    };
    match app
        .harnesses
        .watch_start(&app.supervisor, &generation, &launched.session_id, harness)
        .await
    {
        crate::harness::StartResolution::Stopped => {
            tracing::debug!(
                session = %launched.session_id,
                "Patterm is stopping; leaving a lost launch for boot reconciliation"
            );
        }
        crate::harness::StartResolution::Missing => {
            tracing::warn!(
                session = %launched.session_id,
                "the host no longer holds a pending lost launch; retiring the launch"
            );
            retire_logged(
                &app,
                &launched,
                &message,
                "a lost launch could not be retired",
            )
            .await;
        }
        crate::harness::StartResolution::Found(info) if info.ended || info.failure.is_some() => {
            if let Err(error) = app.harnesses.stop(&launched.session_id).await {
                tracing::warn!(
                    %error,
                    session = %launched.session_id,
                    "a failed late launch's session would not stop"
                );
            }
            let reason = info.failure.as_deref().unwrap_or(&message);
            retire_logged(
                &app,
                &launched,
                reason,
                "a failed late launch could not be retired",
            )
            .await;
        }
        crate::harness::StartResolution::Found(info) => {
            match ended_meanwhile(&app.db, &launched.session_id).await {
                Ok(true) => {
                    // The agent was closed while its launch was uncertain.
                    // Stop any CLI the host started after all.
                    if let Err(error) = app.harnesses.stop(&launched.session_id).await {
                        tracing::warn!(
                            %error,
                            session = %launched.session_id,
                            "a late launch for a closed agent would not stop"
                        );
                    }
                    return;
                }
                Err(error) => {
                    abandon_started(&app, &launched, &error).await;
                    return;
                }
                Ok(false) => {}
            }
            let adopted: AppResult<()> = async {
                book_launch(&app, &plan, &launched, &info, predecessor.as_deref()).await?;
                app.agents.track(&app, &launched.session_id).await
            }
            .await;
            if let Err(error) = adopted {
                tracing::warn!(%error, session = %launched.session_id, "could not adopt late start");
                abandon_started(&app, &launched, &error).await;
                return;
            }
            crate::events::data_changed(&app, &[ChangeTopic::Workbench, ChangeTopic::Context])
                .await;
        }
    }
}

async fn retire_logged(app: &App, launched: &Launched, message: &str, warning: &str) {
    if let Err(error) = retire_unstarted(app, launched, message).await {
        tracing::warn!(%error, session = %launched.session_id, "{warning}");
    }
}

/// The CLI is live but its session could not be recorded. Stop it before
/// ending the rows or clearing the resume reservation; if the stop itself
/// cannot be confirmed, keep the reservation conservative.
async fn abandon_started(app: &App, launched: &Launched, error: &AppError) {
    if let Err(stop) = app.harnesses.stop(&launched.session_id).await {
        tracing::warn!(
            %stop,
            session = %launched.session_id,
            "an agent whose session could not be recorded would not stop; keeping its reservation"
        );
        return;
    }
    let ended_ok = match ended(app, launched, "failed", Some(&error.to_string())).await {
        Ok(()) => true,
        Err(end) => {
            tracing::warn!(
                %end,
                session = %launched.session_id,
                "a stopped launch's rows could not be ended"
            );
            false
        }
    };
    if ended_ok
        && let Err(clear) = sqlx::query("update sessions set resume_id = null where id = ?")
            .bind(&launched.session_id)
            .execute(app.db.write())
            .await
    {
        tracing::warn!(
            %clear,
            session = %launched.session_id,
            "a failed launch's resume reservation stayed"
        );
    }
    SessionFiles::existing(&app.config, &launched.session_id).remove();
}

/// Starts a hibernated agent's CLI again under its own session, MCP
/// identity and conversation, with the settings it last saved (TypeScript
/// `HarnessLauncher.wakeIntegrated`). It leaves `hibernatedAt` for the
/// caller to clear once the agent is followed, so a failed wake, or a
/// restart before it's followed, keeps it hibernated.
pub async fn wake(app: &App, session_id: &str) -> AppResult<()> {
    #[derive(sqlx::FromRow)]
    struct Row {
        process_id: String,
        project_id: String,
        harness: String,
        model: Option<String>,
        reasoning: Option<String>,
        service_tier: Option<String>,
        cwd: Option<String>,
        process_cwd: Option<String>,
        worktree_id: Option<String>,
        resume_id: Option<String>,
        session_role: String,
        bot_id: Option<String>,
        mcp_identity: Option<String>,
        display_name: Option<String>,
        parent_process_id: Option<String>,
        saved: Option<String>,
        placement: String,
    }
    let row = sqlx::query_as::<_, Row>(
        "select sessions.process_id, sessions.project_id, sessions.harness, sessions.model,
           sessions.reasoning, sessions.service_tier, sessions.cwd, processes.cwd as process_cwd,
           sessions.worktree_id, sessions.resume_id, sessions.session_role, sessions.bot_id,
           sessions.mcp_identity, sessions.display_name, processes.parent_process_id,
           json_extract(sessions.runtime_state, '$.saved') as saved,
           sessions.placement
         from sessions join processes on processes.id = sessions.process_id
         where sessions.id = ? and sessions.exited_at is null and processes.status = 'running'",
    )
    .bind(session_id)
    .fetch_optional(app.db.read())
    .await?
    .ok_or_else(|| unwakeable("it has ended".to_owned()))?;
    if row.placement == "sandbox" {
        return Err(unwakeable(
            "sandboxed agents resume via their sandbox workspace, never locally".to_owned(),
        ));
    }
    let (Some(resume_id), Some(identity)) = (row.resume_id.clone(), row.mcp_identity.clone())
    else {
        return Err(unwakeable("it has no conversation to resume".to_owned()));
    };
    let cwd = row
        .cwd
        .or(row.process_cwd)
        .unwrap_or_else(|| "/".to_owned());
    if matches!(Path::new(&cwd).try_exists(), Ok(false)) {
        // The CLI would only report "No such file or directory", as if it were the one missing.
        return Err(AppError::http(
            StatusCode::CONFLICT,
            format!(
                "The agent can't wake because its folder is missing: {cwd}. Its conversation is saved. Put the folder back, then try again."
            ),
        ));
    }
    let harness = HarnessId::parse(&row.harness)
        .ok_or_else(|| unwakeable(format!("unknown harness: {}", row.harness)))?;
    let executable = crate::harnesses::executable(&app.db, harness)
        .await?
        .ok_or_else(|| unwakeable(format!("harness not available: {}", row.harness)))?;
    let config = &app.config;
    let harnesses = &app.harnesses;
    let supervisor = &app.supervisor;
    let plan = Plan {
        harness: row.harness.clone(),
        executable,
        model: row.model,
        reasoning: row.reasoning,
        service_tier: row.service_tier,
        project_id: row.project_id,
        worktree_id: row.worktree_id,
        cwd,
        actor_id: None,
        parent_process_id: row.parent_process_id,
        session_role: row.session_role,
        bot_id: row.bot_id,
        name: row.display_name,
        resume: Some(Resume {
            resume_id,
            resumed_conversation_id: None,
            source_session_id: None,
            reconnect_mcp: false,
            restore_saved_settings: true,
            restart_activity_at: None,
        }),
        replacing: Some(Replacing {
            process_id: row.process_id,
        }),
        sandbox: None,
        handoff: None,
    };
    let saved = row
        .saved
        .and_then(|saved| serde_json::from_str(&saved).ok())
        .unwrap_or(serde_json::Value::Null);
    let files = SessionFiles::create(config, session_id)
        .map_err(|error| unwakeable(format!("the agent's files could not be written: {error}")))?;
    let figures = crate::figures::enabled(&app.db).await?;
    let (context, mut instructions) = context_of(app, &plan, figures).await?;
    let helper = Helper::of(config);
    let external = crate::mcp::external::delivery::launch_entries(
        app,
        &plan.harness,
        &helper.binary,
        &helper.socket,
        &files.identity_file(),
        Path::new(&plan.cwd),
    )
    .await?;
    let auto_cfg = app
        .auto_permissions
        .settings(&app.db)
        .await
        .unwrap_or_default();
    let auto_managed = auto_cfg.manages_harness(&plan.harness, &plan.session_role);
    let mut launch = assemble(
        config,
        &plan,
        &files,
        &identity,
        &saved,
        context,
        external,
        auto_managed,
    )?;
    if let Launch::Codex(codex) = &mut launch {
        codex.instructions =
            codex_instructions(&app.db, codex.resume_id.as_deref(), instructions.take()).await?;
    }
    let start = Start {
        session_id: session_id.to_owned(),
        images: Some(config.transcript_images()),
        launch,
    };
    let retry_unmaterialised =
        plan.harness == "codex" && matches!(plan.session_role.as_str(), "assistant" | "bot");
    let info = match harnesses.wake(supervisor, start.clone()).await {
        Ok(info) => info,
        Err(crate::hosts::HostError::StartRefused { reason, .. })
            if retry_unmaterialised && reason == REFUSED_UNMATERIALISED_CODEX_THREAD =>
        {
            tracing::warn!(
                session_id,
                "a hibernated Codex bot's thread was never saved; starting without it"
            );
            let mut fresh = start;
            if let Launch::Codex(codex) = &mut fresh.launch {
                codex.resume_id = None;
                // A fresh thread takes the current instructions as its own;
                // there is no earlier thread to update.
                if let Some(instructions) = &mut codex.instructions {
                    instructions.refresh = false;
                }
            }
            harnesses
                .start(supervisor, fresh)
                .await
                .map_err(|error| wake_failure(session_id, error))?
        }
        Err(error) => return Err(wake_failure(session_id, error)),
    };
    // Decided by the write: a session that ended while its CLI started
    // keeps its end, and the CLI stops again.
    let woken = match sqlx::query(
        "update sessions set resume_id = ?, runtime_state = json_patch(json_set(
           coalesce(runtime_state, '{}'), '$.hostKind', 'harness', '$.epoch', ?), ?)
         where id = ? and exited_at is null",
    )
    .bind(&info.native_id)
    .bind(&info.epoch)
    .bind(
        json!({
            "botInstructions": instructions,
            "codexInstructions": info.codex_instructions,
        })
        .to_string(),
    )
    .bind(session_id)
    .execute(app.db.write())
    .await
    {
        Ok(woken) => woken,
        Err(error) => {
            stop_woken(app, session_id).await;
            return Err(error.into());
        }
    };
    if woken.rows_affected() == 0 {
        if let Err(error) = harnesses.stop(session_id).await {
            tracing::warn!(%error, session_id, "a woken agent whose session ended would not stop");
        }
        return Err(unwakeable("it has ended".to_owned()));
    }
    if let Some(saved) = &info.saved
        && let Err(error) = save_settings(&app.db, session_id, saved).await
    {
        stop_woken(app, session_id).await;
        return Err(error);
    }
    Ok(())
}

/// Stops a CLI whose wake could not record its session; it stays
/// hibernated so a later wake can try again.
async fn stop_woken(app: &App, session_id: &str) {
    if let Err(error) = app.harnesses.stop(session_id).await {
        tracing::warn!(%error, session_id, "a woken agent whose bookkeeping failed would not stop");
    }
}

/// Compare with a digest the harness actually applied to this native thread.
async fn codex_instructions(
    db: &Database,
    thread_id: Option<&str>,
    digest: Option<String>,
) -> AppResult<Option<CodexInstructions>> {
    let Some(digest) = digest else {
        return Ok(None);
    };
    let refresh = if let Some(thread_id) = thread_id {
        let applied: Option<String> = sqlx::query_scalar(
            "select coalesce(json_extract(runtime_state, '$.codexInstructions'),
                             json_extract(runtime_state, '$.adapterData.instructionsHash')) as applied
             from sessions where harness = 'codex' and resume_id = ? and applied is not null
             order by started_at desc, rowid desc limit 1",
        )
        .bind(thread_id)
        .fetch_optional(db.read())
        .await?;
        applied.as_deref() != Some(&digest)
    } else {
        false
    };
    Ok(Some(CodexInstructions { digest, refresh }))
}

/// A host may have applied the instructions, or started a fresh thread,
/// before the previous server could record either. The host's answer is the
/// authority for the live session, so its native ID is persisted even when
/// no instruction digest exists.
pub(super) async fn record_reattached_instructions(
    db: &Database,
    info: &SessionInfo,
) -> AppResult<()> {
    let mut runtime = serde_json::Map::new();
    runtime.insert("hostKind".into(), json!("harness"));
    runtime.insert("epoch".into(), json!(info.epoch));
    if let Some(digest) = &info.codex_instructions {
        runtime.insert("codexInstructions".into(), json!(digest));
    }
    sqlx::query(
        "update sessions set resume_id = ?, runtime_state =
           json_patch(coalesce(runtime_state, '{}'), ?)
         where id = ? and exited_at is null and process_id is not null and harness = ?",
    )
    .bind(&info.native_id)
    .bind(json!(runtime).to_string())
    .bind(&info.session_id)
    .bind(info.harness.as_str())
    .execute(db.write())
    .await?;
    Ok(())
}

/// Each harness's launch, with Patterm's MCP server in its own form.
#[allow(clippy::too_many_arguments)]
fn assemble(
    config: &ServerConfig,
    plan: &Plan,
    files: &SessionFiles,
    identity: &str,
    saved: &serde_json::Value,
    context: String,
    external: LaunchEntries,
    auto_approval_managed: bool,
) -> AppResult<Launch> {
    let saved_text = |key: &str| {
        saved
            .get(key)
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned)
    };
    let saved_flag = |key: &str| {
        saved
            .get(key)
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false)
    };
    let helper = Helper::of(config);
    let cwd = PathBuf::from(&plan.cwd);
    let mut env: Vec<(String, String)> = child_environment().into_iter().collect();
    if plan.sandbox.is_some() {
        crate::sandboxes::runtime::scrub_env(&mut env);
    }
    let resume_id = plan.resume.as_ref().map(|resume| resume.resume_id.clone());
    let io =
        |error: std::io::Error| failed(format!("the agent's files could not be written: {error}"));
    Ok(match plan.harness.as_str() {
        "claude" => {
            if let Some(SandboxAttach::Claude { remote, .. }) = plan.sandbox.clone() {
                Launch::Claude(ClaudeLaunch {
                    executable: plan.executable.clone(),
                    cwd,
                    env,
                    native_id: resume_id
                        .clone()
                        .unwrap_or_else(|| uuid::Uuid::new_v4().to_string()),
                    resume: resume_id.is_some(),
                    mcp_config: PathBuf::new(),
                    context,
                    settings: None,
                    model: plan.model.clone(),
                    effort: plan.reasoning.clone(),
                    auto_approval_managed: false,
                    remote: Some(remote),
                })
            } else {
                files.write_identity(identity).map_err(io)?;
                Launch::Claude(ClaudeLaunch {
                    executable: plan.executable.clone(),
                    cwd,
                    env,
                    native_id: resume_id
                        .clone()
                        .unwrap_or_else(|| uuid::Uuid::new_v4().to_string()),
                    resume: resume_id.is_some(),
                    mcp_config: helper
                        .claude_config(
                            files,
                            match external {
                                LaunchEntries::Claude(servers) => servers,
                                _ => serde_json::Map::new(),
                            },
                        )
                        .map_err(io)?,
                    context,
                    settings: None,
                    model: plan.model.clone(),
                    effort: plan.reasoning.clone(),
                    auto_approval_managed,
                    remote: None,
                })
            }
        }
        "codex" => {
            if let Some(SandboxAttach::Codex { remote, .. }) = plan.sandbox.clone() {
                Launch::Codex(CodexLaunch {
                    executable: plan.executable.clone(),
                    cwd,
                    env,
                    config: Vec::new(),
                    headers_helpers: Vec::new(),
                    identity: None,
                    resume_id,
                    context,
                    instructions: None,
                    model: plan.model.clone().or_else(|| saved_text("model")),
                    effort: plan.reasoning.clone().or_else(|| saved_text("effort")),
                    service_tier: plan
                        .service_tier
                        .clone()
                        .or_else(|| saved_text("service_tier")),
                    service_tier_explicit: plan.service_tier.is_some()
                        || saved_flag("service_tier_explicit"),
                    plan_mode: saved_flag("plan_mode"),
                    answered_plan: saved_text("answered_plan"),
                    auto_approval_managed: false,
                    remote: Some(remote),
                })
            } else {
                env.extend(helper.codex_env());
                let mut config = helper.codex_config();
                let mut headers_helpers = Vec::new();
                if let LaunchEntries::Codex {
                    overrides,
                    env: server_env,
                    headers_helpers: helpers,
                } = external
                {
                    config.extend(overrides);
                    env.extend(server_env);
                    headers_helpers = helpers;
                }
                Launch::Codex(CodexLaunch {
                    executable: plan.executable.clone(),
                    cwd,
                    env,
                    config,
                    headers_helpers,
                    identity: Some(identity.to_owned()),
                    resume_id,
                    context,
                    instructions: None,
                    // What the user picks now wins over what the conversation
                    // last saved.
                    model: plan.model.clone().or_else(|| saved_text("model")),
                    effort: plan.reasoning.clone().or_else(|| saved_text("effort")),
                    service_tier: plan
                        .service_tier
                        .clone()
                        .or_else(|| saved_text("service_tier")),
                    service_tier_explicit: plan.service_tier.is_some()
                        || saved_flag("service_tier_explicit"),
                    plan_mode: saved_flag("plan_mode"),
                    answered_plan: saved_text("answered_plan"),
                    auto_approval_managed,
                    remote: None,
                })
            }
        }
        "agy" => {
            files.write_identity(identity).map_err(io)?;
            Launch::Agy(AgyLaunch {
                executable: plan.executable.clone(),
                cwd,
                env,
                resume_id,
                context,
                model: plan.model.clone(),
                reasoning: plan.reasoning.clone(),
                restore_saved_settings: plan
                    .resume
                    .as_ref()
                    .is_some_and(|resume| resume.restore_saved_settings),
                mcp_servers: {
                    let mut servers = helper.agy_servers(files);
                    if let LaunchEntries::Agy(external) = external {
                        servers.extend(external);
                    }
                    servers
                },
                settings_directory: config.acp_settings_dir(),
                brain: antigravity_brain(),
                auto_approval_managed,
            })
        }
        "opencode" => Launch::OpenCode(OpenCodeLaunch {
            daemon: opencode_daemon(config, &helper, env),
            executable: plan.executable.clone(),
            cwd,
            resume_id,
            name: plan.name.clone(),
            context,
            model: plan.model.clone(),
            reasoning: plan.reasoning.clone(),
            reconnect_mcp: plan
                .resume
                .as_ref()
                .is_some_and(|resume| resume.reconnect_mcp),
            mcp_servers: match external {
                LaunchEntries::OpenCode(servers) => servers,
                _ => Vec::new(),
            },
            tracked: Vec::new(),
            auto_approval_managed,
        }),
        other => {
            return Err(AppError::http(
                StatusCode::UNPROCESSABLE_ENTITY,
                format!("unknown harness: {other}"),
            ));
        }
    })
}

/// OpenCode's shared daemon: every session a host starts must agree on it.
pub fn opencode_daemon(
    config: &ServerConfig,
    helper: &Helper,
    mut env: Vec<(String, String)>,
) -> OpenCodeDaemon {
    // The host refuses a later session whose daemon settings differ from
    // the first's, and the environment comes from a HashMap: sort it so
    // every launch and restart sends the same spec.
    env.sort();
    let home = std::env::home_dir().unwrap_or_else(|| PathBuf::from("/"));
    let state_home = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .unwrap_or_else(|| home.join(".local/state"));
    OpenCodeDaemon {
        state_home,
        home,
        env,
        token_directory: config.data_dir.clone(),
        shim: vec![helper.binary.to_string_lossy().into_owned()],
        socket: helper.socket.to_string_lossy().into_owned(),
    }
}

/// Antigravity's state directory, where its private transcript files live.
fn antigravity_brain() -> PathBuf {
    std::env::home_dir()
        .unwrap_or_else(|| PathBuf::from("/"))
        .join(".gemini/antigravity-cli/brain")
}

/// A harness conversation is attached to one live agent at most. It runs
/// inside registration's write transaction, so two simultaneous resumes of
/// one conversation can't both pass.
async fn refuse_attached(
    tx: &mut SqliteConnection,
    harness: &str,
    resume_id: &str,
    replacing: Option<&Replacing>,
) -> AppResult<()> {
    let attached: Option<String> = sqlx::query_scalar(
        "select id from sessions where harness = ? and resume_id = ? and exited_at is null
           and (? is null or process_id is not ?)",
    )
    .bind(harness)
    .bind(resume_id)
    .bind(replacing.map(|replacing| replacing.process_id.as_str()))
    .bind(replacing.map(|replacing| replacing.process_id.as_str()))
    .fetch_optional(tx)
    .await?;
    if attached.is_some() {
        return Err(AppError::http(
            StatusCode::CONFLICT,
            format!(
                "{} session is already attached to Patterm",
                display_name(harness)
            ),
        ));
    }
    Ok(())
}

struct Registered {
    process_id: String,
    session_id: String,
    /// The session a resumed conversation takes its context from.
    predecessor: Option<String>,
}

async fn register(app: &App, plan: &Plan, identity: &str, name: &str) -> AppResult<Registered> {
    register_with_placement(app, plan, identity, name, None).await
}

async fn register_with_placement(
    app: &App,
    plan: &Plan,
    identity: &str,
    name: &str,
    sandbox_id: Option<&str>,
) -> AppResult<Registered> {
    let placement = if sandbox_id.is_some() {
        "sandbox"
    } else {
        "local"
    };
    let session_id = format!("session_{}", uuid::Uuid::new_v4());
    let now = now_iso();
    let actor = plan.actor_id.clone().unwrap_or_else(|| "user".to_owned());
    let display_name = plan
        .name
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty());
    let resume_status = if plan.resume.is_some() {
        "imported"
    } else {
        "unknown"
    };
    let mut tx = app.db.begin().await?;
    if let Some(resume) = &plan.resume {
        refuse_attached(
            &mut tx,
            &plan.harness,
            &resume.resume_id,
            plan.replacing.as_ref(),
        )
        .await?;
    }
    let process_id = match &plan.replacing {
        Some(replacing) => {
            sqlx::query(
                "update processes set status = 'running', name = ?, cwd = ?, worktree_id = ?,
                   exited_at = null, exit_code = null, activity = 'idle', asking = null,
                   turn_started_at = null, background_tasks = 0, close_requested_at = null,
                   close_request_summary = null, goal_status = null, updated_at = ?
                 where id = ?",
            )
            .bind(name)
            .bind(&plan.cwd)
            .bind(plan.worktree_id.as_deref())
            .bind(&now)
            .bind(&replacing.process_id)
            .execute(&mut *tx)
            .await?;
            replacing.process_id.clone()
        }
        None => {
            if let Some(parent) = plan.parent_process_id.as_deref() {
                crate::processes::refuse_closed_parent(&mut tx, parent).await?;
            }
            let process_id = crate::processes::next_id(&mut tx).await?;
            sqlx::query(
                "insert into processes (id, project_id, parent_process_id, kind, name, status,
                   cwd, argv, worktree_id, created_at, updated_at)
                 values (?, ?, ?, 'agent', ?, 'running', ?, '[]', ?, ?, ?)",
            )
            .bind(&process_id)
            .bind(&plan.project_id)
            .bind(plan.parent_process_id.as_deref())
            .bind(name)
            .bind(&plan.cwd)
            .bind(plan.worktree_id.as_deref())
            .bind(&now)
            .bind(&now)
            .execute(&mut *tx)
            .await?;
            process_id
        }
    };
    let mut runtime = serde_json::Map::new();
    if let Some(at) = plan
        .resume
        .as_ref()
        .and_then(|r| r.restart_activity_at.as_ref())
        .or_else(|| plan.handoff.as_ref().and_then(|h| h.activity_at.as_ref()))
    {
        runtime.insert("restartActivityAt".into(), json!(at));
    }
    let handoff_meta = plan
        .handoff
        .as_ref()
        .and_then(|h| serde_json::to_string(&h.meta).ok());
    sqlx::query(
        "insert into sessions (id, project_id, process_id, mcp_identity, harness, interface_mode,
           session_role, resume_status, resume_id, started_at, cwd, worktree_id, last_title,
           display_name, model, reasoning, service_tier, created_by_actor, bot_id,
           resumed_from_session_id, handoff_from_session_id, handoff_from_conversation_id,
           handoff_meta, placement, sandbox_id, runtime_state)
         values (?, ?, ?, ?, ?, 'integrated', ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&session_id)
    .bind(&plan.project_id)
    .bind(&process_id)
    .bind(identity)
    .bind(&plan.harness)
    .bind(&plan.session_role)
    .bind(resume_status)
    .bind(plan.resume.as_ref().map(|resume| resume.resume_id.as_str()))
    .bind(&now)
    .bind(&plan.cwd)
    .bind(plan.worktree_id.as_deref())
    .bind(name)
    .bind(display_name)
    .bind(plan.model.as_deref())
    .bind(plan.reasoning.as_deref())
    .bind(plan.service_tier.as_deref())
    .bind(&actor)
    .bind(plan.bot_id.as_deref())
    .bind(
        plan.resume
            .as_ref()
            .and_then(|resume| resume.source_session_id.as_deref()),
    )
    .bind(
        plan.handoff
            .as_ref()
            .and_then(|h| h.from_session_id.as_deref()),
    )
    .bind(
        plan.handoff
            .as_ref()
            .and_then(|h| h.from_conversation_id.as_deref()),
    )
    .bind(handoff_meta.as_deref())
    .bind(placement)
    .bind(sandbox_id)
    .bind((!runtime.is_empty()).then(|| serde_json::Value::Object(runtime).to_string()))
    .execute(&mut *tx)
    .await?;
    let predecessor = match &plan.resume {
        Some(resume) => {
            predecessor(
                &mut tx,
                &session_id,
                plan,
                &resume.resume_id,
                resume.source_session_id.as_deref(),
            )
            .await?
        }
        None => match plan
            .handoff
            .as_ref()
            .and_then(|h| h.inherit_from_session_id.as_deref())
        {
            Some(from_session_id) => {
                handoff_predecessor(&mut tx, &session_id, &plan.project_id, from_session_id).await?
            }
            None => None,
        },
    };
    if plan.replacing.is_none() {
        TimelineEvent {
            event_type: "process.started",
            project_id: Some(&plan.project_id),
            session_id: None,
            process_id: Some(&process_id),
            actor: &system(),
            metadata: json!({
                "name": name,
                "kind": "agent",
                "auto_restart": false,
                "worktree_id": plan.worktree_id,
            }),
        }
        .append_in(&mut tx)
        .await?;
    }
    let mut metadata = json!({
        "harness": plan.harness,
        "session_role": plan.session_role,
        "process_id": process_id,
        "worktree_id": plan.worktree_id,
        "resume_status": resume_status,
    });
    for (key, value) in [
        ("model", &plan.model),
        ("reasoning", &plan.reasoning),
        ("service_tier", &plan.service_tier),
    ] {
        if let Some(value) = value {
            metadata[key] = json!(value);
        }
    }
    if let Some(resume) = &plan.resume {
        if let Some(conversation) = &resume.resumed_conversation_id {
            metadata["resumed_conversation_id"] = json!(conversation);
        }
        if let Some(source) = &resume.source_session_id {
            metadata["source_session_id"] = json!(source);
        }
    }
    if let Some(predecessor) = &predecessor {
        metadata["resumed_from_session_id"] = json!(predecessor);
    }
    TimelineEvent {
        event_type: "session.started",
        project_id: Some(&plan.project_id),
        session_id: Some(&session_id),
        process_id: None,
        actor: &system(),
        metadata,
    }
    .append_in(&mut tx)
    .await?;
    tx.commit().await?;
    crate::events::data_changed(app, &[ChangeTopic::Workbench]).await;
    Ok(Registered {
        process_id,
        session_id,
        predecessor,
    })
}

/// Links a session can hold, as `session_worktrees` allows.
const SESSION_WORKTREE_LIMIT: &str = "10";

/// The session a resumed conversation continues, recorded on the new row
/// with its generated title. Runs inside registration's transaction, after
/// the new row exists; its context moves only once the agent has started
/// (`inherit`), so a failed launch leaves it where it was.
async fn predecessor(
    tx: &mut SqliteConnection,
    session_id: &str,
    plan: &Plan,
    resume_id: &str,
    source: Option<&str>,
) -> AppResult<Option<String>> {
    let project_id = plan.project_id.as_str();
    let predecessor: Option<String> = sqlx::query_scalar(
        "select id from sessions
         where project_id = ? and harness = ? and resume_id = ? and id != ?
           and (? is null or id = ?)
         order by started_at desc, rowid desc limit 1",
    )
    .bind(project_id)
    .bind(&plan.harness)
    .bind(resume_id)
    .bind(session_id)
    .bind(source)
    .bind(source)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(predecessor) = predecessor else {
        if source.is_some() {
            return Err(AppError::http(
                StatusCode::UNPROCESSABLE_ENTITY,
                "Resume source does not match this project and native conversation",
            ));
        }
        return Ok(None);
    };
    sqlx::query("update sessions set resumed_from_session_id = ? where id = ?")
        .bind(&predecessor)
        .bind(session_id)
        .execute(&mut *tx)
        .await?;
    // A resumed conversation keeps its generated title, handoff lineage, and
    // last recap until the next one replaces them.
    sqlx::query(
        "update sessions set auto_title = (select auto_title from sessions where id = ?)
         where id = ? and auto_title is null",
    )
    .bind(&predecessor)
    .bind(session_id)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "update sessions set (handoff_from_session_id, handoff_from_conversation_id, handoff_meta) =
           (select handoff_from_session_id, handoff_from_conversation_id, handoff_meta
            from sessions where id = ?)
         where id = ? and handoff_meta is null
           and exists (select 1 from sessions where id = ? and handoff_meta is not null)",
    )
    .bind(&predecessor)
    .bind(session_id)
    .bind(&predecessor)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "update processes set (auto_summary, auto_status, auto_summary_at,
             auto_summary_provider, auto_summary_model, auto_summary_coverage) =
           (select p.auto_summary, p.auto_status, p.auto_summary_at,
              p.auto_summary_provider, p.auto_summary_model, p.auto_summary_coverage
            from processes p join sessions s on s.process_id = p.id where s.id = ?)
         where id = (select process_id from sessions where id = ?) and auto_summary is null
           and exists (select 1 from processes p join sessions s on s.process_id = p.id
             where s.id = ? and p.auto_summary is not null)",
    )
    .bind(&predecessor)
    .bind(session_id)
    .bind(&predecessor)
    .execute(tx)
    .await?;
    Ok(Some(predecessor))
}

/// Cross-harness predecessor lookup for a conversation handoff. Copies
/// `auto_title` and `auto_summary` from the source session so the new agent
/// keeps its title/recap until it generates new ones, and returns the
/// predecessor ID for `inherit` to transfer worktrees, todos, scratchpads,
/// links and secrets once the launch succeeds.
async fn handoff_predecessor(
    tx: &mut SqliteConnection,
    session_id: &str,
    project_id: &str,
    from_session_id: &str,
) -> AppResult<Option<String>> {
    let predecessor: Option<String> = sqlx::query_scalar(
        "select s.id from sessions s
         where s.id = ? and s.project_id = ? and s.id != ?
           and not exists (
             select 1 from processes p where p.id = s.process_id and p.status = 'running'
           )
         limit 1",
    )
    .bind(from_session_id)
    .bind(project_id)
    .bind(session_id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(predecessor) = predecessor else {
        return Ok(None);
    };
    sqlx::query(
        "update sessions set auto_title = (select auto_title from sessions where id = ?)
         where id = ? and auto_title is null",
    )
    .bind(&predecessor)
    .bind(session_id)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "update processes set (auto_summary, auto_status, auto_summary_at,
             auto_summary_provider, auto_summary_model, auto_summary_coverage) =
           (select p.auto_summary, p.auto_status, p.auto_summary_at,
              p.auto_summary_provider, p.auto_summary_model, p.auto_summary_coverage
            from processes p join sessions s on s.process_id = p.id where s.id = ?)
         where id = (select process_id from sessions where id = ?) and auto_summary is null
           and exists (select 1 from processes p join sessions s on s.process_id = p.id
             where s.id = ? and p.auto_summary is not null)",
    )
    .bind(&predecessor)
    .bind(session_id)
    .bind(&predecessor)
    .execute(tx)
    .await?;
    Ok(Some(predecessor))
}

/// A resumed conversation's new session takes over its predecessor's
/// context (TypeScript `SessionContextService.inherit`): links, scratchpads,
/// secrets, worktree links and open todo assignments, once the agent has
/// started.
async fn inherit(
    db: &Database,
    session_id: &str,
    project_id: &str,
    predecessor: &str,
) -> AppResult<()> {
    let mut tx = db.begin().await?;
    move_context(&mut tx, session_id, project_id, predecessor).await?;
    tx.commit().await?;
    Ok(())
}

async fn move_context(
    tx: &mut SqliteConnection,
    session_id: &str,
    project_id: &str,
    predecessor: &str,
) -> AppResult<()> {
    let statements: [(&str, Vec<&str>); 5] = [
        (
            "insert or ignore into session_references (session_id, reference_id)
             select ?, a.reference_id from session_references a
             join external_references r on r.id = a.reference_id
             where a.session_id = ? and r.project_id = ?",
            vec![session_id, predecessor, project_id],
        ),
        (
            "insert or ignore into session_scratchpads (session_id, scratchpad_id)
             select ?, a.scratchpad_id from session_scratchpads a
             join scratchpads s on s.id = a.scratchpad_id
             where a.session_id = ? and s.project_id = ?",
            vec![session_id, predecessor, project_id],
        ),
        // Secrets follow the conversation. Unique names keep a secret the
        // new session already holds.
        (
            "update session_secrets set session_id = ? where session_id = ?
               and name not in (select name from session_secrets where session_id = ?)",
            vec![session_id, predecessor, session_id],
        ),
        // Keep link order. The new session's own worktree is never a link.
        // A conversation that moved worktrees keeps the one it worked in
        // before, within the link limit.
        (
            "insert or ignore into session_worktrees (session_id, worktree_id, created_at)
             select ?, p.worktree_id, p.started_at from sessions p
             join worktrees w on w.id = p.worktree_id
             where p.id = ? and w.project_id = ?
               and p.worktree_id is not (select worktree_id from sessions where id = ?)
               and (select count(*) from session_worktrees a where a.session_id = p.id
                 and a.worktree_id is not (select worktree_id from sessions where id = ?))
                 < cast(? as integer)",
            vec![
                session_id,
                predecessor,
                project_id,
                session_id,
                session_id,
                SESSION_WORKTREE_LIMIT,
            ],
        ),
        (
            "insert or ignore into session_worktrees (session_id, worktree_id, created_at)
             select ?, a.worktree_id, a.created_at from session_worktrees a
             join worktrees w on w.id = a.worktree_id
             where a.session_id = ? and w.project_id = ?
               and a.worktree_id is not (select worktree_id from sessions where id = ?)
             order by a.created_at, a.rowid",
            vec![session_id, predecessor, project_id, session_id],
        ),
    ];
    for (sql, binds) in statements {
        let mut query = sqlx::query(sql);
        for bind in binds {
            query = query.bind(bind);
        }
        query.execute(&mut *tx).await?;
    }
    #[derive(sqlx::FromRow)]
    struct Assignment {
        todo_id: String,
    }
    let assignments = sqlx::query_as::<_, Assignment>(
        "select a.todo_id from todo_assignments a join todos t on t.id = a.todo_id
         where a.session_id = ? and t.project_id = ? and t.status != 'completed'",
    )
    .bind(predecessor)
    .bind(project_id)
    .fetch_all(&mut *tx)
    .await?;
    for assignment in assignments {
        sqlx::query(
            "update todo_assignments set assignee_id = ?, session_id = ?
             where todo_id = ? and session_id = ?",
        )
        .bind(session_id)
        .bind(session_id)
        .bind(&assignment.todo_id)
        .bind(predecessor)
        .execute(&mut *tx)
        .await?;
        sqlx::query("update todos set revision = revision + 1, updated_at = ? where id = ?")
            .bind(now_iso())
            .bind(&assignment.todo_id)
            .execute(&mut *tx)
            .await?;
        TimelineEvent {
            event_type: "todo.assignment_transferred",
            project_id: Some(project_id),
            session_id: Some(session_id),
            process_id: None,
            actor: &system(),
            metadata: json!({
                "todo_id": assignment.todo_id,
                "from_session_id": predecessor,
                "to_session_id": session_id,
            }),
        }
        .append_in(tx)
        .await?;
    }
    Ok(())
}

/// Whether a launched agent's session ended while it started, as a close
/// of its parent does.
pub async fn ended_meanwhile(db: &Database, session_id: &str) -> AppResult<bool> {
    let exited: Option<Option<String>> =
        sqlx::query_scalar("select exited_at from sessions where id = ?")
            .bind(session_id)
            .fetch_optional(db.write())
            .await?;
    Ok(!matches!(exited, Some(None)))
}

/// The harness took the session: its native ID is the one to resume.
async fn record_started(
    app: &App,
    plan: &Plan,
    launched: &Launched,
    info: &SessionInfo,
) -> AppResult<()> {
    let resume_status = if plan.resume.is_some() {
        "imported"
    } else {
        "found"
    };
    sqlx::query(
        "update sessions set resume_id = ?, resume_status = ?, runtime_state = json_patch(json_set(
           coalesce(runtime_state, '{}'), '$.hostKind', 'harness', '$.epoch', ?), ?) where id = ?",
    )
    .bind(&info.native_id)
    .bind(resume_status)
    .bind(&info.epoch)
    .bind(json!({ "codexInstructions": info.codex_instructions }).to_string())
    .bind(&launched.session_id)
    .execute(app.db.write())
    .await?;
    if let Some(saved) = &info.saved {
        save_settings(&app.db, &launched.session_id, saved).await?;
    }
    // The resume ID and its status are indexed.
    crate::search::reindex_session(&app.db, &launched.session_id).await;
    Ok(())
}

/// Keeps the launch fields a session changed (`SessionInfo::saved`) for
/// its next launch, and the model, effort and tier the workbench shows.
pub async fn save_settings(
    db: &Database,
    session_id: &str,
    saved: &serde_json::Value,
) -> AppResult<()> {
    // OpenCode's tracked prompts keep their own table, by native session.
    let mut saved = saved.clone();
    if let Some(tracked) = saved
        .as_object_mut()
        .and_then(|saved| saved.remove("tracked"))
        && let Err(error) = super::opencode::save(db, session_id, tracked).await
    {
        tracing::warn!(%error, session_id, "OpenCode's tracked prompts could not be saved");
    }
    let text = |key: &str| saved.get(key).and_then(serde_json::Value::as_str);
    sqlx::query(
        "update sessions set
           runtime_state = json_set(coalesce(runtime_state, '{}'), '$.saved', json(?)),
           model = coalesce(?, model), reasoning = coalesce(?, reasoning),
           service_tier = coalesce(?, service_tier)
         where id = ?",
    )
    .bind(saved.to_string())
    .bind(text("model"))
    .bind(text("effort").or_else(|| text("reasoning")))
    .bind(text("service_tier"))
    .bind(session_id)
    .execute(db.write())
    .await?;
    Ok(())
}

/// What the conversation's last session saved for its next launch.
async fn saved_settings(
    db: &Database,
    plan: &Plan,
    session_id: &str,
) -> AppResult<serde_json::Value> {
    let Some(resume) = &plan.resume else {
        return Ok(serde_json::Value::Null);
    };
    let saved: Option<String> = sqlx::query_scalar(
        "select json_extract(runtime_state, '$.saved') from sessions
         where harness = ? and resume_id = ? and id != ?
           and json_extract(runtime_state, '$.saved') is not null
         order by started_at desc, rowid desc limit 1",
    )
    .bind(&plan.harness)
    .bind(&resume.resume_id)
    .bind(session_id)
    .fetch_optional(db.read())
    .await?;
    Ok(saved
        .and_then(|saved| serde_json::from_str(&saved).ok())
        .unwrap_or(serde_json::Value::Null))
}

/// Marks an agent's rows ended: `failed` when it never started, `exited`
/// or `stopped` when it ended. A process already ended keeps its status.
pub async fn ended(
    app: &App,
    launched: &Launched,
    status: &str,
    error: Option<&str>,
) -> AppResult<()> {
    let now = now_iso();
    let mut tx = app.db.begin().await?;
    sqlx::query(
        "update processes set status = ?, activity = 'idle', asking = null,
           turn_started_at = null, exited_at = ?, updated_at = ?
         where id = ? and status = 'running'",
    )
    .bind(status)
    .bind(&now)
    .bind(&now)
    .bind(&launched.process_id)
    .execute(&mut *tx)
    .await?;
    sqlx::query("update sessions set exited_at = coalesce(exited_at, ?) where id = ?")
        .bind(&now)
        .bind(&launched.session_id)
        .execute(&mut *tx)
        .await?;
    if let Some(error) = error {
        TimelineEvent {
            event_type: "session.launch_failed",
            project_id: None,
            session_id: Some(&launched.session_id),
            process_id: Some(&launched.process_id),
            actor: &system(),
            metadata: json!({ "error": error }),
        }
        .append_in(&mut tx)
        .await?;
    }
    tx.commit().await?;
    crate::events::data_changed(app, &[ChangeTopic::Workbench, ChangeTopic::Context]).await;
    Ok(())
}

fn system() -> Actor {
    Actor {
        kind: ActorKind::System,
        id: None,
    }
}

/// A wake that failed: the caller hears why, and the agent stays
/// hibernated.
fn unwakeable(reason: String) -> AppError {
    AppError::http(
        StatusCode::CONFLICT,
        format!(
            "The agent was hibernating and could not wake: {reason}. Its conversation is saved; try again, or restart the agent."
        ),
    )
}

fn wake_failure(session_id: &str, error: crate::hosts::HostError) -> AppError {
    tracing::warn!(%error, session_id, "a hibernated agent's host would not start it");
    unwakeable(match error {
        crate::hosts::HostError::Refused(message)
        | crate::hosts::HostError::StartRefused { message, .. } => message,
        _ => "its host did not start it".to_owned(),
    })
}

/// A Codex thread the CLI was asked to resume but had never saved. The
/// caller may launch fresh instead; every other launch failure keeps the
/// conversation.
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub(crate) struct UnmaterialisedThread(String);

fn launch_failure(error: crate::hosts::HostError) -> AppError {
    match error {
        crate::hosts::HostError::StartRefused { message, reason }
            if reason == REFUSED_UNMATERIALISED_CODEX_THREAD =>
        {
            AppError::internal(UnmaterialisedThread(message))
        }
        crate::hosts::HostError::StartRefused { message, .. } => failed(message),
        crate::hosts::HostError::Refused(message) => failed(message),
        error => failed(error.to_string()),
    }
}

fn failed(message: String) -> AppError {
    AppError::http(StatusCode::BAD_GATEWAY, message)
}
