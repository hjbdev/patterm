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

use axum::http::StatusCode;
use patterm_protocol::harness_host::{
    OpenCodeRestart, OpenCodeSessionDirectory, TrackedPrompt, TrackedState,
};
use patterm_protocol::harnesses::{HarnessId, OpenCodeServiceRestarted};

use super::delivery::Helper;
use crate::app::App;
use crate::database::Database;
use crate::error::{AppError, AppResult};
use crate::hosts::child_environment;
use crate::timeline::{Actor, TimelineEvent};

/// Accepted prompts tracked per native session until the transcript shows
/// them.
const PENDING_PROMPT_LIMIT: i64 = 50;

/// Saves serially, so an older list never lands after a newer one.
static SAVING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// The prompts tracked for a native session, oldest first, for its launch.
pub async fn tracked(
    db: &Database,
    native_session_id: &str,
) -> AppResult<Vec<TrackedPrompt>> {
    let rows: Vec<(String, String, i64, String, String)> = sqlx::query_as(
        "select message_id, text, files, state, created_at from opencode_pending_prompts
         where session_id = ? order by created_at, message_id",
    )
    .bind(native_session_id)
    .fetch_all(db.read())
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
pub async fn save(db: &Database, session_id: &str, tracked: serde_json::Value) -> AppResult<()> {
    let prompts: Vec<TrackedPrompt> = serde_json::from_value(tracked)?;
    let _saving = SAVING.lock().await;
    let row: Option<(String, String)> = sqlx::query_as(
        "select process_id, resume_id from sessions
         where id = ? and harness = 'opencode' and resume_id is not null",
    )
    .bind(session_id)
    .fetch_optional(db.read())
    .await?;
    let Some((process_id, native)) = row else {
        return Ok(());
    };
    replace(db, &process_id, &native, &prompts).await
}

/// The host's list replaces the saved one: prompts it no longer tracks
/// arrived or were dismissed. The newest are kept.
async fn replace(
    db: &Database,
    process_id: &str,
    native: &str,
    prompts: &[TrackedPrompt],
) -> AppResult<()> {
    let mut tx = db.begin().await?;
    let kept = serde_json::to_string(
        &prompts
            .iter()
            .map(|prompt| prompt.message_id.as_str())
            .collect::<Vec<_>>(),
    )?;
    sqlx::query(
        "delete from opencode_pending_prompts where session_id = ?
           and message_id not in (select value from json_each(?))",
    )
    .bind(native)
    .bind(&kept)
    .execute(&mut *tx)
    .await?;
    for prompt in prompts {
        let state = match prompt.state {
            TrackedState::Uncertain => "uncertain",
            TrackedState::Pending => "pending",
            TrackedState::Dropped => "dropped",
        };
        sqlx::query(
            "insert into opencode_pending_prompts
               (session_id, message_id, process_id, text, files, state, created_at)
             values (?, ?, ?, ?, ?, ?, ?)
             on conflict (session_id, message_id) do update set
               process_id = excluded.process_id, text = excluded.text,
               files = excluded.files, state = excluded.state",
        )
        .bind(native)
        .bind(&prompt.message_id)
        .bind(process_id)
        .bind(prompt.text.trim())
        .bind(i64::from(prompt.files))
        .bind(state)
        .bind(&prompt.created_at)
        .execute(&mut *tx)
        .await?;
    }
    sqlx::query(
        "delete from opencode_pending_prompts where session_id = ? and message_id not in (
           select message_id from opencode_pending_prompts where session_id = ?
           order by created_at desc limit ?)",
    )
    .bind(native)
    .bind(native)
    .bind(PENDING_PROMPT_LIMIT)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

/// Restarts OpenCode's shared background server with the installed CLI, so
/// a launch blocked by a CLI and server version mismatch can go ahead
/// (TypeScript `RestartOpenCodeServiceAction`). It interrupts every running
/// turn on that server, including sessions outside Patterm; Patterm's own
/// sessions reconnect their streams.
pub async fn restart_service(app: &App) -> AppResult<OpenCodeServiceRestarted> {
    let Some(executable) = crate::harnesses::executable(&app.db, HarnessId::OpenCode).await? else {
        return Err(AppError::http(
            StatusCode::UNPROCESSABLE_ENTITY,
            "OpenCode is not installed",
        ));
    };
    let restarted = app
        .harnesses
        .opencode_restart(
            &app.supervisor,
            OpenCodeRestart {
                executable,
                daemon: daemon(app),
            },
        )
        .await
        .map_err(|error| AppError::http(StatusCode::CONFLICT, error.to_string()))?;
    TimelineEvent {
        event_type: "opencode.service_restarted",
        project_id: None,
        session_id: None,
        process_id: None,
        actor: &Actor::user(),
        metadata: serde_json::json!({ "version": restarted.version }),
    }
    .append(&app.db)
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
pub async fn session_directory(app: &App, process_id: &str) -> AppResult<Option<String>> {
    let row: Option<(String, Option<String>)> = sqlx::query_as(
        "select sessions.resume_id, processes.cwd from sessions
         join processes on processes.id = sessions.process_id
         where sessions.process_id = ? and sessions.harness = 'opencode'
           and sessions.resume_id is not null
         order by sessions.started_at desc limit 1",
    )
    .bind(process_id)
    .fetch_optional(app.db.read())
    .await?;
    let Some((resume_id, Some(cwd))) = row else {
        return Ok(None);
    };
    let Some(executable) = crate::harnesses::executable(&app.db, HarnessId::OpenCode).await? else {
        return Ok(None);
    };
    let located = app
        .harnesses
        .opencode_session_directory(
            &app.supervisor,
            OpenCodeSessionDirectory {
                executable,
                cwd: PathBuf::from(cwd),
                session_id: resume_id,
                daemon: daemon(app),
            },
        )
        .await
        .map_err(|error| AppError::http(StatusCode::CONFLICT, error.to_string()))?;
    Ok(located
        .directory
        .map(|directory| directory.to_string_lossy().into_owned()))
}

/// The shared daemon's settings, as a launch sends them.
fn daemon(app: &App) -> patterm_protocol::harness_host::OpenCodeDaemon {
    let helper = Helper::of(&app.config);
    super::launch::opencode_daemon(
        &app.config,
        &helper,
        child_environment().into_iter().collect(),
    )
}
