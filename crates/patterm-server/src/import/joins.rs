//! Logical joins across the staged app.db and history.db. Source rows may
//! already point nowhere (historical detached data); that is recorded, not
//! invented. A reference that joined before staging must still join after it.
//!
//! Each edge is one aggregate query over read-only attached databases, so the
//! audit never pulls reference rows into Rust. Identities are the owning
//! row's primary key, so equal totals cannot hide one detached and one newly
//! attached reference.

use std::path::Path;

use anyhow::{Context as _, anyhow};
use laravel::db::sqlx::sqlite::SqliteConnection;
use laravel::db::sqlx::{self, AssertSqlSafe};

use super::app;
use super::report::JoinAudit;

/// One audit row: `(source_joined, source_missing, staged_joined,
/// staged_missing, lost)`.
type Counts = (i64, i64, i64, i64, i64);

pub(super) async fn audit(
    source_app: &mut SqliteConnection,
    source_history: &Path,
    partial: &Path,
) -> anyhow::Result<Vec<JoinAudit>> {
    let staged_app = partial.join("app.db");
    let staged_history = partial.join("history.db");
    attach(source_app, "source_history", source_history, false).await?;
    attach(
        source_app,
        "staged_app",
        &staged_app,
        app::is_checkpointed(&staged_app)?,
    )
    .await?;
    attach(
        source_app,
        "staged_history",
        &staged_history,
        app::is_checkpointed(&staged_history)?,
    )
    .await?;

    let mut audits = Vec::new();

    // history.conversations.session_id -> app.sessions.id
    audits.push(
        report(
            source_app,
            "history.conversations.session_id -> app.sessions.id",
            "with
             source_refs(id) as (
                 select id from source_history.conversations where session_id is not null
             ),
             source_joined(id) as (
                 select c.id from source_history.conversations c
                 where c.session_id is not null
                   and exists (select 1 from main.sessions s where s.id = c.session_id)
             ),
             staged_refs(id) as (
                 select id from staged_history.conversations where session_id is not null
             ),
             staged_joined(id) as (
                 select c.id from staged_history.conversations c
                 where c.session_id is not null
                   and exists (select 1 from staged_app.sessions s where s.id = c.session_id)
             )",
        )
        .await?,
    );

    // app.sessions.(harness, resume_id) -> history.conversations.(provider, provider_conversation_id)
    audits.push(
        report(
            source_app,
            "app.sessions.harness + resume_id -> history.conversations.provider + provider_conversation_id",
            "with
             source_refs(id) as (
                 select id from main.sessions where resume_id is not null
             ),
             source_joined(id) as (
                 select s.id from main.sessions s
                 where s.resume_id is not null
                   and exists (
                       select 1 from source_history.conversations c
                       where c.provider_conversation_id = s.resume_id
                         and c.provider = s.harness
                   )
             ),
             staged_refs(id) as (
                 select id from staged_app.sessions where resume_id is not null
             ),
             staged_joined(id) as (
                 select s.id from staged_app.sessions s
                 where s.resume_id is not null
                   and exists (
                       select 1 from staged_history.conversations c
                       where c.provider_conversation_id = s.resume_id
                         and c.provider = s.harness
                   )
             )",
        )
        .await?,
    );

    // history.conversations.source_file_id -> history.conversation_import_files.id
    audits.push(
        report(
            source_app,
            "history.conversations.source_file_id -> history.conversation_import_files.id",
            "with
             source_refs(id) as (
                 select id from source_history.conversations where source_file_id is not null
             ),
             source_joined(id) as (
                 select c.id from source_history.conversations c
                 where c.source_file_id is not null
                   and exists (
                       select 1 from source_history.conversation_import_files f
                       where f.id = c.source_file_id
                   )
             ),
             staged_refs(id) as (
                 select id from staged_history.conversations where source_file_id is not null
             ),
             staged_joined(id) as (
                 select c.id from staged_history.conversations c
                 where c.source_file_id is not null
                   and exists (
                       select 1 from staged_history.conversation_import_files f
                       where f.id = c.source_file_id
                   )
             )",
        )
        .await?,
    );

    // history import batch/file/watermark source_id -> app.conversation_import_sources.id
    for (reference, table) in [
        (
            "history.conversation_import_batches.source_id -> app.conversation_import_sources.id",
            "conversation_import_batches",
        ),
        (
            "history.conversation_import_files.source_id -> app.conversation_import_sources.id",
            "conversation_import_files",
        ),
        (
            "history.conversation_import_watermarks.source_id -> app.conversation_import_sources.id",
            "conversation_import_watermarks",
        ),
    ] {
        audits.push(report(source_app, reference, &import_source_edge(table)).await?);
    }

    Ok(audits)
}

/// Attaches one database read-only under a fixed schema name. The name is
/// ours; only the URL is bound. A bare filename would let SQLite attach it
/// writable, so the URL explicitly asks for `mode=ro`. A checkpointed staged
/// database is also `immutable=1`, so the audit cannot create sidecars or
/// replay a WAL the importer already checkpointed; the source keeps a real
/// read-only WAL open.
async fn attach(
    connection: &mut SqliteConnection,
    schema: &str,
    path: &Path,
    immutable: bool,
) -> anyhow::Result<()> {
    let mut url = url::Url::from_file_path(path)
        .map_err(|()| anyhow!("{} is not an absolute path", path.display()))?;
    {
        let mut query = url.query_pairs_mut();
        query.append_pair("mode", "ro");
        if immutable {
            query.append_pair("immutable", "1");
        }
    }
    sqlx::query(AssertSqlSafe(format!("attach database ?1 as {schema}")))
        .bind(url.as_str())
        .execute(connection)
        .await
        .with_context(|| format!("attaching {} as {schema}", path.display()))?;
    Ok(())
}

/// Runs one edge's aggregate CTE and turns it into the report row.
async fn report(
    connection: &mut SqliteConnection,
    reference: &str,
    cte: &str,
) -> anyhow::Result<JoinAudit> {
    let (source_joined, source_missing, staged_joined, staged_missing, lost) =
        sqlx::query_as::<_, Counts>(AssertSqlSafe(format!(
            "{cte}
             select
                 (select count(*) from source_joined),
                 (select count(*) from source_refs) - (select count(*) from source_joined),
                 (select count(*) from staged_joined),
                 (select count(*) from staged_refs) - (select count(*) from staged_joined),
                 (select count(*) from (
                     select id from source_joined except select id from staged_joined
                 ))"
        )))
        .fetch_one(connection)
        .await
        .with_context(|| format!("auditing {reference}"))?;
    Ok(JoinAudit {
        reference: reference.into(),
        source_joined: count(source_joined),
        source_missing: count(source_missing),
        staged_joined: count(staged_joined),
        staged_missing: count(staged_missing),
        lost: count(lost),
    })
}

fn import_source_edge(table: &str) -> String {
    format!(
        "with
         source_refs(id) as (
             select id from source_history.{table} where source_id is not null
         ),
         source_joined(id) as (
             select r.id from source_history.{table} r
             where r.source_id is not null
               and exists (
                   select 1 from main.conversation_import_sources s where s.id = r.source_id
               )
         ),
         staged_refs(id) as (
             select id from staged_history.{table} where source_id is not null
         ),
         staged_joined(id) as (
             select r.id from staged_history.{table} r
             where r.source_id is not null
               and exists (
                   select 1 from staged_app.conversation_import_sources s
                   where s.id = r.source_id
               )
         )"
    )
}

fn count(value: i64) -> u64 {
    u64::try_from(value).unwrap_or(0)
}
