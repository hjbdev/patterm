use laravel::db::AnyTransaction;

/// Keyword search over app records: sessions and timeline events. It is
/// derived, so it isn't copied from the TypeScript server; the server
/// rebuilds it when `search.app_artifacts_fts.version` isn't set.
/// `app_artifacts_fts_rows` finds an owner's index rows without a scan.
pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    for statement in [
        "create virtual table app_artifacts_fts using fts5(
            kind, owner_id, project_id unindexed, title, body,
            tokenize = 'porter unicode61'
        )",
        "create table app_artifacts_fts_rows (
            kind text not null,
            owner_id text not null,
            fts_rowid integer not null,
            primary key (kind, owner_id, fts_rowid)
        ) strict",
        "create index idx_app_artifacts_fts_rows_owner on app_artifacts_fts_rows (owner_id)",
    ] {
        tx.query(statement).statement().await?;
    }
    Ok(())
}
