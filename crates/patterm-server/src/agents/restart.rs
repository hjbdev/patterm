//! Restarting a top-level Integrated agent (TypeScript
//! `RestartAgentSessionAction`): the agent stops, or an ended one is
//! recovered, and its conversation resumes in a new process, as `/resume`
//! would, so it picks up changed MCP servers, settings and logins.
//!
//! The new agent keeps the model, effort and speed the old one runs on now.
//! Its session inherits the old one's worktrees, todos, scratchpads and
//! links, and its subagents and timers move across. A turn in progress
//! needs `force`, because stopping the process ends it. An OpenCode
//! session the agent moved (`session_move`) restarts where it now is, if
//! that is still in the project; otherwise the agent keeps running and the
//! restart is refused.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use axum::http::StatusCode;
use patterm_protocol::agents::{
    AgentRestartSkipped, AgentRestarted, AgentRestartedEntry, AgentsRestarted,
};
use patterm_protocol::harnesses::{AgentCapabilities, HarnessId};

use super::launch::Resume;
use super::start::{self, Request};
use crate::app::App;
use crate::database::Database;
use crate::error::{AppError, AppResult};
use crate::util::lock;

const WORKING: &str = "This agent is working, and restarting would stop its turn. Wait for it to finish or stop the response first.";

// Only the sidebar inherits activity. Idle timers compare the process's
// creation and update times, so neither clock can be backdated. Use this
// same expression when restarting again before the first real activity.
macro_rules! activity_at {
    () => {
        "coalesce(case when processes.updated_at = processes.created_at
                   then json_extract(sessions.runtime_state, '$.restartActivityAt') end,
                   processes.updated_at)"
    };
}
pub(crate) use activity_at;

/// The agents restarting now, so a second restart of one is refused.
#[derive(Default)]
pub struct Restarts {
    restarting: Mutex<HashSet<String>>,
}

#[derive(Clone, Debug, sqlx::FromRow)]
struct Source {
    placement: String,
    session_id: String,
    project_id: String,
    harness: String,
    model: Option<String>,
    reasoning: Option<String>,
    service_tier: Option<String>,
    cwd: Option<String>,
    worktree_id: Option<String>,
    resume_id: Option<String>,
    session_role: String,
    title_set_by_user: i64,
    display_name: Option<String>,
    last_title: Option<String>,
    activity: Option<String>,
    activity_at: String,
    status: String,
}

/// The settings an agent runs on now, where it shows them. A field that is
/// present but `None` is the harness default.
#[derive(Default)]
struct LiveSettings {
    model: Option<Option<String>>,
    reasoning: Option<Option<String>>,
    service_tier: Option<Option<String>>,
}

impl Restarts {
    /// Reserves `process_id` against concurrent restarts or handoffs.
    pub(super) fn try_lock_process(&self, process_id: &str) -> bool {
        lock(&self.restarting).insert(process_id.to_owned())
    }

    /// Releases a reservation acquired with [`Self::try_lock_process`].
    pub(super) fn unlock_process(&self, process_id: &str) {
        lock(&self.restarting).remove(process_id);
    }

    /// Restarts one agent in `project_id`.
    pub async fn restart(
        &self,
        app: &App,
        process_id: &str,
        project_id: &str,
        force: bool,
    ) -> AppResult<AgentRestarted> {
        if !lock(&self.restarting).insert(process_id.to_owned()) {
            return Err(refused("This agent is already restarting"));
        }
        let restarted = restart(app, process_id, project_id, force).await;
        lock(&self.restarting).remove(process_id);
        restarted
    }

