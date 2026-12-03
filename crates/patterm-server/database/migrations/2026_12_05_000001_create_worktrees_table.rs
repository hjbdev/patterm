use laravel::db::AnyTransaction;

/// Git worktrees a project works in, created by Patterm or linked. Patterm
/// only keeps the record: abandoning one deletes the row, never the
/// directory or branch. `created_by` is the creating actor's ID, or its kind
/// when it has none. A process started in a worktree keeps its ID until the
/// worktree goes. Each write counts in the project's `context_revision`.
pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    for statement in [
        "create table worktrees (
            id text primary key,
            project_id text not null references projects(id) on delete cascade,
            repo_path text not null,
            worktree_path text not null,
            branch text,
            created_by text not null,
            created_at text not null
        ) strict",
        "create index worktrees_project on worktrees (project_id, created_at)",
        "alter table processes add column worktree_id text references worktrees(id) on delete set null",
        "create trigger context_revision_worktrees_insert after insert on worktrees begin
           update projects set context_revision = context_revision + 1 where id = new.project_id;
         end",
        "create trigger context_revision_worktrees_update after update on worktrees begin
           update projects set context_revision = context_revision + 1 where id = new.project_id;
         end",
        "create trigger context_revision_worktrees_delete after delete on worktrees begin
           update projects set context_revision = context_revision + 1 where id = old.project_id;
         end",
    ] {
        tx.query(statement).statement().await?;
    }
    Ok(())
}
