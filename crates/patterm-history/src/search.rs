//! Keyword search over `conversation_history_fts`.
//!
//! Each search ranks every match by bm25 in one statement, with its scope,
//! kind and visibility filters and its limit applied there, then reads the
//! few winners' rows and snippets. Only winners are decompressed: ranking
//! reads the index and the rows' narrow leading columns.

use std::collections::HashMap;
use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};
use sqlx::{FromRow, QueryBuilder, Sqlite, SqliteConnection};
use ts_rs::TS;

use crate::link::OPENCODE_BACKING_REASON;
use crate::read::{
    Conversation, Provider, Reader, SessionState, conversation_columns, hidden_messages, not_hidden,
};
use crate::{Error, HEADER_DOCS, Result};

/// A title match weighs four times one in the body.
const CONVERSATION_WEIGHTS: &str = "0, 0, 0, 0, 4, 1";
/// Prefix-matching a shorter last term would expand to most of the index.
const MIN_PREFIX_UTF16: usize = 3;
/// Marks a match in a preview; neither can occur in indexed text.
const MATCH_START: char = '\u{2}';
const MATCH_END: char = '\u{3}';
/// How a Codex Guardian approval review's first prompt opens.
pub(crate) const GUARDIAN_PROMPT: &str = "The following is the Codex agent history ";

/// The conversation an index row belongs to, from the rows' leading columns.
static DOCUMENT_CONVERSATION: LazyLock<String> = LazyLock::new(|| {
    format!(
        "(case when conversation_history_fts.rowid > {HEADER_DOCS}
        then (select id from conversations where doc_id = conversation_history_fts.rowid)
        else (select conversation_id from conversation_messages where doc_id = conversation_history_fts.rowid) end)"
    )
});

