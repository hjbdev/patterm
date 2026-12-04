//! Search parity between a TypeScript-era `history.db` and its import: the
//! M8 check that keyword search finds what it found before the cutover.
//!
//! The source is searched with the TypeScript services' own SQL over its
//! FTS index, the import through [`Reader`]. Every query's full set of
//! matching documents must agree, for any [`Selection`]. When everything was
//! imported, the corpus statistics agree too, so the ranked lists must match
//! as well: their scores, and workspace search's snippets. Equal scores are
//! ordered by document ID, which the import renumbers, so each run of equal
//! scores compares as a set.

use std::collections::BTreeSet;

use serde::Serialize;
use sqlx::{Row, SqliteConnection};

use crate::import::Selection;
use crate::search::{ArtifactSearch, ConversationSearch, fts_query, terms};
use crate::{History, Result};

/// Common words, paths, identifiers, phrases, prefixes and accented text,
/// after the M0.9 benchmark's suite.
const QUERIES: &[&str] = &[
    "function",
    "file",
    "test",
    "error",
    "project",
    "import",
    "server",
    "tokio",
    "alacritty_terminal",
    "node:sqlite",
    "zstd",
    "package.json",
    "src/main.rs",
    "Cargo.toml",
    "app/Services",
    "history.db",
    "PLAN.md",
    "permission denied",
    "No such file or directory",
    "exit code",
    "database is locked",
    "\"cargo check\"",
    "rust rewrite",
    "github actions",
    "configur",
    "migrat",
    "websock",
    "fs",
    "SQLite WAL",
    "Überprüfung",
    "sélection",
    "command not found",
];
/// The resume picker's searches, whose last term is a prefix.
const CONVERSATION_QUERIES: &[&str] = &[
    "rust rewrite",
    "test failures",
    "configur",
    "authen",
    "migrat",
    "websock",
    "npm",
    "SQLite WAL",
];
const ARTIFACT_LIMIT: usize = 20;
const CONVERSATION_LIMIT: usize = 30;
/// How many ranked source matches a conversation search reads, at most, to
/// find its best match in each of the first few conversations.
const CONVERSATION_SCAN: i64 = 20_000;
/// Projects searched on their own, the largest first.
const PROJECTS: i64 = 3;

#[derive(Debug, Default, Clone, Serialize)]
pub struct SearchParity {
    pub queries: usize,
    /// Matching documents compared across every query.
    pub matches: u64,
    /// Whether ranked lists were compared: only when everything was imported.
    pub ranked: bool,
    /// Title-bearing documents were excluded because titles were redacted.
    #[serde(default, skip_serializing_if = "is_false")]
    pub title_documents_excluded: bool,
    /// One line per query that differed. It names IDs and counts, never text.
    pub mismatches: Vec<String>,
}

