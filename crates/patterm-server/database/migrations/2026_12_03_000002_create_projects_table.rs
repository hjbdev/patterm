use laravel::db::AnyTransaction;

/// Projects. `kind` is `workspace` or `personal` for the owner's projects;
/// the assistant and bots keep hidden ones. Tables that hold a project's
/// records count their writes in `context_revision` with triggers (see
/// CONVENTIONS).
pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.query(
        "create table projects (
            id text primary key,
            name text not null,
            path text not null,
            kind text not null default 'workspace',
            logo text,
            context_revision integer not null default 0,
            created_at text not null,
            updated_at text not null
        ) strict",
    )
    .statement()
    .await?;
    Ok(())
}
