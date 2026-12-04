use laravel::db::AnyTransaction;

/// Saved html_render templates, shared by the workspace. Each version is
/// written once and never changed, so a figure that names one draws the
/// same page for good. Columns match the TypeScript table so imported rows
/// carry over.
pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.query(
        "create table figure_templates (
            name text not null,
            version integer not null,
            description text not null default '',
            html text not null,
            schema_json text not null,
            example_json text not null,
            sha256 text not null,
            published_by_role text not null,
            published_by_name text,
            published_by_session_id text,
            published_at text not null,
            primary key (name, version)
        ) strict",
    )
    .statement()
    .await?;
    Ok(())
}
