use laravel::db::AnyTransaction;

/// An agent's latest automatic recap: its text and one-line status, when
/// and by which provider and model it was made, and how much of the
/// conversation it covers (`complete`, `partial` or `catching_up`). The
/// TypeScript server keeps them on `processes`, so they do here too.
pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    for column in [
        "alter table processes add column auto_summary text",
        "alter table processes add column auto_summary_at text",
        "alter table processes add column auto_summary_provider text",
        "alter table processes add column auto_summary_model text",
        "alter table processes add column auto_summary_coverage text",
        "alter table processes add column auto_status text",
    ] {
        tx.query(column).statement().await?;
    }
    Ok(())
}
