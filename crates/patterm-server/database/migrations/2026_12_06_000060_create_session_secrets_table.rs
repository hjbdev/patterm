use laravel::db::AnyTransaction;

/// Agent secrets, per session. `ciphertext` is sealed by the vault with the
/// row's ID as additional data, so IDs never change; it is null while the
/// request waits for the owner. `allowed_hosts` and `uses` are JSON arrays,
/// `injection` the proxy's JSON placement. `expires_at` is null until the
/// value is entered. The TypeScript server's final shape (000058 and 064),
/// which the M8 importer copies unchanged.
pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.query(
        "create table session_secrets (
            id text primary key,
            project_id text not null references projects(id) on delete cascade,
            session_id text not null references sessions(id) on delete cascade,
            name text not null,
            kind text not null check (kind in ('api_key', 'login')),
            purpose text not null default '',
            status text not null check (status in ('requested', 'ready')),
            allowed_hosts text not null default '[]',
            uses text not null default '[]',
            injection text,
            ciphertext blob,
            created_at text not null,
            updated_at text not null,
            expires_at text,
            unique (session_id, name)
        ) strict",
    )
    .statement()
    .await?;
    tx.query("create index session_secrets_project_idx on session_secrets (project_id, status)")
        .statement()
        .await?;
    Ok(())
}
