//! Shells and commands: their rows in `processes`, and the actions that
//! start, change, stop and close them.
//!
//! `id` (`process_<n>`) is the stable key clients and agents use;
//! `pty_process_id` names the live terminal in its host, and is replaced
//! when the process restarts.

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use axum::http::StatusCode;
use patterm_protocol::changes::ChangeTopic;
use patterm_protocol::processes::{
    Activity, ClosedProcesses, CreateProcess, CreatedProcess, Process, ProcessStatus,
    StoppedProcess, UpdateProcess, UpdatedProcess,
};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use sqlx::SqliteConnection;

use crate::app::App;
use crate::database::Database;
use crate::error::{AppError, AppResult};
use crate::events;
use crate::hosts::HostError;
use crate::projects::Entry;
use crate::terminals::{HostTerminal, Launch, Terminals};
use crate::time::now_iso;
use crate::timeline::{Actor, ActorKind, TimelineEvent};
use crate::util::lock;

/// The highest process number handed out, kept when removing a project
/// deletes its rows, so IDs are never reused. The TypeScript server's key.
pub const ID_HIGH_WATER_KEY: &str = "processes.id_high_water";
const NAME_FROM_COMMAND: usize = 40;
/// An auto-restarting process that exits this often within the window is
/// crash-looping; it stops restarting.
const RELAUNCH_LIMIT: usize = 5;
const RELAUNCH_WINDOW: Duration = Duration::from_secs(10);

#[derive(Clone, Debug, sqlx::FromRow)]
struct Row {
    id: String,
    project_id: String,
    parent_process_id: Option<String>,
    kind: String,
    name: String,
    status: String,
    activity: String,
    cwd: Option<String>,
    argv: String,
    pty_process_id: Option<String>,
    worktree_id: Option<String>,
    auto_restart: bool,
    exited_at: Option<String>,
    exit_code: Option<i64>,
}

/// `select <every Row column> from processes <rest>`, as a literal, which
/// SQLx asks of SQL text.
macro_rules! select_rows {
    ($rest:literal) => {
        concat!(
            "select id, project_id, parent_process_id, kind, name, status, activity, cwd, argv,
               pty_process_id, worktree_id, auto_restart, exited_at, exit_code from processes ",
            $rest
        )
    };
}

impl Row {
    fn parse_argv(&self) -> AppResult<Vec<String>> {
        Ok(serde_json::from_str(&self.argv)?)
    }

    fn into_process(self) -> AppResult<Process> {
        let argv = self.parse_argv()?;
        Ok(Process {
            command: command_of(&argv),
            kind: text_enum(&self.kind)?,
            status: text_enum(&self.status)?,
            activity: text_enum(&self.activity)?,
            id: self.id,
            parent_process_id: self.parent_process_id,
            name: self.name,
            cwd: self.cwd,
            argv,
            pty_process_id: self.pty_process_id,
            worktree_id: self.worktree_id,
            auto_restart: self.auto_restart,
            exited_at: self.exited_at,
            exit_code: self.exit_code,
            host: None,
        })
    }

    fn is_agent(&self) -> bool {
        self.kind == "agent"
    }

    fn running(&self) -> bool {
        self.status == "running"
    }
}

/// A project's processes for the workbench: every running one, and those
/// that ended since `since`. Agents are listed with their sessions instead.
pub async fn for_workbench(
    db: &Database,
    project_id: &str,
    since: &str,
) -> AppResult<Vec<Process>> {
    sqlx::query_as::<_, Row>(select_rows!(
        "where project_id = ? and kind != 'agent'
           and (status = 'running' or exited_at is null or exited_at >= ?)
         order by created_at, rowid"
    ))
    .bind(project_id)
    .bind(since)
    .fetch_all(db.read())
    .await?
    .into_iter()
    .map(Row::into_process)
    .collect()
}

/// A shell or command in a project, whatever its status.
pub async fn in_project(
    db: &Database,
    project_id: &str,
    process_id: &str,
) -> AppResult<Option<Process>> {
    sqlx::query_as::<_, Row>(select_rows!(
        "where project_id = ? and id = ? and kind != 'agent'"
    ))
    .bind(project_id)
    .bind(process_id)
    .fetch_optional(db.read())
    .await?
    .map(Row::into_process)
    .transpose()
}

pub async fn create(app: &App, input: CreateProcess) -> AppResult<CreatedProcess> {
    // The host can start the terminal after its caller disconnects. Keep
    // registration and cleanup attached to the launch.
    let app = app.clone();
    tokio::spawn(async move { create_command(&app, input).await })
        .await
        .map_err(AppError::internal)?
}

