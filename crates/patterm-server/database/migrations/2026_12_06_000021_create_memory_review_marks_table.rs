use laravel::db::AnyTransaction;

/// The last message the nightly memory review read in each conversation, so
/// the next review starts after it.
pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.query(
        "create table memory_review_marks (
            conversation_id text primary key,
            seq integer not null,
            reviewed_at text not null
        ) strict",
    )
    .statement()
    .await?;
    Ok(())
}
