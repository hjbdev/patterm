use laravel::db::AnyTransaction;

/// Pending and paused timers, so they outlive a server restart. `record` is
/// the timer as JSON, in the TypeScript server's shape. A timer's row goes
/// before its callback is sent, so a restart never sends one twice.
pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.query("create table runtime_timers (id text primary key, record text not null) strict")
        .statement()
        .await?;
    Ok(())
}
