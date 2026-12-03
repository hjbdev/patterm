use laravel::db::AnyTransaction;

/// Owner settings, one JSON value per key, such as `ui.appearance.v1`.
pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.query(
        "create table settings (
            key text primary key,
            value text not null,
            updated_at text not null
        ) strict",
    )
    .statement()
    .await?;
    Ok(())
}
