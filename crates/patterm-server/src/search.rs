//! Keyword search over app records: an FTS5 index (`app_artifacts_fts`) of
//! sessions and timeline events, kept current as they're written and
//! rebuilt when its version setting is missing, as after a fresh install
//! or an import.
//!
//! Conversation-history results from `history.db` join each search, as the
//! TypeScript server's did ([`history_results`]).
//!
//! Sessions are indexed on their harness, role, working directory and last
//! title. `last_summary`, `resume_id` and `resume_status` join the index
//! when M4 adds them to `sessions` (`session_artifacts` marks where).

use std::collections::BTreeMap;

use laravel::db;
use patterm_protocol::search::{SearchResponse, SearchResult, SearchTarget};
use serde_json::Value;

use crate::database::{APP, APP_READ};
use crate::history::HistoryService;
use patterm_history::ArtifactSearch;

const VERSION_KEY: &str = "search.app_artifacts_fts.version";
const VERSION: &str = "1";
pub const DEFAULT_LIMIT: i64 = 25;
pub const MAX_LIMIT: i64 = 100;

/// One search. `project_id` limits results to a project; `kinds` to kinds
/// such as `session` and `timeline`.
#[derive(Clone, Debug, Default)]
pub struct Search {
    pub query: String,
    pub project_id: Option<String>,
    pub kinds: Vec<String>,
    pub limit: i64,
}

/// A row to index.
struct Artifact {
    kind: &'static str,
    owner_id: String,
    project_id: Option<String>,
    title: String,
    body: String,
}

#[derive(db::FromRow)]
struct Row {
    kind: String,
    owner_id: String,
    project_id: Option<String>,
    title: String,
    preview: Option<String>,
    score: f64,
}

/// Ranked matches from the index, best first, with their targets.
pub async fn search(search: Search) -> laravel::Result<SearchResponse> {
    let fts = fts_query(&search.query);
    if fts.is_empty() {
        return Ok(SearchResponse {
            query: search.query,
            results: Vec::new(),
            groups: BTreeMap::new(),
        });
    }
    let kinds = (!search.kinds.is_empty())
        .then(|| serde_json::to_string(&search.kinds))
        .transpose()?;
    let rows = db::connection(APP_READ)?
        .query(
            "select kind, owner_id, project_id, coalesce(title, '') as title,
                    snippet(app_artifacts_fts, 4, '[', ']', '...', 24) as preview,
                    bm25(app_artifacts_fts) as score
             from app_artifacts_fts
             where app_artifacts_fts match ?
               and (? is null or project_id = ?)
               and (? is null or kind in (select value from json_each(?)))
             order by score asc
             limit ?",
        )
        .bind(&fts)
        .bind(search.project_id.as_deref())
        .bind(search.project_id.as_deref())
        .bind(kinds.as_deref())
        .bind(kinds.as_deref())
        .bind(search.limit)
        .select_as::<Row>()
        .await?;
    let mut rows: Vec<(Row, Option<String>)> = rows.into_iter().map(|row| (row, None)).collect();
    rows.extend(history_results(&search).await);
    rows.sort_by(|(a, _), (b, _)| a.score.total_cmp(&b.score));
    rows.truncate(usize::try_from(search.limit).unwrap_or(0));

    let mut results = Vec::with_capacity(rows.len());
    for (row, conversation_id) in rows {
        let target = target(&row, conversation_id).await?;
        results.push(SearchResult {
            kind: row.kind,
            owner_id: row.owner_id,
            project_id: row.project_id,
            title: row.title,
            preview: row.preview.unwrap_or_default(),
            score: row.score,
            target,
        });
    }
    let mut groups: BTreeMap<String, Vec<SearchResult>> = BTreeMap::new();
    for result in &results {
        groups
            .entry(result.kind.clone())
            .or_default()
            .push(result.clone());
    }
    Ok(SearchResponse {
        query: search.query,
        results,
        groups,
    })
}

