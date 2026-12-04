use laravel::db::AnyTransaction;

/// Messages between agents on paired hosts. The sending host keeps each as
/// `out` until the other host answers, so messages survive it being
/// offline; the receiving host keeps it as `in`, so a message sent again
/// after a lost answer is delivered once. The TypeScript server's
/// `2026_10_06_000043_add_peer_messages`, made STRICT.
pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.query(
        "create table peer_messages (
            id text not null,
            direction text not null check (direction in ('out', 'in')),
            host_id text not null,
            project_id text references projects(id) on delete set null,
            from_process_id text not null,
            to_process_id text not null,
            body text not null,
            status text not null check (status in ('queued', 'delivered', 'uncertain', 'bounced')),
            error text,
            attempts integer not null default 0,
            created_at text not null,
            updated_at text not null,
            primary key (id, direction)
        ) strict",
    )
    .statement()
    .await?;
    tx.query(
        "create index peer_messages_queue_idx on peer_messages(host_id, created_at)
         where direction = 'out' and status = 'queued'",
    )
    .statement()
    .await?;
    Ok(())
}