    /// Restarts every idle top-level Integrated agent, one at a time.
    /// Working agents keep running, so no turn is cut short.
    pub async fn restart_all(&self, app: &App) -> AppResult<AgentsRestarted> {
        let mut result = AgentsRestarted::default();
        for row in running(&app.db).await? {
            match self
                .restart(app, &row.process_id, &row.project_id, false)
                .await
            {
                Ok(launched) => result.restarted.push(AgentRestartedEntry {
                    from: row.process_id,
                    to: launched.process_id,
                    name: row.name,
                }),
                Err(error) => {
                    let reason = message(&error);
                    result.skipped.push(AgentRestartSkipped {
                        process_id: row.process_id,
                        name: row.name,
                        reason: if reason == WORKING {
                            "working".to_owned()
                        } else {
                            reason
                        },
                    });
                }
            }
        }
        Ok(result)
    }
}

/// An agent a restart of them all covers.
#[derive(sqlx::FromRow)]
struct Running {
    process_id: String,
    project_id: String,
    name: String,
    activity: Option<String>,
}

async fn running(db: &Database) -> AppResult<Vec<Running>> {
    Ok(sqlx::query_as(
        "select processes.id as process_id, sessions.project_id, processes.name,
           processes.activity
         from sessions join processes on processes.id = sessions.process_id
         where sessions.exited_at is null and processes.status = 'running'
           and sessions.session_role = 'orchestrator'
         order by sessions.started_at",
    )
    .fetch_all(db.read())
    .await?)
}

/// How many agents a restart of them all would restart now, and how many it
/// would leave working.
pub async fn idle_and_working(db: &Database) -> AppResult<(usize, usize)> {
    let agents = running(db).await?;
    let idle = agents
        .iter()
        .filter(|agent| turn_finished(agent.activity.as_deref()))
        .count();
    Ok((idle, agents.len() - idle))
}