/// Conversation and message matches from `history.db`, with their
/// conversation IDs. Search still answers from app records when history is
/// closed or its search fails.
async fn history_results(search: &Search) -> Vec<(Row, Option<String>)> {
    let Ok(history) = laravel::resolve::<HistoryService>()
        .await
        .and_then(|service| service.get())
    else {
        return Vec::new();
    };
    let found = history
        .history
        .reader()
        .search_artifacts(&ArtifactSearch {
            query: search.query.clone(),
            project_id: search.project_id.clone(),
            kinds: (!search.kinds.is_empty()).then(|| search.kinds.clone()),
            limit: search.limit,
        })
        .await;
    match found {
        Ok(hits) => hits
            .into_iter()
            .map(|hit| {
                (
                    Row {
                        kind: hit.kind,
                        owner_id: hit.owner_id,
                        project_id: hit.project_id,
                        title: hit.title,
                        preview: Some(hit.preview),
                        score: hit.score,
                    },
                    hit.conversation_id,
                )
            })
            .collect(),
        Err(error) => {
            tracing::warn!(%error, "history search failed");
            Vec::new()
        }
    }
}

async fn target(row: &Row, conversation_id: Option<String>) -> laravel::Result<SearchTarget> {
    let base = |tab: Option<&str>| SearchTarget {
        project_id: row.project_id.clone(),
        tab: tab.map(str::to_owned),
        terminal_process_id: None,
        conversation_id: None,
        conversation_message_id: None,
    };
    Ok(match row.kind.as_str() {
        "timeline" => base(Some("timeline")),
        "session" => {
            let process_id: Option<String> = db::connection(APP_READ)?
                .query("select process_id from sessions where id = ?")
                .bind(&row.owner_id)
                .scalar::<Option<String>>()
                .await?
                .flatten();
            SearchTarget {
                terminal_process_id: process_id,
                ..base(Some("agents"))
            }
        }
        "conversation" => SearchTarget {
            conversation_id: Some(Some(row.owner_id.clone())),
            conversation_message_id: Some(None),
            ..base(Some("history"))
        },
        "conversation_message" => SearchTarget {
            conversation_id: Some(conversation_id),
            conversation_message_id: Some(Some(row.owner_id.clone())),
            ..base(Some("history"))
        },
        _ => base(None),
    })
}

