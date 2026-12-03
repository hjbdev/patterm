use laravel::db::AnyTransaction;

/// The agent CLIs the last discovery found, one row per harness. Columns
/// are the TypeScript schema's; each scan updates its harness's row and keeps
/// `discovered_at`. The importer doesn't copy these rows: discovery runs
/// again on the same host.
pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.query(
        "create table harness_installations (
            id text primary key,
            harness text not null unique,
            executable_path text not null,
            version text,
            status text not null check (status in ('available', 'missing', 'broken')),
            discovered_at text not null,
            last_checked_at text not null
        ) strict",
    )
    .statement()
    .await?;
    Ok(())
}
