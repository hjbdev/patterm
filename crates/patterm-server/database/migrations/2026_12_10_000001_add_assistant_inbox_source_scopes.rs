use laravel::db::AnyTransaction;

/// An item's full set of source scopes. `source_scope` remains the primary
/// scope for the pending dedupe and older rows; new rows carry every project
/// an item draws from, so a timer or digest that watched several projects is
/// withheld when any one of them leaves the bot's purview.
pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.query("alter table assistant_inbox add column source_scopes text")
        .statement()
        .await?;
    Ok(())
}
