//! `/new` for an Integrated agent (TypeScript `NewAgentSessionAction`): a
//! fresh top-level conversation with the same harness, model, effort, speed
//! and working directory. The old conversation stays in history, so an
//! idle agent is replaced; a working one, or one with running children,
//! stays open beside the new one.
//!
//! Nothing moves across: the new agent starts a new conversation, so the
//! old one's timers and subagents close with it, as in TypeScript.

use std::path::Path;

use laravel::db;
use laravel::http::StatusCode;
use patterm_protocol::agents::{AgentNew, AgentNewStarted};
use patterm_protocol::harnesses::HarnessId;

use super::start::{self, Request};
use crate::database::APP_READ;
use crate::socket::{Access, Caller, Lane, Operations};
use crate::terminals::Terminals;

pub fn register(operations: &mut Operations) {
    operations.add(
        "patterm:agent:new",
        Lane::Ordered,
        Access::Controller,
        async |_caller: Caller, request: AgentNew| {
            let terminals = laravel::resolve::<Terminals>().await?;
            new_session(&terminals, &request.process_id, &request.project_id).await
        },
    );
}

#[derive(db::FromRow)]
struct Source {
    harness: String,
    model: Option<String>,
    reasoning: Option<String>,
    service_tier: Option<String>,
    cwd: Option<String>,
    worktree_id: Option<String>,
    status: String,
    activity: Option<String>,
}

pub async fn new_session(
    terminals: &Terminals,
    process_id: &str,
    project_id: &str,
) -> laravel::Result<AgentNewStarted> {
    if process_id.is_empty() || project_id.is_empty() {
        return Err(unprocessable("process_id and project_id are required"));
    }
    let source = db::connection(APP_READ)?
        .query(
            "select sessions.harness, sessions.model, sessions.reasoning, sessions.service_tier,
               sessions.cwd, sessions.worktree_id, processes.status, processes.activity
             from sessions join processes on processes.id = sessions.process_id
             where sessions.process_id = ? and sessions.project_id = ?
             order by sessions.started_at desc limit 1",
        )
        .bind(process_id)
        .bind(project_id)
        .select_one_as::<Source>()
        .await?
        .ok_or_else(|| unprocessable(format!("unknown Integrated agent: {process_id}")))?;
    let harness =
        serde_json::from_value::<HarnessId>(serde_json::Value::String(source.harness.clone()))
            .map_err(|_| {
                unprocessable(format!(
                    "harness cannot start Integrated conversations: {}",
                    source.harness
                ))
            })?;

    // Decided before the launch, so the new agent can't affect the check.
    let replace = replaceable(process_id, &source).await?;
    let worktree_id = live_worktree(source.worktree_id.as_deref(), project_id).await?;
    let cwd = source.cwd.filter(|cwd| Path::new(cwd).is_dir());
    let launched = start::start(Request {
        harness: Some(harness),
        model: source.model,
        reasoning: source.reasoning,
        service_tier: source.service_tier,
        project_id: project_id.to_owned(),
        worktree_id,
        cwd,
        session_role: "orchestrator".to_owned(),
        ..Request::default()
    })
    .await?;
    let replaced_process_id = if replace {
        crate::processes::close(terminals, process_id).await?;
        Some(process_id.to_owned())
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
async fn replaceable(process_id: &str, source: &Source) -> laravel::Result<bool> {
    if source.status != "running" {
        return Ok(true);
    }
    if !matches!(source.activity.as_deref(), Some("idle" | "error")) {
        return Ok(false);
    }
    let child: Option<i64> = db::connection(APP_READ)?
        .query("select 1 from processes where parent_process_id = ? and status = 'running' limit 1")
        .bind(process_id)
        .scalar()
        .await?;
    Ok(child.is_none())
}

/// The agent's worktree, while it is still the project's and on disk.
async fn live_worktree(
    worktree_id: Option<&str>,
    project_id: &str,
) -> laravel::Result<Option<String>> {
    let Some(worktree_id) = worktree_id else {
        return Ok(None);
    };
    let path: Option<String> = db::connection(APP_READ)?
        .query("select worktree_path from worktrees where id = ? and project_id = ?")
        .bind(worktree_id)
        .bind(project_id)
        .scalar()
        .await?;
    Ok(path
        .filter(|path| Path::new(path).is_dir())
        .map(|_| worktree_id.to_owned()))
}

fn unprocessable(message: impl Into<String>) -> laravel::Error {
    laravel::abort_with(StatusCode::UNPROCESSABLE_ENTITY, message.into())
}