#[derive(Debug, Clone, Deserialize)]
pub struct MessageSearch {
    pub query: String,
    pub project_id: String,
    #[serde(default)]
    pub provider: Option<Provider>,
    #[serde(default = "default_message_limit")]
    pub limit: i64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ConversationSearch {
    pub query: String,
    pub project_id: String,
    #[serde(default)]
    pub provider: Option<Provider>,
    #[serde(default)]
    pub resumable: bool,
    /// Transcripts that repeat another conversation.
    #[serde(default = "yes")]
    pub include_duplicates: bool,
    /// Codex's Guardian approval reviews.
    #[serde(default = "yes")]
    pub include_approval_reviews: bool,
    #[serde(default = "default_conversation_limit")]
    pub limit: i64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ArtifactSearch {
    pub query: String,
    #[serde(default)]
    pub project_id: Option<String>,
    #[serde(default)]
    pub kinds: Option<Vec<String>>,
    #[serde(default = "default_artifact_limit")]
    pub limit: i64,
}

fn default_message_limit() -> i64 {
    20
}
fn default_conversation_limit() -> i64 {
    30
}
fn default_artifact_limit() -> i64 {
    25
}
fn yes() -> bool {
    true
}

#[derive(Debug, Clone, Serialize)]
pub struct MessageSearchResults {
    pub query: String,
    pub results: Vec<MessageHit>,
}

#[derive(Debug, Clone, Serialize, FromRow)]
#[serde(rename_all = "camelCase")]
pub struct MessageHit {
    pub kind: String,
    pub conversation_id: String,
    pub message_id: Option<String>,
    pub provider: String,
    pub title: Option<String>,
    pub session_id: Option<String>,
    pub process_id: Option<String>,
    pub started_at: Option<String>,
    pub updated_at: Option<String>,
    #[sqlx(default)]
    pub preview: String,
    #[sqlx(default)]
    pub score: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct ConversationHits {
    pub conversations: Vec<ConversationHit>,
}

#[derive(Debug, Clone, Serialize, TS)]
#[ts(export_to = "history.ts")]
pub struct ConversationHit {
    #[serde(flatten)]
    pub conversation: Conversation,
    #[serde(rename = "match")]
    pub matched: SearchMatch,
    /// The bm25 score of the match that ranked it; not part of the tool's
    /// output.
    #[serde(skip)]
    pub score: f64,
}

/// A message hit's excerpt; a title or path hit is already visible in the row.
#[derive(Debug, Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "history.ts")]
pub struct SearchMatch {
    pub message_id: Option<String>,
    pub preview: Option<String>,
    /// Found by semantic search alone.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    #[ts(optional, as = "Option<bool>")]
    pub semantic: bool,
}

/// A history row for workspace search, merged with the app's own records.
#[derive(Debug, Clone, Serialize, FromRow)]
pub struct ArtifactHit {
    pub kind: String,
    pub owner_id: String,
    pub conversation_id: Option<String>,
    pub project_id: Option<String>,
    pub title: String,
    #[sqlx(default)]
    pub preview: String,
    #[sqlx(default)]
    pub score: f64,
}

#[derive(FromRow)]
struct Ranked {
    rowid: i64,
    score: f64,
}

static TERMS: LazyLock<Regex> = LazyLock::new(|| {
    #[allow(clippy::unwrap_used)] // A literal pattern.
    Regex::new(r"[\p{L}\p{N}_./#@:\-]+").unwrap()
});

pub(crate) fn terms(query: &str) -> Vec<&str> {
    TERMS.find_iter(query).map(|m| m.as_str()).collect()
}

/// Each term becomes a quoted phrase, ANDed, so paths and identifiers match
/// as phrases and FTS5 syntax in the input means nothing. With `prefix`, a
/// long enough last term also matches as a prefix.
pub(crate) fn fts_query(terms: &[&str], prefix: bool) -> String {
    let last = terms.len().saturating_sub(1);
    terms
        .iter()
        .enumerate()
        .map(|(index, term)| {
            let star = prefix && index == last && utf16_len(term) >= MIN_PREFIX_UTF16;
            format!("\"{term}\"{}", if star { "*" } else { "" })
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

fn push_hidden(sql: &mut QueryBuilder<Sqlite>, quiet: bool) {
    if let Some(hidden) = hidden_messages(quiet) {
        sql.push(" and conversation_history_fts.rowid not in (")
            .push(hidden)
            .push(")");
    }
}

impl Reader {
    /// `search_conversation_history`: ranked headers and messages in a
    /// project, best first, each with an FTS snippet.
    pub async fn search_messages(&self, input: &MessageSearch) -> Result<MessageSearchResults> {
        let query = fts_query(&terms(&input.query), false);
        let mut results = Vec::new();
        if query.is_empty() {
            return Ok(MessageSearchResults {
                query: input.query.clone(),
                results,
            });
        }
        let mut sql = QueryBuilder::<Sqlite>::new(
            "select conversation_history_fts.rowid, bm25(conversation_history_fts) as score
            from conversation_history_fts where conversation_history_fts match ",
        );
        sql.push_bind(&query)
            .push(" and ")
            .push(&*DOCUMENT_CONVERSATION)
            .push(" in (select id from conversations where project_id = ")
            .push_bind(&input.project_id);
        if let Some(provider) = input.provider {
            sql.push(" and provider = ").push_bind(provider.as_str());
        }
        sql.push(")");
        push_hidden(&mut sql, self.quiet);
        sql.push(" order by score, conversation_history_fts.rowid limit ")
            .push_bind(input.limit);
        let mut snapshot = self.search_snapshot().await?;
        let ranked: Vec<Ranked> = sql.build_query_as().fetch_all(&mut *snapshot).await?;
        for Ranked { rowid, score } in ranked {
            let mut hit: MessageHit = sqlx::query_as(
                "select d.kind, d.conversation_id, case when d.kind = 'conversation_message' then d.owner_id end as message_id,
                  c.provider, case when c.session_title <> '' then c.session_title else c.title end as title,
                  c.session_id, c.process_id, c.started_at, c.updated_at
                from (select kind, owner_id, conversation_id from history_search_documents where rowid = ?) d
                join conversations c on c.id = d.conversation_id",
            )
            .bind(rowid)
            .fetch_one(&mut *snapshot)
            .await?;
            hit.preview = snippet(&mut snapshot, &query, rowid).await?;
            hit.score = score;
            results.push(hit);
        }
        Ok(MessageSearchResults {
            query: input.query.clone(),
            results,
        })
    }

    /// The resume picker and history search: one row per conversation,
    /// ranked by its best visible match. The last term matches as a prefix so
    /// results follow typing.
    pub async fn search_conversations(
        &self,
        input: &ConversationSearch,
        sessions: &[SessionState],
    ) -> Result<ConversationHits> {
        let terms = terms(&input.query);
        let query = fts_query(&terms, true);
        if query.is_empty() {
            return Ok(ConversationHits {
                conversations: Vec::new(),
            });
        }
        let mut sql = QueryBuilder::<Sqlite>::new(
            "with ranked as materialized (select conversation_history_fts.rowid as rowid,
              bm25(conversation_history_fts, ",
        );
        sql.push(CONVERSATION_WEIGHTS)
            .push(") as score, ")
            .push(&*DOCUMENT_CONVERSATION)
            .push(" as conversation_id from conversation_history_fts where conversation_history_fts match ")
            .push_bind(&query)
            .push(" and ")
            .push(&*DOCUMENT_CONVERSATION)
            .push(" in (select c.id from conversations c where c.project_id = ")
            .push_bind(&input.project_id);
        if let Some(provider) = input.provider {
            sql.push(" and c.provider = ").push_bind(provider.as_str());
        }
        if input.resumable {
            sql.push(" and ");
            not_hidden(&mut sql, sessions);
        }
        if !input.include_duplicates {
            sql.push(" and not (c.link_reason is ")
                .push_bind(OPENCODE_BACKING_REASON)
                .push(" or (c.provider = 'claude' and coalesce(c.title, '') like '<conversation-checkpoint>%'))");
        }
        if !input.include_approval_reviews {
            // The prompt holds no LIKE wildcards.
            sql.push(" and not (c.provider = 'codex' and json_extract(c.metadata, '$.parentThreadId') is not null")
                .push(" and coalesce(c.title, '') like ")
                .push_bind(format!("{GUARDIAN_PROMPT}%"))
                .push(")");
        }
        sql.push(" and exists (select 1 from conversation_messages where conversation_id = c.id))");
        push_hidden(&mut sql, self.quiet);
        sql.push(
            ") select rowid, score, conversation_id from (select rowid, score, conversation_id,
              row_number() over (partition by conversation_id order by score, rowid) as n from ranked)
            where n = 1 order by score, rowid limit ",
        )
        .push_bind(input.limit);
        let mut snapshot = self.search_snapshot().await?;
        let hits: Vec<(i64, f64, String)> = sql.build_query_as().fetch_all(&mut *snapshot).await?;
        if hits.is_empty() {
            return Ok(ConversationHits {
                conversations: Vec::new(),
            });
        }
        let mut rows = QueryBuilder::<Sqlite>::new("select ");
        rows.push(conversation_columns(self.quiet))
            .push(" from conversations c where c.id in (");
        let mut ids = rows.separated(", ");
        for (_, _, id) in &hits {
            ids.push_bind(id.as_str());
        }
        rows.push(")");
        let mut by_id: HashMap<String, Conversation> = rows
            .build_query_as::<Conversation>()
            .fetch_all(&mut *snapshot)
            .await?
            .into_iter()
            .map(|row| (row.id.clone(), row))
            .collect();
        let matcher = Matcher::new(&terms);
        let mut conversations = Vec::with_capacity(hits.len());
        for (rowid, score, id) in hits {
            let Some(conversation) = by_id.remove(&id) else {
                continue;
            };
            let matched = if rowid > HEADER_DOCS {
                SearchMatch {
                    message_id: None,
                    preview: None,
                    semantic: false,
                }
            } else {
                let (message_id, text): (String, String) = sqlx::query_as(
                    "select id, concat_ws(' ', nullif(history_text(text, dict_id), ''),
                      nullif(history_text(tool_input_summary, dict_id), ''),
                      nullif(history_text(tool_output_summary, dict_id), ''))
                    from conversation_messages where doc_id = ?",
                )
                .bind(rowid)
                .fetch_one(&mut *snapshot)
                .await?;
                SearchMatch {
                    message_id: Some(message_id),
                    preview: matcher.preview(&text),
                    semantic: false,
                }
            };
            conversations.push(ConversationHit {
                conversation,
                matched,
                score,
            });
        }
        Ok(ConversationHits { conversations })
    }

    /// History rows for workspace search. A query FTS5 cannot parse finds
    /// nothing.
    pub async fn search_artifacts(&self, input: &ArtifactSearch) -> Result<Vec<ArtifactHit>> {
        let query = fts_query(&terms(&input.query), false);
        if query.is_empty() {
            return Ok(Vec::new());
        }
        let kinds = input
            .kinds
            .as_ref()
            .filter(|kinds| !kinds.is_empty())
            .map(|kinds| {
                let has = |kind: &str| kinds.iter().any(|k| k == kind);
                (has("conversation"), has("conversation_message"))
            });
        let mut sql = QueryBuilder::<Sqlite>::new(
            "select conversation_history_fts.rowid, bm25(conversation_history_fts) as score
            from conversation_history_fts where conversation_history_fts match ",
        );
        sql.push_bind(&query);
        match kinds {
            Some((false, false)) => return Ok(Vec::new()),
            Some((true, false)) => {
                sql.push(" and conversation_history_fts.rowid > ")
                    .push_bind(HEADER_DOCS);
            }
            Some((false, true)) => {
                sql.push(" and conversation_history_fts.rowid <= ")
                    .push_bind(HEADER_DOCS);
            }
            _ => {}
        }
        if let Some(project) = &input.project_id {
            sql.push(" and ")
                .push(&*DOCUMENT_CONVERSATION)
                .push(" in (select id from conversations where project_id = ")
                .push_bind(project)
                .push(")");
        }
        push_hidden(&mut sql, self.quiet);
        sql.push(" order by score, conversation_history_fts.rowid limit ")
            .push_bind(input.limit);
        let mut snapshot = self.search_snapshot().await?;
        let ranked: Vec<Ranked> = match sql.build_query_as().fetch_all(&mut *snapshot).await {
            Ok(ranked) => ranked,
            Err(error) => match Error::from(error) {
                Error::Database(sqlx::Error::Database(_)) => return Ok(Vec::new()),
                error => return Err(error),
            },
        };
        let mut hits = Vec::with_capacity(ranked.len());
        for Ranked { rowid, score } in ranked {
            let mut hit: ArtifactHit = sqlx::query_as(
                "select kind, owner_id, conversation_id, project_id, coalesce(title, '') as title
                from history_search_documents where rowid = ?",
            )
            .bind(rowid)
            .fetch_one(&mut *snapshot)
            .await?;
            hit.preview = snippet(&mut snapshot, &query, rowid).await?;
            hit.score = score;
            hits.push(hit);
        }
        Ok(hits)
    }
}

async fn snippet(connection: &mut SqliteConnection, query: &str, rowid: i64) -> Result<String> {
    let preview: Option<String> = sqlx::query_scalar(
        "select snippet(conversation_history_fts, 5, '[', ']', '...', 24) from conversation_history_fts
        where conversation_history_fts match ? and rowid = ?",
    )
    .bind(query)
    .bind(rowid)
    .fetch_optional(connection)
    .await?
    .flatten();
    Ok(preview.unwrap_or_default())
}

/// Finds query terms in text the way the TypeScript preview's regular
/// expression did: case-insensitive, whole words, except a long enough last
/// term, which matches as a prefix. At each position the first term that
/// matches wins.
struct Matcher {
    any: Option<Regex>,
    terms: Vec<(Regex, bool)>,
}

static WORD: LazyLock<Regex> = LazyLock::new(|| {
    #[allow(clippy::unwrap_used)] // A literal pattern.
    Regex::new(r"^[\p{L}\p{N}]$").unwrap()
});

fn is_word(c: char) -> bool {
    WORD.is_match(c.encode_utf8(&mut [0; 4]))
}

/// JavaScript's `\s`.
fn is_js_space(c: char) -> bool {
    matches!(
        c,
        '\t' | '\n' | '\u{b}' | '\u{c}' | '\r' | ' ' | '\u{a0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200a}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202f}'
                | '\u{205f}'
                | '\u{3000}'
                | '\u{feff}'
    )
}

impl Matcher {
    fn new(terms: &[&str]) -> Self {
        let last = terms.len().saturating_sub(1);
        let compiled = |pattern: String| Regex::new(&pattern).ok();
        let terms: Vec<(Regex, bool)> = terms
            .iter()
            .enumerate()
            .filter_map(|(index, term)| {
                let prefix = index == last && utf16_len(term) >= MIN_PREFIX_UTF16;
                compiled(format!("^(?i:{})", regex::escape(term))).map(|re| (re, prefix))
            })
            .collect();
        let any = (!terms.is_empty()).then(|| {
            let alternatives: Vec<_> = terms.iter().map(|(re, _)| &re.as_str()[1..]).collect();
            compiled(alternatives.join("|"))
        });
        Self {
            any: any.flatten(),
            terms,
        }
    }

    /// The next match at or after byte `from`.
    fn find_at(&self, text: &str, mut from: usize) -> Option<(usize, usize)> {
        let any = self.any.as_ref()?;
        while let Some(candidate) = any.find_at(text, from) {
            let at = candidate.start();
            if !text[..at].chars().next_back().is_some_and(is_word) {
                for (term, prefix) in &self.terms {
                    if let Some(found) = term.find(&text[at..]) {
                        let end = at + found.end();
                        if *prefix || !text[end..].chars().next().is_some_and(is_word) {
                            return Some((at, end));
                        }
                    }
                }
            }
            from = at + text[at..].chars().next().map_or(1, char::len_utf8);
        }
        None
    }

    /// About 160 UTF-16 units around the first match, with every match marked.
    fn preview(&self, text: &str) -> Option<String> {
        let mut flat = String::with_capacity(text.len());
        for word in text.split(is_js_space).filter(|word| !word.is_empty()) {
            if !flat.is_empty() {
                flat.push(' ');
            }
            flat.push_str(word);
        }
        if flat.is_empty() {
            return None;
        }
        let at = self
            .find_at(&flat, 0)
            .map_or(0, |(at, _)| utf16_len(&flat[..at]));
        let total = utf16_len(&flat);
        let start = at.saturating_sub(40);
        let end = total.min(at + 120);
        let mut excerpt = String::new();
        if start > 0 {
            excerpt.push('…');
        }
        excerpt.push_str(utf16_slice(&flat, start, end));
        if end < total {
            excerpt.push('…');
        }
        let mut marked = String::with_capacity(excerpt.len() + 16);
        let mut cursor = 0;
        while let Some((at, end)) = self.find_at(&excerpt, cursor) {
            marked.push_str(&excerpt[cursor..at]);
            marked.push(MATCH_START);
            marked.push_str(&excerpt[at..end]);
            marked.push(MATCH_END);
            cursor = end;
        }
        marked.push_str(&excerpt[cursor..]);
        Some(marked)
    }
}

/// `text` between two UTF-16 offsets. JavaScript can split a surrogate pair
/// there; this keeps the whole character instead.
fn utf16_slice(text: &str, start: usize, end: usize) -> &str {
    let mut units = 0;
    let mut from = text.len();
    let mut to = text.len();
    for (byte, c) in text.char_indices() {
        if units >= start && from == text.len() {
            from = byte;
        }
        if units >= end {
            to = byte;
            break;
        }
        units += c.len_utf16();
    }
    &text[from.min(to)..to]
}
