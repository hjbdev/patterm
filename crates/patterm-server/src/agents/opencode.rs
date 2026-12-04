//! The server's half of OpenCode prompt tracking (TypeScript
//! `OpenCodeServerService`'s `opencode_pending_prompts`).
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
//! The list is saved after every prompt outcome, queue change and delivery
//! check, and when a turn ends, where the host settles against a fresh
//! read. Saving is best effort, as in TypeScript: the prompt was admitted
//! whatever happens to its tracking.
//!
//! The prompt ledger needs nothing from it: a dropped prompt's submission
//! stays accepted, as in TypeScript, and the user resends or dismisses it
//! from the queue.

use laravel::db;
use laravel::event::Event;
use patterm_protocol::harness_host::{Command, TrackedPrompt, TrackedState};

use super::Agents;
use crate::database::{APP, APP_READ};
use crate::events::ActivityChanged;
use crate::harness::Harnesses;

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

/// Saves the host's tracked prompts for an OpenCode agent in the
/// background. Other harnesses, and agents no host holds, have none.
pub fn save_later(agents: &Agents, process_id: &str) {
    let Some(session_id) = agents.session_of(process_id) else {
        return;
    };
    let process_id = process_id.to_owned();
    laravel::task::spawn(async move {
        if let Err(error) = save(&process_id, &session_id).await {
            tracing::debug!(%error, process = process_id, "OpenCode's tracked prompts could not be saved");
        }
    });
}

async fn save(process_id: &str, session_id: &str) -> laravel::Result<()> {
    let Some(native) = native_session(process_id).await? else {
        return Ok(());
    };
    let _saving = SAVING.lock().await;
    let value = laravel::resolve::<Harnesses>()
        .await?
        .command(session_id, Command::Tracked)
        .await
        .map_err(|error| laravel::Error::msg(error.to_string()))?;
    let prompts: Vec<TrackedPrompt> = serde_json::from_value(value)?;
    replace(process_id, &native, &prompts).await
}

/// The native session of a live OpenCode agent.
async fn native_session(process_id: &str) -> laravel::Result<Option<String>> {
    db::connection(APP_READ)?
        .query(
            "select resume_id from sessions
             where process_id = ? and harness = 'opencode' and exited_at is null
               and resume_id is not null
             order by started_at desc limit 1",
        )
        .bind(process_id)
        .scalar()
        .await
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

/// A turn that ends has been read afresh: what the host settled against
/// that read is saved.
pub async fn turn_ended(event: Event<ActivityChanged>, agents: laravel::container::Inject<Agents>) {
    if matches!(event.activity.as_str(), "idle" | "error") {
        save_later(&agents, &event.process_id);
    }
}
