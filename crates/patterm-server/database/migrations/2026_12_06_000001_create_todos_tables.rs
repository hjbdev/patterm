use laravel::db::AnyTransaction;

/// Project todos: their blockers, who they're assigned to (the owner,
/// `user`, or an agent's session), and the expiring lease an actor holds
/// while working on one. Revisions guard edits. Each write counts in the
/// project's `context_revision`.
pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    for statement in [
        "create table todos (
            id text primary key,
            project_id text not null references projects(id) on delete cascade,
            title text not null,
            notes text not null default '',
            status text not null default 'open'
              check (status in ('backlog', 'open', 'in_progress', 'completed')),
            priority text not null default 'medium' check (priority in ('low', 'medium', 'high')),
            revision integer not null default 1,
            created_at text not null,
            updated_at text not null,
            completed_at text,
            created_by_actor text not null
        ) strict",
        "create index todos_project_status on todos (project_id, status, updated_at)",
        "create table todo_dependencies (
            todo_id text not null references todos(id) on delete cascade,
            blocker_id text not null references todos(id) on delete cascade,
            primary key (todo_id, blocker_id),
            check (todo_id != blocker_id)
        ) strict",
        "create index todo_dependencies_blocker on todo_dependencies (blocker_id)",
        "create table todo_assignments (
            todo_id text not null references todos(id) on delete cascade,
            assignee_id text not null,
            session_id text references sessions(id) on delete cascade,
            primary key (todo_id, assignee_id),
            check ((assignee_id = 'user' and session_id is null)
              or (session_id is not null and assignee_id = session_id))
        ) strict",
        "create index todo_assignments_session on todo_assignments (session_id)",
        "create table todo_leases (
            todo_id text primary key references todos(id) on delete cascade,
            holder_actor text not null,
            holder_session_id text references sessions(id) on delete cascade,
            token text not null,
            expires_at integer not null
        ) strict",
        "create index todo_leases_session on todo_leases (holder_session_id)",
    ] {
        tx.query(statement).statement().await?;
    }
    for statement in revision_triggers!(todos, "new.project_id", "old.project_id")
        .into_iter()
        .chain(revision_triggers!(
            todo_dependencies,
            "(select project_id from todos where id = new.todo_id)",
            "(select project_id from todos where id = old.todo_id)"
        ))
        .chain(revision_triggers!(
            todo_assignments,
            "(select project_id from todos where id = new.todo_id)",
            "(select project_id from todos where id = old.todo_id)"
        ))
        .chain(revision_triggers!(
            todo_leases,
            "(select project_id from todos where id = new.todo_id)",
            "(select project_id from todos where id = old.todo_id)"
        ))
    {
        tx.query(statement).statement().await?;
    }
    Ok(())
}
