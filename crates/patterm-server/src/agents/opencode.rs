//! The server's half of OpenCode: prompt tracking (TypeScript
//! `OpenCodeServerService`'s `opencode_pending_prompts`), restarting its
//! shared server ([`restart_service`]) and reading where a session moved
//! ([`session_directory`]).
//!
//! OpenCode accepts a prompt into its inbox and shows it in the transcript
//! only at the next step boundary. The host tracks each accepted prompt
//! until the transcript shows it: `uncertain` when the send's reply was
//! lost, `pending` once accepted or seen waiting, and `dropped` when it left
//! the inbox without arriving, which the conversation's queue shows as
//! undelivered. The host settles them; the server keeps its list by native
//! session, so a restarted or resumed agent goes on settling them
//! (`OpenCodeLaunch::tracked`).
//!
//! The host sends the list in `SessionInfo::saved` (`{ tracked: [...] }`)
//! whenever it changes, and `launch::save_settings` hands it here. Saving
//! is best effort, as in TypeScript: the prompt was admitted whatever
//! happens to its tracking.
//!
//! The prompt ledger needs nothing from it: a dropped prompt's submission
//! stays accepted, as in TypeScript, and the user resends or dismisses it
//! from the queue.

use std::path::PathBuf;

use laravel::db;
use laravel::http::StatusCode;
use patterm_protocol::harness_host::{
    OpenCodeRestart, OpenCodeSessionDirectory, TrackedPrompt, TrackedState,
};
use patterm_protocol::harnesses::OpenCodeServiceRestarted;

use super::delivery::Helper;
use crate::config::ServerConfig;
use crate::database::{APP, APP_READ};
use crate::harness::Harnesses;
use crate::hosts::{Supervisor, child_environment};
use crate::timeline::{Actor, TimelineEvent};

/// Accepted prompts tracked per native session until the transcript shows
/// them.
const PENDING_PROMPT_LIMIT: i64 = 50;

/// Saves serially, so an older list never lands after a newer one.
static SAVING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// The prompts tracked for a native session, oldest first, for its launch.
pub async fn tracked(native_session_id: &str) -> laravel::Result<Vec<TrackedPrompt>> {
    let rows = db::connection(APP_READ)?
        .query(
            "select message_id, text, files, state, created_at from opencode_pending_prompts
             where session_id = ? order by created_at, message_id",
        )
        .bind(native_session_id)
        .select_as::<(String, String, i64, String, String)>()
        .await?;
    Ok(rows
        .into_iter()
        .filter_map(|(message_id, text, files, state, created_at)| {
            Some(TrackedPrompt {
                message_id,
                text,
                files: u32::try_from(files).unwrap_or(0),
                state: match state.as_str() {
                    "uncertain" => TrackedState::Uncertain,
                    "pending" => TrackedState::Pending,
                    "dropped" => TrackedState::Dropped,
                    _ => return None,
                },
                created_at,
            })
        })
        .collect())
}

/// Saves the prompts an OpenCode session reported tracking, under its
/// native session. Sessions of other harnesses have none.
pub async fn save(session_id: &str, tracked: serde_json::Value) -> laravel::Result<()> {
    let prompts: Vec<TrackedPrompt> = serde_json::from_value(tracked)?;
    let _saving = SAVING.lock().await;
    let row = db::connection(APP_READ)?
        .query(
            "select process_id, resume_id from sessions
             where id = ? and harness = 'opencode' and resume_id is not null",
        )
        .bind(session_id)
        .select_one_as::<(String, String)>()
        .await?;
    let Some((process_id, native)) = row else {
        return Ok(());
    };
    replace(&process_id, &native, &prompts).await
}

/// The host's list replaces the saved one: prompts it no longer tracks
/// arrived or were dismissed. The newest are kept.
async fn replace(process_id: &str, native: &str, prompts: &[TrackedPrompt]) -> laravel::Result<()> {
    let prompts = prompts.to_vec();
    let (process_id, native) = (process_id.to_owned(), native.to_owned());
    db::connection(APP)?
        .transaction(async move |tx| {
            let kept = serde_json::to_string(
                &prompts
                    .iter()
                    .map(|prompt| prompt.message_id.as_str())
                    .collect::<Vec<_>>(),
            )?;
            tx.query(
                "delete from opencode_pending_prompts where session_id = ?
                   and message_id not in (select value from json_each(?))",
            )
            .bind(&native)
            .bind(&kept)
            .statement()
            .await?;
            for prompt in &prompts {
                let state = match prompt.state {
                    TrackedState::Uncertain => "uncertain",
                    TrackedState::Pending => "pending",
                    TrackedState::Dropped => "dropped",
                };
                tx.query(
                    "insert into opencode_pending_prompts
                       (session_id, message_id, process_id, text, files, state, created_at)
                     values (?, ?, ?, ?, ?, ?, ?)
                     on conflict (session_id, message_id) do update set
                       process_id = excluded.process_id, text = excluded.text,
                       files = excluded.files, state = excluded.state",
                )
                .bind(&native)
                .bind(&prompt.message_id)
                .bind(&process_id)
                .bind(prompt.text.trim())
                .bind(i64::from(prompt.files))
                .bind(state)
                .bind(&prompt.created_at)
                .statement()
                .await?;
            }
            tx.query(
                "delete from opencode_pending_prompts where session_id = ? and message_id not in (
                   select message_id from opencode_pending_prompts where session_id = ?
                   order by created_at desc limit ?)",
            )
            .bind(&native)
            .bind(&native)
            .bind(PENDING_PROMPT_LIMIT)
            .statement()
            .await?;
            Ok(())
        })
        .await
}