/// Compares keyword search in `history` with its TypeScript source.
pub async fn check_search(
    source: &mut SqliteConnection,
    history: &History,
    selection: Selection,
) -> Result<SearchParity> {
    let projects: Vec<String> = sqlx::query_scalar(
        "select project_id from conversations where project_id is not null
        group by project_id order by count(*) desc, project_id limit ?",
    )
    .bind(PROJECTS)
    .fetch_all(&mut *source)
    .await?;
    let ranked = matches!(selection, Selection::All);
    let mut parity = SearchParity {
        ranked,
        ..SearchParity::default()
    };
    for (index, text) in QUERIES.iter().enumerate() {
        // Every third query is scoped to a project.
        let project = (index % 3 == 2)
            .then(|| projects.get(index / 3 % projects.len().max(1)).cloned())
            .flatten();
        let label = match &project {
            Some(project) => format!("{text:?} in {project}"),
            None => format!("{text:?}"),
        };
        let query = fts_query(&terms(text), false);
        parity.queries += 1;
        let expected = source_matches(source, &query, selection).await;
        let actual = target_matches(history, &query).await;
        match (expected, actual) {
            (Ok(expected), Ok(actual)) => {
                parity.matches += expected.len() as u64;
                if expected != actual {
                    let missing: Vec<&String> = expected.difference(&actual).collect();
                    let added: Vec<&String> = actual.difference(&expected).collect();
                    let first = missing
                        .first()
                        .or(added.first())
                        .map_or("", |item| item.as_str());
                    parity.mismatches.push(format!(
                        "{label}: {} matches missing and {} added of {}, such as {first}",
                        missing.len(),
                        added.len(),
                        expected.len()
                    ));
                    continue;
                }
            }
            // FTS5 rejects the same queries on both sides.
            (Err(_), Err(_)) => continue,
            (expected, actual) => {
                parity.mismatches.push(format!(
                    "{label}: the source {} and the import {}",
                    outcome(&expected),
                    outcome(&actual)
                ));
                continue;
            }
        }
        if !ranked {
            continue;
        }
        let expected = source_artifacts(source, &query, project.as_deref()).await?;
        let actual: Vec<(f64, String)> = history
            .reader()
            .search_artifacts(&ArtifactSearch {
                query: (*text).to_owned(),
                project_id: project.clone(),
                kinds: None,
                limit: ARTIFACT_LIMIT as i64,
            })
            .await?
            .into_iter()
            .map(|hit| {
                (
                    hit.score,
                    format!("{} {} {}", hit.kind, hit.owner_id, hit.preview),
                )
            })
            .collect();
        if let Some(difference) = ranking_difference(&expected, &actual, ARTIFACT_LIMIT) {
            parity.mismatches.push(format!("{label}: {difference}"));
        }
    }
    if ranked {
        for project in &projects {
            for text in CONVERSATION_QUERIES {
                parity.queries += 1;
                let query = fts_query(&terms(text), true);
                let expected = source_conversations(source, &query, project).await?;
                let actual: Vec<(f64, String)> = history
                    .reader()
                    .search_conversations(
                        &ConversationSearch {
                            query: (*text).to_owned(),
                            project_id: project.clone(),
                            provider: None,
                            resumable: false,
                            include_duplicates: true,
                            include_approval_reviews: true,
                            limit: CONVERSATION_LIMIT as i64,
                        },
                        &[],
                    )
                    .await?
                    .conversations
                    .into_iter()
                    .map(|hit| (hit.score, hit.conversation.id))
                    .collect();
                if let Some(difference) = ranking_difference(&expected, &actual, CONVERSATION_LIMIT)
                {
                    parity
                        .mismatches
                        .push(format!("conversations {text:?} in {project}: {difference}"));
                }
            }
        }
    }
    Ok(parity)
}

/// Compares the redacted import's search evidence without exposing source
/// title text: message bodies are compared through the `body` column only,
/// and the title documents are checked as a projection of the redacted
/// stored titles. Diagnostics name counts and IDs, never a preview.
fn is_false(value: &bool) -> bool {
    !*value
}

pub async fn check_search_redacted(
    source: &mut SqliteConnection,
    history: &History,
) -> Result<SearchParity> {
    let projects: Vec<String> = sqlx::query_scalar(
        "select project_id from conversations where project_id is not null
        group by project_id order by count(*) desc, project_id limit ?",
    )
    .bind(PROJECTS)
    .fetch_all(&mut *source)
    .await?;
    let mut parity = SearchParity {
        ranked: false,
        title_documents_excluded: true,
        ..SearchParity::default()
    };
    for (index, text) in QUERIES.iter().enumerate() {
        let project = (index % 3 == 2)
            .then(|| projects.get(index / 3 % projects.len().max(1)).cloned())
            .flatten();
        let label = match &project {
            Some(project) => format!("{text:?} in {project}"),
            None => format!("{text:?}"),
        };
        let query = format!("body : ({})", fts_query(&terms(text), false));
        parity.queries += 1;
        let expected = source_body_matches(source, &query, project.as_deref()).await;
        let actual = target_body_matches(history, &query, project.as_deref()).await;
        match (expected, actual) {
            (Ok(expected), Ok(actual)) => {
                parity.matches += expected.len() as u64;
                if expected != actual {
                    parity.mismatches.push(format!(
                        "{label}: {} source IDs missing and {} unexpected of {}",
                        expected.difference(&actual).count(),
                        actual.difference(&expected).count(),
                        expected.len()
                    ));
                }
            }
            (Err(_), Err(_)) => {}
            (expected, actual) => parity.mismatches.push(format!(
                "{label}: source {} and import {}",
                outcome(&expected),
                outcome(&actual)
            )),
        }
    }
    // The title documents' tokens are covered by `check_index` against the
    // redacted view, and the stored titles by the transformed digest.
    Ok(parity)
}

