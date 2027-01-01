//! Sandbox lifecycle actions: async launch/provisioning, prompt gating & once-only
//! delivery after ready, cancellation with verified cleanup, native resume
//! recovery without local fallback, explicit change retrieval, explicit
//! confirmed destroy with 404 verification, and server restart reconciliation.

use std::path::{Path, PathBuf};
use std::time::Duration;

use axum::http::StatusCode;
use patterm_protocol::agents::ConversationEvents;
use patterm_protocol::changes::ChangeTopic;
use patterm_protocol::harnesses::{AgentCapabilities, HarnessId};
use patterm_protocol::sandboxes::{
    DestroySandbox, LaunchSandboxAgent, LaunchedSandboxAgent, PROVIDER_LABEL, SUPPORTED_HARNESSES,
    SandboxDestroyResult, SandboxPatch, SandboxPhase, SandboxResumed, SandboxRetrievalResult,
    SandboxSourceKind, SandboxState, SandboxWorkspace, SessionPlacement,
};
use patterm_protocol::socket::ServerEvent;
use tokio::sync::watch;

use super::DEFAULT_REMOTE_DIR;
use super::runtime::{self, PreparedBridge, RetrievedOutcome};
use super::settings;
use super::source;
use super::store::{self, NewRetrieval, ReserveLaunch, ReservedLaunch, SandboxRow};
use crate::agents::launch::{self, Resume, SandboxAttach};
use crate::app::App;
use crate::error::{AppError, AppResult};
use crate::events;
use crate::harnesses::presets::{self, LaunchRequest};

const MAX_PATCH_PREVIEW_BYTES: usize = 64 * 1024;
const MAX_PATCH_READ_BYTES: usize = 2 * 1024 * 1024;
const WORKING_ERROR: &str = "This sandbox agent is working. Wait for its turn to finish, stop it first, or pass force=true.";

/// Validates preconditions, atomically reserves concurrency + SQLite rows
/// (including any initial prompt), spawns async provisioning, and returns
/// immediately so the client can show live progress and queue prompts.
pub async fn launch(app: &App, input: LaunchSandboxAgent) -> AppResult<LaunchedSandboxAgent> {
    if !patterm_sandbox::SANDBOX_HOST_SUPPORTED {
        return Err(AppError::http(
            StatusCode::CONFLICT,
            format!("{PROVIDER_LABEL} sandboxes are not supported on this platform yet."),
        ));
    }
    let current_settings = settings::read(&app.db).await?;
    if !current_settings.enabled {
        return Err(AppError::http(
            StatusCode::CONFLICT,
            format!(
                "{PROVIDER_LABEL} sandboxes are disabled on this host. Enable Settings › Experimental › Sandboxes to launch new sandbox agents."
            ),
        ));
    }

    let vault = app.secrets.vault();
    let token_status = settings::token_status(&app.db, &vault).await?;
    if !token_status.configured {
        return Err(AppError::http(
            StatusCode::CONFLICT,
            format!(
                "{PROVIDER_LABEL} token is not configured on this host. Configure it in Settings › Experimental › Sandboxes."
            ),
        ));
    }
    if !token_status.readable {
        return Err(AppError::http(
            StatusCode::CONFLICT,
            format!(
                "{PROVIDER_LABEL} token could not be decrypted. Re-enter it in Settings › Experimental › Sandboxes."
            ),
        ));
    }

    if !input.initial_attachments.is_empty() {
        return Err(AppError::refused(format!(
            "Host file attachments are not supported when launching a {PROVIDER_LABEL} sandbox agent"
        )));
    }
    if input.project_id.trim().is_empty() {
        return Err(AppError::refused("project_id is required"));
    }

    let preset = trimmed("preset", input.preset, 160)?;
    let model = trimmed("model", input.model, 160)?;
    let reasoning = trimmed("reasoning", input.reasoning, 60)?;
    let service_tier = trimmed("service_tier", input.service_tier, 60)?;
    if input.harness.is_none() && preset.is_none() {
        return Err(AppError::refused("harness or preset is required"));
    }

    let selection = presets::launch_selection(
        &app.db,
        &LaunchRequest {
            harness: input.harness,
            preset,
            model,
            reasoning,
            service_tier,
        },
    )
    .await?;
    let harness = selection.harness;
    if !SUPPORTED_HARNESSES.contains(&harness) {
        return Err(AppError::refused(format!(
            "{PROVIDER_LABEL} sandboxes support Codex and Claude only (got {})",
            harness.as_str()
        )));
    }
    if selection.service_tier.is_some() && !AgentCapabilities::of(harness).features.service_tier {
        return Err(AppError::refused(format!(
            "{} does not support service tier overrides",
            launch::display_name(harness.as_str())
        )));
    }

    let executable = crate::harnesses::executable(&app.db, harness)
        .await?
        .ok_or_else(|| AppError::refused(format!("harness not available: {}", harness.as_str())))?;

    let worktree_id = input
        .worktree_id
        .map(|id| id.trim().to_owned())
        .filter(|id| !id.is_empty());

    let (source_path, eligibility) =
        source::check_project_eligibility(&app.db, &input.project_id, worktree_id.as_deref())
            .await?;
    if !eligibility.eligible {
        return Err(AppError::refused(eligibility.reason.unwrap_or_else(|| {
            format!("Project folder does not meet {PROVIDER_LABEL} sandbox preconditions")
        })));
    }
    let source_kind = eligibility.source_kind.ok_or_else(|| {
        AppError::refused(format!(
            "Could not determine sandbox source kind for {source_path}"
        ))
    })?;

    let display_name = input
        .name
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_owned);
    let name = display_name
        .clone()
        .unwrap_or_else(|| launch::display_name(harness.as_str()).to_owned());

    let _entry = crate::processes::enter(app, &input.project_id)?;

    let reserved = store::reserve_launch(
        &app.db,
        app.sandboxes.owned_prefix(),
        &ReserveLaunch {
            project_id: input.project_id.clone(),
            worktree_id: worktree_id.clone(),
            harness,
            model: selection.model.clone(),
            reasoning: selection.reasoning.clone(),
            service_tier: selection.service_tier.clone(),
            name: name.clone(),
            display_name,
            source_kind,
            source_path: source_path.clone(),
            base_commit: eligibility.base_commit.clone(),
            remote_dir: DEFAULT_REMOTE_DIR.to_owned(),
            sandboxes_dir: app.sandboxes.sandboxes_dir(),
            max_concurrent: u32::from(current_settings.max_concurrent.get()),
            initial_prompt: input.initial_prompt,
        },
    )
    .await?;

    let indexed_session = reserved.session_id.clone();
    let indexed_app = app.clone();
    tokio::spawn(async move {
        crate::search::reindex_session(&indexed_app.db, &indexed_session).await;
    });

    notify_all(app, &reserved.process_id, "sandbox:provisioning:queued").await;

    let cancel_rx = app.sandboxes.register_cancel(&reserved.sandbox_id);
    let workspace = store::get_workspace(&app.db, &reserved.sandbox_id)
        .await?
        .ok_or_else(|| AppError::msg("reserved sandbox row disappeared"))?;

    let task_app = app.clone();
    let plan = ProvisionPlan {
        project_id: input.project_id,
        worktree_id,
        harness,
        executable,
        model: selection.model,
        reasoning: selection.reasoning,
        service_tier: selection.service_tier,
        name: name.clone(),
        source_kind,
        source_path: PathBuf::from(source_path),
        base_commit: eligibility.base_commit,
        assigned_branch: reserved.assigned_branch.clone(),
        remote_dir: DEFAULT_REMOTE_DIR.to_owned(),
    };
    let sandbox_id = reserved.sandbox_id.clone();
    let session_id = reserved.session_id.clone();
    let process_id = reserved.process_id.clone();

    tokio::spawn(async move {
        provision_task(task_app, reserved, plan, cancel_rx).await;
    });

    Ok(LaunchedSandboxAgent {
        session_id,
        process_id,
        harness: harness.as_str().to_owned(),
        name,
        placement: SessionPlacement::Sandbox,
        sandbox_id,
        sandbox: workspace,
    })
}