/// Each word of the query as a quoted FTS5 phrase, so punctuation can't
/// form FTS syntax.
fn fts_query(query: &str) -> String {
    let mut terms = Vec::new();
    let mut term = String::new();
    for c in query.chars() {
        if c.is_alphanumeric() || "_./#@:-".contains(c) {
            term.push(c);
        } else if !term.is_empty() {
            terms.push(std::mem::take(&mut term));
        }
    }
    if !term.is_empty() {
        terms.push(term);
    }
    terms
        .iter()
        .map(|term| format!("\"{}\"", term.replace('"', "\"\"")))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Rebuilds the index unless its version is current. Returns whether it
/// rebuilt. Run once at startup, after migrations.
pub async fn ensure_index() -> laravel::Result<bool> {
    let version: Option<String> = db::connection(APP_READ)?
        .query("select value from settings where key = ?")
        .bind(VERSION_KEY)
        .scalar()
        .await?;
    if version.as_deref() == Some(VERSION) {
        return Ok(false);
    }
    rebuild_index().await?;
    Ok(true)
}

/// Drops a removed project's rows, which don't cascade with it.
pub async fn forget_project(project_id: &str) -> laravel::Result<()> {
    let connection = db::connection(APP)?;
    connection
        .query(
            "delete from app_artifacts_fts_rows where fts_rowid in
               (select rowid from app_artifacts_fts where project_id = ?)",
        )
        .bind(project_id)
        .statement()
        .await?;
    connection
        .query("delete from app_artifacts_fts where project_id = ?")
        .bind(project_id)
        .statement()
        .await?;
    Ok(())
}

/// [`rebuild_index`] in transactions of at most `batch` artifacts, for the
/// M8 importer's private staging database, which nothing else reads or
/// writes meanwhile. The version is written last, so an interrupted rebuild
/// runs again. Returns how many artifacts it indexed.
pub async fn rebuild_index_in_batches(batch: usize) -> laravel::Result<usize> {
    let connection = db::connection(APP)?;
    db::transaction(async |_| {
        connection
            .query("delete from settings where key = ?")
            .bind(VERSION_KEY)
            .statement()
            .await?;
        connection
            .query("delete from app_artifacts_fts")
            .statement()
            .await?;
        connection
            .query("delete from app_artifacts_fts_rows")
            .statement()
            .await?;
        Ok(())
    })
    .await?;
    let mut artifacts = session_artifacts(None).await?;
    artifacts.extend(timeline_artifacts(None).await?);
    for chunk in artifacts.chunks(batch.max(1)) {
        db::transaction(async |_| {
            for artifact in chunk {
                insert(artifact).await?;
            }
            Ok(())
        })
        .await?;
    }
    connection
        .query(
            "insert into settings (key, value, updated_at) values (?, ?, ?)
             on conflict(key) do update set value = excluded.value, updated_at = excluded.updated_at",
        )
        .bind(VERSION_KEY)
        .bind(VERSION)
        .bind(crate::time::now_iso())
        .statement()
        .await?;
    Ok(artifacts.len())
}

/// Indexes every session and timeline event afresh, in one transaction.
pub async fn rebuild_index() -> laravel::Result<()> {
    db::transaction(async |_| {
        let connection = db::connection(APP)?;
        connection
            .query("delete from app_artifacts_fts")
            .statement()
            .await?;
        connection
            .query("delete from app_artifacts_fts_rows")
            .statement()
            .await?;
        for artifact in session_artifacts(None).await? {
            insert(&artifact).await?;
        }
        for artifact in timeline_artifacts(None).await? {
            insert(&artifact).await?;
        }
        connection
            .query(
                "insert into settings (key, value, updated_at) values (?, ?, ?)
                 on conflict(key) do update set value = excluded.value, updated_at = excluded.updated_at",
            )
            .bind(VERSION_KEY)
            .bind(VERSION)
            .bind(crate::time::now_iso())
            .statement()
            .await?;
        Ok(())
    })
    .await
}

/// Re-indexes one session. Call it after a write that changes an indexed
/// column, in the write's transaction when there is one.
pub async fn index_session(session_id: &str) -> laravel::Result<()> {
    let artifacts = session_artifacts(Some(session_id)).await?;
    replace("session", session_id, &artifacts).await
}

/// Re-indexes a session after a write that has committed. A failure never
/// fails the write: it's recorded on the timeline as `session.index_failed`,
/// as the TypeScript launcher did.
pub async fn reindex_session(session_id: &str) {
    let Err(error) = index_session(session_id).await else {
        return;
    };
    tracing::warn!(session = session_id, %error, "a session could not be indexed for search");
    let recorded = async {
        #[derive(db::FromRow)]
        struct Owner {
            project_id: String,
            process_id: Option<String>,
        }
        let owner = db::connection(APP_READ)?
            .query("select project_id, process_id from sessions where id = ?")
            .bind(session_id)
            .select_one_as::<Owner>()
            .await?;
        crate::timeline::TimelineEvent {
            event_type: "session.index_failed",
            project_id: owner.as_ref().map(|owner| owner.project_id.as_str()),
            session_id: Some(session_id),
            process_id: owner.as_ref().and_then(|owner| owner.process_id.as_deref()),
            actor: &crate::timeline::Actor {
                kind: crate::timeline::ActorKind::System,
                id: None,
            },
            metadata: serde_json::json!({ "error": error.to_string() }),
        }
        .append()
        .await
    }
    .await;
    if let Err(error) = recorded {
        tracing::warn!(session = session_id, %error, "a failed session index could not be recorded");
    }
}

/// Indexes one timeline event; [`crate::timeline::TimelineEvent::append`]
/// calls it.
pub async fn index_timeline_event(event_id: &str) -> laravel::Result<()> {
    let artifacts = timeline_artifacts(Some(event_id)).await?;
    replace("timeline", event_id, &artifacts).await
}

async fn replace(kind: &str, owner_id: &str, artifacts: &[Artifact]) -> laravel::Result<()> {
    db::transaction(async |_| {
        let connection = db::connection(APP)?;
        connection
            .query(
                "delete from app_artifacts_fts where rowid in
                 (select fts_rowid from app_artifacts_fts_rows where kind = ? and owner_id = ?)",
            )
            .bind(kind)
            .bind(owner_id)
            .statement()
            .await?;
        connection
            .query("delete from app_artifacts_fts_rows where kind = ? and owner_id = ?")
            .bind(kind)
            .bind(owner_id)
            .statement()
            .await?;
        for artifact in artifacts {
            insert(artifact).await?;
        }
        Ok(())
    })
    .await
}

/// Indexes one row, unless it has no text.
async fn insert(artifact: &Artifact) -> laravel::Result<()> {
    if artifact.title.trim().is_empty() && artifact.body.trim().is_empty() {
        return Ok(());
    }
    let connection = db::connection(APP)?;
    // Always in a transaction, so on the one connection that ran the insert.
    connection
        .query(
            "insert into app_artifacts_fts (kind, owner_id, project_id, title, body)
             values (?, ?, ?, ?, ?)",
        )
        .bind(artifact.kind)
        .bind(&artifact.owner_id)
        .bind(artifact.project_id.as_deref())
        .bind(&artifact.title)
        .bind(&artifact.body)
        .statement()
        .await?;
    let rowid: Option<i64> = connection
        .query("select last_insert_rowid()")
        .scalar()
        .await?;
    if let Some(rowid) = rowid {
        connection
            .query(
                "insert or ignore into app_artifacts_fts_rows (kind, owner_id, fts_rowid)
                 values (?, ?, ?)",
            )
            .bind(artifact.kind)
            .bind(&artifact.owner_id)
            .bind(rowid)
            .statement()
            .await?;
    }
    Ok(())
}

#[derive(db::FromRow)]
struct SessionRow {
    id: String,
    project_id: String,
    harness: Option<String>,
    session_role: String,
    resume_id: Option<String>,
    resume_status: Option<String>,
    cwd: Option<String>,
    last_title: Option<String>,
    last_summary: Option<String>,
}

async fn session_artifacts(session_id: Option<&str>) -> laravel::Result<Vec<Artifact>> {
    let connection = db::connection(APP)?;
    let rows =
        match session_id {
            Some(id) => connection
                .query(
                    "select id, project_id, harness, session_role, resume_id, resume_status, cwd,
                       last_title, last_summary
                     from sessions
                     where id = ?",
                )
                .bind(id)
                .select_as::<SessionRow>()
                .await?,
            None => connection
                .query(
                    "select id, project_id, harness, session_role, resume_id, resume_status, cwd,
                       last_title, last_summary
                     from sessions",
                )
                .select_as::<SessionRow>()
                .await?,
        };
    Ok(rows
        .into_iter()
        .map(|row| {
            // The TypeScript server's order.
            let body = [
                row.harness.as_deref(),
                Some(row.session_role.as_str()),
                row.resume_id.as_deref(),
                row.resume_status.as_deref(),
                row.cwd.as_deref(),
                row.last_summary.as_deref(),
            ]
            .into_iter()
            .flatten()
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join("\n");
            Artifact {
                kind: "session",
                title: row.last_title.unwrap_or_else(|| {
                    format!(
                        "{} {}",
                        row.harness.as_deref().unwrap_or("agent"),
                        row.session_role
                    )
                }),
                owner_id: row.id,
                project_id: Some(row.project_id),
                body,
            }
        })
        .collect())
}

#[derive(db::FromRow)]
struct TimelineRow {
    id: String,
    event_type: String,
    project_id: Option<String>,
    actor_type: String,
    metadata: String,
}

async fn timeline_artifacts(event_id: Option<&str>) -> laravel::Result<Vec<Artifact>> {
    // One event is looked up by its key; a static either-or query would
    // scan the whole timeline.
    let connection = db::connection(APP)?;
    let rows =
        match event_id {
            Some(id) => connection
                .query(
                    "select id, event_type, project_id, actor_type, metadata from timeline_events
                     where id = ?",
                )
                .bind(id)
                .select_as::<TimelineRow>()
                .await?,
            None => connection
                .query(
                    "select id, event_type, project_id, actor_type, metadata from timeline_events",
                )
                .select_as::<TimelineRow>()
                .await?,
        };
    Ok(rows
        .into_iter()
        .map(|row| {
            let metadata = metadata_text(&row.metadata);
            let mut body = row.actor_type;
            body.push('\n');
            body.push_str(&metadata.join("\n"));
            Artifact {
                kind: "timeline",
                owner_id: row.id,
                project_id: row.project_id,
                title: row.event_type,
                body,
            }
        })
        .collect())
}

/// A JSON value's keys and leaf values, depth first; the text itself when
/// it isn't JSON.
fn metadata_text(metadata: &str) -> Vec<String> {
    match serde_json::from_str::<Value>(metadata) {
        Ok(value) => {
            let mut parts = Vec::new();
            flatten(&value, &mut parts);
            parts
        }
        Err(_) => vec![metadata.to_owned()],
    }
}

fn flatten(value: &Value, parts: &mut Vec<String>) {
    match value {
        Value::Null => {}
        Value::String(text) => parts.push(text.clone()),
        Value::Bool(flag) => parts.push(flag.to_string()),
        Value::Number(number) => parts.push(number.to_string()),
        Value::Array(items) => items.iter().for_each(|item| flatten(item, parts)),
        Value::Object(fields) => {
            for (key, nested) in fields {
                parts.push(key.clone());
                flatten(nested, parts);
            }
        }
    }
}