async fn restart(
    app: &App,
    process_id: &str,
    project_id: &str,
    force: bool,
) -> AppResult<AgentRestarted> {
    let source = source_row(&app.db, process_id, project_id)
        .await?
        .ok_or_else(|| {
            refused(format!(
                "This agent is not a restartable Integrated agent: {process_id}"
            ))
        })?;
    if source.placement == "sandbox" {
        let resumed =
            crate::sandboxes::lifecycle::resume_by_process(app, process_id, project_id, force)
                .await?;
        return Ok(AgentRestarted {
            session_id: resumed.session_id,
            process_id: resumed.process_id,
            harness: resumed.harness,
            name: resumed.name,
            replaced_process_id: resumed.replaced_process_id,
        });
    }
    if let Some(refusal) = refusal(&source) {
        return Err(refused(refusal));
    }
    if !force && working(&source) {
        return Err(refused(WORKING));
    }
    // Its timers wait until the new process owns them, so none fires into
    // the gap. If the resume fails they resume on the stopped agent, as
    // after any stop.
    let held = app.timers.hold_owner(process_id).await?;
    let outcome = async {
        // Read before the stop, while the agent can still report them.
        let settings = async {
            if source.status == "running" {
                live_settings(app, process_id, &source.harness).await
            } else {
                LiveSettings::default()
            }
        };
        // An unreadable location leaves the launch's own directory check
        // to decide.
        let location = async {
            super::opencode::session_directory(app, process_id)
                .await
                .ok()
                .flatten()
        };
        let (live, located) = tokio::join!(settings, location);
        // A prompt can start a turn during the read.
        let current = source_row(&app.db, process_id, project_id).await?
            .ok_or_else(|| refused("This agent was closed while restarting"))?;
        if !force && working(&current) {
            return Err(refused(WORKING));
        }
        // Checked before the stop: a resume that can't work mustn't end
        // the agent.
        let (cwd, worktree_id) = launch_target(&app.db, &source, located.as_deref()).await?;
        let resumed = async {
            // The native conversation can only be open in one process, so a
            // running one stops before the new one resumes it.
            if source.status == "running" {
                crate::processes::stop(app, process_id).await?;
            }
            let restore_saved_settings = live.model.is_none() && live.reasoning.is_none();
            start::start(
                app,
                Request {
                    harness: HarnessId::parse(&source.harness),
                    preset: None,
                    model: live.model.unwrap_or(source.model.clone()),
                    reasoning: live.reasoning.unwrap_or(source.reasoning.clone()),
                    service_tier: live.service_tier.unwrap_or(source.service_tier.clone()),
                    project_id: source.project_id.clone(),
                    worktree_id,
                    cwd,
                    actor_id: Some("user".to_owned()),
                    parent_process_id: None,
                    session_role: "orchestrator".to_owned(),
                    bot_id: None,
                    // Only a chosen name is passed on; an unnamed agent keeps
                    // its generated or native title.
                    name: source.display_name.clone(),
                    initial_prompt: None,
                    prompt_from_owner: false,
                    initial_attachments: Vec::new(),
                    resume: Some(Resume {
                        resume_id: source.resume_id.clone().unwrap_or_default(),
                        resumed_conversation_id: None,
                        source_session_id: Some(source.session_id.clone()),
                        reconnect_mcp: true,
                        restore_saved_settings,
                        restart_activity_at: Some(current.activity_at),
                    }),
                    handoff: None,
                },
            )
            .await
        }
        .await;
        resumed.map_err(|error| {
            refused(format!(
                "The agent did not restart: {}. Its conversation is saved. You can retry from this conversation.",
                message(&error)
            ))
        })
    }
    .await;
    let launched = match outcome {
        Ok(launched) => launched,
        Err(error) => {
            app.timers.release(&held).await?;
            return Err(error);
        }
    };
    let transferred: AppResult<()> = async {
        let mut tx = app.db.begin().await?;
        crate::processes::refuse_closed_parent(&mut tx, &launched.process_id).await?;
        sqlx::query("update processes set parent_process_id = ? where parent_process_id = ?")
            .bind(&launched.process_id)
            .bind(process_id)
            .execute(&mut *tx)
            .await?;
        if source.title_set_by_user != 0 {
            sqlx::query("update sessions set title_set_by_user = 1 where id = ?")
                .bind(&launched.session_id)
                .execute(&mut *tx)
                .await?;
        }
        // The resumed CLI may not report its title again until the next
        // turn.
        if let Some(title) = &source.last_title {
            sqlx::query("update sessions set last_title = ? where id = ?")
                .bind(title)
                .bind(&launched.session_id)
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await?;
        Ok(())
    }
    .await;
    if let Err(error) = transferred {
        app.timers.release(&held).await?;
        return Err(error);
    }
    crate::search::reindex_session(&app.db, &launched.session_id).await;
    app.timers
        .transfer_owner(
            app,
            &[process_id.to_owned()],
            &launched.process_id,
            &launched.session_id,
        )
        .await?;
    app.timers.release(&held).await?;
    // Its subagents now belong to the new process, so closing stops
    // nothing else.
    crate::processes::close(app, process_id).await?;
    Ok(AgentRestarted {
        session_id: launched.session_id,
        process_id: launched.process_id,
        harness: launched.harness,
        name: launched.name,
        replaced_process_id: process_id.to_owned(),
    })
}

async fn source_row(
    db: &Database,
    process_id: &str,
    project_id: &str,
) -> AppResult<Option<Source>> {
    Ok(sqlx::query_as::<_, Source>(concat!(
        "select sessions.id as session_id, sessions.project_id, sessions.harness,
           sessions.placement,
           sessions.model, sessions.reasoning, sessions.service_tier, sessions.cwd,
           sessions.worktree_id, sessions.resume_id, sessions.session_role,
           sessions.title_set_by_user, sessions.display_name, sessions.last_title,
           processes.activity, processes.status, ",
        activity_at!(),
        " as activity_at
         from sessions join processes on processes.id = sessions.process_id
         where sessions.process_id = ? and sessions.project_id = ?
           and processes.status != 'closed'
         order by sessions.started_at desc limit 1",
    ))
    .bind(process_id)
    .bind(project_id)
    .fetch_optional(db.read())
    .await?)
}

/// Subagents are watched by their parent's timers, and the assistant and
/// routine runs restart through their own owners.
fn refusal(source: &Source) -> Option<String> {
    if source.session_role != "orchestrator" {
        return Some("Only top-level agents restart this way".to_owned());
    }
    if HarnessId::parse(&source.harness).is_none() {
        return Some(format!(
            "{} cannot resume Integrated conversations",
            source.harness
        ));
    }
    if source
        .resume_id
        .as_deref()
        .is_none_or(|id| id.trim().is_empty())
    {
        return Some("This agent has no conversation to resume yet".to_owned());
    }
    None
}

/// A failed process has finished even if its last activity says working.
fn working(source: &Source) -> bool {
    source.status == "running" && !turn_finished(source.activity.as_deref())
}

fn turn_finished(activity: Option<&str>) -> bool {
    matches!(activity, Some("idle" | "error"))
}

/// The model, effort and speed the agent's controls show now.
async fn live_settings(app: &App, process_id: &str, harness: &str) -> LiveSettings {
    let Ok(subscribed) = app.agents.snapshot(app, process_id).await else {
        return LiveSettings::default();
    };
    let selectors = &subscribed.snapshot.controls.selectors;
    let setting = |id: &str, keep_default: bool| {
        selectors.iter().find(|item| item.id == id).map(|selector| {
            Some(selector.value.clone())
                .filter(|value| !value.is_empty() && (keep_default || value != "default"))
        })
    };
    let capabilities = HarnessId::parse(harness).map(AgentCapabilities::of);
    let reasoning_id = capabilities
        .as_ref()
        .and_then(|capabilities| capabilities.selectors.reasoning.clone());
    let speed_id = capabilities
        .as_ref()
        .and_then(|capabilities| capabilities.selectors.speed.clone())
        .unwrap_or_else(|| "speed".to_owned());
    LiveSettings {
        model: setting("model", false),
        reasoning: reasoning_id
            .and_then(|id| setting(&id, false))
            .or_else(|| setting("effort", false))
            .or_else(|| setting("variant", false)),
        service_tier: setting(&speed_id, true),
    }
}

/// Where the resume launches, and the registered worktree that directory
/// is in, if any. A session that moved (OpenCode's `session_move`) resumes
/// in its new directory. One that is gone or outside the project is
/// refused, before a running agent stops.
async fn launch_target(
    db: &Database,
    source: &Source,
    located: Option<&str>,
) -> AppResult<(Option<String>, Option<String>)> {
    let Some(located) = located else {
        return unchanged_target(db, source).await;
    };
    let directory = Path::new(located);
    let moved = source
        .cwd
        .as_deref()
        .is_none_or(|cwd| Path::new(cwd) != directory);
    let kept = if source.status == "running" {
        " It is still running."
    } else {
        ""
    };
    if !directory.is_dir() {
        return Err(refused(format!(
            "This agent's session is in {located}, which no longer exists, so it was not restarted.{kept}"
        )));
    }
    if !moved {
        return unchanged_target(db, source).await;
    }
    if !within_project(db, &source.project_id, directory).await? {
        return Err(refused(format!(
            "This agent's session moved to {located}, outside this project, so it was not restarted.{kept}"
        )));
    }
    let worktree = project_worktree_at(db, &source.project_id, directory).await?;
    Ok((Some(located.to_owned()), worktree))
}

/// The launch's own directory, while it exists, with the worktree it lies
/// in; otherwise its recorded worktree, while that exists.
async fn unchanged_target(
    db: &Database,
    source: &Source,
) -> AppResult<(Option<String>, Option<String>)> {
    if let Some(cwd) = source.cwd.as_deref().filter(|cwd| Path::new(cwd).is_dir()) {
        let worktree = worktree_for_directory(
            db,
            &source.project_id,
            source.worktree_id.as_deref(),
            Path::new(cwd),
        )
        .await?;
        return Ok((Some(cwd.to_owned()), worktree));
    }
    let live = live_worktree(db, source.worktree_id.as_deref(), &source.project_id).await?;
    Ok((None, live.and(source.worktree_id.clone())))
}

/// The recorded worktree's directory while it is still the project's and on
/// disk.
pub(super) async fn live_worktree(
    db: &Database,
    worktree_id: Option<&str>,
    project_id: &str,
) -> AppResult<Option<String>> {
    let Some(worktree_id) = worktree_id else {
        return Ok(None);
    };
    let path: Option<String> =
        sqlx::query_scalar("select worktree_path from worktrees where id = ? and project_id = ?")
            .bind(worktree_id)
            .bind(project_id)
            .fetch_optional(db.read())
            .await?;
    Ok(path.filter(|path| Path::new(path).is_dir()))
}

#[derive(sqlx::FromRow)]
struct WorktreeRow {
    id: String,
    worktree_path: String,
}

async fn project_worktrees(db: &Database, project_id: &str) -> AppResult<Vec<WorktreeRow>> {
    Ok(sqlx::query_as::<_, WorktreeRow>(
        "select id, worktree_path from worktrees where project_id = ?",
    )
    .bind(project_id)
    .fetch_all(db.read())
    .await?)
}

/// How deep `root` is when it is a live directory containing `target`.
fn containing_depth(root: &str, target: &Path) -> Option<usize> {
    let root = Path::new(root);
    if !root.is_dir() {
        return None;
    }
    let root = real(root);
    target.starts_with(&root).then(|| root.components().count())
}

/// The innermost live registered worktree the directory lies in.
/// Unregistered directories have none: Patterm never registers a
/// worktree as a side effect.
fn innermost(rows: &[WorktreeRow], target: &Path) -> Option<String> {
    rows.iter()
        .filter_map(|row| {
            containing_depth(&row.worktree_path, target).map(|depth| (depth, &row.id))
        })
        .max_by_key(|(depth, _)| *depth)
        .map(|(_, id)| id.clone())
}

pub(super) async fn project_worktree_at(
    db: &Database,
    project_id: &str,
    directory: &Path,
) -> AppResult<Option<String>> {
    Ok(innermost(
        &project_worktrees(db, project_id).await?,
        &real(directory),
    ))
}

/// The recorded worktree when the directory still lies in it, otherwise
/// the innermost live registered worktree it lies in.
pub(super) async fn worktree_for_directory(
    db: &Database,
    project_id: &str,
    worktree_id: Option<&str>,
    directory: &Path,
) -> AppResult<Option<String>> {
    let rows = project_worktrees(db, project_id).await?;
    let target = real(directory);
    if let Some(recorded) = worktree_id.and_then(|id| rows.iter().find(|row| row.id == id))
        && containing_depth(&recorded.worktree_path, &target).is_some()
    {
        return Ok(Some(recorded.id.clone()));
    }
    Ok(innermost(&rows, &target))
}

/// True when the directory lies in the project or one of its registered
/// worktrees once symlinks are resolved, so a link can't lead outside.
pub(super) async fn within_project(
    db: &Database,
    project_id: &str,
    directory: &Path,
) -> AppResult<bool> {
    let Ok(target) = patterm_platform::fs::canonicalize(directory) else {
        return Ok(false);
    };
    let project: Option<String> = sqlx::query_scalar("select path from projects where id = ?")
        .bind(project_id)
        .fetch_optional(db.read())
        .await?;
    let worktrees = project_worktrees(db, project_id).await?;
    Ok(project
        .iter()
        .chain(worktrees.iter().map(|row| &row.worktree_path))
        .filter_map(|root| patterm_platform::fs::canonicalize(Path::new(root)).ok())
        .any(|root| target.starts_with(root)))
}

fn real(path: &Path) -> PathBuf {
    patterm_platform::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

fn message(error: &AppError) -> String {
    error.to_string()
}

fn refused(message: impl Into<String>) -> AppError {
    AppError::http(StatusCode::CONFLICT, message.into())
}