struct ProvisionPlan {
    project_id: String,
    worktree_id: Option<String>,
    harness: HarnessId,
    executable: PathBuf,
    model: Option<String>,
    reasoning: Option<String>,
    service_tier: Option<String>,
    name: String,
    source_kind: SandboxSourceKind,
    source_path: PathBuf,
    base_commit: Option<String>,
    assigned_branch: Option<String>,
    remote_dir: String,
}

async fn provision_task(
    app: App,
    reserved: ReservedLaunch,
    plan: ProvisionPlan,
    mut cancel_rx: watch::Receiver<bool>,
) {
    let sandbox_id = reserved.sandbox_id.clone();
    let process_id = reserved.process_id.clone();
    let session_id = reserved.session_id.clone();
    let sprite_name = reserved.sprite_name.clone();
    let api_url = app.sandboxes.api_url().to_owned();
    let owned_prefix = app.sandboxes.owned_prefix().to_owned();

    let vault = app.secrets.vault();
    let token = match settings::read_token(&app.db, &vault).await {
        Ok(Some(token)) => token,
        Ok(None) => {
            finish_failed(
                &app,
                &sandbox_id,
                &session_id,
                &process_id,
                &sprite_name,
                false,
                None,
                format!("{PROVIDER_LABEL} token was removed before provisioning started"),
            )
            .await;
            app.sandboxes.clear_cancel(&sandbox_id);
            return;
        }
        Err(error) => {
            finish_failed(
                &app,
                &sandbox_id,
                &session_id,
                &process_id,
                &sprite_name,
                false,
                None,
                format!("Could not open {PROVIDER_LABEL} token: {error}"),
            )
            .await;
            app.sandboxes.clear_cancel(&sandbox_id);
            return;
        }
    };

    let mut sprite_created = false;

    macro_rules! check_cancel {
        () => {
            if *cancel_rx.borrow() {
                finish_cancelled(
                    &app,
                    &sandbox_id,
                    &session_id,
                    &process_id,
                    &sprite_name,
                    sprite_created,
                    Some(&token),
                )
                .await;
                app.sandboxes.clear_cancel(&sandbox_id);
                return;
            }
        };
    }

    // 1. Create Sprite (CAS mark sprite_created BEFORE API call so crashes never orphan
    //    and a concurrent cancel prevents creating a Sprite).
    check_cancel!();
    match store::mark_sprite_creating(&app.db, &sandbox_id).await {
        Ok(true) => {}
        Ok(false) => {
            finish_cancelled(
                &app,
                &sandbox_id,
                &session_id,
                &process_id,
                &sprite_name,
                false,
                Some(&token),
            )
            .await;
            app.sandboxes.clear_cancel(&sandbox_id);
            return;
        }
        Err(error) => {
            finish_failed(
                &app,
                &sandbox_id,
                &session_id,
                &process_id,
                &sprite_name,
                false,
                Some(&token),
                error.to_string(),
            )
            .await;
            app.sandboxes.clear_cancel(&sandbox_id);
            return;
        }
    }
    sprite_created = true;
    notify_all(&app, &process_id, "sandbox:provisioning:creating-sprite").await;

    let created = tokio::select! {
        biased;
        _ = cancel_rx.changed() => {
            finish_cancelled(&app, &sandbox_id, &session_id, &process_id, &sprite_name, sprite_created, Some(&token)).await;
            app.sandboxes.clear_cancel(&sandbox_id);
            return;
        }
        result = runtime::create_sprite(&api_url, &owned_prefix, &token, &sprite_name, &sandbox_id, &plan.project_id) => result,
    };
    let created = match created {
        Ok(created) => created,
        Err(error) => {
            finish_failed(
                &app,
                &sandbox_id,
                &session_id,
                &process_id,
                &sprite_name,
                sprite_created,
                Some(&token),
                runtime::sanitize_error(error.to_string(), Some(&token)),
            )
            .await;
            app.sandboxes.clear_cancel(&sandbox_id);
            return;
        }
    };
    let _ = store::record_sprite_id(&app.db, &sandbox_id, created.id.as_deref()).await;

    // 2. Bootstrap remote Codex CLI or workspace daemon.
    check_cancel!();
    match store::update_provisioning_phase(
        &app.db,
        &sandbox_id,
        SandboxPhase::Bootstrapping,
        Some(match plan.harness {
            HarnessId::Codex => "Bootstrapping Codex exec-server in Sprites",
            _ => "Bootstrapping workspace daemon in Sprites",
        }),
    )
    .await
    {
        Ok(true) => {}
        Ok(false) => {
            finish_cancelled(
                &app,
                &sandbox_id,
                &session_id,
                &process_id,
                &sprite_name,
                sprite_created,
                Some(&token),
            )
            .await;
            app.sandboxes.clear_cancel(&sandbox_id);
            return;
        }
        Err(error) => {
            finish_failed(
                &app,
                &sandbox_id,
                &session_id,
                &process_id,
                &sprite_name,
                sprite_created,
                Some(&token),
                error.to_string(),
            )
            .await;
            app.sandboxes.clear_cancel(&sandbox_id);
            return;
        }
    }
    notify_all(&app, &process_id, "sandbox:provisioning:bootstrapping").await;

    let (remote_codex_bin, remote_daemon_bin) = match plan.harness {
        HarnessId::Codex => {
            let res = tokio::select! {
                biased;
                _ = cancel_rx.changed() => {
                    finish_cancelled(&app, &sandbox_id, &session_id, &process_id, &sprite_name, sprite_created, Some(&token)).await;
                    app.sandboxes.clear_cancel(&sandbox_id);
                    return;
                }
                res = runtime::ensure_remote_codex(&api_url, &owned_prefix, &token, &sprite_name, None) => res,
            };
            match res {
                Ok(bin) => {
                    let _ = store::record_remote_bins(&app.db, &sandbox_id, Some(&bin), None).await;
                    (Some(bin), None)
                }
                Err(error) => {
                    finish_failed(
                        &app,
                        &sandbox_id,
                        &session_id,
                        &process_id,
                        &sprite_name,
                        sprite_created,
                        Some(&token),
                        runtime::sanitize_error(error.to_string(), Some(&token)),
                    )
                    .await;
                    app.sandboxes.clear_cancel(&sandbox_id);
                    return;
                }
            }
        }
        HarnessId::Claude => {
            let res = tokio::select! {
                biased;
                _ = cancel_rx.changed() => {
                    finish_cancelled(&app, &sandbox_id, &session_id, &process_id, &sprite_name, sprite_created, Some(&token)).await;
                    app.sandboxes.clear_cancel(&sandbox_id);
                    return;
                }
                res = runtime::bootstrap_remote_daemon(&api_url, &owned_prefix, &token, &sprite_name, &sandbox_id) => res,
            };
            match res {
                Ok(bin) => {
                    let _ = store::record_remote_bins(&app.db, &sandbox_id, None, Some(&bin)).await;
                    (None, Some(bin))
                }
                Err(error) => {
                    finish_failed(
                        &app,
                        &sandbox_id,
                        &session_id,
                        &process_id,
                        &sprite_name,
                        sprite_created,
                        Some(&token),
                        runtime::sanitize_error(error.to_string(), Some(&token)),
                    )
                    .await;
                    app.sandboxes.clear_cancel(&sandbox_id);
                    return;
                }
            }
        }
        _ => {
            finish_failed(
                &app,
                &sandbox_id,
                &session_id,
                &process_id,
                &sprite_name,
                sprite_created,
                Some(&token),
                "Unsupported harness for sandbox".to_owned(),
            )
            .await;
            app.sandboxes.clear_cancel(&sandbox_id);
            return;
        }
    };

    // 3. Sync clean source (empty dir or committed-only Git bundle).
    check_cancel!();
    match store::update_provisioning_phase(
        &app.db,
        &sandbox_id,
        SandboxPhase::SyncingSource,
        Some(match plan.source_kind {
            SandboxSourceKind::Empty => "Preparing empty workspace in Sprites",
            SandboxSourceKind::GitBundle => "Transferring committed Git repository to Sprites",
        }),
    )
    .await
    {
        Ok(true) => {}
        Ok(false) => {
            finish_cancelled(
                &app,
                &sandbox_id,
                &session_id,
                &process_id,
                &sprite_name,
                sprite_created,
                Some(&token),
            )
            .await;
            app.sandboxes.clear_cancel(&sandbox_id);
            return;
        }
        Err(error) => {
            finish_failed(
                &app,
                &sandbox_id,
                &session_id,
                &process_id,
                &sprite_name,
                sprite_created,
                Some(&token),
                error.to_string(),
            )
            .await;
            app.sandboxes.clear_cancel(&sandbox_id);
            return;
        }
    }
    notify_all(&app, &process_id, "sandbox:provisioning:syncing-source").await;

    let synced = tokio::select! {
        biased;
        _ = cancel_rx.changed() => {
            finish_cancelled(&app, &sandbox_id, &session_id, &process_id, &sprite_name, sprite_created, Some(&token)).await;
            app.sandboxes.clear_cancel(&sandbox_id);
            return;
        }
        res = runtime::prepare_workspace(
            &api_url,
            &owned_prefix,
            &token,
            &sprite_name,
            plan.source_kind,
            &plan.source_path,
            plan.base_commit.as_deref(),
            plan.assigned_branch.as_deref(),
            &plan.remote_dir,
        ) => res,
    };
    if let Err(error) = synced {
        finish_failed(
            &app,
            &sandbox_id,
            &session_id,
            &process_id,
            &sprite_name,
            sprite_created,
            Some(&token),
            runtime::sanitize_error(error.to_string(), Some(&token)),
        )
        .await;
        app.sandboxes.clear_cancel(&sandbox_id);
        return;
    }

    // 4. Open runtime bridge and start the host harness attached to the remote sandbox.
    check_cancel!();
    match store::update_provisioning_phase(
        &app.db,
        &sandbox_id,
        SandboxPhase::StartingAgent,
        Some("Starting agent session against Sprites sandbox"),
    )
    .await
    {
        Ok(true) => {}
        Ok(false) => {
            finish_cancelled(
                &app,
                &sandbox_id,
                &session_id,
                &process_id,
                &sprite_name,
                sprite_created,
                Some(&token),
            )
            .await;
            app.sandboxes.clear_cancel(&sandbox_id);
            return;
        }
        Err(error) => {
            finish_failed(
                &app,
                &sandbox_id,
                &session_id,
                &process_id,
                &sprite_name,
                sprite_created,
                Some(&token),
                error.to_string(),
            )
            .await;
            app.sandboxes.clear_cancel(&sandbox_id);
            return;
        }
    }
    notify_all(&app, &process_id, "sandbox:provisioning:starting-agent").await;

    let runtime_dir = app
        .sandboxes
        .sandboxes_dir()
        .join(&sandbox_id)
        .join("runtime");
    let bridge_res = match plan.harness {
        HarnessId::Codex => {
            let bin = remote_codex_bin.as_deref().unwrap_or("codex");
            tokio::select! {
                biased;
                _ = cancel_rx.changed() => {
                    finish_cancelled(&app, &sandbox_id, &session_id, &process_id, &sprite_name, sprite_created, Some(&token)).await;
                    app.sandboxes.clear_cancel(&sandbox_id);
                    return;
                }
                res = runtime::start_codex_bridge(
                    &api_url,
                    &owned_prefix,
                    &token,
                    &sprite_name,
                    bin,
                    &plan.remote_dir,
                    &sandbox_id,
                ) => res,
            }
        }
        HarnessId::Claude => {
            let bin = remote_daemon_bin
                .as_deref()
                .unwrap_or("/tmp/patterm-ws-daemon");
            tokio::select! {
                biased;
                _ = cancel_rx.changed() => {
                    finish_cancelled(&app, &sandbox_id, &session_id, &process_id, &sprite_name, sprite_created, Some(&token)).await;
                    app.sandboxes.clear_cancel(&sandbox_id);
                    return;
                }
                res = runtime::start_claude_bridge(
                    &api_url,
                    &owned_prefix,
                    &token,
                    &sprite_name,
                    bin,
                    &plan.remote_dir,
                    runtime_dir,
                ) => res,
            }
        }
        _ => unreachable!(),
    };
    let prepared = match bridge_res {
        Ok(prepared) => prepared,
        Err(error) => {
            finish_failed(
                &app,
                &sandbox_id,
                &session_id,
                &process_id,
                &sprite_name,
                sprite_created,
                Some(&token),
                runtime::sanitize_error(error.to_string(), Some(&token)),
            )
            .await;
            app.sandboxes.clear_cancel(&sandbox_id);
            return;
        }
    };

    let (attach, bridge) = match prepared {
        PreparedBridge::Codex { remote, bridge } => (
            SandboxAttach::Codex {
                remote,
                assigned_branch: plan.assigned_branch.clone(),
            },
            bridge,
        ),
        PreparedBridge::Claude { remote, bridge } => (
            SandboxAttach::Claude {
                remote,
                assigned_branch: plan.assigned_branch.clone(),
            },
            bridge,
        ),
    };
    app.sandboxes.set_bridge(&sandbox_id, bridge);

    let start_plan = launch::Plan {
        harness: plan.harness.as_str().to_owned(),
        executable: plan.executable,
        model: plan.model,
        reasoning: plan.reasoning,
        service_tier: plan.service_tier,
        project_id: plan.project_id,
        worktree_id: plan.worktree_id,
        cwd: reserved.host_cwd.to_string_lossy().into_owned(),
        actor_id: Some("user".to_owned()),
        parent_process_id: None,
        session_role: "orchestrator".to_owned(),
        bot_id: None,
        name: Some(plan.name.clone()),
        resume: None,
        replacing: None,
        sandbox: Some(attach),
        handoff: None,
    };
    let launched = launch::Launched {
        session_id: session_id.clone(),
        process_id: process_id.clone(),
        harness: plan.harness.as_str().to_owned(),
        name: plan.name,
    };

    let started =
        launch::start_reserved(&app, &launched, &reserved.mcp_identity, &start_plan).await;
    if let Err(error) = started {
        app.sandboxes.close_bridge(&sandbox_id);
        finish_failed(
            &app,
            &sandbox_id,
            &session_id,
            &process_id,
            &sprite_name,
            sprite_created,
            Some(&token),
            runtime::sanitize_error(error.to_string(), Some(&token)),
        )
        .await;
        app.sandboxes.clear_cancel(&sandbox_id);
        return;
    }

    // Serialize the readiness transition with the prompt ledger's per-process
    // send chain so no concurrent `send()` can bypass the readiness queue or
    // reorder ahead of held prompts, and CAS-guard `provisioning -> ready` so
    // a concurrent `cancel()` or `destroy()` can never be overwritten.
    let send_guard = app.agents.hold_send_chain(&process_id).await;

    if *cancel_rx.borrow()
        || launch::ended_meanwhile(&app.db, &session_id)
            .await
            .unwrap_or(false)
    {
        // Close admission and archive accepted prompts while still holding
        // `send_guard`, then release BEFORE stopping harness / remote cleanup.
        let _ = store::close_admission_and_archive_prompts(
            &app.db,
            &sandbox_id,
            &process_id,
            SandboxState::Cancelling,
            SandboxPhase::Cancelling,
            "Cancelling provisioning and cleaning up sandbox",
            None,
            false,
        )
        .await;
        drop(send_guard);
        let _ = app.harnesses.stop(&session_id).await;
        app.sandboxes.close_bridge(&sandbox_id);
        finish_cancelled(
            &app,
            &sandbox_id,
            &session_id,
            &process_id,
            &sprite_name,
            sprite_created,
            Some(&token),
        )
        .await;
        app.sandboxes.clear_cancel(&sandbox_id);
        return;
    }

    match store::mark_ready_cas(&app.db, &sandbox_id).await {
        Ok(true) => {}
        Ok(false) => {
            // A concurrent cancel or destroy already moved the sandbox out of
            // `provisioning`. Stop the newly started host session and let
            // cancellation/destroy own cleanup without flushing held prompts.
            let _ = store::archive_and_clear_held_prompts(&app.db, &sandbox_id, &process_id).await;
            drop(send_guard);
            let _ = app.harnesses.stop(&session_id).await;
            app.sandboxes.close_bridge(&sandbox_id);
            let current_state = store::find_row(&app.db, &sandbox_id)
                .await
                .ok()
                .flatten()
                .and_then(|row| SandboxState::parse(&row.state));
            if current_state == Some(SandboxState::Cancelling) {
                finish_cancelled(
                    &app,
                    &sandbox_id,
                    &session_id,
                    &process_id,
                    &sprite_name,
                    sprite_created,
                    Some(&token),
                )
                .await;
            }
            app.sandboxes.clear_cancel(&sandbox_id);
            return;
        }
        Err(error) => {
            let sanitized = runtime::sanitize_error(error.to_string(), Some(&token));
            let _ = store::close_admission_and_archive_prompts(
                &app.db,
                &sandbox_id,
                &process_id,
                SandboxState::Failed,
                SandboxPhase::Failed,
                "Provisioning failed",
                Some(&sanitized),
                !sprite_created,
            )
            .await;
            drop(send_guard);
            let _ = app.harnesses.stop(&session_id).await;
            app.sandboxes.close_bridge(&sandbox_id);
            finish_failed(
                &app,
                &sandbox_id,
                &session_id,
                &process_id,
                &sprite_name,
                sprite_created,
                Some(&token),
                sanitized,
            )
            .await;
            app.sandboxes.clear_cancel(&sandbox_id);
            return;
        }
    }

    // Track the live session while still holding the send chain so any
    // concurrent prompt waits until both `ready` and `track` are settled.
    if let Err(error) = app.agents.track(&app, &session_id).await {
        let sanitized = runtime::sanitize_error(error.to_string(), Some(&token));
        let _ = store::close_admission_and_archive_prompts(
            &app.db,
            &sandbox_id,
            &process_id,
            SandboxState::Failed,
            SandboxPhase::Failed,
            "Provisioning failed",
            Some(&sanitized),
            !sprite_created,
        )
        .await;
        drop(send_guard);
        let _ = app.agents.stop(&app, &process_id).await;
        app.sandboxes.close_bridge(&sandbox_id);
        finish_failed(
            &app,
            &sandbox_id,
            &session_id,
            &process_id,
            &sprite_name,
            sprite_created,
            Some(&token),
            sanitized,
        )
        .await;
        app.sandboxes.clear_cancel(&sandbox_id);
        return;
    }

    app.sandboxes.clear_cancel(&sandbox_id);
    // Release the send chain right before flushing held prompts FIFO once.
    drop(send_guard);
    notify_all(&app, &process_id, "sandbox:ready").await;

    // Deliver all prompts queued before/during provisioning ONCE in FIFO order.
    app.agents.flush_held(&app, &process_id, false);
}