async fn source_body_matches(
    source: &mut SqliteConnection,
    query: &str,
    project: Option<&str>,
) -> std::result::Result<BTreeSet<String>, sqlx::Error> {
    let mut sql = String::from(
        "select f.owner_id from conversation_history_fts f
         join conversation_history_rows r on r.fts_rowid = f.rowid
         where conversation_history_fts match ?1 and f.kind = 'conversation_message'",
    );
    let scope = project;
    if scope.is_some() {
        sql.push_str(
            " and r.conversation_id in (select id from conversations where project_id = ?2)",
        );
    }
    let mut query = sqlx::query(sqlx::AssertSqlSafe(sql)).bind(query);
    if let Some(project) = scope {
        query = query.bind(project);
    }
    let rows = query.fetch_all(&mut *source).await?;
    rows.iter().map(|row| row.try_get::<String, _>(0)).collect()
}

async fn target_body_matches(
    history: &History,
    query: &str,
    project: Option<&str>,
) -> std::result::Result<BTreeSet<String>, sqlx::Error> {
    let rows: Vec<String> = sqlx::query_scalar(
        "with hits(doc) as
           (select rowid from conversation_history_fts
            where conversation_history_fts match ?1 and rowid <= ?2)
         select m.id from hits join conversation_messages m on m.doc_id = hits.doc
         join conversations c on c.id = m.conversation_id
         where (?3 is null or c.project_id = ?3)",
    )
    .bind(query)
    .bind(crate::HEADER_DOCS)
    .bind(project)
    .fetch_all(&history.reader().pool)
    .await?;
    Ok(rows.into_iter().collect())
}

fn outcome<T>(result: &std::result::Result<T, sqlx::Error>) -> &'static str {
    if result.is_ok() { "matched" } else { "failed" }
}

/// Every source document matching `query`, as `kind owner`, in the selected
/// conversations.
async fn source_matches(
    source: &mut SqliteConnection,
    query: &str,
    selection: Selection,
) -> std::result::Result<BTreeSet<String>, sqlx::Error> {
    let rows = sqlx::query(
        "select r.conversation_id, f.kind, f.owner_id from conversation_history_fts f
        join conversation_history_rows r on r.fts_rowid = f.rowid
        where conversation_history_fts match ?",
    )
    .bind(query)
    .fetch_all(&mut *source)
    .await?;
    let mut matches = BTreeSet::new();
    for row in rows {
        let conversation: String = row.try_get(0)?;
        if selection.includes(&conversation) {
            matches.insert(format!(
                "{} {}",
                row.try_get::<String, _>(1)?,
                row.try_get::<String, _>(2)?
            ));
        }
    }
    Ok(matches)
}

/// Every imported document matching `query`, read from the rows the index
/// points at rather than through the view, which would decompress each.
async fn target_matches(
    history: &History,
    query: &str,
) -> std::result::Result<BTreeSet<String>, sqlx::Error> {
    let rows: Vec<(String, String)> = sqlx::query_as(
        "with hits(doc) as (select rowid from conversation_history_fts where conversation_history_fts match ?1)
        select 'conversation', c.id from hits join conversations c on c.doc_id = hits.doc
        union all
        select 'conversation_message', m.id from hits join conversation_messages m on m.doc_id = hits.doc",
    )
    .bind(query)
    .fetch_all(&history.reader().pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(kind, owner)| format!("{kind} {owner}"))
        .collect())
}

