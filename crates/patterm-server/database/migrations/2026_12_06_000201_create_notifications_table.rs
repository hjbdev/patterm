use laravel::db::AnyTransaction;

/// Notifications: what needs the user, from agents, terminals and Patterm
/// itself. Columns and checks are the TypeScript schema's, with
/// `held` (a snoozed project's notification, kept from toasts and push)
/// folded in. `dedupe_key` folds repeats of one episode into one record;
/// `audience` is `parent` for a child agent's records. Web Push
/// subscriptions arrive with push (M5).
pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.query(
        "create table notifications (
            id text primary key,
            project_id text references projects(id) on delete cascade,
            process_id text references processes(id) on delete cascade,
            session_id text references sessions(id) on delete set null,
            source text not null
              check (source in ('mcp', 'terminal', 'integrated', 'runtime', 'system')),
            kind text not null
              check (kind in ('attention', 'permission', 'turn_finished', 'bell', 'message', 'failure')),
            urgency text not null check (urgency in ('low', 'normal', 'high')),
            delivery text not null check (delivery in ('in_app', 'all')),
            audience text not null default 'user' check (audience in ('user', 'parent')),
            routed_to_process_id text,
            title text not null,
            body text not null default '',
            dedupe_key text,
            occurrences integer not null default 1,
            created_at text not null,
            updated_at text not null,
            read_at text,
            resolved_at text,
            held integer not null default 0
        ) strict",
    )
    .statement()
    .await?;
    for index in [
        "create index idx_notifications_project_open on notifications (project_id, resolved_at, created_at)",
        "create index idx_notifications_process_open on notifications (process_id, resolved_at)",
    ] {
        tx.query(index).statement().await?;
    }
    Ok(())
}
