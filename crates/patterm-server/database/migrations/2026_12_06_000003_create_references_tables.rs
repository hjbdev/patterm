use laravel::db::AnyTransaction;

/// Links to things outside Patterm, such as pull requests, issues and dev
/// server previews, one per URL in a project, shared by the todos,
/// scratchpads and sessions they're attached to. Patterm stores them and
/// never fetches them. Each write counts in the project's
/// `context_revision`.
pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    for statement in [
        "create table external_references (
            id text primary key,
            project_id text not null references projects(id) on delete cascade,
            url text not null,
            provider text not null,
            resource_type text not null,
            external_id text,
            identifier text,
            title text,
            revision integer not null default 1,
            created_at text not null,
            updated_at text not null,
            unique (project_id, url)
        ) strict",
        "create table todo_references (
            todo_id text not null references todos(id) on delete cascade,
            reference_id text not null references external_references(id) on delete cascade,
            primary key (todo_id, reference_id)
        ) strict",
        "create table scratchpad_references (
            scratchpad_id text not null references scratchpads(id) on delete cascade,
            reference_id text not null references external_references(id) on delete cascade,
            primary key (scratchpad_id, reference_id)
        ) strict",
        "create table session_references (
            session_id text not null references sessions(id) on delete cascade,
            reference_id text not null references external_references(id) on delete cascade,
            primary key (session_id, reference_id)
        ) strict",
    ] {
        tx.query(statement).statement().await?;
    }
    for statement in revision_triggers!(external_references, "new.project_id", "old.project_id")
        .into_iter()
        .chain(revision_triggers!(
            todo_references,
            "(select project_id from todos where id = new.todo_id)",
            "(select project_id from todos where id = old.todo_id)"
        ))
        .chain(revision_triggers!(
            scratchpad_references,
            "(select project_id from scratchpads where id = new.scratchpad_id)",
            "(select project_id from scratchpads where id = old.scratchpad_id)"
        ))
        .chain(revision_triggers!(
            session_references,
            "(select project_id from sessions where id = new.session_id)",
            "(select project_id from sessions where id = old.session_id)"
        ))
    {
        tx.query(statement).statement().await?;
    }
    Ok(())
}