/// Workspace search as the TypeScript service ran it: unweighted bm25, best
/// first, then each winner's snippet.
async fn source_artifacts(
    source: &mut SqliteConnection,
    query: &str,
    project: Option<&str>,
) -> Result<Vec<(f64, String)>> {
    let scope = if project.is_some() {
        "and conversation_history_fts.rowid in (select fts_rowid from conversation_history_rows
          where conversation_id in (select id from conversations where project_id = ?2))"
    } else {
        "and ?2 is null"
    };
    let ranked: Vec<(i64, f64)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "select rowid, bm25(conversation_history_fts) as score from conversation_history_fts
        where conversation_history_fts match ?1 {scope} order by score limit {ARTIFACT_LIMIT}"
    )))
    .bind(query)
    .bind(project)
    .fetch_all(&mut *source)
    .await?;
    let mut hits = Vec::with_capacity(ranked.len());
    for (rowid, score) in ranked {
        let (kind, owner, preview): (String, String, Option<String>) = sqlx::query_as(
            "select kind, owner_id, snippet(conversation_history_fts, 5, '[', ']', '...', 24)
            from conversation_history_fts where conversation_history_fts match ? and rowid = ?",
        )
        .bind(query)
        .bind(rowid)
        .fetch_one(&mut *source)
        .await?;
        hits.push((
            score,
            format!("{kind} {owner} {}", preview.unwrap_or_default()),
        ));
    }
    Ok(hits)
}

/// The resume picker's search as the TypeScript service ran it: weighted
/// bm25 within a project's conversations with messages, each conversation
/// ranked by its best match.
async fn source_conversations(
    source: &mut SqliteConnection,
    query: &str,
    project: &str,
) -> Result<Vec<(f64, String)>> {
    let ranked: Vec<(String, f64)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "select r.conversation_id, bm25(conversation_history_fts, 0, 0, 0, 0, 4, 1) as score
        from conversation_history_fts join conversation_history_rows r on r.fts_rowid = conversation_history_fts.rowid
        where conversation_history_fts match ?1 and r.conversation_id in (select id from conversations
          where project_id = ?2 and exists (select 1 from conversation_messages where conversation_id = conversations.id))
        order by score limit {CONVERSATION_SCAN}"
    )))
    .bind(query)
    .bind(project)
    .fetch_all(&mut *source)
    .await?;
    let mut seen = BTreeSet::new();
    Ok(ranked
        .into_iter()
        .filter(|(conversation, _)| seen.insert(conversation.clone()))
        .take(CONVERSATION_LIMIT)
        .map(|(conversation, score)| (score, conversation))
        .collect())
}

fn same_score(a: f64, b: f64) -> bool {
    (a - b).abs() <= 1e-9 * a.abs().max(b.abs()).max(1.0)
}

/// How two ranked lists differ, if they do. Each run of equal scores must
/// hold the same items, except a run the limit cut short, which can hold
/// different ones and compares by size.
fn ranking_difference(
    expected: &[(f64, String)],
    actual: &[(f64, String)],
    limit: usize,
) -> Option<String> {
    if expected.len() != actual.len() {
        return Some(format!(
            "{} results instead of {}",
            actual.len(),
            expected.len()
        ));
    }
    let mut start = 0;
    while start < expected.len() {
        let score = expected[start].0;
        let end = start
            + expected[start..]
                .iter()
                .take_while(|(other, _)| same_score(*other, score))
                .count();
        if let Some((at, (other, _))) = actual[start..end]
            .iter()
            .enumerate()
            .find(|(_, (other, _))| !same_score(*other, score))
        {
            return Some(format!(
                "result {} scored {other} instead of {score}",
                start + at + 1
            ));
        }
        let cut = end == expected.len() && expected.len() == limit;
        if !cut {
            let want: BTreeSet<&String> =
                expected[start..end].iter().map(|(_, item)| item).collect();
            let got: BTreeSet<&String> = actual[start..end].iter().map(|(_, item)| item).collect();
            if want != got {
                return Some(format!(
                    "results {}–{} differ in {} items",
                    start + 1,
                    end,
                    want.symmetric_difference(&got).count()
                ));
            }
        }
        start = end;
    }
    None
}
