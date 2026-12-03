use laravel::db::AnyTransaction;

/// Agent sessions: who an agent is and where it works. `mcp_identity` is the
/// secret its MCP helper presents; an exited session's identity no longer
/// resolves. `worktree_id` has no foreign key, as in the TypeScript server:
/// abandoning a worktree nulls it. `title` is the shown name: the user's
/// rename, else the agent's own title, else the harness's last one.
/// Runtime and resume columns arrive with the harness drivers (M4).
/// Deleting a session unlinks its timeline events.
pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.query(
        "create table sessions (
            id text primary key,
            project_id text not null references projects(id) on delete cascade,
            process_id text,
            harness text,
            session_role text not null,
            bot_id text,
            cwd text,
            worktree_id text,
            mcp_identity text,
            display_name text,
            auto_title text,
            last_title text,
            title text generated always as (coalesce(display_name, auto_title, last_title)) virtual,
            started_at text not null,
            exited_at text,
            exit_code integer
        ) strict",
    )
    .statement()
    .await?;
    for index in [
        "create unique index sessions_mcp_identity_unique on sessions (mcp_identity)
         where mcp_identity is not null",
        "create index sessions_process_id on sessions (process_id)",
        "create index sessions_project_started on sessions (project_id, started_at)",
        "create index sessions_bot_id on sessions (bot_id, started_at)",
        // What a foreign key from `timeline_events` would have done.
        "create trigger sessions_timeline_unlink after delete on sessions
         begin
           update timeline_events set session_id = null where session_id = old.id;
         end",
    ] {
        tx.query(index).statement().await?;
    }
    Ok(())
}
