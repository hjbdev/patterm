use laravel::db::AnyTransaction;

/// Shared memory: one store of notes every local agent reads and adds to.
/// A note's `revision` is the store revision that last changed it, and a
/// replaced note names its replacement. `project_id` is a label that guides
/// retrieval, not a scope, so it has no foreign key: a note outlives its
/// project. Columns match the TypeScript table so imported rows carry over.
pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    for statement in [
        "create table assistant_memory (
            id text primary key,
            text text not null,
            importance text not null check (importance in ('low', 'medium', 'high')),
            project_id text,
            fact_at text not null,
            recorded_at text not null,
            revision integer not null,
            status text not null check (status in ('active', 'replaced', 'forgotten')),
            replaced_by text references assistant_memory(id),
            bot_id text,
            author_role text not null default 'assistant',
            author_name text,
            author_session_id text,
            author_harness text,
            evidence text
        ) strict",
        "create index idx_assistant_memory_status on assistant_memory (status, revision)",
    ] {
        tx.query(statement).statement().await?;
    }
    Ok(())
}
