use jiff::Timestamp;

use super::Saved;
use crate::database::Database;
use crate::error::AppResult;

/// Inserts or updates a timer only while its owner still exists. A null
/// owner, a paused timer and a stopped process are all valid; only a missing
/// process rejects the write.
pub(super) async fn persist_guarded_on<'e>(
    executor: impl sqlx::SqliteExecutor<'e>,
    saved: &Saved,
) -> AppResult<bool> {
    let owner = saved.timer.owner_process_id.as_deref();
    let record = serde_json::to_string(saved)?;
    let written = sqlx::query(
        "insert into runtime_timers (id, record)
         select ?, ? where ? is null or exists (
             select 1 from processes where id = ? or pty_process_id = ?
         )
         on conflict (id) do update set record = excluded.record",
    )
    .bind(&saved.timer.id)
    .bind(&record)
    .bind(owner)
    .bind(owner)
    .bind(owner)
    .execute(executor)
    .await?
    .rows_affected();
    Ok(written > 0)
}

/// Updates an existing timer only while its owner still exists, so an edit
/// can never recreate a deleted owner's row.
pub(super) async fn update_guarded(db: &Database, saved: &Saved) -> AppResult<bool> {
    let owner = saved.timer.owner_process_id.as_deref();
    let written = sqlx::query(
        "update runtime_timers set record = ?
         where id = ? and (? is null or exists (
             select 1 from processes where id = ? or pty_process_id = ?
         ))",
    )
    .bind(serde_json::to_string(saved)?)
    .bind(&saved.timer.id)
    .bind(owner)
    .bind(owner)
    .bind(owner)
    .execute(db.write())
    .await?
    .rows_affected();
    Ok(written > 0)
}

pub(super) async fn forget(db: &Database, timer_id: &str) -> AppResult<()> {
    sqlx::query("delete from runtime_timers where id = ?")
        .bind(timer_id)
        .execute(db.write())
        .await?;
    Ok(())
}


pub(super) fn now_ms() -> i64 {
    Timestamp::now().as_millisecond()
}

pub(super) fn unix_ms(iso: &str) -> Option<i64> {
    iso.parse::<Timestamp>().ok().map(|at| at.as_millisecond())
}

pub(super) fn iso_ms(ms: i64) -> String {
    Timestamp::from_millisecond(ms).map_or_else(|_| crate::time::now_iso(), crate::time::iso)
}
