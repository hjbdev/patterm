use laravel::db::AnyTransaction;

/// Worktrees a session works in besides its own working directory
/// (`sessions.worktree_id`). Abandoning a worktree or deleting a session
/// removes its links. Each write counts in the session's project's
/// `context_revision`.
pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    for statement in [
        "create table session_worktrees (
            session_id text not null references sessions(id) on delete cascade,
            worktree_id text not null references worktrees(id) on delete cascade,
            created_at text not null,
            primary key (session_id, worktree_id)
        ) strict",
        "create index session_worktrees_worktree on session_worktrees (worktree_id)",
        "create trigger context_revision_session_worktrees_insert after insert on session_worktrees begin
           update projects set context_revision = context_revision + 1
           where id = (select project_id from sessions where id = new.session_id);
         end",
        "create trigger context_revision_session_worktrees_update after update on session_worktrees begin
           update projects set context_revision = context_revision + 1
           where id = (select project_id from sessions where id = new.session_id);
         end",
        "create trigger context_revision_session_worktrees_delete after delete on session_worktrees begin
           update projects set context_revision = context_revision + 1
           where id = (select project_id from sessions where id = old.session_id);
         end",
    ] {
        tx.query(statement).statement().await?;
    }
    Ok(())
}
