//! `/new` for an Integrated agent (TypeScript `NewAgentSessionAction`): a
//! fresh top-level conversation with the same harness, model, effort, speed
//! and working directory. The old conversation stays in history, so an
//! idle agent is replaced; a working one, or one with running children,
//! stays open beside the new one.
//!
//! Nothing moves across: the new agent starts a new conversation, so the
//! old one's timers and subagents close with it, as in TypeScript.

use std::path::Path;

use patterm_protocol::agents::{AgentNew, AgentNewStarted};
use patterm_protocol::harnesses::HarnessId;

use super::start::{self, Request};
use crate::app::App;
use crate::database::Database;
use crate::error::{AppError, AppResult};
use crate::socket::{Access, Caller, Lane, Operations};

pub fn register(operations: &mut Operations) {
    operations.add(
        "patterm:agent:new",
        Lane::Ordered,
        Access::Controller,
        async |caller: Caller, request: AgentNew| {
            new_session(&caller.app, &request.process_id, &request.project_id).await
        },
    );
}

#[derive(sqlx::FromRow)]
struct Source {
    harness: String,
    placement: String,
    model: Option<String>,
    reasoning: Option<String>,
    service_tier: Option<String>,
    cwd: Option<String>,
    worktree_id: Option<String>,
}

pub async fn new_session(
    app: &App,
    process_id: &str,
    project_id: &str,
) -> AppResult<AgentNewStarted> {
    if process_id.is_empty() || project_id.is_empty() {
        return Err(AppError::refused("process_id and project_id are required"));
    }
    let source = sqlx::query_as::<_, Source>(
        "select sessions.harness, sessions.placement, sessions.model, sessions.reasoning,
           sessions.service_tier, sessions.cwd, sessions.worktree_id
         from sessions join processes on processes.id = sessions.process_id
         where sessions.process_id = ? and sessions.project_id = ?
         order by sessions.started_at desc limit 1",
    )
    .bind(process_id)
    .bind(project_id)
    .fetch_optional(app.db.read())
    .await?
    .ok_or_else(|| AppError::refused(format!("unknown Integrated agent: {process_id}")))?;
    let harness =
        serde_json::from_value::<HarnessId>(serde_json::Value::String(source.harness.clone()))
            .map_err(|_| {
                AppError::refused(format!(
                    "harness cannot start Integrated conversations: {}",
                    source.harness
                ))
            })?;

    // Decided before the launch, so the new agent can't affect the check.
    let replace = replaceable(&app.db, process_id).await?;
    let worktree_id =
        super::restart::live_worktree(&app.db, source.worktree_id.as_deref(), project_id)
            .await?
            .and(source.worktree_id);
    if source.placement == "sandbox" {
        let launched = crate::sandboxes::lifecycle::launch(
            app,
            patterm_protocol::sandboxes::LaunchSandboxAgent {
                harness: Some(harness),
                model: source.model,
                reasoning: source.reasoning,
                service_tier: source.service_tier,
                project_id: project_id.to_owned(),
                worktree_id,
                ..Default::default()
            },
        )
        .await?;
        let replaced_process_id = if replace {
            crate::processes::close(app, process_id).await?;
            Some(process_id.to_owned())
        } else {
            None
        };
        return Ok(AgentNewStarted {
            session_id: launched.session_id,
            process_id: launched.process_id,
            harness: launched.harness,
            name: launched.name,
            replaced_process_id,
        });
    }
    let cwd = source.cwd.filter(|cwd| Path::new(cwd).is_dir());
    let launched = start::start(
        app,
        Request {
            harness: Some(harness),
            model: source.model,
            reasoning: source.reasoning,
            service_tier: source.service_tier,
            project_id: project_id.to_owned(),
            worktree_id,
            cwd,
            session_role: "orchestrator".to_owned(),
            ..Request::default()
        },
    )
    .await?;
    let replaced_process_id = if replace {
        // It may have been given work while the new one started. Prompts wait
        // for this, so none starts between the check and the close.
        let chain = app.agents.send_chain(process_id);
        let _admission = chain.write().await;
        if replaceable(&app.db, process_id).await?
            && !app.agents.prompt_pending(&app.db, process_id).await?
        {
            crate::processes::close(app, process_id).await?;
            Some(process_id.to_owned())
        } else {
            None
        }
    } else {
        None
    };
    Ok(AgentNewStarted {
        session_id: launched.session_id,
        process_id: launched.process_id,
        harness: launched.harness,
        name: launched.name,
        replaced_process_id,
    })
}

/// An ended agent, or an idle or failed one without running children. A
/// failed turn has finished; anything else may still be running.
async fn replaceable(db: &Database, process_id: &str) -> AppResult<bool> {
    let row: Option<(String, Option<String>)> =
        sqlx::query_as("select status, activity from processes where id = ?")
            .bind(process_id)
            .fetch_optional(db.read())
            .await?;
    let Some((status, activity)) = row else {
        return Ok(false);
    };
    if status != "running" {
        return Ok(true);
    }
    if !matches!(activity.as_deref(), Some("idle" | "error")) {
        return Ok(false);
    }
    let child: Option<i64> = sqlx::query_scalar(
        "select 1 from processes where parent_process_id = ? and status = 'running' limit 1",
    )
    .bind(process_id)
    .fetch_optional(db.read())
    .await?;
    Ok(child.is_none())
}
