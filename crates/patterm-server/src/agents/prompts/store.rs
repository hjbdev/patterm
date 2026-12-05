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
    pub(super) seq: i64,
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
        "select seq, message_id, payload, payload_hash, turn_kind, error, state, created_at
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

pub(super) async fn claim_held(
    db: &Database,
    process_id: &str,
    row: &Held,
    hash: &str,
) -> AppResult<()> {
    sqlx::query("delete from integrated_held_prompts where process_id = ? and message_id = ?")
        .bind(process_id)
        .bind(&row.message_id)
        .execute(db.write())
        .await?;
    record(
        db,
        process_id,
        &row.message_id,
        hash,
        "uncertain",
        None,
        None,
    )
    .await
}

/// Puts a claimed prompt back in its place: held when it definitively
/// wasn't sent, unconfirmed when it may have been.
pub(super) async fn release_held(
    db: &Database,
    process_id: &str,
    row: &Held,
    hash: &str,
    error: Option<&str>,
    state: &str,
) -> AppResult<()> {
    if state == "held" {
        remove_submission(db, process_id, &row.message_id).await?;
    } else {
        record(
            db,
            process_id,
            &row.message_id,
            hash,
            "uncertain",
            None,
            error,
        )
        .await?;
    }
    sqlx::query(
        "insert into integrated_held_prompts
           (seq, process_id, message_id, payload, payload_hash, turn_kind, error, state, created_at)
         values (?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(row.seq)
    .bind(process_id)
    .bind(&row.message_id)
    .bind(&row.payload)
    .bind(row.payload_hash.as_deref())
    .bind(&row.turn_kind)
    .bind(error)
    .bind(state)
    .bind(&row.created_at)
    .execute(db.write())
    .await?;
    Ok(())
}

pub(super) fn conflict(message: impl Into<String>) -> AppError {
    AppError::http(StatusCode::CONFLICT, message.into())
}
