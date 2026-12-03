//! Process IDs, `process_<n>`, which are never handed out twice.

use laravel::db;

use crate::database::APP;

/// The highest process number ever handed out, kept in `settings` once the
/// processes that held it are deleted.
pub const ID_HIGH_WATER_KEY: &str = "processes.id_high_water";

/// Records the highest process number in use, so deleting processes, such as
/// with their project, never frees a number. Call it in the deleting
/// transaction, before the delete.
pub async fn record_id_high_water() -> laravel::Result<()> {
    let connection = db::connection(APP)?;
    // Before M2's `processes` table, no number has been handed out. M2 drops
    // this check with the migration that creates it.
    let processes: Option<i64> = connection
        .query("select 1 from sqlite_master where type = 'table' and name = 'processes'")
        .scalar()
        .await?;
    if processes.is_none() {
        return Ok(());
    }
    connection
        .query(
            "insert into settings (key, value, updated_at)
             values (?, (select cast(max(
                 coalesce((select max(cast(substr(id, 9) as integer)) from processes
                     where id glob 'process_[0-9]*' and substr(id, 9) not glob '*[^0-9]*'), 0),
                 coalesce((select cast(value as integer) from settings where key = ?), 0)
             ) as text)), ?)
             on conflict(key) do update set value = excluded.value, updated_at = excluded.updated_at",
        )
        .bind(ID_HIGH_WATER_KEY)
        .bind(ID_HIGH_WATER_KEY)
        .bind(crate::time::now_iso())
        .statement()
        .await?;
    Ok(())
}
