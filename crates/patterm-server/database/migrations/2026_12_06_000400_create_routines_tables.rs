use laravel::db::AnyTransaction;

/// Routines, scheduled agent launches, and their runs, in the TypeScript
/// server's final shape (migrations 035, 036, 038, 044 and 069), so the
/// importer copies rows unchanged. A null `project_id` is a workspace
/// routine, whose runs live in the assistant's project with reach into
/// every project. A run keeps the project it ran in if its routine moves.
pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    for statement in [
        "create table routines (
            id text primary key,
            project_id text references projects(id) on delete cascade,
            name text not null,
            enabled integer not null default 1,
            days text not null,
            time text not null,
            timezone text not null,
            prompt text not null default '',
            harness text not null,
            preset text,
            model text,
            reasoning text,
            service_tier text,
            delivery text not null default 'notification',
            created_by_type text not null,
            created_by_id text,
            next_run_at text,
            created_at text not null,
            updated_at text not null,
            run_at text,
            worktree_id text references worktrees(id) on delete set null,
            created_by_remote_name text,
            created_by_remote_process_id text,
            delivery_bot_id text
        ) strict",
        "create index routines_next_run on routines (enabled, next_run_at)",
        "create table routine_runs (
            id text primary key,
            routine_id text not null references routines(id) on delete cascade,
            scheduled_for text not null,
            started_at text,
            reported_at text,
            finished_at text,
            project_id text,
            session_id text,
            process_id text,
            status text not null,
            report_status text,
            excerpt text,
            created_at text not null,
            report text
        ) strict",
        "create index routine_runs_routine on routine_runs (routine_id, scheduled_for desc)",
        "create index routine_runs_process on routine_runs (process_id)",
    ] {
        tx.query(statement).statement().await?;
    }
    Ok(())
}
