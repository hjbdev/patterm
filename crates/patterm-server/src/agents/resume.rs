//! Resuming an imported conversation as a live agent (TypeScript
//! `ResumeConversationAgentAction`): the native provider and thread, its
//! working directory and registered worktree, and replacing an empty tab.
//!
//! Users resume top-level sessions; agents resume as children of the agent
//! that asked, through `spawn_agent`.

use std::path::Path;
use std::sync::Arc;

use laravel::db;
use laravel::http::StatusCode;
use patterm_protocol::harnesses::HarnessId;
use patterm_protocol::history::HistoryResumed;

use super::Agents;
use super::launch::Resume;
use super::start::{self, Request};
use crate::database::APP_READ;
use crate::history::HistoryService;
use crate::terminals::Terminals;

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

pub async fn resume(input: Conversation) -> laravel::Result<HistoryResumed> {
    let conversation = laravel::resolve::<HistoryService>()
        .await?
        .get()?
        .history
        .reader()
        .find_conversation(&input.conversation_id)
        .await
        .map_err(|error| laravel::Error::msg(error.to_string()))?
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
    if let Some(running) = running(&conversation.provider, &resume_id).await? {
        return Err(refused(format!(
            "conversation already has a running Patterm agent: {running}"
        )));
    }

    // Decided before launching: the new session must not count as the old
    // tab's content.
    let replace = match input.replace_process_id.as_deref() {
        Some(process_id) if replaceable(process_id, &input.project_id).await? => {
            Some(process_id.to_owned())
        }
        _ => None,
    };
    let recorded = live_worktree(conversation.worktree_id.as_deref(), &input.project_id).await?;
    let cwd = resolve_cwd(
        conversation.cwd.as_deref(),
        recorded.as_deref(),
        &input.project_id,
    )
    .await?;
    // A session that moved after it was linked (OpenCode's `session_move`)
    // is linked to the registered worktree it is in now, or to none.
    let worktree_id = super::restart::worktree_for_directory(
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
    let launched = start::start(Request {
        harness: Some(harness),
        project_id: input.project_id.clone(),
        worktree_id,
        cwd: Some(cwd),
        actor_id: input.actor_id,
        parent_process_id: input.parent_process_id.clone(),
        session_role: if input.parent_process_id.is_some() {
            "child"
        } else {
            "orchestrator"
        }
        .to_owned(),
        name,
        initial_prompt: input.initial_prompt,
        resume: Some(Resume {
            resume_id,
            source_session_id: None,
            reconnect_mcp: false,
            restore_saved_settings: false,
        }),
        ..Request::default()
    })
    .await?;
    if let Some(replace) = &replace {
        let terminals = laravel::resolve::<Terminals>().await?;
        crate::processes::close(&terminals, replace).await?;
    }
    Ok(HistoryResumed {
        session_id: launched.session_id,
        process_id: launched.process_id,
        harness: launched.harness,
        name: launched.name,
        replaced_process_id: replace,
    })
}

/// The running process already holding a native conversation, if any.
async fn running(harness: &str, resume_id: &str) -> laravel::Result<Option<String>> {
    db::connection(APP_READ)?
        .query(
            "select processes.id
             from sessions join processes on processes.id = sessions.process_id
             where sessions.harness = ? and sessions.resume_id = ? and processes.status = 'running'
             order by sessions.started_at desc limit 1",
        )
        .bind(harness)
        .bind(resume_id)
        .scalar()
        .await
}

/// The agent's recorded worktree, while it is still the project's and on
/// disk.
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
    Ok(path.filter(|path| Path::new(path).is_dir()))
}

/// The conversation's recorded directory, else its worktree's, else the
/// project's.
async fn resolve_cwd(
    recorded_cwd: Option<&str>,
    worktree_path: Option<&str>,
    project_id: &str,
) -> laravel::Result<String> {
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
    let path: Option<String> = db::connection(APP_READ)?
        .query("select path from projects where id = ?")
        .bind(project_id)
        .scalar()
        .await?;
    let unavailable = path.clone().unwrap_or_else(|| project_id.to_owned());
    match path.filter(|path| Path::new(path).is_dir()) {
        Some(path) => Ok(path),
        None => Err(refused(format!(
            "project working directory is unavailable: {unavailable}"
        ))),
    }
}

/// Only a running, empty agent session in the same project is replaced.
/// Anything else stays open beside the resumed conversation.
async fn replaceable(process_id: &str, project_id: &str) -> laravel::Result<bool> {
    let row: Option<i64> = db::connection(APP_READ)?
        .query(
            "select 1 from sessions
             join processes on processes.id = sessions.process_id
             where sessions.process_id = ? and sessions.project_id = ? and processes.status = 'running'",
        )
        .bind(process_id)
        .bind(project_id)
        .scalar()
        .await?;
    if row.is_none() {
        return Ok(false);
    }
    let agents: Arc<Agents> = laravel::resolve::<Agents>().await?.into();
    if matches!(agents.prompt_pending(process_id).await, Ok(true)) {
        return Ok(false);
    }
    let Ok(conversation) = agents.conversation(process_id).await else {
        return Ok(false);
    };
    let snapshot = conversation.snapshot;
    Ok(snapshot.messages.is_empty()
        && snapshot.history_cursor.is_none()
        && snapshot.queue.is_empty())
}

fn refused(message: impl Into<String>) -> laravel::Error {
    laravel::abort_with(StatusCode::CONFLICT, message.into())
}