#[allow(clippy::too_many_arguments)]
async fn finish_cancelled(
    app: &App,
    sandbox_id: &str,
    session_id: &str,
    process_id: &str,
    sprite_name: &str,
    sprite_created: bool,
    token: Option<&str>,
) {
    app.sandboxes.close_bridge(sandbox_id);
    // Atomically close prompt admission and archive any accepted prompts under
    // the per-process send chain BEFORE awaiting remote cleanup I/O.
    {
        let _send_guard = app.agents.hold_send_chain(process_id).await;
        let _ = store::close_admission_and_archive_prompts(
            &app.db,
            sandbox_id,
            process_id,
            SandboxState::Cancelling,
            SandboxPhase::Cancelling,
            "Cancelling provisioning and cleaning up sandbox",
            None,
            !sprite_created,
        )
        .await;
    }

    let (verified, cleanup_err) = if sprite_created {
        match token {
            Some(token) => {
                match runtime::delete_sprite_verified(
                    app.sandboxes.api_url(),
                    app.sandboxes.owned_prefix(),
                    token,
                    sprite_name,
                )
                .await
                {
                    Ok(()) => (true, None),
                    Err(error) => (
                        false,
                        Some(runtime::sanitize_error(
                            format!("Cleanup verification failed: {error}"),
                            Some(token),
                        )),
                    ),
                }
            }
            None => (
                false,
                Some(format!(
                    "{PROVIDER_LABEL} token unavailable to verify cleanup"
                )),
            ),
        }
    } else {
        (true, None)
    };

    let _ = store::mark_cancelled(&app.db, sandbox_id, verified, cleanup_err.as_deref()).await;
    let launched = launch::Launched {
        session_id: session_id.to_owned(),
        process_id: process_id.to_owned(),
        harness: String::new(),
        name: String::new(),
    };
    let _ = launch::ended(app, &launched, "stopped", cleanup_err.as_deref()).await;
    notify_all(app, process_id, "sandbox:cancelled").await;
}

