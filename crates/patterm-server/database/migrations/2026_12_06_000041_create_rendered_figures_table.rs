use laravel::db::AnyTransaction;

/// Validated html_render pages by the SHA-256 of their stored JSON, so a
/// reply that keeps only `{ id, sha256 }`, such as a code-mode `execute`
/// call's, still draws. Columns match the TypeScript table.
pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.query(
        "create table rendered_figures (
            sha256 text primary key,
            payload_json text not null,
            created_at text not null
        ) strict",
    )
    .statement()
    .await?;
    Ok(())
}
