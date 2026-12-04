use laravel::db::AnyTransaction;

/// Incoming work held for a bot while Focus mode is on, and the digests its
/// relay claims and delivers. Columns, checks and indexes are the TypeScript
/// `assistant_inbox` table's (000031 + 000060 + 000069), with `source_scope`
/// part of the pending dedupe so revoked and allowed sources never fold
/// together.
pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.query(
        "create table assistant_inbox (
            seq integer primary key autoincrement,
            id text not null unique,
            bot_id text not null default 'assistant',
            kind text not null
              check (kind in ('notification', 'agent_message', 'report', 'timer', 'agent_notice')),
            source_process_id text,
            source_scope text,
            title text not null default '',
            body text not null,
            dedupe_key text,
            occurrences integer not null default 1,
            created_at text not null,
            updated_at text not null,
            digest_id text,
            dispatch_started_at text,
            delivered_at text,
            delivery text check (delivery in ('delivered', 'uncertain'))
        ) strict",
    )
    .statement()
    .await?;
    for index in [
        "create unique index idx_assistant_inbox_pending_dedupe
           on assistant_inbox (bot_id, source_scope, dedupe_key)
           where dedupe_key is not null and digest_id is null",
        "create index idx_assistant_inbox_digest on assistant_inbox (digest_id, seq)",
        "create index idx_assistant_inbox_pending on assistant_inbox (bot_id, delivered_at, seq)",
    ] {
        tx.query(index).statement().await?;
    }
    Ok(())
}