#[allow(clippy::too_many_arguments)]
async fn finish_failed(
    app: &App,
    sandbox_id: &str,
    session_id: &str,
    process_id: &str,
    sprite_name: &str,
    sprite_created: bool,
    token: Option<&str>,
    error_message: String,
) {
    app.sandboxes.close_bridge(sandbox_id);
    // Atomically close prompt admission (`state = 'failed'`) and archive all
    // already-accepted prompts under the per-process send chain BEFORE remote
    // cleanup I/O so no racing `send()` can enqueue prompts after archiving.
    {
        let _send_guard = app.agents.hold_send_chain(process_id).await;
        let _ = store::close_admission_and_archive_prompts(
            &app.db,
            sandbox_id,
            process_id,
            SandboxState::Failed,
            SandboxPhase::Failed,
            "Provisioning failed",
            Some(&error_message),
            !sprite_created,
        )
        .await;
    }

    let (verified, full_error) = if sprite_created {
        if let Some(token) = token {
            match runtime::delete_sprite_verified(
                app.sandboxes.api_url(),
                app.sandboxes.owned_prefix(),
                token,
                sprite_name,
            )
            .await
            {
                Ok(()) => (true, error_message),
                Err(cleanup_err) => (
                    false,
                    format!(
                        "{error_message} (remote cleanup unverified: {})",
                        runtime::sanitize_error(cleanup_err.to_string(), Some(token))
                    ),
                ),
            }
        } else {
            (false, error_message)
        }
    } else {
        (true, error_message)
    };

    let _ = store::mark_failed(&app.db, sandbox_id, &full_error, verified).await;
    let launched = launch::Launched {
        session_id: session_id.to_owned(),
        process_id: process_id.to_owned(),
        harness: String::new(),
        name: String::new(),
    };
    let _ = launch::ended(app, &launched, "failed", Some(&full_error)).await;
    notify_all(app, process_id, "sandbox:failed").await;
}

