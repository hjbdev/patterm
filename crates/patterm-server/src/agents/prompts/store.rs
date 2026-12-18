use axum::http::StatusCode;
use patterm_protocol::agents::AgentSent;

use super::SUBMISSION_WINDOW;
use crate::database::Database;
use crate::error::{AppError, AppResult};
use crate::time::now_iso;

#[derive(sqlx::FromRow)]
pub(super) struct Submission {
    pub(super) payload_hash: String,
    pub(super) state: String,
    pub(super) result: Option<String>,
    pub(super) error: Option<String>,
}

#[derive(sqlx::FromRow, Clone)]
pub(super) struct Held {
    pub(super) message_id: String,
    pub(super) payload: String,
    pub(super) payload_hash: Option<String>,
    pub(super) turn_kind: String,
    pub(super) error: Option<String>,
    pub(super) state: String,
    pub(super) created_at: String,
}

macro_rules! held_select {
    () => {
        "select message_id, payload, payload_hash, turn_kind, error, state, created_at
         from integrated_held_prompts"
    };
}
pub(super) use held_select;

pub(super) async fn next_held(db: &Database, process_id: &str) -> AppResult<Option<Held>> {
    Ok(sqlx::query_as::<_, Held>(concat!(
        held_select!(),
        " where process_id = ? and state = 'held' order by seq limit 1",
    ))
    .bind(process_id)
    .fetch_optional(db.read())
    .await?)
}

pub(super) async fn held(
    db: &Database,
    process_id: &str,
    message_id: &str,
) -> AppResult<Option<Held>> {
    Ok(sqlx::query_as::<_, Held>(concat!(
        held_select!(),
        " where process_id = ? and message_id = ?",
    ))
    .bind(process_id)
    .bind(message_id)
    .fetch_optional(db.read())
    .await?)
}

pub(super) async fn submission(
    db: &Database,
    process_id: &str,
    message_id: &str,
) -> AppResult<Option<Submission>> {
    Ok(sqlx::query_as::<_, Submission>(
        "select payload_hash, state, result, error from integrated_submissions
         where process_id = ? and message_id = ?",
    )
    .bind(process_id)
    .bind(message_id)
    .fetch_optional(db.read())
    .await?)
}

pub(super) async fn record(
    db: &Database,
    process_id: &str,
    message_id: &str,
    hash: &str,
    state: &str,
    result: Option<&AgentSent>,
    error: Option<&str>,
) -> AppResult<()> {
    let result = result
        .map(serde_json::to_string)
        .transpose()
        .map_err(AppError::internal)?;
    sqlx::query(
        "insert into integrated_submissions (process_id, message_id, payload_hash, state, result, error, created_at)
         values (?, ?, ?, ?, ?, ?, ?)
         on conflict (process_id, message_id) do update set
           payload_hash = excluded.payload_hash, state = excluded.state, result = excluded.result,
           error = excluded.error, created_at = excluded.created_at",
    )
    .bind(process_id)
    .bind(message_id)
    .bind(hash)
    .bind(state)
    .bind(result)
    .bind(error)
    .bind(now_iso())
    .execute(db.write())
    .await?;
    // Compacted, never deleted: a repeated id stays known for good.
    sqlx::query(
        "update integrated_submissions set state = 'forgotten', result = null, error = null
         where process_id = ? and state != 'forgotten' and message_id not in (
           select message_id from integrated_submissions where process_id = ?
           order by created_at desc, rowid desc limit ?)",
    )
    .bind(process_id)
    .bind(process_id)
    .bind(SUBMISSION_WINDOW)
    .execute(db.write())
    .await?;
    Ok(())
}

pub(super) async fn remove_submission(
    db: &Database,
    process_id: &str,
    message_id: &str,
) -> AppResult<()> {
    sqlx::query("delete from integrated_submissions where process_id = ? and message_id = ?")
        .bind(process_id)
        .bind(message_id)
        .execute(db.write())
        .await?;
    Ok(())
}

/// Marks a held prompt as being sent, and reserves its id, so a crash can
/// neither lose it nor send it twice. False when it was withdrawn first.
/// Being sent is `unconfirmed` with no error yet.
pub(super) async fn claim_held(
    db: &Database,
    process_id: &str,
    message_id: &str,
    hash: &str,
) -> AppResult<bool> {
    let mut tx = db.begin().await?;
    let claimed = sqlx::query(
        "update integrated_held_prompts set state = 'unconfirmed', error = null
         where process_id = ? and message_id = ? and state = 'held'",
    )
    .bind(process_id)
    .bind(message_id)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    if claimed == 0 {
        return Ok(false);
    }
    sqlx::query(
        "insert into integrated_submissions (process_id, message_id, payload_hash, state, created_at)
         values (?, ?, ?, 'uncertain', ?)
         on conflict (process_id, message_id) do update set
           payload_hash = excluded.payload_hash, state = excluded.state, result = null,
           error = null, created_at = excluded.created_at",
    )
    .bind(process_id)
    .bind(message_id)
    .bind(hash)
    .bind(now_iso())
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(true)
}

/// How a claimed prompt's send ended.
pub(super) enum Settled<'a> {
    Accepted(&'a AgentSent),
    /// It definitively wasn't sent, so it waits in its place again.
    Held(Option<&'a str>),
    /// It may have been sent, so it never is again.
    Unconfirmed(&'a str),
    Dropped,
}

/// Records a claimed prompt's outcome. False when it was no longer claimed.
pub(super) async fn settle_held(
    db: &Database,
    process_id: &str,
    message_id: &str,
    outcome: Settled<'_>,
) -> AppResult<bool> {
    let (held, submission, error) = match &outcome {
        Settled::Accepted(sent) => (
            None,
            Some((
                "accepted",
                Some(serde_json::to_string(sent).map_err(AppError::internal)?),
            )),
            None,
        ),
        Settled::Held(error) => (Some("held"), None, *error),
        Settled::Unconfirmed(error) => {
            (Some("unconfirmed"), Some(("uncertain", None)), Some(*error))
        }
        Settled::Dropped => (None, None, None),
    };
    let mut tx = db.begin().await?;
    let settled = match held {
        Some(state) => sqlx::query(
            "update integrated_held_prompts set state = ?, error = ?
             where process_id = ? and message_id = ? and state = 'unconfirmed'",
        )
        .bind(state)
        .bind(error),
        None => sqlx::query(
            "delete from integrated_held_prompts
             where process_id = ? and message_id = ? and state = 'unconfirmed'",
        ),
    }
    .bind(process_id)
    .bind(message_id)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    if settled == 0 {
        return Ok(false);
    }
    match submission {
        Some((state, result)) => sqlx::query(
            "update integrated_submissions set state = ?, result = ?, error = ?
             where process_id = ? and message_id = ?",
        )
        .bind(state)
        .bind(result)
        .bind(error),
        None => sqlx::query(
            "delete from integrated_submissions where process_id = ? and message_id = ?",
        ),
    }
    .bind(process_id)
    .bind(message_id)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(true)
}

/// Shows prompts that were being sent when Patterm stopped as unconfirmed.
pub(in crate::agents) async fn expose_interrupted(db: &Database) -> AppResult<()> {
    sqlx::query(
        "update integrated_held_prompts
         set error = 'Patterm stopped while sending this, so it may not have arrived.'
         where state = 'unconfirmed' and error is null",
    )
    .execute(db.write())
    .await?;
    Ok(())
}

pub(super) fn conflict(message: impl Into<String>) -> AppError {
    AppError::http(StatusCode::CONFLICT, message.into())
}
