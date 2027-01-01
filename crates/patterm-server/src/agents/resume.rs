//! Resuming an imported conversation as a live agent (TypeScript
//! `ResumeConversationAgentAction`): the native provider and thread, its
//! working directory and registered worktree, and replacing an empty tab.
//!
//! Users resume top-level sessions; agents resume as children of the agent
//! that asked, through `spawn_agent`.

use std::path::Path;

use axum::http::StatusCode;
use patterm_protocol::conversation::DeliveryStatus;
use patterm_protocol::harnesses::HarnessId;
use patterm_protocol::history::HistoryResumed;

use super::Agents;
use super::launch::Resume;
use super::start::{self, Request};
use crate::app::App;
use crate::database::Database;
use crate::error::{AppError, AppResult};

/// What a caller asked to resume.
#[derive(Clone, Debug)]
pub struct Conversation {
    pub conversation_id: String,
    pub project_id: String,
    /// The agent session that asked, when an agent did.
    pub actor_id: Option<String>,
    /// The agent that will own the new one, when an agent asked.
    pub parent_process_id: Option<String>,
    pub name: Option<String>,
    pub initial_prompt: Option<String>,
    /// An empty agent tab to close once the conversation is open.
    pub replace_process_id: Option<String>,
}

pub async fn resume(app: &App, input: Conversation) -> AppResult<HistoryResumed> {
    // Service-owned: an HTTP or MCP disconnect while the resumed CLI starts
    // must still finish recording it and closing a replaced empty tab.
    let app = app.clone();
    tokio::spawn(async move {
        let prepared = prepare(&app, input).await?;
        launch_prepared_inner(&app, prepared).await
    })
    .await
    .map_err(AppError::internal)?
}

/// Validated and resolved conversation resume target, ready for approval or launch.
pub(crate) enum Prepared {
    Sandbox { sandbox_id: String },
    Local(Box<LocalResume>),
}

pub(crate) struct LocalResume {
    harness: HarnessId,
    project_id: String,
    worktree_id: Option<String>,
    cwd: String,
    actor_id: Option<String>,
    parent_process_id: Option<String>,
    name: Option<String>,
    initial_prompt: Option<String>,
    resume_id: String,
    conversation_id: String,
    replace: Option<String>,
    decided_at: String,
}

impl Prepared {
    pub(crate) fn cwd(&self) -> Option<&str> {
        match self {
            Self::Local(local) => Some(local.cwd.as_str()),
            Self::Sandbox { .. } => None,
        }
    }

    pub(crate) fn worktree_id(&self) -> Option<&str> {
        match self {
            Self::Local(local) => local.worktree_id.as_deref(),
            Self::Sandbox { .. } => None,
        }
    }

    pub(crate) fn harness(&self) -> Option<HarnessId> {
        match self {
            Self::Local(local) => Some(local.harness),
            Self::Sandbox { .. } => None,
        }
    }

    pub(crate) fn name(&self) -> Option<&str> {
        match self {
            Self::Local(local) => local.name.as_deref(),
            Self::Sandbox { .. } => None,
        }
    }
}

pub(crate) async fn prepare(app: &App, input: Conversation) -> AppResult<Prepared> {
    let conversation = app
        .history
        .get()?
        .history
        .reader()
        .find_conversation(&input.conversation_id)
        .await
        .map_err(|error| AppError::msg(error.to_string()))?
        .ok_or_else(|| refused(format!("unknown conversation: {}", input.conversation_id)))?;
    if conversation.project_id.as_deref() != Some(input.project_id.as_str()) {
        return Err(refused(
            "conversation is outside the current caller project",
        ));
    }
    let harness = HarnessId::parse(&conversation.provider).ok_or_else(|| {
        refused(format!(
            "conversation provider cannot be resumed: {}",
            conversation.provider
        ))
    })?;
    let resume_id = conversation
        .provider_conversation_id
        .as_deref()
        .map(str::trim)
        .filter(|resume_id| !resume_id.is_empty())
        .ok_or_else(|| refused("conversation has no provider resume ID"))?
        .to_owned();
    if let Some(running) = running(&app.db, &conversation.provider, &resume_id).await? {
        return Err(refused(format!(
            "conversation already has a running Patterm agent: {running}"
        )));
    }
    // Never silently resume a sandboxed conversation locally.
    let sandbox_row: Option<(Option<String>,)> = sqlx::query_as(
        "select sandbox_id from sessions
         where harness = ? and resume_id = ? and placement = 'sandbox'
         order by started_at desc limit 1",
    )
    .bind(&conversation.provider)
    .bind(&resume_id)
    .fetch_optional(app.db.read())
    .await?;
    if let Some((sandbox_id,)) = sandbox_row {
        if input.parent_process_id.is_some() {
            return Err(refused(
                "Sandboxed conversations cannot be resumed as local child agents",
            ));
        }
        let sandbox_id = sandbox_id.ok_or_else(|| {
            refused("Sandboxed conversation has no sandbox workspace; refusing local fallback")
        })?;
        return Ok(Prepared::Sandbox { sandbox_id });
    }

    // Decided before launching: the new session must not count as the old
    // tab's content. A prompt sent while the new CLI starts is caught by the
    // final check, which refuses to close a tab that gained work.
    let decided_at = crate::time::now_iso();
    let replace = match input.replace_process_id.as_deref() {
        Some(process_id)
            if replaceable(app, process_id, &input.project_id, &decided_at).await? =>
        {
            Some(process_id.to_owned())
        }
        _ => None,
    };
    let recorded = super::restart::live_worktree(
        &app.db,
        conversation.worktree_id.as_deref(),
        &input.project_id,
    )
    .await?;
    let cwd = resolve_cwd(
        &app.db,
        conversation.cwd.as_deref(),
        recorded.as_deref(),
        &input.project_id,
    )
    .await?;
    // A session that moved after it was linked (OpenCode's `session_move`)
    // is linked to the registered worktree it is in now, or to none.
    let worktree_id = super::restart::worktree_for_directory(
        &app.db,
        &input.project_id,
        conversation.worktree_id.as_deref(),
        Path::new(&cwd),
    )
    .await?;
    let name = input
        .name
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .or_else(|| {
            conversation
                .title
                .as_deref()
                .map(str::trim)
                .filter(|title| !title.is_empty())
        })
        .map(str::to_owned);
    Ok(Prepared::Local(Box::new(LocalResume {
        harness,
        project_id: input.project_id,
        worktree_id,
        cwd,
        actor_id: input.actor_id,
        parent_process_id: input.parent_process_id,
        name,
        initial_prompt: input.initial_prompt,
        resume_id,
        conversation_id: conversation.id,
        replace,
        decided_at,
    })))
}

