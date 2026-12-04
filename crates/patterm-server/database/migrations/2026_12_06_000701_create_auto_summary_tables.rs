use laravel::db::AnyTransaction;

/// Auto summaries' own state, with the TypeScript schema's columns.
///
/// `auto_summary_enrollments` lists the agents whose conversations are
/// recapped: those the user has written to, or asked to rebuild.
///
/// `auto_summary_memory` is one native conversation's rolling recap: how far
/// into its history prose it has read (`position`, `byte_offset`), the hashes
/// that show the history hasn't changed under it, the running memory as JSON
/// (`recap`), where it started (`beginning` or `partial`), and whether it is
/// stale, paused or rebuilding up to `rebuild_end`.
///
/// Summary token usage goes to `auto_summary_usage`, which usage owns.
pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.query(
        "create table auto_summary_enrollments (
            process_id text primary key references processes(id) on delete cascade
        ) strict",
    )
    .statement()
    .await?;
    tx.query(
        "create table auto_summary_memory (
            project_id text not null references projects(id) on delete cascade,
            provider text not null,
            native_id text not null,
            position integer not null default 0,
            byte_offset integer not null default 0,
            prefix_hash text not null default '',
            message_hash text not null default '',
            recap text not null default '{}',
            origin text not null default 'beginning',
            stale integer not null default 0,
            paused integer not null default 0,
            rebuild_end integer,
            revision integer not null default 0,
            updated_at text,
            primary key (project_id, provider, native_id)
        ) strict",
    )
    .statement()
    .await?;
    Ok(())
}
