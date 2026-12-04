//! Shells and commands: their rows in `processes`, and the actions that
//! start, change, stop and close them.
//!
//! `id` (`process_<n>`) is the stable key clients and agents use;
//! `pty_process_id` names the live terminal in its host, and is replaced
//! when the process restarts.

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use laravel::db::{self, AnyTransaction};
use laravel::http::StatusCode;
use patterm_protocol::changes::ChangeTopic;
use patterm_protocol::processes::{
    Activity, ClosedProcesses, CreateProcess, CreatedProcess, Process, ProcessStatus,
    StoppedProcess, UpdateProcess, UpdatedProcess,
};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::database::{APP, APP_READ};
use crate::events::DataChanged;
use crate::hosts::HostError;
use crate::projects::{Entry, LaunchFence};
use crate::terminals::{HostTerminal, Launch, Terminals};
use crate::time::now_iso;
use crate::timeline::{Actor, ActorKind, TimelineEvent};

/// The highest process number handed out, kept when removing a project
/// deletes its rows, so IDs are never reused. The TypeScript server's key.
pub const ID_HIGH_WATER_KEY: &str = "processes.id_high_water";
const NAME_FROM_COMMAND: usize = 40;
/// An auto-restarting process that exits this often within the window is
/// crash-looping; it stops restarting.
const RELAUNCH_LIMIT: usize = 5;
const RELAUNCH_WINDOW: Duration = Duration::from_secs(10);

