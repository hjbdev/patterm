//! What Integrated agents need on their session and process rows: how a
//! session launched and resumes, and what its agent is doing now. Column
//! names and meanings are the TypeScript schema's.

use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    for statement in [
        // The harness's own conversation ID, and whether it can resume.
        "alter table sessions add column resume_id text",
        "alter table sessions add column resume_status text not null default 'unknown'",
        "alter table sessions add column resumed_from_session_id text
           references sessions(id) on delete set null",
        "alter table sessions add column interface_mode text not null default 'integrated'
           check (interface_mode in ('tui', 'integrated'))",
        // Launch choices; null keeps the CLI's own configuration.
        "alter table sessions add column model text",
        "alter table sessions add column reasoning text",
        "alter table sessions add column service_tier text",
        "alter table sessions add column title_set_by_user integer not null default 0",
        "alter table sessions add column last_summary text",
        "alter table sessions add column created_by_actor text",
        // JSON: host kind, socket, pid, config path, hibernation.
        "alter table sessions add column runtime_state text",
        "create index sessions_resume_id on sessions (harness, resume_id)
           where resume_id is not null",
        // The pending question or permission, summarised.
        "alter table processes add column asking text",
        "alter table processes add column turn_started_at text",
        "alter table processes add column background_tasks integer not null default 0",
        "alter table processes add column close_requested_at text",
        "alter table processes add column close_request_summary text",
        "alter table processes add column goal_status text",
        "alter table processes add column cache_compaction text",
        "alter table processes add column cache_idle_since text",
        "alter table processes add column cache_compaction_notice text",
    ] {
        tx.query(statement).statement().await?;
    }
    Ok(())
}
