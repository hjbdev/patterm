use laravel::db::AnyTransaction;

/// The decision trail: append-only entries with their evidence, each
/// perhaps superseding an earlier one. Entries count in the project's
/// `context_revision`.
pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    for statement in [
        "create table decisions (
            id text primary key,
            project_id text not null references projects(id) on delete cascade,
            session_id text references sessions(id) on delete set null,
            created_by_actor text not null,
            phase text not null,
            decision text not null,
            why text not null,
            evidence text not null,
            result text not null,
            supersedes_id text references decisions(id),
            created_at text not null
        ) strict",
        "create index decisions_project_session_created on decisions (project_id, session_id, created_at)",
        "create index decisions_project_created on decisions (project_id, created_at)",
    ] {
        tx.query(statement).statement().await?;
    }
    // Decisions are append-only: TypeScript gave them no delete trigger.
    for statement in revision_triggers!(decisions, "new.project_id", "old.project_id")
        .into_iter()
        .take(2)
    {
        tx.query(statement).statement().await?;
    }
    Ok(())
}
