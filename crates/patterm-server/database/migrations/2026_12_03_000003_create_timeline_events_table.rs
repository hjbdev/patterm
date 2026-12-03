use laravel::db::AnyTransaction;

/// What happened, to what, and who did it. `session_id` and `process_id`
/// become null when their row is deleted. SQLite can't declare a foreign key
/// to a table that doesn't exist yet, so the migrations that create
/// `sessions` and `processes` add triggers that do it.
pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.query(
        "create table timeline_events (
            id text primary key,
            event_type text not null,
            project_id text references projects(id) on delete cascade,
            session_id text,
            process_id text,
            actor_type text not null,
            actor_id text,
            metadata text not null default '{}',
            created_at text not null
        ) strict",
    )
    .statement()
    .await?;
    Ok(())
}