/// Cancels an in-flight provisioning sandbox, cleans up any created owned
/// Sprite with 404 verification, and drops undelivered queued prompts.
pub async fn cancel(app: &App, sandbox_id: &str) -> AppResult<SandboxWorkspace> {
    let row = store::find_row(&app.db, sandbox_id).await?.ok_or_else(|| {
        AppError::http(
            StatusCode::NOT_FOUND,
            format!("unknown sandbox: {sandbox_id}"),
        )
    })?;
    let state = SandboxState::parse(&row.state).unwrap_or(SandboxState::Failed);
    if state == SandboxState::Cancelled {
        return store::workspace_dto(&app.db, row).await;
    }
    if !matches!(state, SandboxState::Provisioning | SandboxState::Cancelling) {
        return Err(AppError::http(
            StatusCode::CONFLICT,
            format!(
                "Sandbox {sandbox_id} is {} and cannot be cancelled; use destroy for a ready or ended sandbox.",
                state.as_str()
            ),
        ));
    }

    let transitioned = {
        let _send_guard = app.agents.hold_send_chain(&row.process_id).await;
        let transitioned = store::mark_cancelling_cas(&app.db, sandbox_id).await?;
        if transitioned || state == SandboxState::Cancelling {
            let _ =
                store::archive_and_clear_held_prompts(&app.db, sandbox_id, &row.process_id).await;
        }
        transitioned
    };
    if !transitioned && state != SandboxState::Cancelling {
        let latest = store::find_row(&app.db, sandbox_id).await?.ok_or_else(|| {
            AppError::http(
                StatusCode::NOT_FOUND,
                format!("unknown sandbox: {sandbox_id}"),
            )
        })?;
        return Err(AppError::http(
            StatusCode::CONFLICT,
            format!(
                "Sandbox {sandbox_id} transitioned to {} before cancellation took effect.",
                latest.state
            ),
        ));
    }
    notify_all(app, &row.process_id, "sandbox:cancelling").await;

    let signaled = app.sandboxes.trigger_cancel(sandbox_id);
    if signaled {
        // Wait for the background provisioning task to run its verified cleanup.
        for _ in 0..100 {
            tokio::time::sleep(Duration::from_millis(150)).await;
            if let Some(updated) = store::find_row(&app.db, sandbox_id).await?
                && !matches!(
                    SandboxState::parse(&updated.state),
                    Some(SandboxState::Provisioning | SandboxState::Cancelling)
                )
            {
                return store::workspace_dto(&app.db, updated).await;
            }
        }
    } else {
        let vault = app.secrets.vault();
        let token = settings::read_token(&app.db, &vault).await.ok().flatten();
        finish_cancelled(
            app,
            &row.id,
            &row.session_id,
            &row.process_id,
            &row.sprite_name,
            row.sprite_created != 0,
            token.as_deref(),
        )
        .await;
    }

    store::get_workspace(&app.db, sandbox_id)
        .await?
        .ok_or_else(|| {
            AppError::http(
                StatusCode::NOT_FOUND,
                format!("unknown sandbox: {sandbox_id}"),
            )
        })
}

/// Resumes a sandboxed agent session natively against its existing Sprite
/// (never falls back to local). Works even when Sandboxes setting is disabled.
pub async fn resume(app: &App, sandbox_id: &str, force: bool) -> AppResult<SandboxResumed> {
    let row = store::find_row(&app.db, sandbox_id).await?.ok_or_else(|| {
        AppError::http(
            StatusCode::NOT_FOUND,
            format!("unknown sandbox: {sandbox_id}"),
        )
    })?;
    resume_row(app, row, force).await
}

/// Resumes a sandboxed agent identified by its process ID (used by
/// `patterm:agent:restart` and history resume so sandbox sessions NEVER fall
/// back to local).
pub async fn resume_by_process(
    app: &App,
    process_id: &str,
    project_id: &str,
    force: bool,
) -> AppResult<SandboxResumed> {
    let row = store::find_row_by_process(&app.db, process_id)
        .await?
        .filter(|row| row.project_id == project_id)
        .ok_or_else(|| {
            AppError::http(
                StatusCode::CONFLICT,
                format!("Sandbox workspace for process {process_id} was not found; refusing local fallback."),
            )
        })?;
    resume_row(app, row, force).await
}

