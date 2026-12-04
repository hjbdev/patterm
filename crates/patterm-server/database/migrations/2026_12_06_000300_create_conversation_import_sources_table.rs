use laravel::db::AnyTransaction;

/// Where each agent CLI keeps its transcripts, and whether Patterm imports
/// and watches them. history.db's batches, files and watermarks name a
/// source by `id`.
pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.query(
        "create table conversation_import_sources (
            id text primary key,
            provider text not null,
            source_kind text not null,
            path text not null,
            enabled integer not null default 0,
            watch_enabled integer not null default 0,
            created_at text not null,
            updated_at text not null,
            unique (provider, path)
        ) strict",
    )
    .statement()
    .await?;
    Ok(())
}