#[derive(Clone, Debug, db::FromRow)]
struct Row {
    id: String,
    project_id: String,
    parent_process_id: Option<String>,
    kind: String,
    name: String,
    status: String,
    activity: String,
    cwd: Option<String>,
    #[db(json)]
    argv: Vec<String>,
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
    fn into_process(self) -> laravel::Result<Process> {
        Ok(Process {
            command: command_of(&self.argv),
            kind: text_enum(&self.kind)?,
            status: text_enum(&self.status)?,
            activity: text_enum(&self.activity)?,
            id: self.id,
            parent_process_id: self.parent_process_id,
            name: self.name,
            cwd: self.cwd,
            argv: self.argv,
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
pub async fn for_workbench(project_id: &str, since: &str) -> laravel::Result<Vec<Process>> {
    db::connection(APP_READ)?
        .query(select_rows!(
            "where project_id = ? and kind != 'agent'
               and (status = 'running' or exited_at is null or exited_at >= ?)
             order by created_at, rowid"
        ))
        .bind(project_id)
        .bind(since)
        .select_as::<Row>()
        .await?
        .into_iter()
        .map(Row::into_process)
        .collect()
}

/// A shell or command in a project, whatever its status.
pub async fn in_project(project_id: &str, process_id: &str) -> laravel::Result<Option<Process>> {
    db::connection(APP_READ)?
        .query(select_rows!(
            "where project_id = ? and id = ? and kind != 'agent'"
        ))
        .bind(project_id)
        .bind(process_id)
        .select_one_as::<Row>()
        .await?
        .map(Row::into_process)
        .transpose()
}

pub async fn create(input: CreateProcess) -> laravel::Result<CreatedProcess> {
    // The host can start the terminal after its caller disconnects. Keep
    // registration and cleanup attached to the launch.
    laravel::task::spawn(create_command(input)).await?
}

async fn create_command(input: CreateProcess) -> laravel::Result<CreatedProcess> {
    let terminals = laravel::resolve::<Terminals>().await?;
    let project_path = crate::projects::find(&input.project_id).await?.path;
    let _entry = enter(&input.project_id).await?;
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
            let worktree = crate::worktrees::find(worktree_id).await?;
            if worktree.project_id != input.project_id {
                return Err(laravel::abort_with(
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
    let pty = spawn(&terminals, &name, &argv, Some(&cwd)).await?;
    let now = now_iso();
    let inserted = db::connection(APP)?
        .transaction(async |tx| {
            if let Some(parent) = input.parent_process_id.as_deref() {
                refuse_closed_parent(tx, parent).await?;
            }
            let id = next_id(tx).await?;
            tx.query(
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
            .statement()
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
            .append()
            .await?;
            Ok(id)
        })
        .await;
    let process_id = match inserted {
        Ok(id) => id,
        Err(error) => {
            terminals.close(&pty).await;
            return Err(error);
        }
    };
    changed(&[ChangeTopic::Workbench]).await?;
    Ok(CreatedProcess {
        process_id,
        pty_process_id: pty,
    })
}

/// Changes a process's name, command, directory and restart policy. A
/// running process whose command or directory changed restarts.
pub async fn update(process_id: &str, input: UpdateProcess) -> laravel::Result<UpdatedProcess> {
    let process_id = process_id.to_owned();
    // An edit can start a replacement terminal after the request goes away.
    laravel::task::spawn(async move { update_command(&process_id, input).await }).await?
}

async fn update_command(process_id: &str, input: UpdateProcess) -> laravel::Result<UpdatedProcess> {
    let terminals = laravel::resolve::<Terminals>().await?;
    let name = valid_name(&input.name)?;
    let row = command_row(process_id).await?;
    let argv = match input.command.as_deref() {
        Some(command) => shell_argv(Some(command.trim()).filter(|command| !command.is_empty())),
        None => row.argv.clone(),
    };
    let cwd = match input.cwd {
        None => row.cwd.clone(),
        Some(cwd) => Some(cwd.trim().to_owned()).filter(|cwd| !cwd.is_empty()),
    };
    let restart =
        row.running() && row.pty_process_id.is_some() && (argv != row.argv || cwd != row.cwd);
    let mut pty = row.pty_process_id.clone();
    let _entry = if restart {
        Some(enter(&row.project_id).await?)
    } else {
        None
    };
    if restart {
        if let Some(old) = &row.pty_process_id {
            terminals.stop(old).await.map_err(HostError::into_http)?;
        }
        pty = Some(spawn(&terminals, name, &argv, cwd.as_deref()).await?);
    }
    let updated = db::transaction(async |_| {
        let updated = db::connection(APP)?
        .query(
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
        .update()
        .await?;
        if updated == 0 {
            return Err(laravel::abort_with(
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
        .append()
        .await
    })
    .await;
    if restart {
        let replaced = if updated.is_ok() {
            row.pty_process_id.as_deref()
        } else {
            pty.as_deref()
        };
        if let Some(replaced) = replaced {
            terminals.close(replaced).await;
        }
    }
    updated?;
    changed(&[ChangeTopic::Workbench]).await?;
    Ok(UpdatedProcess {
        process_id: row.id,
        pty_process_id: pty,
        restarted: restart,
    })
}

/// Starts a process's command again in a fresh terminal, replacing any it
/// has, running or not.
pub async fn restart(process_id: &str) -> laravel::Result<CreatedProcess> {
    let row = command_row(process_id).await?;
    let terminals = laravel::resolve::<Terminals>().await?;
    // The host can return a replacement after closing the parent drops
    // the MCP call. Keep the guarded swap and cleanup in the same task.
    laravel::task::spawn(async move { relaunch(&terminals, row, false).await }).await?
}

/// Swaps in a fresh terminal only if the row still holds the terminal it
/// was read with, isn't closed, wasn't stopped since (and, for an
/// auto-restart, still runs), so a Stop or Close that lands while the
/// terminal starts wins and the new terminal goes.
async fn relaunch(
    terminals: &Terminals,
    row: Row,
    while_running: bool,
) -> laravel::Result<CreatedProcess> {
    let process_id = &row.id;
    if row.argv.is_empty() {
        return Err(laravel::abort_with(
            StatusCode::CONFLICT,
            format!("process {process_id} has no command to restart"),
        ));
    }
    let _entry = enter(&row.project_id).await?;
    let pty = spawn(terminals, &row.name, &row.argv, row.cwd.as_deref()).await?;
    let updated = db::transaction(async |_| {
        let swapped = db::connection(APP)?
            .query(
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
            .update()
            .await?;
        if swapped == 0 {
            return Err(laravel::abort_with(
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
        .append()
        .await
    })
    .await;
    let replaced = if updated.is_ok() {
        row.pty_process_id.clone()
    } else {
        Some(pty.clone())
    };
    if let Some(replaced) = replaced {
        terminals.close(&replaced).await;
    }
    updated?;
    changed(&[ChangeTopic::Workbench]).await?;
    Ok(CreatedProcess {
        process_id: row.id,
        pty_process_id: pty,
    })
}

/// Stops a process's terminal; it stays listed with its scrollback. A
/// restart that swaps in a fresh terminal meanwhile is stopped in turn.
pub async fn stop(terminals: &Terminals, process_id: &str) -> laravel::Result<StoppedProcess> {
    let found = find(process_id).await?;
    if found.is_agent() {
        // An Integrated agent's host stops it; it has no terminal.
        agents().await?.stop(&found.id).await?;
        // An explicit stop ends output watches a failed bot launch kept for
        // a retry, but only those the stopped session still owns.
        laravel::resolve::<crate::bots::Bots>()
            .await?
            .release_stopped(&found.id)
            .await?;
        crate::context::todos::release_process_leases(&found.id).await?;
        return Ok(StoppedProcess {
            process_id: found.id,
            status: ProcessStatus::Stopped,
        });
    }
    for _ in 0..3 {
        let row = command_row(process_id).await?;
        if !row.running() {
            return Ok(StoppedProcess {
                status: text_enum(&row.status)?,
                process_id: row.id,
            });
        }
        let mut status = ProcessStatus::Stopped;
        if let Some(pty) = &row.pty_process_id
            && terminals.stop(pty).await.map_err(HostError::into_http)?
        {
            status = ProcessStatus::Exited;
        }
        let now = now_iso();
        let stopped = db::connection(APP)?
            .query(
                "update processes set status = ?, exited_at = coalesce(exited_at, ?), updated_at = ?
                 where id = ? and status = 'running' and pty_process_id is ?",
            )
            .bind(status.as_str())
            .bind(&now)
            .bind(&now)
            .bind(&row.id)
            .bind(&row.pty_process_id)
            .update()
            .await?;
        if stopped > 0 {
            crate::context::todos::release_process_leases(&row.id).await?;
            changed(&[ChangeTopic::Workbench]).await?;
            return Ok(StoppedProcess {
                process_id: row.id,
                status,
            });
        }
    }
    Err(laravel::abort_with(
        StatusCode::CONFLICT,
        format!("process {process_id} kept restarting while it stopped"),
    ))
}

/// Closes a process and its descendants once their running hosts have stopped.
pub async fn close(terminals: &Terminals, process_id: &str) -> laravel::Result<ClosedProcesses> {
    let root = find(process_id).await?;
    let mut family = vec![root];
    let mut seen = HashSet::new();
    let mut index = 0;
    while let Some(process) = family.get(index) {
        index += 1;
        if !seen.insert(process.id.clone()) {
            continue;
        }
        let children = db::connection(APP_READ)?
            .query(select_rows!("where parent_process_id = ?"))
            .bind(&process.id)
            .select_as::<Row>()
            .await?;
        family.extend(children);
    }
    family.retain(|process| seen.remove(&process.id));
    let agents = agents().await?;
    let mut ids = Vec::new();
    let mut next = 0;
    let current = loop {
        for process in &family[next..] {
            if process.is_agent() {
                if process.running() {
                    agents.stop(&process.id).await?;
                } else if let Err(error) = agents.stop_if_live(&process.id).await {
                    // A host can outlive an agent wrongly marked ended.
                    tracing::debug!(process_id = process.id, %error, "an ended agent's host would not stop");
                }
            } else if process.running()
                && let Some(pty) = &process.pty_process_id
            {
                terminals.stop(pty).await.map_err(HostError::into_http)?;
            }
            ids.push(process.id.clone());
        }
        next = family.len();

        match finish_close(&ids).await? {
            CloseBatch::Closed(current) => break current,
            CloseBatch::More(children) => family.extend(children),
        }
    };
    for (process, pty) in family.iter().zip(current) {
        if let Some(pty) = pty.filter(|pty| process.pty_process_id.as_ref() != Some(pty)) {
            if let Err(error) = terminals.stop(&pty).await {
                tracing::warn!(process_id = process.id, %error, "a restarted terminal would not stop");
            }
            terminals.close(&pty).await;
        }
        if process.status != "closed"
            && let Some(pty) = &process.pty_process_id
        {
            terminals.close(pty).await;
        }
    }
    // Close also releases output watches a failed bot kept for a retry.
    let bots = laravel::resolve::<crate::bots::Bots>().await?;
    for process in family.iter().filter(|process| process.is_agent()) {
        bots.release_stopped(&process.id).await?;
    }
    // Closing a process dismisses everything it asked for and frees the
    // todos it held.
    for id in &ids {
        crate::notifications::resolve(crate::notifications::Selection {
            ids: &[],
            process_id: Some(id),
            session_id: None,
            all: false,
            kinds: &[],
            dedupe_key: None,
        })
        .await?;
        crate::context::todos::release_process_leases(id).await?;
    }
    changed(&[ChangeTopic::Workbench, ChangeTopic::Context]).await?;
    Ok(ClosedProcesses { closed: ids })
}

enum CloseBatch {
    More(Vec<Row>),
    Closed(Vec<Option<String>>),
}

async fn finish_close(ids: &[String]) -> laravel::Result<CloseBatch> {
    let family_ids = serde_json::to_string(ids)?;
    let now = now_iso();
    db::connection(APP)?
        .transaction(async |tx| {
            // The same writer admits children and closes their parents. If a
            // child joined while a host was stopping, stop it before closing
            // any rows. Include closed children, which can have descendants.
            let children = tx
                .query(select_rows!(
                    "where parent_process_id in (select value from json_each(?1))
                       and id not in (select value from json_each(?1))"
                ))
                .bind(&family_ids)
                .select_as::<Row>()
                .await?;
            if !children.is_empty() {
                return Ok(CloseBatch::More(children));
            }
            tx.query(
                "update processes set status = 'closed', exited_at = coalesce(exited_at, ?),
                   updated_at = ? where id in (select value from json_each(?))",
            )
            .bind(&now)
            .bind(&now)
            .bind(&family_ids)
            .statement()
            .await?;
            tx.query(
                "update sessions set exited_at = coalesce(exited_at, ?)
                 where process_id in (select value from json_each(?))",
            )
            .bind(&now)
            .bind(&family_ids)
            .statement()
            .await?;
            // A restart may have swapped terminals while the old one stopped.
            let mut current = Vec::new();
            for id in ids {
                let pty: Option<Option<String>> = tx
                    .query("select pty_process_id from processes where id = ?")
                    .bind(id)
                    .scalar()
                    .await?;
                current.push(pty.flatten());
            }
            Ok(CloseBatch::Closed(current))
        })
        .await
}

/// A close sees the child or this check rejects it in the writer transaction.
pub(crate) async fn refuse_closed_parent(
    tx: &mut AnyTransaction<'_>,
    parent_process_id: &str,
) -> laravel::Result<()> {
    let status: Option<String> = tx
        .query("select status from processes where id = ?")
        .bind(parent_process_id)
        .scalar()
        .await?;
    if status.as_deref().is_none_or(|status| status == "closed") {
        return Err(laravel::abort_with(
            StatusCode::CONFLICT,
            format!("process {parent_process_id} has closed, so it can't start a child"),
        ));
    }
    Ok(())
}

/// Stops the project's live Integrated agents and stops and forgets every
/// terminal its processes hold, for removing the project. Its rows go with
/// the project.
pub async fn stop_project(terminals: &Terminals, project_id: &str) -> laravel::Result<()> {
    let agent_ids: Vec<String> = db::connection(APP_READ)?
        .query("select id from processes where project_id = ? and kind = 'agent'")
        .bind(project_id)
        .select_as()
        .await?;
    let agents = agents().await?;
    for process_id in agent_ids {
        agents.stop_if_live(&process_id).await?;
    }
    let rows = db::connection(APP_READ)?
        .query(select_rows!(
            "where project_id = ? and pty_process_id is not null"
        ))
        .bind(project_id)
        .select_as::<Row>()
        .await?;
    for row in rows.iter().filter(|row| row.running()) {
        if let Some(pty) = &row.pty_process_id {
            terminals.stop(pty).await.map_err(HostError::into_http)?;
        }
    }
    for pty in rows.iter().filter_map(|row| row.pty_process_id.as_deref()) {
        terminals.close(pty).await;
    }
    Ok(())
}

pub async fn rename(process_id: &str, name: &str) -> laravel::Result<()> {
    let name = valid_name(name)?;
    let renamed = db::connection(APP)?
        .query("update processes set name = ?, updated_at = ? where id = ?")
        .bind(name)
        .bind(now_iso())
        .bind(process_id)
        .update()
        .await?;
    if renamed == 0 {
        return Err(not_found(process_id));
    }
    changed(&[ChangeTopic::Workbench]).await
}

/// Matches running rows to what the hosts hold at start-up. A terminal the
/// hosts still run stays running; any other running row ended while the
/// server was down, with its exit code if its host kept one.
pub async fn reconcile(inventory: &[HostTerminal]) -> laravel::Result<usize> {
    let terminals = inventory
        .iter()
        .map(|terminal| (terminal.process_id.as_str(), terminal))
        .collect::<HashMap<_, _>>();
    let rows = db::connection(APP_READ)?
        .query(select_rows!("where status = 'running' and kind != 'agent'"))
        .select_as::<Row>()
        .await?;
    let now = now_iso();
    let mut ended = 0;
    for row in rows {
        let terminal = row
            .pty_process_id
            .as_deref()
            .and_then(|pty| terminals.get(pty));
        if let Some(terminal) = terminal.filter(|terminal| terminal.status == "running") {
            db::connection(APP)?
                .query("update processes set activity = ?, updated_at = ? where id = ? and activity != ?")
                .bind(&terminal.activity)
                .bind(&now)
                .bind(&row.id)
                .bind(&terminal.activity)
                .statement()
                .await?;
            continue;
        }
        let code = terminal.and_then(|terminal| terminal.exit_code);
        db::connection(APP)?
            .query(
                "update processes set status = ?, activity = 'idle', pty_process_id = null,
                   exited_at = ?, exit_code = ?, updated_at = ? where id = ?",
            )
            .bind(exit_status(code).as_str())
            .bind(&now)
            .bind(code)
            .bind(&now)
            .bind(&row.id)
            .statement()
            .await?;
        ended += 1;
    }
    Ok(ended)
}

/// After Quit has stopped every host: nothing runs, and no terminal handle
/// survives.
pub async fn mark_all_stopped() -> laravel::Result<()> {
    let now = now_iso();
    db::connection(APP)?
        .query(
            "update processes set status = 'exited', activity = 'idle',
               exited_at = coalesce(exited_at, ?), updated_at = ? where status = 'running'",
        )
        .bind(&now)
        .bind(&now)
        .statement()
        .await?;
    db::connection(APP)?
        .query("update processes set pty_process_id = null where pty_process_id is not null")
        .statement()
        .await?;
    // Hibernated agents ended with the rest, as TS's stopAll had them.
    db::connection(APP)?
        .query(
            "update sessions set runtime_state = json_remove(runtime_state, '$.hibernatedAt')
             where json_extract(runtime_state, '$.hibernatedAt') is not null",
        )
        .statement()
        .await?;
    Ok(())
}

/// Reacts to a terminal's exit: an auto-restarting process starts again
/// unless it is crash-looping; any other process ends.
#[derive(Debug, Default)]
pub struct ExitHandler {
    relaunches: Mutex<HashMap<String, Vec<Instant>>>,
}

impl ExitHandler {
    pub async fn exited(
        &self,
        terminals: &Terminals,
        pty: &str,
        code: Option<i64>,
    ) -> laravel::Result<()> {
        let row = db::connection(APP_READ)?
            .query(select_rows!(
                "where pty_process_id = ? and kind != 'agent' and status = 'running'"
            ))
            .bind(pty)
            .select_one_as::<Row>()
            .await?;
        let Some(row) = row else {
            // A stopped, closed or replaced terminal.
            return Ok(());
        };
        if row.auto_restart {
            if self.within_budget(&row.id) {
                match relaunch(terminals, row.clone(), true).await {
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
                db::transaction(async |_| {
                    db::connection(APP)?
                        .query("update processes set auto_restart = 0 where id = ?")
                        .bind(&row.id)
                        .statement()
                        .await?;
                    TimelineEvent {
                        event_type: "process.relaunch_giveup",
                        project_id: Some(&row.project_id),
                        session_id: None,
                        process_id: Some(&row.id),
                        actor: &system(),
                        metadata: json!({}),
                    }
                    .append()
                    .await
                })
                .await?;
            }
        }
        lock(&self.relaunches).remove(&row.id);
        let now = now_iso();
        db::connection(APP)?
            .query(
                "update processes set status = ?, activity = 'idle', exited_at = ?, exit_code = ?,
                   updated_at = ? where id = ? and status = 'running'",
            )
            .bind(exit_status(code).as_str())
            .bind(&now)
            .bind(code)
            .bind(&now)
            .bind(&row.id)
            .statement()
            .await?;
        changed(&[ChangeTopic::Workbench, ChangeTopic::Context]).await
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
pub async fn is_integrated(process_id: &str) -> laravel::Result<bool> {
    let found: Option<i64> = db::connection(APP_READ)?
        .query("select 1 from sessions where process_id = ? and exited_at is null")
        .bind(process_id)
        .scalar()
        .await?;
    Ok(found.is_some())
}

/// The terminal a process ID names: the process's own, or the ID itself,
/// which may already be a terminal's.
pub async fn pty_for(process_id: &str) -> laravel::Result<String> {
    let pty: Option<Option<String>> = db::connection(APP_READ)?
        .query(
            "select pty_process_id from processes where id = ? or pty_process_id = ?
             order by status = 'running' desc limit 1",
        )
        .bind(process_id)
        .bind(process_id)
        .scalar()
        .await?;
    Ok(pty.flatten().unwrap_or_else(|| process_id.to_owned()))
}

/// Types text, or pastes it, into a process's terminal, then submits it
/// when asked. Integrated agents take prompts from M4.
pub async fn send_input(
    terminals: &Terminals,
    process_id: &str,
    kind: &str,
    text: &str,
    submit: bool,
) -> laravel::Result<Value> {
    let agent: Option<String> = db::connection(APP_READ)?
        .query(
            "select kind from processes where id = ? or pty_process_id = ?
             order by status = 'running' desc limit 1",
        )
        .bind(process_id)
        .bind(process_id)
        .scalar()
        .await?;
    let session: Option<i64> = db::connection(APP_READ)?
        .query("select 1 from sessions where process_id = ? or id = ? limit 1")
        .bind(process_id)
        .bind(process_id)
        .scalar()
        .await?;
    if agent.as_deref() == Some("agent") || session.is_some() {
        let agents: std::sync::Arc<crate::agents::Agents> =
            laravel::resolve::<crate::agents::Agents>().await?.into();
        let sent = agents.input(process_id, text, false).await?;
        return Ok(serde_json::to_value(sent)?);
    }
    terminals
        .request(
            "terminal.process.input",
            &pty_for(process_id).await?,
            json!({ "kind": kind, "text": text, "submit": submit }),
        )
        .await
        .map_err(HostError::into_http)
}

/// The project a process belongs to, if it exists.
pub async fn project_of(process_id: &str) -> laravel::Result<Option<String>> {
    db::connection(APP_READ)?
        .query("select project_id from processes where id = ?")
        .bind(process_id)
        .scalar()
        .await
}

pub async fn activity_changed(pty: &str, activity: &str) -> laravel::Result<()> {
    let activity = text_enum::<Activity>(activity)?;
    let changed_rows = db::connection(APP)?
        .query(
            "update processes set activity = ?, updated_at = ?
             where pty_process_id = ? and kind != 'agent' and status = 'running' and activity != ?",
        )
        .bind(activity.as_str())
        .bind(now_iso())
        .bind(pty)
        .bind(activity.as_str())
        .update()
        .await?;
    if changed_rows > 0 {
        changed(&[ChangeTopic::Workbench]).await?;
    }
    Ok(())
}

/// A process by its ID or its terminal's.
async fn find(process_id: &str) -> laravel::Result<Row> {
    db::connection(APP_READ)?
        .query(select_rows!(
            "where id = ?1 or pty_process_id = ?1 order by status = 'running' desc limit 1"
        ))
        .bind(process_id)
        .select_one_as::<Row>()
        .await?
        .ok_or_else(|| not_found(process_id))
}

async fn command_row(process_id: &str) -> laravel::Result<Row> {
    let row = find(process_id).await?;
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
) -> laravel::Result<String> {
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
pub(crate) async fn next_id(tx: &mut AnyTransaction<'_>) -> laravel::Result<String> {
    let highest: Option<i64> = tx
        .query(concat!("select ", highest_id!()))
        .bind(ID_HIGH_WATER_KEY)
        .scalar()
        .await?;
    Ok(format!("process_{}", highest.unwrap_or(0) + 1))
}

/// Records the highest process number in use, so deleting processes, such as
/// with their project, never frees a number. Call it in the deleting
/// transaction, before the delete.
pub async fn record_id_high_water() -> laravel::Result<()> {
    db::connection(APP)?
        .query(concat!(
            "insert into settings (key, value, updated_at) values (?, cast(",
            highest_id!(),
            " as text), ?)
             on conflict(key) do update set value = excluded.value, updated_at = excluded.updated_at"
        ))
        .bind(ID_HIGH_WATER_KEY)
        .bind(ID_HIGH_WATER_KEY)
        .bind(now_iso())
        .statement()
        .await?;
    Ok(())
}

/// The user's shell, run with `-lc command`, or on its own for a terminal.
/// A process name, trimmed: 1 to 500 characters.
fn valid_name(name: &str) -> laravel::Result<&str> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 500 {
        return Err(laravel::abort_with(
            StatusCode::UNPROCESSABLE_ENTITY,
            "A name needs 1 to 500 characters",
        ));
    }
    Ok(name)
}

fn shell_argv(command: Option<&str>) -> Vec<String> {
    let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".to_owned());
    match command {
        Some(command) => vec![shell, "-lc".to_owned(), command.to_owned()],
        None => vec![shell],
    }
}

/// What a `shell_argv` runs, or "" for a plain shell.
fn command_of(argv: &[String]) -> String {
    match argv {
        [_, flag, rest @ ..] if flag == "-lc" => rest.join(" "),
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
fn text_enum<T: DeserializeOwned>(text: &str) -> laravel::Result<T> {
    Ok(serde_json::from_value(serde_json::Value::String(
        text.to_owned(),
    ))?)
}

/// Holds the project's launch fence while a process starts.
pub(crate) async fn enter(project_id: &str) -> laravel::Result<Entry> {
    laravel::resolve::<LaunchFence>().await?.enter(project_id)
}

fn system() -> Actor {
    Actor {
        kind: ActorKind::System,
        id: None,
    }
}

async fn changed(topics: &[ChangeTopic]) -> laravel::Result<()> {
    DataChanged {
        topics: topics.to_vec(),
    }
    .dispatch()
    .await
}

fn not_found(process_id: &str) -> laravel::Error {
    laravel::abort_with(
        StatusCode::NOT_FOUND,
        format!("unknown process: {process_id}"),
    )
}

fn is_agent(process_id: &str) -> laravel::Error {
    laravel::abort_with(
        StatusCode::CONFLICT,
        format!("process {process_id} is an agent; resume or restart its conversation instead"),
    )
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

async fn agents() -> laravel::Result<std::sync::Arc<crate::agents::Agents>> {
    Ok(laravel::resolve::<crate::agents::Agents>().await?.into())
}