async fn resume_row(app: &App, row: SandboxRow, force: bool) -> AppResult<SandboxResumed> {
    if !patterm_sandbox::SANDBOX_HOST_SUPPORTED {
        return Err(AppError::http(
            StatusCode::CONFLICT,
            format!(
                "{PROVIDER_LABEL} sandboxes are not supported on this platform yet (local fallback is disabled)."
            ),
        ));
    }
    let state = SandboxState::parse(&row.state).unwrap_or(SandboxState::Failed);
    if state != SandboxState::Ready || row.sprite_created == 0 {
        return Err(AppError::http(
            StatusCode::CONFLICT,
            format!(
                "Sandbox {} is {} and cannot be resumed (local fallback is disabled).",
                row.id,
                state.as_str()
            ),
        ));
    }
    let harness = HarnessId::parse(&row.harness)
        .filter(|h| SUPPORTED_HARNESSES.contains(h))
        .ok_or_else(|| {
            AppError::http(
                StatusCode::CONFLICT,
                format!("Unsupported sandbox harness: {}", row.harness),
            )
        })?;

    let vault = app.secrets.vault();
    let token = settings::read_token(&app.db, &vault)
        .await?
        .ok_or_else(|| {
            AppError::http(
                StatusCode::CONFLICT,
                format!(
                    "{PROVIDER_LABEL} token is not configured on this host; cannot resume sandbox (local fallback is disabled)."
                ),
            )
        })?;

    let exists = runtime::get_sprite_exists(
        app.sandboxes.api_url(),
        app.sandboxes.owned_prefix(),
        &token,
        &row.sprite_name,
    )
    .await
    .map_err(|error| {
        AppError::http(
            StatusCode::BAD_GATEWAY,
            runtime::sanitize_error(
                format!("Could not reach {PROVIDER_LABEL} to verify sandbox: {error}"),
                Some(&token),
            ),
        )
    })?;
    if !exists {
        return Err(AppError::http(
            StatusCode::CONFLICT,
            format!(
                "Remote {PROVIDER_LABEL} sandbox '{}' no longer exists; cannot resume (local fallback is disabled).",
                row.sprite_name
            ),
        ));
    }

    #[derive(sqlx::FromRow)]
    struct SessionSource {
        session_id: String,
        process_id: String,
        model: Option<String>,
        reasoning: Option<String>,
        service_tier: Option<String>,
        resume_id: Option<String>,
        display_name: Option<String>,
        last_title: Option<String>,
        title_set_by_user: i64,
        status: String,
        activity: Option<String>,
        activity_at: String,
    }
    let source = sqlx::query_as::<_, SessionSource>(concat!(
        "select sessions.id as session_id, sessions.process_id, sessions.model,
           sessions.reasoning, sessions.service_tier, sessions.resume_id,
           sessions.display_name, sessions.last_title, sessions.title_set_by_user,
           processes.status, processes.activity, ",
        crate::agents::restart::activity_at!(),
        " as activity_at
         from sessions join processes on processes.id = sessions.process_id
         where sessions.id = ?"
    ))
    .bind(&row.session_id)
    .fetch_optional(app.db.read())
    .await?
    .ok_or_else(|| {
        AppError::http(
            StatusCode::CONFLICT,
            "Sandbox session record could not be loaded for native resume",
        )
    })?;

    let resume_id = source
        .resume_id
        .as_deref()
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .ok_or_else(|| {
            AppError::http(
                StatusCode::CONFLICT,
                "This sandbox agent has no native conversation ID to resume yet",
            )
        })?
        .to_owned();

    if source.status == "running"
        && !matches!(source.activity.as_deref(), Some("idle" | "error"))
        && !force
    {
        return Err(AppError::http(StatusCode::CONFLICT, WORKING_ERROR));
    }

    let executable = crate::harnesses::executable(&app.db, harness)
        .await?
        .ok_or_else(|| AppError::refused(format!("harness not available: {}", harness.as_str())))?;

    // Hold timers across process swap.
    let held = app.timers.hold_owner(&source.process_id).await?;
    let old_process_id = source.process_id.clone();

    let outcome: AppResult<launch::Launched> = async {
        if source.status == "running" {
            crate::processes::stop(app, &old_process_id).await?;
        }
        app.sandboxes.close_bridge(&row.id);

        // Reuse the exact empty host cwd so Claude's transcript lookup by cwd finds it.
        let host_cwd = PathBuf::from(&row.host_cwd);
        store::ensure_empty_private_dir(&host_cwd)?;

        // Ensure remote binary & open a fresh bridge to the existing Sprite.
        let runtime_dir = app.sandboxes.sandboxes_dir().join(&row.id).join("runtime");
        let prepared = match harness {
            HarnessId::Codex => {
                let bin = runtime::ensure_remote_codex(
                    app.sandboxes.api_url(),
                    app.sandboxes.owned_prefix(),
                    &token,
                    &row.sprite_name,
                    row.remote_codex_bin.as_deref(),
                )
                .await
                .map_err(|error| {
                    AppError::http(
                        StatusCode::BAD_GATEWAY,
                        runtime::sanitize_error(error.to_string(), Some(&token)),
                    )
                })?;
                store::record_remote_bins(&app.db, &row.id, Some(&bin), None).await?;
                runtime::start_codex_bridge(
                    app.sandboxes.api_url(),
                    app.sandboxes.owned_prefix(),
                    &token,
                    &row.sprite_name,
                    &bin,
                    &row.remote_dir,
                    &row.id,
                )
                .await
                .map_err(|error| {
                    AppError::http(
                        StatusCode::BAD_GATEWAY,
                        runtime::sanitize_error(error.to_string(), Some(&token)),
                    )
                })?
            }
            HarnessId::Claude => {
                let bin = runtime::bootstrap_remote_daemon(
                    app.sandboxes.api_url(),
                    app.sandboxes.owned_prefix(),
                    &token,
                    &row.sprite_name,
                    &row.id,
                )
                .await
                .map_err(|error| {
                    AppError::http(
                        StatusCode::BAD_GATEWAY,
                        runtime::sanitize_error(error.to_string(), Some(&token)),
                    )
                })?;
                store::record_remote_bins(&app.db, &row.id, None, Some(&bin)).await?;
                runtime::start_claude_bridge(
                    app.sandboxes.api_url(),
                    app.sandboxes.owned_prefix(),
                    &token,
                    &row.sprite_name,
                    &bin,
                    &row.remote_dir,
                    runtime_dir,
                )
                .await
                .map_err(|error| {
                    AppError::http(
                        StatusCode::BAD_GATEWAY,
                        runtime::sanitize_error(error.to_string(), Some(&token)),
                    )
                })?
            }
            _ => unreachable!(),
        };
        let assigned_branch = (SandboxSourceKind::parse(&row.source_kind)
            == Some(SandboxSourceKind::GitBundle))
        .then(|| super::git::assigned_branch_for(&row.id, row.assigned_branch.as_deref()));
        let (attach, bridge) = match prepared {
            PreparedBridge::Codex { remote, bridge } => (
                SandboxAttach::Codex {
                    remote,
                    assigned_branch,
                },
                bridge,
            ),
            PreparedBridge::Claude { remote, bridge } => (
                SandboxAttach::Claude {
                    remote,
                    assigned_branch,
                },
                bridge,
            ),
        };
        app.sandboxes.set_bridge(&row.id, bridge);

        let _entry = crate::processes::enter(app, &row.project_id)?;
        let (launched, _info) = launch::launch_sandboxed(
            app,
            &row.id,
            launch::Plan {
                harness: harness.as_str().to_owned(),
                executable,
                model: source.model.clone(),
                reasoning: source.reasoning.clone(),
                service_tier: source.service_tier.clone(),
                project_id: row.project_id.clone(),
                worktree_id: row.worktree_id.clone(),
                cwd: row.host_cwd.clone(),
                actor_id: Some("user".to_owned()),
                parent_process_id: None,
                session_role: "orchestrator".to_owned(),
                bot_id: None,
                name: source.display_name.clone(),
                resume: Some(Resume {
                    resume_id,
                    resumed_conversation_id: None,
                    source_session_id: Some(source.session_id.clone()),
                    reconnect_mcp: false,
                    restore_saved_settings: true,
                    restart_activity_at: Some(source.activity_at),
                }),
                replacing: None,
                sandbox: Some(attach),
                handoff: None,
            },
        )
        .await
        .map_err(|error| {
            app.sandboxes.close_bridge(&row.id);
            AppError::http(
                StatusCode::CONFLICT,
                runtime::sanitize_error(
                    format!("Sandbox native resume failed (no local fallback): {error}"),
                    Some(&token),
                ),
            )
        })?;

        if let Err(error) = app.agents.track(app, &launched.session_id).await {
            let _ = app.agents.stop(app, &launched.process_id).await;
            app.sandboxes.close_bridge(&row.id);
            return Err(error);
        }

        store::rebind_session(&app.db, &row.id, &launched.session_id, &launched.process_id).await?;
        Ok(launched)
    }
    .await;

    let launched = match outcome {
        Ok(launched) => launched,
        Err(error) => {
            app.timers.release(&held).await?;
            return Err(error);
        }
    };

    // Preserve user-set title & timers, then close the superseded process row.
    {
        let mut tx = app.db.begin().await?;
        if source.title_set_by_user != 0 {
            sqlx::query("update sessions set title_set_by_user = 1 where id = ?")
                .bind(&launched.session_id)
                .execute(&mut *tx)
                .await?;
        }
        if let Some(title) = &source.last_title {
            sqlx::query("update sessions set last_title = ? where id = ?")
                .bind(title)
                .bind(&launched.session_id)
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await?;
    }
    crate::search::reindex_session(&app.db, &launched.session_id).await;
    app.timers
        .transfer_owner(
            app,
            std::slice::from_ref(&old_process_id),
            &launched.process_id,
            &launched.session_id,
        )
        .await?;
    app.timers.release(&held).await?;
    let _ = crate::processes::close(app, &old_process_id).await;

    events::data_changed(app, &[ChangeTopic::Sandboxes, ChangeTopic::Workbench]).await;
    let workspace = store::get_workspace(&app.db, &row.id)
        .await?
        .ok_or_else(|| AppError::msg("sandbox record missing after resume"))?;

    Ok(SandboxResumed {
        sandbox: workspace,
        session_id: launched.session_id,
        process_id: launched.process_id,
        harness: launched.harness,
        name: launched.name,
        replaced_process_id: old_process_id,
    })
}

/// Explicitly retrieves changes from a ready sandbox into Patterm-managed host
/// storage without mutating the user's working tree automatically.
pub async fn retrieve(app: &App, sandbox_id: &str) -> AppResult<SandboxRetrievalResult> {
    let row = store::find_row(&app.db, sandbox_id).await?.ok_or_else(|| {
        AppError::http(
            StatusCode::NOT_FOUND,
            format!("unknown sandbox: {sandbox_id}"),
        )
    })?;
    let state = SandboxState::parse(&row.state).unwrap_or(SandboxState::Failed);
    if state != SandboxState::Ready || row.sprite_created == 0 {
        return Err(AppError::http(
            StatusCode::CONFLICT,
            format!(
                "Sandbox {sandbox_id} is {} and cannot retrieve changes",
                state.as_str()
            ),
        ));
    }

    let vault = app.secrets.vault();
    let token = settings::read_token(&app.db, &vault)
        .await?
        .ok_or_else(|| {
            AppError::http(
                StatusCode::CONFLICT,
                format!("{PROVIDER_LABEL} token is not configured on this host"),
            )
        })?;

    let source_kind =
        SandboxSourceKind::parse(&row.source_kind).unwrap_or(SandboxSourceKind::Empty);
    let retrieval_id = format!(
        "retrieval_{}",
        &uuid::Uuid::new_v4().simple().to_string()[..16]
    );
    let output_dir = app
        .sandboxes
        .sandboxes_dir()
        .join(&row.id)
        .join("retrievals")
        .join(&retrieval_id);
    store::ensure_empty_private_dir(&output_dir)?;

    let outcome = runtime::retrieve_workspace(
        app.sandboxes.api_url(),
        app.sandboxes.owned_prefix(),
        &token,
        &row.sprite_name,
        &row.remote_dir,
        source_kind,
        Path::new(&row.source_path),
        row.base_commit.as_deref(),
        &retrieval_id,
        &output_dir,
    )
    .await
    .map_err(|error| match error {
        AppError::Http { status, message } if status == StatusCode::CONFLICT => AppError::Http {
            status,
            message: message.map(|m| runtime::sanitize_error(m, Some(&token))),
        },
        other => AppError::http(
            StatusCode::BAD_GATEWAY,
            runtime::sanitize_error(
                format!("Failed to retrieve changes from {PROVIDER_LABEL} sandbox: {other}"),
                Some(&token),
            ),
        ),
    })?;

    let new_retrieval = match outcome {
        RetrievedOutcome::Git(git) => NewRetrieval {
            id: retrieval_id.clone(),
            sandbox_id: row.id.clone(),
            source_kind: SandboxSourceKind::GitBundle,
            remote_head: Some(git.remote_head),
            remote_branch: (!git.remote_branch.is_empty()).then_some(git.remote_branch),
            base_commit: Some(git.base_commit),
            changed_files: git.changed_files,
            patch_path: Some(git.patch_path),
            patch_bytes: git.patch_bytes,
            patch_sha256: Some(git.patch_sha256),
            bundle_path: git.bundle_path,
            bundle_bytes: git.bundle_bytes,
            archive_path: None,
            archive_bytes: 0,
            archive_sha256: None,
            clean_apply_verified: Some(git.clean_apply_verified),
            commit_count: u32::try_from(git.commits.len()).unwrap_or(u32::MAX),
            commits: git.commits,
            combined_patch_path: git.combined_patch_path,
            combined_patch_bytes: git.combined_patch_bytes,
            combined_patch_sha256: git.combined_patch_sha256,
            base_is_ancestor: git.base_is_ancestor,
            publish_request: git.publish_request,
            publish_request_error: git.publish_request_error,
        },
        RetrievedOutcome::Empty(empty) => NewRetrieval {
            id: retrieval_id.clone(),
            sandbox_id: row.id.clone(),
            source_kind: SandboxSourceKind::Empty,
            remote_head: None,
            remote_branch: None,
            base_commit: None,
            changed_files: empty.files,
            patch_path: None,
            patch_bytes: 0,
            patch_sha256: None,
            bundle_path: None,
            bundle_bytes: 0,
            archive_path: Some(empty.archive_path),
            archive_bytes: empty.archive_bytes,
            archive_sha256: Some(empty.archive_sha256),
            clean_apply_verified: None,
            commit_count: 0,
            commits: Vec::new(),
            combined_patch_path: None,
            combined_patch_bytes: 0,
            combined_patch_sha256: None,
            base_is_ancestor: true,
            publish_request: None,
            publish_request_error: None,
        },
    };

    let patch_preview = match new_retrieval.patch_path.as_deref() {
        Some(path) => read_bounded_text(Path::new(path), MAX_PATCH_PREVIEW_BYTES)
            .ok()
            .map(|(text, _)| text),
        None => None,
    };

    let summary = store::insert_retrieval(&app.db, &new_retrieval).await?;
    events::data_changed(app, &[ChangeTopic::Sandboxes, ChangeTopic::Workbench]).await;
    let workspace = store::get_workspace(&app.db, &row.id)
        .await?
        .ok_or_else(|| AppError::msg("sandbox record missing after retrieval"))?;

    Ok(SandboxRetrievalResult {
        sandbox: workspace,
        retrieval: summary,
        patch_preview,
    })
}

/// Reads the unified diff patch captured by a previous retrieval.
pub async fn read_patch(
    app: &App,
    sandbox_id: &str,
    retrieval_id: &str,
) -> AppResult<SandboxPatch> {
    let row = store::find_retrieval(&app.db, sandbox_id, retrieval_id)
        .await?
        .ok_or_else(|| {
            AppError::http(
                StatusCode::NOT_FOUND,
                format!("unknown retrieval: {retrieval_id}"),
            )
        })?;
    let Some(patch_path) = row.patch_path else {
        return Err(AppError::http(
            StatusCode::NOT_FOUND,
            "This retrieval has no unified patch file",
        ));
    };
    let expected_root = app
        .sandboxes
        .sandboxes_dir()
        .join(sandbox_id)
        .join("retrievals");
    let canonical_root = expected_root
        .canonicalize()
        .map_err(|_| AppError::http(StatusCode::NOT_FOUND, "Retrieval directory not found"))?;
    let canonical_patch = Path::new(&patch_path)
        .canonicalize()
        .map_err(|_| AppError::http(StatusCode::NOT_FOUND, "Retrieval patch file not found"))?;
    if !canonical_patch.starts_with(&canonical_root) {
        return Err(AppError::refused("Invalid retrieval patch path"));
    }
    let (patch, truncated) = read_bounded_text(&canonical_patch, MAX_PATCH_READ_BYTES)
        .map_err(|error| AppError::msg(format!("Could not read retrieval patch: {error}")))?;
    Ok(SandboxPatch {
        retrieval_id: retrieval_id.to_owned(),
        patch,
        truncated,
    })
}

/// Safely and explicitly destroys a sandbox after owner confirmation and
/// verifies remote deletion (404 confirmed) before marking it destroyed.
pub async fn destroy(
    app: &App,
    sandbox_id: &str,
    input: DestroySandbox,
) -> AppResult<SandboxDestroyResult> {
    if !input.confirm {
        return Err(AppError::refused(format!(
            "Destroying a {PROVIDER_LABEL} sandbox requires explicit confirmation (confirm: true)"
        )));
    }
    let row = store::find_row(&app.db, sandbox_id).await?.ok_or_else(|| {
        AppError::http(
            StatusCode::NOT_FOUND,
            format!("unknown sandbox: {sandbox_id}"),
        )
    })?;
    if let Some(confirm_name) = input
        .confirm_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        && confirm_name != row.sprite_name
        && confirm_name != row.id
    {
        return Err(AppError::refused(format!(
            "Confirmation name '{confirm_name}' does not match sandbox '{}' or sprite '{}'",
            row.id, row.sprite_name
        )));
    }

    let previous_state = SandboxState::parse(&row.state).unwrap_or(SandboxState::Failed);
    if previous_state == SandboxState::Destroyed && row.cleanup_verified != 0 {
        let workspace = store::workspace_dto(&app.db, row).await?;
        return Ok(SandboxDestroyResult {
            sandbox: workspace,
            verified_deleted: true,
        });
    }

    // Refuse destroying a currently-working agent unless force=true.
    let proc_state: Option<(String, String)> =
        sqlx::query_as("select status, activity from processes where id = ?")
            .bind(&row.process_id)
            .fetch_optional(app.db.read())
            .await?;
    if let Some((status, activity)) = proc_state
        && status == "running"
        && previous_state == SandboxState::Ready
        && !matches!(activity.as_str(), "idle" | "error")
        && !input.force
    {
        return Err(AppError::http(StatusCode::CONFLICT, WORKING_ERROR));
    }

    if !store::mark_destroying_cas(&app.db, sandbox_id).await? {
        return Err(AppError::http(
            StatusCode::CONFLICT,
            format!("Sandbox {sandbox_id} is already being destroyed."),
        ));
    }
    notify_all(app, &row.process_id, "sandbox:destroying").await;

    // Abort any in-flight provisioning and stop any live host session/bridge.
    app.sandboxes.trigger_cancel(sandbox_id);
    if let Err(error) = app.agents.stop(app, &row.process_id).await {
        tracing::debug!(%error, process = %row.process_id, "stopping sandbox agent during destroy");
    }
    app.sandboxes.close_bridge(sandbox_id);
    {
        let _send_guard = app.agents.hold_send_chain(&row.process_id).await;
        let _ = store::archive_and_clear_held_prompts(&app.db, sandbox_id, &row.process_id).await;
    }

    if row.sprite_created != 0 {
        let vault = app.secrets.vault();
        let token = match settings::read_token(&app.db, &vault).await? {
            Some(token) => token,
            None => {
                let message = format!(
                    "{PROVIDER_LABEL} token is not configured; cannot verify remote Sprite deletion"
                );
                store::mark_destroy_failed(&app.db, sandbox_id, previous_state, &message).await?;
                events::data_changed(app, &[ChangeTopic::Sandboxes, ChangeTopic::Workbench]).await;
                return Err(AppError::http(StatusCode::CONFLICT, message));
            }
        };

        if let Err(error) = runtime::delete_sprite_verified(
            app.sandboxes.api_url(),
            app.sandboxes.owned_prefix(),
            &token,
            &row.sprite_name,
        )
        .await
        {
            let sanitized = runtime::sanitize_error(
                format!("Remote {PROVIDER_LABEL} deletion could not be verified: {error}"),
                Some(&token),
            );
            store::mark_destroy_failed(&app.db, sandbox_id, previous_state, &sanitized).await?;
            events::data_changed(app, &[ChangeTopic::Sandboxes, ChangeTopic::Workbench]).await;
            return Err(AppError::http(StatusCode::BAD_GATEWAY, sanitized));
        }
    }

    store::mark_destroyed(&app.db, sandbox_id).await?;
    let launched = launch::Launched {
        session_id: row.session_id.clone(),
        process_id: row.process_id.clone(),
        harness: row.harness.clone(),
        name: String::new(),
    };
    let _ = launch::ended(app, &launched, "stopped", None).await;
    notify_all(app, &row.process_id, "sandbox:destroyed").await;

    let workspace = store::get_workspace(&app.db, sandbox_id)
        .await?
        .ok_or_else(|| AppError::msg("sandbox record missing after destroy"))?;
    Ok(SandboxDestroyResult {
        sandbox: workspace,
        verified_deleted: true,
    })
}

/// Reconciles persisted sandboxes after a server restart:
/// - Interrupted provisioning/cancelling/destroying rows move cleanly to `failed`
///   with honest `cleanup_verified` state so no remote Sprite is ever orphaned.
/// - Ready sandboxes whose previous server-side bridge died have any stale
///   `patterm-host` session stopped cleanly while preserving `resume_id` so the
///   owner can recover via native resume without local fallback.
pub async fn reconcile(app: &App) -> AppResult<()> {
    let rows: Vec<SandboxRow> = sqlx::query_as::<_, SandboxRow>(
        "select * from sandboxes
         where state in ('provisioning', 'cancelling', 'destroying', 'ready')",
    )
    .fetch_all(app.db.read())
    .await?;

    for row in rows {
        match SandboxState::parse(&row.state) {
            Some(SandboxState::Provisioning | SandboxState::Cancelling) => {
                let verified = row.sprite_created == 0;
                let msg = if verified {
                    "Server restarted during sandbox provisioning"
                } else {
                    "Server restarted during sandbox provisioning — remote Sprite may exist; destroy to verify cleanup"
                };
                store::mark_failed(&app.db, &row.id, msg, verified).await?;
                let _ =
                    store::archive_and_clear_held_prompts(&app.db, &row.id, &row.process_id).await;
                let launched = launch::Launched {
                    session_id: row.session_id.clone(),
                    process_id: row.process_id.clone(),
                    harness: row.harness.clone(),
                    name: String::new(),
                };
                let _ = launch::ended(app, &launched, "failed", Some(msg)).await;
            }
            Some(SandboxState::Destroying) => {
                let verified = row.sprite_created == 0;
                if verified {
                    store::mark_destroyed(&app.db, &row.id).await?;
                } else {
                    store::mark_destroy_failed(
                        &app.db,
                        &row.id,
                        SandboxState::Failed,
                        "Server restarted during sandbox destroy — retry destroy to verify cleanup",
                    )
                    .await?;
                }
            }
            Some(SandboxState::Ready) => {
                // Server-side bridge died with the old server process. Stop any
                // stale host session cleanly while keeping `sessions.resume_id`
                // and `sandboxes.state = 'ready'` for native resume recovery.
                if !app.sandboxes.has_live_bridge(&row.id)
                    && app.agents.session_of(&row.process_id).is_some()
                    && let Err(error) = app.agents.stop(app, &row.process_id).await
                {
                    tracing::warn!(
                        %error,
                        sandbox = %row.id,
                        process = %row.process_id,
                        "could not stop stale sandbox host session during reconcile"
                    );
                }
            }
            _ => {}
        }
    }
    Ok(())
}

async fn notify_all(app: &App, process_id: &str, epoch: &str) {
    events::data_changed(app, &[ChangeTopic::Sandboxes, ChangeTopic::Workbench]).await;
    app.sockets.send_to_subscribers(
        process_id,
        &ServerEvent::ConversationEvents(ConversationEvents {
            process_id: process_id.to_owned(),
            epoch: epoch.to_owned(),
            resync: true,
            events: Vec::new(),
        }),
    );
}

fn read_bounded_text(path: &Path, max_bytes: usize) -> std::io::Result<(String, bool)> {
    use std::io::Read as _;
    let mut file = std::fs::File::open(path)?;
    let mut buf = Vec::new();
    file.by_ref()
        .take((max_bytes + 1) as u64)
        .read_to_end(&mut buf)?;
    let truncated = buf.len() > max_bytes;
    if truncated {
        buf.truncate(max_bytes);
    }
    Ok((String::from_utf8_lossy(&buf).into_owned(), truncated))
}

fn trimmed(field: &str, value: Option<String>, max: usize) -> AppResult<Option<String>> {
    let Some(value) = value else {
        return Ok(None);
    };
    let value = value.trim();
    if value.is_empty() {
        return Err(AppError::refused(format!("{field} must not be blank")));
    }
    if value.chars().count() > max {
        return Err(AppError::refused(format!(
            "{field} must be at most {max} characters"
        )));
    }
    Ok(Some(value.to_owned()))
}
