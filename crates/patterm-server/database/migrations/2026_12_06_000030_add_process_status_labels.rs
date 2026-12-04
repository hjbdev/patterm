use laravel::db::AnyTransaction;

/// The status label pinned on an agent, such as "Waiting for review": the
/// label's ID in the `status_labels.v1` setting, when it was pinned, and
/// who pinned it (`agent` or `user`). The TypeScript server keeps them on
/// `processes`, so they do here too.
pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    for column in [
        "alter table processes add column status_label_id text",
        "alter table processes add column status_label_set_at text",
        "alter table processes add column status_label_set_by text",
    ] {
        tx.query(column).statement().await?;
    }
    Ok(())
}
