use laravel::db::AnyTransaction;

/// A local project and a project on a paired host are the same work. Both
/// hosts keep the link; a project links to at most one project per host.
/// The TypeScript server's `2026_10_06_000042_add_project_links`, made
/// STRICT.
pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.query(
        "create table project_links (
            host_id text not null,
            project_id text not null references projects(id) on delete cascade,
            remote_project_id text not null,
            remote_project_name text not null,
            created_at text not null,
            primary key (host_id, project_id),
            unique (host_id, remote_project_id)
        ) strict",
    )
    .statement()
    .await?;
    Ok(())
}