pub(crate) async fn launch_prepared(app: &App, prepared: Prepared) -> AppResult<HistoryResumed> {
    let app = app.clone();
    tokio::spawn(async move { launch_prepared_inner(&app, prepared).await })
        .await
        .map_err(AppError::internal)?
}

async fn launch_prepared_inner(app: &App, prepared: Prepared) -> AppResult<HistoryResumed> {
    let Prepared::Local(local) = prepared else {
        let Prepared::Sandbox { sandbox_id } = prepared else {
            unreachable!()
        };
        let resumed = crate::sandboxes::lifecycle::resume(app, &sandbox_id, false).await?;
        return Ok(HistoryResumed {
            session_id: resumed.session_id,
            process_id: resumed.process_id,
            harness: resumed.harness,
            name: resumed.name,
            replaced_process_id: Some(resumed.replaced_process_id),
        });
    };
    let LocalResume {
        harness,
        project_id,
        worktree_id,
        cwd,
        actor_id,
        parent_process_id,
        name,
        initial_prompt,
        resume_id,
        conversation_id,
        replace,
        decided_at,
    } = *local;
    if let Some(running) = running(&app.db, harness.as_str(), &resume_id).await? {
        return Err(refused(format!(
            "conversation already has a running Patterm agent: {running}"
        )));
    }
    let launched = start::start(
        app,
        Request {
            harness: Some(harness),
            project_id,
            worktree_id,
            cwd: Some(cwd),
            actor_id,
            parent_process_id: parent_process_id.clone(),
            session_role: if parent_process_id.is_some() {
                "child"
            } else {
                "orchestrator"
            }
            .to_owned(),
            name,
            initial_prompt,
            resume: Some(Resume {
                resume_id,
                resumed_conversation_id: Some(conversation_id),
                source_session_id: None,
                reconnect_mcp: false,
                restore_saved_settings: false,
                restart_activity_at: None,
            }),
            ..Request::default()
        },
    )
    .await?;
    let replaced_process_id = match &replace {
        Some(process_id) => {
            let app = app.clone();
            let process_id = process_id.clone();
            let since = decided_at.clone();
            // Service-owned: a browser disconnect must not strand the old tab
            // between the host's stop and its rows. Dropping the await
            // detaches the task, which keeps the admission chain to the end.
            match tokio::spawn(async move { close_if_still_empty(&app, &process_id, &since).await })
                .await
            {
                Ok(replaced) => replaced,
                Err(error) => {
                    tracing::warn!(%error, "the replaced agent's close task failed");
                    None
                }
            }
        }
        None => None,
    };
    Ok(HistoryResumed {
        session_id: launched.session_id,
        process_id: launched.process_id,
        harness: launched.harness,
        name: launched.name,
        replaced_process_id,
    })
}

/// Closes the old tab only if it is still empty, under the same chain a
/// prompt admission takes. A prompt that starts during the new CLI's launch
/// either finishes admission before this check, so the tab stays, or waits
/// until the close and is refused rather than stopped mid-turn.
pub(super) async fn close_if_still_empty(
    app: &App,
    process_id: &str,
    since: &str,
) -> Option<String> {
    let chain = app.agents.send_chain(process_id);
    let _admission = chain.write().await;
    if !still_empty(&app.agents, Some(app), process_id, since).await {
        return None;
    }
    match crate::processes::close(app, process_id).await {
        Ok(_) => Some(process_id.to_owned()),
        Err(error) => {
            // The new conversation is open; leaving the old tab beside it is
            // safer than reporting the whole resume failed.
            tracing::warn!(%error, process = process_id, "the replaced agent could not be closed");
            None
        }
    }
}

