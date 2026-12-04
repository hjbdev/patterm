use laravel::db::AnyTransaction;

/// Project scratchpads, and the sessions they're attached to. Revisions
/// guard edits. Each write counts in the project's `context_revision`.
pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    for statement in [
        "create table scratchpads (
            id text primary key,
            project_id text not null references projects(id) on delete cascade,
            title text not null,
            body text not null default '',
            status text not null default 'active' check (status in ('active', 'archived')),
            revision integer not null default 1,
            created_at text not null,
            updated_at text not null,
            created_by_actor text not null
        ) strict",
        "create index scratchpads_project_status on scratchpads (project_id, status, updated_at)",
        "create table session_scratchpads (
            session_id text not null references sessions(id) on delete cascade,
            scratchpad_id text not null references scratchpads(id) on delete cascade,
            primary key (session_id, scratchpad_id)
        ) strict",
    ] {
        tx.query(statement).statement().await?;
    }
    for statement in revision_triggers!(scratchpads, "new.project_id", "old.project_id")
        .into_iter()
        .chain(revision_triggers!(
            session_scratchpads,
            "(select project_id from sessions where id = new.session_id)",
            "(select project_id from sessions where id = old.session_id)"
        ))
    {
        tx.query(statement).statement().await?;
    }
    Ok(())
}