/// Restarts OpenCode's shared background server with the installed CLI, so
/// a launch blocked by a CLI and server version mismatch can go ahead
/// (TypeScript `RestartOpenCodeServiceAction`). It interrupts every running
/// turn on that server, including sessions outside Patterm; Patterm's own
/// sessions reconnect their streams.
pub async fn restart_service() -> laravel::Result<OpenCodeServiceRestarted> {
    let Some(executable) = installed().await? else {
        return Err(laravel::abort_with(
            StatusCode::UNPROCESSABLE_ENTITY,
            "OpenCode is not installed",
        ));
    };
    let supervisor = laravel::resolve::<Supervisor>().await?;
    let restarted = laravel::resolve::<Harnesses>()
        .await?
        .opencode_restart(
            &supervisor,
            OpenCodeRestart {
                executable,
                daemon: daemon().await?,
            },
        )
        .await
        .map_err(|error| laravel::abort_with(StatusCode::CONFLICT, error.to_string()))?;
    TimelineEvent {
        event_type: "opencode.service_restarted",
        project_id: None,
        session_id: None,
        process_id: None,
        actor: &Actor::user(),
        metadata: serde_json::json!({ "version": restarted.version }),
    }
    .append()
    .await?;
    Ok(OpenCodeServiceRestarted {
        version: restarted.version,
    })
}

/// The directory an OpenCode agent's native session records now
/// (TypeScript `OpenCodeServerService.sessionDirectory`). `session_move`
/// changes it, so it can differ from where Patterm launched the agent.
/// Ended agents are read too: they restart from here. None for other
/// harnesses, or a session with no conversation or directory yet.
pub async fn session_directory(process_id: &str) -> laravel::Result<Option<String>> {
    let row: Option<(String, Option<String>)> = db::connection(APP_READ)?
        .query(
            "select sessions.resume_id, processes.cwd from sessions
             join processes on processes.id = sessions.process_id
             where sessions.process_id = ? and sessions.harness = 'opencode'
               and sessions.resume_id is not null
             order by sessions.started_at desc limit 1",
        )
        .bind(process_id)
        .select_one_as()
        .await?;
    let Some((resume_id, Some(cwd))) = row else {
        return Ok(None);
    };
    let Some(executable) = installed().await? else {
        return Ok(None);
    };
    let supervisor = laravel::resolve::<Supervisor>().await?;
    let located = laravel::resolve::<Harnesses>()
        .await?
        .opencode_session_directory(
            &supervisor,
            OpenCodeSessionDirectory {
                executable,
                cwd: PathBuf::from(cwd),
                session_id: resume_id,
                daemon: daemon().await?,
            },
        )
        .await
        .map_err(|error| laravel::abort_with(StatusCode::CONFLICT, error.to_string()))?;
    Ok(located
        .directory
        .map(|directory| directory.to_string_lossy().into_owned()))
}

/// The OpenCode CLI Patterm last found installed.
async fn installed() -> laravel::Result<Option<PathBuf>> {
    let executable: Option<String> = db::connection(APP_READ)?
        .query(
            "select executable_path from harness_installations
             where harness = 'opencode' and status = 'available'
             order by last_checked_at desc limit 1",
        )
        .scalar()
        .await?;
    Ok(executable
        .filter(|path| !path.is_empty())
        .map(PathBuf::from))
}

/// The shared daemon's settings, as a launch sends them.
async fn daemon() -> laravel::Result<patterm_protocol::harness_host::OpenCodeDaemon> {
    let config = laravel::resolve::<ServerConfig>().await?;
    let helper = Helper::of(&config);
    Ok(super::launch::opencode_daemon(
        &config,
        &helper,
        child_environment().into_iter().collect(),
    ))
}