async fn create_command(app: &App, input: CreateProcess) -> AppResult<CreatedProcess> {
    let project_path = crate::projects::find(&app.db, &input.project_id)
        .await?
        .path;
    let _entry = enter(app, &input.project_id)?;
    let command = input
        .command
        .as_deref()
        .map(str::trim)
        .filter(|command| !command.is_empty());
    let argv = shell_argv(command);
    let name = match input.name.as_deref().map(str::trim) {
        Some(name) if !name.is_empty() => name.to_owned(),
        _ => command.map_or_else(
            || "terminal".to_owned(),
            |command| truncate(command, NAME_FROM_COMMAND),
        ),
    };
    let worktree = match &input.worktree_id {
        Some(worktree_id) => {
            let worktree = crate::worktrees::find(&app.db, worktree_id).await?;
            if worktree.project_id != input.project_id {
                return Err(AppError::http(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    format!("worktree {worktree_id} belongs to another project"),
                ));
            }
            Some(worktree)
        }
        None => None,
    };
    let cwd = input
        .cwd
        .filter(|cwd| !cwd.trim().is_empty())
        .or_else(|| worktree.map(|worktree| worktree.worktree_path))
        .unwrap_or(project_path);
    let _starting = app.terminals.starting.read().await;
    let pty = spawn(&app.terminals, &name, &argv, Some(&cwd)).await?;
    let now = now_iso();
    let inserted: AppResult<String> = async {
        let mut tx = app.db.begin().await?;
        if let Some(parent) = input.parent_process_id.as_deref() {
            refuse_closed_parent(&mut tx, parent).await?;
        }
        let id = next_id(&mut tx).await?;
        sqlx::query(
            "insert into processes (id, project_id, parent_process_id, kind, name, status, cwd, argv,
               pty_process_id, worktree_id, auto_restart, created_at, updated_at)
             values (?, ?, ?, 'command', ?, 'running', ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&id)
        .bind(&input.project_id)
        .bind(input.parent_process_id.as_deref())
        .bind(&name)
        .bind(&cwd)
        .bind(serde_json::to_string(&argv)?)
        .bind(&pty)
        .bind(input.worktree_id.as_deref())
        .bind(input.auto_restart.unwrap_or(false))
        .bind(&now)
        .bind(&now)
        .execute(&mut *tx)
        .await?;
        TimelineEvent {
            event_type: "process.started",
            project_id: Some(&input.project_id),
            session_id: None,
            process_id: Some(&id),
            actor: &system(),
            metadata: json!({
                "name": name,
                "kind": "command",
                "auto_restart": input.auto_restart.unwrap_or(false),
                "worktree_id": input.worktree_id,
            }),
        }
        .append_in(&mut tx)
        .await?;
        tx.commit().await?;
        Ok(id)
    }
    .await;
    let process_id = match inserted {
        Ok(id) => id,
        Err(error) => {
            app.terminals.close(&pty).await;
            return Err(error);
        }
    };
    events::data_changed(app, &[ChangeTopic::Workbench]).await;
    Ok(CreatedProcess {
        process_id,
        pty_process_id: pty,
    })
}

/// Changes a process's name, command, directory and restart policy. A
/// running process whose command or directory changed restarts.
pub async fn update(
    app: &App,
    process_id: &str,
    input: UpdateProcess,
) -> AppResult<UpdatedProcess> {
    let app = app.clone();
    let process_id = process_id.to_owned();
    // An edit can start a replacement terminal after the request goes away.
    tokio::spawn(async move { update_command(&app, &process_id, input).await })
        .await
        .map_err(AppError::internal)?
}