/// The running process already holding a native conversation, if any.
async fn running(db: &Database, harness: &str, resume_id: &str) -> AppResult<Option<String>> {
    Ok(sqlx::query_scalar(
        "select processes.id
         from sessions join processes on processes.id = sessions.process_id
         where sessions.harness = ? and sessions.resume_id = ? and processes.status = 'running'
         order by sessions.started_at desc limit 1",
    )
    .bind(harness)
    .bind(resume_id)
    .fetch_optional(db.read())
    .await?)
}

/// The conversation's recorded directory, else its worktree's, else the
/// project's.
pub(super) async fn resolve_cwd(
    db: &Database,
    recorded_cwd: Option<&str>,
    worktree_path: Option<&str>,
    project_id: &str,
) -> AppResult<String> {
    if let Some(cwd) = recorded_cwd.filter(|cwd| !cwd.trim().is_empty()) {
        let cwd = cwd.trim();
        if !Path::new(cwd).is_dir() {
            return Err(refused(format!(
                "conversation working directory is unavailable: {cwd}"
            )));
        }
        return Ok(cwd.to_owned());
    }
    if let Some(path) = worktree_path.filter(|path| Path::new(path).is_dir()) {
        return Ok(path.to_owned());
    }
    let path: Option<String> = sqlx::query_scalar("select path from projects where id = ?")
        .bind(project_id)
        .fetch_optional(db.read())
        .await?;
    let unavailable = path.clone().unwrap_or_else(|| project_id.to_owned());
    match path.filter(|path| Path::new(path).is_dir()) {
        Some(path) => Ok(path),
        None => Err(refused(format!(
            "project working directory is unavailable: {unavailable}"
        ))),
    }
}

/// Local history may replace only an empty local tab in the same project.
/// Keep sandbox tabs open: closing one would take the send lock again in Stop.
pub(super) async fn replaceable(
    app: &App,
    process_id: &str,
    project_id: &str,
    since: &str,
) -> AppResult<bool> {
    let row: Option<i64> = sqlx::query_scalar(
        "select 1 from sessions
         join processes on processes.id = sessions.process_id
         where sessions.process_id = ? and sessions.project_id = ?
           and sessions.placement = 'local' and processes.status = 'running'",
    )
    .bind(process_id)
    .bind(project_id)
    .fetch_optional(app.db.read())
    .await?;
    if row.is_none() {
        return Ok(false);
    }
    // Decided with prompt admission held, so a send already in flight is
    // visible rather than racing the launch.
    let chain = app.agents.send_chain(process_id);
    let _admission = chain.write().await;
    Ok(still_empty(&app.agents, Some(app), process_id, since).await)
}

/// Whether the tab has gained work since `since`, or can't be verified as
/// empty. Any doubt keeps both tabs.
async fn still_empty(agents: &Agents, app: Option<&App>, process_id: &str, since: &str) -> bool {
    // A hibernated tab's snapshot may be a restored placeholder with no
    // transcript; waking it is not something a replacement may decide.
    if agents.is_hibernated(process_id) {
        return false;
    }
    let Some(app) = app else {
        return false;
    };
    if !matches!(agents.prompt_pending(&app.db, process_id).await, Ok(false)) {
        return false;
    }
    let activity: Option<String> =
        sqlx::query_scalar("select activity from processes where id = ?")
            .bind(process_id)
            .fetch_optional(app.db.read())
            .await
            .ok()
            .flatten();
    if !matches!(activity.as_deref(), Some("idle" | "error")) {
        return false;
    }
    let Ok(conversation) = agents.conversation(app, process_id).await else {
        return false;
    };
    let snapshot = conversation.snapshot;
    if !matches!(
        snapshot.status,
        DeliveryStatus::Idle | DeliveryStatus::Error | DeliveryStatus::Unknown
    ) || !snapshot.messages.is_empty()
        || snapshot.history_cursor.is_some()
        || !snapshot.queue.is_empty()
    {
        return false;
    }
    // A prompt admitted while the new CLI started may not have reached the
    // snapshot yet; its reservation is the earlier signal.
    let submitted: Option<i64> = sqlx::query_scalar(
        "select 1 from integrated_submissions
         where process_id = ? and created_at >= ? limit 1",
    )
    .bind(process_id)
    .bind(since)
    .fetch_optional(app.db.read())
    .await
    .unwrap_or(Some(1));
    submitted.is_none()
}

fn refused(message: impl Into<String>) -> AppError {
    AppError::http(StatusCode::CONFLICT, message.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_restored_hibernated_tab_is_never_treated_as_empty() {
        let agents = Agents::default();
        agents.restore_hibernated("session_old", "process_old", "codex");
        assert!(agents.is_hibernated("process_old"));
        assert!(!still_empty(&agents, None, "process_old", "2099-01-01T00:00:00.000Z").await);
    }
}
