use laravel::db::AnyTransaction;

/// Shells, commands and (from M4) agents. `argv` is the command as run, a
/// JSON array; `pty_process_id` is the live terminal's ID in its host, null
/// once no host holds it. Later milestones add their own columns.
/// Deleting a process unlinks its timeline events.
pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.query(
        "create table processes (
            id text primary key,
            project_id text not null references projects(id) on delete cascade,
            parent_process_id text,
            kind text not null,
            name text not null,
            status text not null,
            activity text not null default 'idle',
            cwd text,
            argv text not null default '[]',
            pty_process_id text,
            auto_restart integer not null default 0,
            exited_at text,
            exit_code integer,
            created_at text not null,
            updated_at text not null
        ) strict",
    )
    .statement()
    .await?;
    for index in [
        "create index processes_project on processes (project_id, status)",
        "create index processes_parent on processes (parent_process_id)",
        "create index processes_pty on processes (pty_process_id)",
        // What a foreign key from `timeline_events` would have done.
        "create trigger processes_timeline_unlink after delete on processes
         begin
           update timeline_events set process_id = null where process_id = old.id;
         end",
    ] {
        tx.query(index).statement().await?;
    }
    Ok(())
}