async fn update_command(
    app: &App,
    process_id: &str,
    input: UpdateProcess,
) -> AppResult<UpdatedProcess> {
    let name = valid_name(&input.name)?;
    let row = command_row(&app.db, process_id).await?;
    let previous_argv = row.parse_argv()?;
    let argv = match input.command.as_deref() {
        Some(command) => shell_argv(Some(command.trim()).filter(|command| !command.is_empty())),
        None => previous_argv.clone(),
    };
    let cwd = match input.cwd {
        None => row.cwd.clone(),
        Some(cwd) => Some(cwd.trim().to_owned()).filter(|cwd| !cwd.is_empty()),
    };
    let restart =
        row.running() && row.pty_process_id.is_some() && (argv != previous_argv || cwd != row.cwd);
    let mut pty = row.pty_process_id.clone();
    let _entry = if restart {
        Some(enter(app, &row.project_id)?)
    } else {
        None
    };
    let mut _starting = None;
    if restart {
        if let Some(old) = &row.pty_process_id {
            app.terminals
                .stop(old)
                .await
                .map_err(HostError::into_http)?;
        }
        _starting = Some(app.terminals.starting.read().await);
        pty = Some(spawn(&app.terminals, name, &argv, cwd.as_deref()).await?);
    }
    let updated: AppResult<()> = async {
        let mut tx = app.db.begin().await?;
        let updated = sqlx::query(
            "update processes set name = ?, cwd = ?, argv = ?, auto_restart = ?, pty_process_id = ?,
               status = case when ? then 'running' else status end,
               exited_at = case when ? then null else exited_at end,
               exit_code = case when ? then null else exit_code end,
               updated_at = ?
             where id = ? and pty_process_id is ?
               and (? = 0 or status not in ('closed', 'stopped'))",
        )
        .bind(name)
        .bind(cwd.as_deref())
        .bind(serde_json::to_string(&argv)?)
        .bind(input.auto_restart)
        .bind(pty.as_deref())
        .bind(restart)
        .bind(restart)
        .bind(restart)
        .bind(now_iso())
        .bind(&row.id)
        .bind(&row.pty_process_id)
        .bind(restart)
        .execute(&mut *tx)
        .await?
        .rows_affected();
        if updated == 0 {
            return Err(AppError::http(
                StatusCode::CONFLICT,
                format!("process {} changed while it was being updated", row.id),
            ));
        }
        TimelineEvent {
            event_type: if restart {
                "process.updated_restarted"
            } else {
                "process.updated"
            },
            project_id: Some(&row.project_id),
            session_id: None,
            process_id: Some(&row.id),
            actor: &system(),
            metadata: json!({
                "name": name,
                "auto_restart": input.auto_restart,
                "restarted": restart,
            }),
        }
        .append_in(&mut tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }
    .await;
    if restart {
        let replaced = if updated.is_ok() {
            row.pty_process_id.as_deref()
        } else {
            pty.as_deref()
        };
        if let Some(replaced) = replaced {
            app.terminals.close(replaced).await;
        }
    }
    updated?;
    events::data_changed(app, &[ChangeTopic::Workbench]).await;
    Ok(UpdatedProcess {
        process_id: row.id,
        pty_process_id: pty,
        restarted: restart,
    })
}

/// Starts a process's command again in a fresh terminal, replacing any it
/// has, running or not.
pub async fn restart(app: &App, process_id: &str) -> AppResult<CreatedProcess> {
    let row = command_row(&app.db, process_id).await?;
    let app = app.clone();
    // The host can return a replacement after closing the parent drops
    // the MCP call. Keep the guarded swap and cleanup in the same task.
    tokio::spawn(async move { relaunch(&app, row, false).await })
        .await
        .map_err(AppError::internal)?
}

/// Swaps in a fresh terminal only if the row still holds the terminal it
/// was read with, isn't closed, wasn't stopped since (and, for an
/// auto-restart, still runs), so a Stop or Close that lands while the
/// terminal starts wins and the new terminal goes.
async fn relaunch(app: &App, row: Row, while_running: bool) -> AppResult<CreatedProcess> {
    let process_id = &row.id;
    let argv = row.parse_argv()?;
    if argv.is_empty() {
        return Err(AppError::http(
            StatusCode::CONFLICT,
            format!("process {process_id} has no command to restart"),
        ));
    }
    let _entry = enter(app, &row.project_id)?;
    let _starting = app.terminals.starting.read().await;
    let pty = spawn(&app.terminals, &row.name, &argv, row.cwd.as_deref()).await?;
    let updated: AppResult<()> = async {
        let mut tx = app.db.begin().await?;
        let swapped = sqlx::query(
            "update processes set pty_process_id = ?, status = 'running', exited_at = null,
               exit_code = null, updated_at = ?
             where id = ? and pty_process_id is ? and status != 'closed'
               and (? = 0 or status = 'running')
               and (status != 'stopped' or ? = 'stopped')",
        )
        .bind(&pty)
        .bind(now_iso())
        .bind(&row.id)
        .bind(&row.pty_process_id)
        .bind(while_running)
        .bind(&row.status)
        .execute(&mut *tx)
        .await?
        .rows_affected();
        if swapped == 0 {
            return Err(AppError::http(
                StatusCode::CONFLICT,
                format!("process {process_id} was stopped or closed while it restarted"),
            ));
        }
        TimelineEvent {
            event_type: "process.relaunched",
            project_id: Some(&row.project_id),
            session_id: None,
            process_id: Some(&row.id),
            actor: &system(),
            metadata: json!({ "name": row.name }),
        }
        .append_in(&mut tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }
    .await;
    let replaced = if updated.is_ok() {
        row.pty_process_id.clone()
    } else {
        Some(pty.clone())
    };
    if let Some(replaced) = replaced {
        app.terminals.close(&replaced).await;
    }
    updated?;
    events::data_changed(app, &[ChangeTopic::Workbench]).await;
    Ok(CreatedProcess {
        process_id: row.id,
        pty_process_id: pty,
    })
}

/// Stops a process's terminal; it stays listed with its scrollback. A
/// restart that swaps in a fresh terminal meanwhile is stopped in turn.
pub async fn stop(app: &App, process_id: &str) -> AppResult<StoppedProcess> {
    let found = find(&app.db, process_id).await?;
    if found.is_agent() {
        // An Integrated agent's host stops it; it has no terminal.
        app.agents.stop(app, &found.id).await?;
        // An explicit stop ends output watches a failed bot launch kept for
        // a retry, but only those the stopped session still owns.
        app.bots.release_stopped(app, &found.id).await?;
        crate::context::todos::release_process_leases(&app.db, &found.id).await?;
        return Ok(StoppedProcess {
            process_id: found.id,
            status: ProcessStatus::Stopped,
        });
    }
    for _ in 0..3 {
        let row = command_row(&app.db, process_id).await?;
        if !row.running() {
            return Ok(StoppedProcess {
                status: text_enum(&row.status)?,
                process_id: row.id,
            });
        }
        let mut status = ProcessStatus::Stopped;
        if let Some(pty) = &row.pty_process_id
            && app
                .terminals
                .stop(pty)
                .await
                .map_err(HostError::into_http)?
        {
            status = ProcessStatus::Exited;
        }
        let now = now_iso();
        let stopped = sqlx::query(
            "update processes set status = ?, exited_at = coalesce(exited_at, ?), updated_at = ?
             where id = ? and status = 'running' and pty_process_id is ?",
        )
        .bind(status.as_str())
        .bind(&now)
        .bind(&now)
        .bind(&row.id)
        .bind(&row.pty_process_id)
        .execute(app.db.write())
        .await?
        .rows_affected();
        if stopped > 0 {
            crate::context::todos::release_process_leases(&app.db, &row.id).await?;
            events::data_changed(app, &[ChangeTopic::Workbench]).await;
            return Ok(StoppedProcess {
                process_id: row.id,
                status,
            });
        }
    }
    Err(AppError::http(
        StatusCode::CONFLICT,
        format!("process {process_id} kept restarting while it stopped"),
    ))
}

/// Closes a process and its descendants once their running hosts have stopped.
pub async fn close(app: &App, process_id: &str) -> AppResult<ClosedProcesses> {
    let root = find(&app.db, process_id).await?;
    let mut family = vec![root];
    let mut seen = HashSet::new();
    let mut index = 0;
    while let Some(process) = family.get(index) {
        index += 1;
        if !seen.insert(process.id.clone()) {
            continue;
        }
        let children = sqlx::query_as::<_, Row>(select_rows!("where parent_process_id = ?"))
            .bind(&process.id)
            .fetch_all(app.db.read())
            .await?;
        family.extend(children);
    }
    family.retain(|process| seen.remove(&process.id));
    let mut ids = Vec::new();
    let mut next = 0;
    let current = loop {
        for process in &family[next..] {
            if process.is_agent() {
                if process.running() {
                    app.agents.stop(app, &process.id).await?;
                } else if let Err(error) = app.agents.stop_if_live(app, &process.id).await {
                    // A host can outlive an agent wrongly marked ended.
                    tracing::debug!(process_id = process.id, %error, "an ended agent's host would not stop");
                }
            } else if process.running()
                && let Some(pty) = &process.pty_process_id
            {
                app.terminals
                    .stop(pty)
                    .await
                    .map_err(HostError::into_http)?;
            }
            ids.push(process.id.clone());
        }
        next = family.len();

        match finish_close(&app.db, &ids).await? {
            CloseBatch::Closed(current) => break current,
            CloseBatch::More(children) => family.extend(children),
        }
    };
    for (process, pty) in family.iter().zip(current) {
        if let Some(pty) = pty.filter(|pty| process.pty_process_id.as_ref() != Some(pty)) {
            if let Err(error) = app.terminals.stop(&pty).await {
                tracing::warn!(process_id = process.id, %error, "a restarted terminal would not stop");
            }
            app.terminals.close(&pty).await;
        }
        if process.status != "closed"
            && let Some(pty) = &process.pty_process_id
        {
            app.terminals.close(pty).await;
        }
    }
    // Close also releases output watches a failed bot kept for a retry.
    for process in family.iter().filter(|process| process.is_agent()) {
        app.bots.release_stopped(app, &process.id).await?;
    }
    // Closing a process dismisses everything it asked for and frees the
    // todos it held.
    for id in &ids {
        crate::notifications::resolve(
            app,
            crate::notifications::Selection {
                ids: &[],
                process_id: Some(id),
                session_id: None,
                all: false,
                kinds: &[],
                dedupe_key: None,
            },
        )
        .await?;
        crate::context::todos::release_process_leases(&app.db, id).await?;
    }
    events::data_changed(app, &[ChangeTopic::Workbench, ChangeTopic::Context]).await;
    Ok(ClosedProcesses { closed: ids })
}

enum CloseBatch {
    More(Vec<Row>),
    Closed(Vec<Option<String>>),
}

async fn finish_close(db: &Database, ids: &[String]) -> AppResult<CloseBatch> {
    let family_ids = serde_json::to_string(ids)?;
    let now = now_iso();
    let mut tx = db.begin().await?;
    // The same writer admits children and closes their parents. If a
    // child joined while a host was stopping, stop it before closing
    // any rows. Include closed children, which can have descendants.
    let children = sqlx::query_as::<_, Row>(select_rows!(
        "where parent_process_id in (select value from json_each(?1))
           and id not in (select value from json_each(?1))"
    ))
    .bind(&family_ids)
    .fetch_all(&mut *tx)
    .await?;
    if !children.is_empty() {
        return Ok(CloseBatch::More(children));
    }
    sqlx::query(
        "update processes set status = 'closed', exited_at = coalesce(exited_at, ?),
           updated_at = ? where id in (select value from json_each(?))",
    )
    .bind(&now)
    .bind(&now)
    .bind(&family_ids)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "update sessions set exited_at = coalesce(exited_at, ?)
         where process_id in (select value from json_each(?))",
    )
    .bind(&now)
    .bind(&family_ids)
    .execute(&mut *tx)
    .await?;
    // A restart may have swapped terminals while the old one stopped.
    let mut current = Vec::new();
    for id in ids {
        let pty: Option<Option<String>> =
            sqlx::query_scalar("select pty_process_id from processes where id = ?")
                .bind(id)
                .fetch_optional(&mut *tx)
                .await?;
        current.push(pty.flatten());
    }
    tx.commit().await?;
    Ok(CloseBatch::Closed(current))
}

/// A close sees the child or this check rejects it in the writer transaction.
pub(crate) async fn refuse_closed_parent(
    tx: &mut SqliteConnection,
    parent_process_id: &str,
) -> AppResult<()> {
    let status: Option<String> = sqlx::query_scalar("select status from processes where id = ?")
        .bind(parent_process_id)
        .fetch_optional(tx)
        .await?;
    if status.as_deref().is_none_or(|status| status == "closed") {
        return Err(AppError::http(
            StatusCode::CONFLICT,
            format!("process {parent_process_id} has closed, so it can't start a child"),
        ));
    }
    Ok(())
}

/// Stops the project's live Integrated agents and stops and forgets every
/// terminal its processes hold, for removing the project. Its rows go with
/// the project.
pub async fn stop_project(app: &App, project_id: &str) -> AppResult<()> {
    let agent_ids: Vec<String> =
        sqlx::query_scalar("select id from processes where project_id = ? and kind = 'agent'")
            .bind(project_id)
            .fetch_all(app.db.read())
            .await?;
    for process_id in agent_ids {
        app.agents.stop_if_live(app, &process_id).await?;
    }
    let rows = sqlx::query_as::<_, Row>(select_rows!(
        "where project_id = ? and pty_process_id is not null"
    ))
    .bind(project_id)
    .fetch_all(app.db.read())
    .await?;
    for row in rows.iter().filter(|row| row.running()) {
        if let Some(pty) = &row.pty_process_id {
            app.terminals
                .stop(pty)
                .await
                .map_err(HostError::into_http)?;
        }
    }
    for pty in rows.iter().filter_map(|row| row.pty_process_id.as_deref()) {
        app.terminals.close(pty).await;
    }
    Ok(())
}

#[derive(Clone, Copy)]
pub enum RenameSource {
    User,
    Agent,
}

/// Returns false when an agent tries to replace an owner's title.
pub async fn rename(app: &App, id: &str, name: &str, source: RenameSource) -> AppResult<bool> {
    let name = valid_name(name)?;
    let mut tx = app.db.begin().await?;
    let session: Option<(String, Option<String>, bool)> = sqlx::query_as(
        "select id, process_id, title_set_by_user from sessions
         where id = ?1 or process_id = ?1
         order by id = ?1 desc, exited_at is null desc, started_at desc, id desc limit 1",
    )
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?;
    let from_user = matches!(source, RenameSource::User);
    if let Some((session_id, _, title_set_by_user)) = &session {
        if *title_set_by_user && !from_user {
            return Ok(false);
        }
        sqlx::query("update sessions set display_name = ?, title_set_by_user = ? where id = ?")
            .bind(name)
            .bind(from_user)
            .bind(session_id)
            .execute(&mut *tx)
            .await?;
    }
    let process_id = session
        .as_ref()
        .and_then(|(_, process_id, _)| process_id.as_deref())
        .unwrap_or(id);
    let renamed = sqlx::query("update processes set name = ?, updated_at = ? where id = ?")
        .bind(name)
        .bind(now_iso())
        .bind(process_id)
        .execute(&mut *tx)
        .await?
        .rows_affected();
    if renamed == 0 && session.is_none() {
        return Err(not_found(id));
    }
    tx.commit().await?;
    if let Some((session_id, _, _)) = session {
        if let Ok(history) = app.history.get() {
            history
                .queue
                .enqueue(crate::history::Action::SyncTitle(session_id.clone()));
        }
        crate::search::reindex_session(&app.db, &session_id).await;
    }
    events::data_changed(app, &[ChangeTopic::Workbench]).await;
    Ok(true)
}

/// Matches running rows to what the hosts hold at start-up. A terminal the
/// hosts still run stays running; any other running row ended while the
/// server was down, with its exit code if its host kept one.
pub async fn reconcile(db: &Database, inventory: &[HostTerminal]) -> AppResult<usize> {
    let terminals = inventory
        .iter()
        .map(|terminal| (terminal.process_id.as_str(), terminal))
        .collect::<HashMap<_, _>>();
    let rows =
        sqlx::query_as::<_, Row>(select_rows!("where status = 'running' and kind != 'agent'"))
            .fetch_all(db.read())
            .await?;
    let now = now_iso();
    let mut ended = 0;
    let mut tx = db.begin().await?;
    for row in rows {
        let terminal = row
            .pty_process_id
            .as_deref()
            .and_then(|pty| terminals.get(pty));
        if let Some(terminal) = terminal.filter(|terminal| terminal.status == "running") {
            sqlx::query(
                "update processes set activity = ?, updated_at = ? where id = ? and activity != ?",
            )
            .bind(&terminal.activity)
            .bind(&now)
            .bind(&row.id)
            .bind(&terminal.activity)
            .execute(&mut *tx)
            .await?;
            continue;
        }
        let code = terminal.and_then(|terminal| terminal.exit_code);
        sqlx::query(
            "update processes set status = ?, activity = 'idle', pty_process_id = null,
               exited_at = ?, exit_code = ?, updated_at = ? where id = ?",
        )
        .bind(exit_status(code).as_str())
        .bind(&now)
        .bind(code)
        .bind(&now)
        .bind(&row.id)
        .execute(&mut *tx)
        .await?;
        ended += 1;
    }
    tx.commit().await?;
    Ok(ended)
}

/// After Quit has stopped every host: nothing runs, and no terminal handle
/// survives.
pub async fn mark_all_stopped(db: &Database) -> AppResult<()> {
    let now = now_iso();
    let mut tx = db.begin().await?;
    sqlx::query(
        "update processes set status = 'exited', activity = 'idle',
           exited_at = coalesce(exited_at, ?), updated_at = ? where status = 'running'",
    )
    .bind(&now)
    .bind(&now)
    .execute(&mut *tx)
    .await?;
    sqlx::query("update processes set pty_process_id = null where pty_process_id is not null")
        .execute(&mut *tx)
        .await?;
    // Hibernated agents ended with the rest, as TS's stopAll had them.
    sqlx::query(
        "update sessions set runtime_state = json_remove(runtime_state, '$.hibernatedAt')
         where json_extract(runtime_state, '$.hibernatedAt') is not null",
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

/// Reacts to a terminal's exit: an auto-restarting process starts again
/// unless it is crash-looping; any other process ends.
#[derive(Debug, Default)]
pub struct ExitHandler {
    relaunches: Mutex<HashMap<String, Vec<Instant>>>,
}

impl ExitHandler {
    pub async fn exited(&self, app: &App, pty: &str, code: Option<i64>) -> AppResult<()> {
        drop(app.terminals.starting.write().await);
        let row = sqlx::query_as::<_, Row>(select_rows!(
            "where pty_process_id = ? and kind != 'agent' and status = 'running'"
        ))
        .bind(pty)
        .fetch_optional(app.db.read())
        .await?;
        let Some(row) = row else {
            // A stopped, closed or replaced terminal.
            return Ok(());
        };
        if row.auto_restart {
            if self.within_budget(&row.id) {
                match relaunch(app, row.clone(), true).await {
                    Ok(_) => return Ok(()),
                    Err(error) => {
                        tracing::warn!(process_id = row.id, %error, "an auto-restart failed")
                    }
                }
            } else {
                tracing::warn!(
                    process_id = row.id,
                    "a process keeps exiting; it no longer restarts"
                );
                let mut tx = app.db.begin().await?;
                let gave_up = sqlx::query(
                    "update processes set auto_restart = 0 where id = ? and pty_process_id = ?",
                )
                .bind(&row.id)
                .bind(pty)
                .execute(&mut *tx)
                .await?
                .rows_affected();
                if gave_up == 0 {
                    // Restarted by hand meanwhile.
                    return Ok(());
                }
                TimelineEvent {
                    event_type: "process.relaunch_giveup",
                    project_id: Some(&row.project_id),
                    session_id: None,
                    process_id: Some(&row.id),
                    actor: &system(),
                    metadata: json!({}),
                }
                .append_in(&mut tx)
                .await?;
                tx.commit().await?;
            }
        }
        let now = now_iso();
        let ended = sqlx::query(
            "update processes set status = ?, activity = 'idle', exited_at = ?, exit_code = ?,
               updated_at = ? where id = ? and status = 'running' and pty_process_id = ?",
        )
        .bind(exit_status(code).as_str())
        .bind(&now)
        .bind(code)
        .bind(&now)
        .bind(&row.id)
        .bind(pty)
        .execute(app.db.write())
        .await?
        .rows_affected();
        if ended > 0 {
            lock(&self.relaunches).remove(&row.id);
            events::data_changed(app, &[ChangeTopic::Workbench, ChangeTopic::Context]).await;
        }
        Ok(())
    }

    fn within_budget(&self, process_id: &str) -> bool {
        let now = Instant::now();
        let mut relaunches = lock(&self.relaunches);
        let recent = relaunches.entry(process_id.to_owned()).or_default();
        recent.retain(|at| now.duration_since(*at) < RELAUNCH_WINDOW);
        if recent.len() >= RELAUNCH_LIMIT {
            return false;
        }
        recent.push(now);
        true
    }
}

/// Whether a process is an Integrated agent's: one with a live session.
pub async fn is_integrated(db: &Database, process_id: &str) -> AppResult<bool> {
    let found: Option<i64> =
        sqlx::query_scalar("select 1 from sessions where process_id = ? and exited_at is null")
            .bind(process_id)
            .fetch_optional(db.read())
            .await?;
    Ok(found.is_some())
}

/// The terminal a process ID names: the process's own, or the ID itself,
/// which may already be a terminal's.
pub async fn pty_for(db: &Database, process_id: &str) -> AppResult<String> {
    let pty: Option<Option<String>> = sqlx::query_scalar(
        "select pty_process_id from processes where id = ? or pty_process_id = ?
         order by status = 'running' desc limit 1",
    )
    .bind(process_id)
    .bind(process_id)
    .fetch_optional(db.read())
    .await?;
    Ok(pty.flatten().unwrap_or_else(|| process_id.to_owned()))
}

/// Types text, or pastes it, into a process's terminal, then submits it
/// when asked. Integrated agent prompts go through `agents::prompts`.
pub async fn send_input(
    app: &App,
    process_id: &str,
    kind: &str,
    text: &str,
    submit: bool,
) -> AppResult<Value> {
    let agent: Option<String> = sqlx::query_scalar(
        "select kind from processes where id = ? or pty_process_id = ?
         order by status = 'running' desc limit 1",
    )
    .bind(process_id)
    .bind(process_id)
    .fetch_optional(app.db.read())
    .await?;
    let session: Option<i64> =
        sqlx::query_scalar("select 1 from sessions where process_id = ? or id = ? limit 1")
            .bind(process_id)
            .bind(process_id)
            .fetch_optional(app.db.read())
            .await?;
    if agent.as_deref() == Some("agent") || session.is_some() {
        let sent = app.agents.input(app, process_id, text, false).await?;
        return Ok(serde_json::to_value(sent)?);
    }
    app.terminals
        .request(
            "terminal.process.input",
            &pty_for(&app.db, process_id).await?,
            json!({ "kind": kind, "text": text, "submit": submit }),
        )
        .await
        .map_err(HostError::into_http)
}

/// The project a process belongs to, if it exists.
pub async fn project_of(db: &Database, process_id: &str) -> AppResult<Option<String>> {
    Ok(
        sqlx::query_scalar("select project_id from processes where id = ?")
            .bind(process_id)
            .fetch_optional(db.read())
            .await?,
    )
}

pub async fn activity_changed(app: &App, pty: &str, activity: &str) -> AppResult<()> {
    let activity = text_enum::<Activity>(activity)?;
    let changed_rows = sqlx::query(
        "update processes set activity = ?, updated_at = ?
         where pty_process_id = ? and kind != 'agent' and status = 'running' and activity != ?",
    )
    .bind(activity.as_str())
    .bind(now_iso())
    .bind(pty)
    .bind(activity.as_str())
    .execute(app.db.write())
    .await?
    .rows_affected();
    if changed_rows > 0 {
        events::data_changed(app, &[ChangeTopic::Workbench]).await;
    }
    Ok(())
}

/// A process by its ID or its terminal's.
async fn find(db: &Database, process_id: &str) -> AppResult<Row> {
    sqlx::query_as::<_, Row>(select_rows!(
        "where id = ?1 or pty_process_id = ?1 order by status = 'running' desc limit 1"
    ))
    .bind(process_id)
    .fetch_optional(db.read())
    .await?
    .ok_or_else(|| not_found(process_id))
}

async fn command_row(db: &Database, process_id: &str) -> AppResult<Row> {
    let row = find(db, process_id).await?;
    if row.is_agent() {
        return Err(is_agent(process_id));
    }
    Ok(row)
}

async fn spawn(
    terminals: &Terminals,
    name: &str,
    argv: &[String],
    cwd: Option<&str>,
) -> AppResult<String> {
    terminals
        .spawn(Launch { name, argv, cwd })
        .await
        .map_err(HostError::into_http)
}

/// The highest process number handed out: in a row, or recorded once its
/// rows were deleted. Binds `ID_HIGH_WATER_KEY` once.
macro_rules! highest_id {
    () => {
        "max(
           coalesce((select max(cast(substr(id, 9) as integer)) from processes
             where id glob 'process_[0-9]*' and substr(id, 9) not glob '*[^0-9]*'), 0),
           coalesce((select cast(value as integer) from settings where key = ?), 0))"
    };
}

/// `process_<n>`, one past the highest number ever handed out.
pub(crate) async fn next_id(tx: &mut SqliteConnection) -> AppResult<String> {
    let highest: Option<i64> = sqlx::query_scalar(concat!("select ", highest_id!()))
        .bind(ID_HIGH_WATER_KEY)
        .fetch_one(tx)
        .await?;
    Ok(format!("process_{}", highest.unwrap_or(0) + 1))
}

/// Records the highest process number in use, so deleting processes, such as
/// with their project, never frees a number. Call it in the deleting
/// transaction, before the delete.
pub async fn record_id_high_water(tx: &mut SqliteConnection) -> AppResult<()> {
    sqlx::query(concat!(
        "insert into settings (key, value, updated_at) values (?, cast(",
        highest_id!(),
        " as text), ?)
         on conflict(key) do update set value = excluded.value, updated_at = excluded.updated_at"
    ))
    .bind(ID_HIGH_WATER_KEY)
    .bind(ID_HIGH_WATER_KEY)
    .bind(now_iso())
    .execute(tx)
    .await?;
    Ok(())
}

/// The user's shell, run with `-lc command`, or on its own for a terminal.
/// A process name, trimmed: 1 to 500 characters.
fn valid_name(name: &str) -> AppResult<&str> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 500 {
        return Err(AppError::http(
            StatusCode::UNPROCESSABLE_ENTITY,
            "A name needs 1 to 500 characters",
        ));
    }
    Ok(name)
}

fn shell_argv(command: Option<&str>) -> Vec<String> {
    let shell = patterm_platform::command::default_shell(&std::env::vars().collect());
    patterm_platform::command::shell_argv(&shell, command)
}

/// What a `shell_argv` runs, or "" for a plain shell.
fn command_of(argv: &[String]) -> String {
    match argv {
        [_, flag, rest @ ..] if flag == "-lc" => rest.join(" "),
        [_, logo, flag, rest @ ..] if logo == "-NoLogo" && flag == "-Command" => rest.join(" "),
        _ => String::new(),
    }
}

fn truncate(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_owned();
    }
    let mut short = text.chars().take(max - 1).collect::<String>();
    short.push('…');
    short
}

fn exit_status(code: Option<i64>) -> ProcessStatus {
    match code {
        Some(code) if code != 0 => ProcessStatus::Failed,
        _ => ProcessStatus::Exited,
    }
}

/// Reads a kebab-case enum stored as text.
fn text_enum<T: DeserializeOwned>(text: &str) -> AppResult<T> {
    Ok(serde_json::from_value(serde_json::Value::String(
        text.to_owned(),
    ))?)
}

/// Holds the project's launch fence while a process starts.
pub(crate) fn enter(app: &App, project_id: &str) -> AppResult<Entry> {
    app.launch_fence.enter(project_id)
}

fn system() -> Actor {
    Actor {
        kind: ActorKind::System,
        id: None,
    }
}

fn not_found(process_id: &str) -> AppError {
    AppError::http(
        StatusCode::NOT_FOUND,
        format!("unknown process: {process_id}"),
    )
}

fn is_agent(process_id: &str) -> AppError {
    AppError::http(
        StatusCode::CONFLICT,
        format!("process {process_id} is an agent; resume or restart its conversation instead"),
    )
}
