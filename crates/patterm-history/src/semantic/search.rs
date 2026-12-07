//! Semantic passage search, and its fusion with keyword search.
//!
//! Passages in scope are scored by brute force against an Int8 copy of their
//! vectors, cached between searches. Hybrid search fuses the nearest passages
//! with keyword results by reciprocal rank. Without a query vector, or when
//! scoring fails, it returns keyword results alone.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::{Duration, Instant};

use serde::Serialize;
use sqlx::{FromRow, QueryBuilder, Sqlite, SqlitePool};

use super::embedder::blocking;
use super::model::{DIMENSIONS, MODEL_KEY, from_blob};
use super::passages::message_passages;
use crate::read::{Conversation, Provider, Reader, SessionState};
use crate::search::{
    ConversationHit, ConversationSearch, GUARDIAN_PROMPT, MessageHit, MessageSearch, SearchMatch,
};
use crate::{Result, js, link::OPENCODE_BACKING_REASON};

/// Keyword candidates fused with semantic ones; fusion needs both lists
/// deeper than the page asked for.
const CANDIDATES: usize = 50;
const PASSAGE_CANDIDATES: usize = 400;
const RRF_K: f64 = 60.0;
/// EmbeddingGemma 2 scores unrelated text highly: on real history the median
/// similarity of a query to a random message was 0.64, and to the message it
/// described 0.74. This floor drops most unrelated passages.
pub const MIN_SIMILARITY: f64 = 0.65;
/// Bounds the cached matrix, about 516 bytes per passage.
const MAX_CACHED_PASSAGES: usize = 250_000;
const MATRIX_IDLE: Duration = Duration::from_secs(5 * 60);
const PREVIEW_UNITS: usize = 160;

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PassageHit {
    pub conversation_id: String,
    pub message_id: String,
    pub chunk: i64,
    pub score: f64,
}

/// Which passages a search reads.
#[derive(Debug, Clone, Default)]
pub struct PassageScope {
    pub project_id: String,
    pub provider: Option<Provider>,
    /// Sessions whose passages are skipped; they don't change the cache.
    pub hidden_sessions: Vec<String>,
}

/// The passages' vectors, cached between searches.
#[derive(Default)]
pub struct PassageIndex {
    cache: Arc<Mutex<Option<Cached>>>,
    /// One matrix builds at a time; a search waiting on it can give up
    /// without stopping it, so the next search finds it cached.
    build: Arc<tokio::sync::Mutex<()>>,
}

/// A query's vector, from [`super::Embedder::query_vector`], the index to
/// search with it, and the deadline both share.
#[derive(Clone, Copy)]
pub struct SemanticQuery<'a> {
    pub index: &'a PassageIndex,
    pub vector: &'a [f32],
    pub deadline: tokio::time::Instant,
}

struct Cached {
    matrix: Arc<Matrix>,
    used: Instant,
}

struct Matrix {
    key: (String, Option<Provider>),
    revision: String,
    conversation_ids: Vec<String>,
    session_ids: Vec<Option<String>>,
    message_ids: Vec<String>,
    chunks: Vec<i64>,
    vectors: Vec<i8>,
    scales: Vec<f32>,
}

#[derive(FromRow)]
struct PassageRow {
    conversation_id: String,
    session_id: Option<String>,
    message_id: String,
    chunk: i64,
    vector: Vec<u8>,
}

impl PassageIndex {
    /// The passages nearest `vector` with at least `min_score`, best first.
    pub async fn nearest(
        &self,
        reader: &Reader,
        vector: &[f32],
        scope: &PassageScope,
        limit: usize,
        min_score: f64,
    ) -> Result<Vec<PassageHit>> {
        let matrix = self.matrix(&reader.pool, scope).await?;
        let vector = vector.to_vec();
        let hidden: HashSet<String> = scope.hidden_sessions.iter().cloned().collect();
        Ok(blocking(move || matrix.nearest(&vector, &hidden, limit, min_score)).await)
    }

    /// The scope's matrix, reused while the scope's passages and
    /// conversations are unchanged.
    async fn matrix(&self, pool: &SqlitePool, scope: &PassageScope) -> Result<Arc<Matrix>> {
        let key = (scope.project_id.clone(), scope.provider);
        let revision: (i64, Option<i64>, Option<String>, i64, Option<String>) = sqlx::query_as(
            "select (select count(*) from history_embedding_passages), (select max(id) from history_embedding_passages),
              (select max(indexed_at) from history_embedding_state),
              (select count(*) from conversations where project_id = ?1),
              (select max(imported_at) from conversations where project_id = ?1)",
        )
        .bind(&scope.project_id)
        .fetch_one(pool)
        .await?;
        let revision = format!("{revision:?}");
        if let Some(matrix) = cached(&self.cache, &key, &revision) {
            return Ok(matrix);
        }
        let build = self.build.clone().lock_owned();
        let cache = self.cache.clone();
        let pool = pool.clone();
        let provider = scope.provider;
        tokio::spawn(async move {
            let _build = build.await;
            if let Some(matrix) = cached(&cache, &key, &revision) {
                return Ok(matrix);
            }
            let mut sql = QueryBuilder::<Sqlite>::new(
                "select p.conversation_id, c.session_id, p.message_id, p.chunk, v.vector
                from history_embedding_passages p
                join history_embedding_vectors v on v.model_key = p.model_key and v.content_hash = p.content_hash
                join conversations c on c.id = p.conversation_id
                where p.model_key = ",
            );
            sql.push_bind(MODEL_KEY)
                .push(" and c.project_id = ")
                .push_bind(&key.0);
            if let Some(provider) = provider {
                sql.push(" and c.provider = ").push_bind(provider.as_str());
            }
            let rows: Vec<PassageRow> = sql.build_query_as().fetch_all(&pool).await?;
            let matrix = Arc::new(blocking(move || Matrix::quantize(key, revision, rows)).await);
            if matrix.scales.len() <= MAX_CACHED_PASSAGES {
                *lock_cache(&cache) = Some(Cached {
                    matrix: matrix.clone(),
                    used: Instant::now(),
                });
                evict_when_idle(Arc::downgrade(&cache), Arc::downgrade(&matrix));
            } else {
                *lock_cache(&cache) = None;
            }
            Ok(matrix)
        })
        .await
        .unwrap_or_else(|error| std::panic::resume_unwind(error.into_panic()))
    }
}

fn lock_cache(cache: &Mutex<Option<Cached>>) -> MutexGuard<'_, Option<Cached>> {
    cache
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn cached(
    cache: &Mutex<Option<Cached>>,
    key: &(String, Option<Provider>),
    revision: &str,
) -> Option<Arc<Matrix>> {
    let mut cache = lock_cache(cache);
    let cached = cache.as_mut()?;
    if cached.matrix.key != *key || cached.matrix.revision != revision {
        return None;
    }
    cached.used = Instant::now();
    Some(cached.matrix.clone())
}

/// Drops the cached matrix once it has gone unused for [`MATRIX_IDLE`].
fn evict_when_idle(cache: Weak<Mutex<Option<Cached>>>, matrix: Weak<Matrix>) {
    tokio::spawn(async move {
        let mut wait = MATRIX_IDLE;
        loop {
            tokio::time::sleep(wait).await;
            let Some(cache) = cache.upgrade() else { return };
            let mut cache = cache
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let Some(cached) = cache.as_ref() else { return };
            if !matrix
                .upgrade()
                .is_some_and(|matrix| Arc::ptr_eq(&matrix, &cached.matrix))
            {
                return;
            }
            let idle = cached.used.elapsed();
            if idle >= MATRIX_IDLE {
                *cache = None;
                return;
            }
            wait = MATRIX_IDLE - idle;
        }
    });
}

impl Matrix {
    /// Rows scoring at least `min_score` against `vector`, best first.
    fn nearest(
        &self,
        vector: &[f32],
        hidden: &HashSet<String>,
        limit: usize,
        min_score: f64,
    ) -> Vec<PassageHit> {
        let mut hits = Vec::new();
        for (row, quantized) in self.vectors.as_chunks::<DIMENSIONS>().0.iter().enumerate() {
            if self.session_ids[row]
                .as_deref()
                .is_some_and(|session| hidden.contains(session))
            {
                continue;
            }
            let dot = vector
                .iter()
                .zip(quantized)
                .fold(0.0, |dot, (a, b)| dot + f64::from(*a) * f64::from(*b));
            let score = dot * f64::from(self.scales[row]);
            if score >= min_score {
                hits.push(PassageHit {
                    conversation_id: self.conversation_ids[row].clone(),
                    message_id: self.message_ids[row].clone(),
                    chunk: self.chunks[row],
                    score,
                });
            }
        }
        hits.sort_by(|a, b| b.score.total_cmp(&a.score));
        hits.truncate(limit);
        hits
    }

    /// Each vector scaled so its largest component is ±127, with `Math.round`.
    fn quantize(key: (String, Option<Provider>), revision: String, rows: Vec<PassageRow>) -> Self {
        let mut matrix = Self {
            key,
            revision,
            conversation_ids: Vec::with_capacity(rows.len()),
            session_ids: Vec::with_capacity(rows.len()),
            message_ids: Vec::with_capacity(rows.len()),
            chunks: Vec::with_capacity(rows.len()),
            vectors: Vec::with_capacity(rows.len() * DIMENSIONS),
            scales: Vec::with_capacity(rows.len()),
        };
        for row in rows {
            let Some(raw) = from_blob(&row.vector) else {
                continue;
            };
            let max = raw.iter().fold(0.0_f32, |max, value| max.max(value.abs()));
            if max > 0.0 {
                let inverse = 127.0 / f64::from(max);
                matrix.vectors.extend(raw.iter().map(|value| {
                    js::round(f64::from(*value) * inverse).clamp(-127.0, 127.0) as i8
                }));
                matrix.scales.push((f64::from(max) / 127.0) as f32);
            } else {
                matrix.vectors.extend([0; DIMENSIONS]);
                matrix.scales.push(0.0);
            }
            matrix.conversation_ids.push(row.conversation_id);
            matrix.session_ids.push(row.session_id);
            matrix.message_ids.push(row.message_id);
            matrix.chunks.push(row.chunk);
        }
        matrix
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct HybridConversations {
    pub conversations: Vec<ConversationHit>,
    pub semantic: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct HybridMessages {
    pub query: String,
    pub semantic: bool,
    pub results: Vec<HybridMessageHit>,
}

#[derive(Debug, Clone, Serialize)]
pub struct HybridMessageHit {
    #[serde(flatten)]
    pub hit: MessageHit,
    #[serde(rename = "match")]
    pub matched: MatchKind,
    /// The passage's similarity, to four places, for semantic-only hits.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub similarity: Option<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum MatchKind {
    Keyword,
    Semantic,
    Both,
}

impl Reader {
    /// The resume picker and history search: keyword results fused with
    /// conversations semantic search found.
    pub async fn hybrid_search_conversations(
        &self,
        input: &ConversationSearch,
        sessions: &[SessionState],
        semantic: Option<SemanticQuery<'_>>,
    ) -> Result<HybridConversations> {
        let hidden: Vec<String> = if input.resumable {
            sessions
                .iter()
                .filter(|session| matches!(session.role.as_str(), "child" | "routine"))
                .map(|session| session.id.clone())
                .collect()
        } else {
            Vec::new()
        };
        let scope = PassageScope {
            project_id: input.project_id.clone(),
            provider: input.provider,
            hidden_sessions: hidden,
        };
        // Keyword rows are read after the passages, so they reflect the same
        // moment as the live checks below.
        let hits = self.semantic_passages(semantic, &scope).await;
        let mut keyword_input = input.clone();
        keyword_input.limit = input.limit.max(CANDIDATES as i64);
        let keyword = self
            .search_conversations(&keyword_input, sessions)
            .await?
            .conversations;
        let limit = usize::try_from(input.limit).unwrap_or(0);
        let Some(hits) = hits else {
            return Ok(HybridConversations {
                conversations: keyword.into_iter().take(limit).collect(),
                semantic: false,
            });
        };
        let best = first_by(&hits, |hit| hit.conversation_id.as_str());
        let keyword_ids: Vec<String> = keyword
            .iter()
            .map(|hit| hit.conversation.id.clone())
            .collect();
        let mut by_keyword: HashMap<String, ConversationHit> = keyword
            .into_iter()
            .map(|hit| (hit.conversation.id.clone(), hit))
            .collect();
        let candidates: Vec<&str> = best.order.iter().take(CANDIDATES).copied().collect();
        let unseen: Vec<String> = candidates
            .iter()
            .filter(|id| !by_keyword.contains_key(**id))
            .map(|id| (*id).to_owned())
            .collect();
        let mut rows: HashMap<String, Conversation> = self
            .conversations_by_ids(&unseen)
            .await?
            .into_iter()
            .map(|row| (row.id.clone(), row))
            .collect();
        // The cached matrix can trail a project move; the live row decides,
        // before fusing, so one left out doesn't shorten the page.
        let semantic_ids: Vec<String> = candidates
            .iter()
            .filter(|id| {
                by_keyword.contains_key(**id)
                    || rows
                        .get(**id)
                        .is_some_and(|row| semantic_row_allowed(row, input, &scope.hidden_sessions))
            })
            .map(|id| (*id).to_owned())
            .collect();
        let fused: Vec<String> = fuse(&[&keyword_ids, &semantic_ids])
            .into_iter()
            .take(limit)
            .collect();
        let missing: Vec<String> = fused
            .iter()
            .filter(|id| !by_keyword.contains_key(*id))
            .map(|id| best.hits[id.as_str()].message_id.clone())
            .collect();
        let texts = self.message_texts(&missing).await?;
        let mut conversations = Vec::with_capacity(fused.len());
        for id in fused {
            if let Some(found) = by_keyword.remove(&id) {
                conversations.push(found);
                continue;
            }
            let (Some(conversation), Some(hit)) = (rows.remove(&id), best.hits.get(id.as_str()))
            else {
                continue;
            };
            let text = texts.get(&hit.message_id);
            conversations.push(ConversationHit {
                conversation,
                matched: SearchMatch {
                    message_id: text.map(|_| hit.message_id.clone()),
                    preview: text.map(|text| passage_preview(&text.text, hit.chunk)),
                    semantic: true,
                },
                score: 0.0,
            });
        }
        Ok(HybridConversations {
            conversations,
            semantic: true,
        })
    }

    /// `search_conversation_history`: ranked headers and messages, keyword
    /// and semantic, fused.
    pub async fn hybrid_search_messages(
        &self,
        input: &MessageSearch,
        semantic: Option<SemanticQuery<'_>>,
    ) -> Result<HybridMessages> {
        let scope = PassageScope {
            project_id: input.project_id.clone(),
            provider: input.provider,
            hidden_sessions: Vec::new(),
        };
        let hits = self.semantic_passages(semantic, &scope).await;
        let mut keyword_input = input.clone();
        keyword_input.limit = input.limit.max(CANDIDATES as i64);
        let keyword = self.search_messages(&keyword_input).await?.results;
        let limit = usize::try_from(input.limit).unwrap_or(0);
        let Some(hits) = hits else {
            return Ok(HybridMessages {
                query: input.query.clone(),
                semantic: false,
                results: keyword
                    .into_iter()
                    .take(limit)
                    .map(|hit| HybridMessageHit {
                        hit,
                        matched: MatchKind::Keyword,
                        similarity: None,
                    })
                    .collect(),
            });
        };
        let best = first_by(&hits, |hit| hit.message_id.as_str());
        let key_of = |hit: &MessageHit| {
            hit.message_id
                .clone()
                .unwrap_or_else(|| format!("conversation:{}", hit.conversation_id))
        };
        let keyword_keys: Vec<String> = keyword.iter().map(key_of).collect();
        let semantic_keys: Vec<String> = best
            .order
            .iter()
            .take(CANDIDATES)
            .map(|key| (*key).to_owned())
            .collect();
        let fused: Vec<String> = fuse(&[&keyword_keys, &semantic_keys])
            .into_iter()
            .take(limit)
            .collect();
        let mut by_keyword: HashMap<String, MessageHit> =
            keyword.into_iter().map(|hit| (key_of(&hit), hit)).collect();
        let semantic_only: Vec<String> = fused
            .iter()
            .filter(|key| !by_keyword.contains_key(*key))
            .cloned()
            .collect();
        let texts = self.message_texts(&semantic_only).await?;
        let mut conversation_ids: Vec<String> = Vec::new();
        for key in &semantic_only {
            let id = &best.hits[key.as_str()].conversation_id;
            if !conversation_ids.contains(id) {
                conversation_ids.push(id.clone());
            }
        }
        let rows: HashMap<String, Conversation> = self
            .conversations_by_ids(&conversation_ids)
            .await?
            .into_iter()
            .map(|row| (row.id.clone(), row))
            .collect();
        let mut results = Vec::with_capacity(fused.len());
        for (index, key) in fused.iter().enumerate() {
            let score = -1.0 / (RRF_K + index as f64 + 1.0);
            if let Some(mut hit) = by_keyword.remove(key) {
                hit.score = score;
                results.push(HybridMessageHit {
                    hit,
                    matched: if best.hits.contains_key(key.as_str()) {
                        MatchKind::Both
                    } else {
                        MatchKind::Keyword
                    },
                    similarity: None,
                });
                continue;
            }
            let passage = best.hits[key.as_str()];
            let (Some(row), Some(text)) = (
                rows.get(&passage.conversation_id),
                texts.get(&passage.message_id),
            ) else {
                continue;
            };
            let in_scope = row.project_id.as_deref() == Some(input.project_id.as_str())
                && input
                    .provider
                    .is_none_or(|provider| row.provider == provider.as_str());
            if !in_scope {
                continue;
            }
            results.push(HybridMessageHit {
                hit: MessageHit {
                    kind: "conversation_message".to_owned(),
                    conversation_id: row.id.clone(),
                    message_id: Some(passage.message_id.clone()),
                    provider: row.provider.clone(),
                    title: row.title.clone(),
                    session_id: row.session_id.clone(),
                    process_id: row.process_id.clone(),
                    started_at: row.started_at.clone(),
                    updated_at: row.updated_at.clone(),
                    preview: passage_preview(&text.text, passage.chunk),
                    score,
                },
                matched: MatchKind::Semantic,
                similarity: Some(to_fixed4(passage.score)),
            });
        }
        Ok(HybridMessages {
            query: input.query.clone(),
            semantic: true,
            results,
        })
    }

    /// The nearest passages, or `None` without a query or when scoring
    /// fails: keyword search is the fallback.
    async fn semantic_passages(
        &self,
        semantic: Option<SemanticQuery<'_>>,
        scope: &PassageScope,
    ) -> Option<Vec<PassageHit>> {
        let semantic = semantic?;
        let search = semantic.index.nearest(
            self,
            semantic.vector,
            scope,
            PASSAGE_CANDIDATES,
            MIN_SIMILARITY,
        );
        match tokio::time::timeout_at(semantic.deadline, search).await {
            Ok(Ok(hits)) => Some(hits),
            Ok(Err(error)) => {
                tracing::debug!(%error, "semantic search failed");
                None
            }
            Err(_) => {
                tracing::debug!("semantic search timed out");
                None
            }
        }
    }
}

/// Each key's best hit, keys in the order their best hit ranks.
struct Best<'a> {
    order: Vec<&'a str>,
    hits: HashMap<&'a str, &'a PassageHit>,
}

fn first_by<'a>(hits: &'a [PassageHit], key: impl Fn(&'a PassageHit) -> &'a str) -> Best<'a> {
    let mut best = Best {
        order: Vec::new(),
        hits: HashMap::new(),
    };
    for hit in hits {
        let key = key(hit);
        if !best.hits.contains_key(key) {
            best.hits.insert(key, hit);
            best.order.push(key);
        }
    }
    best
}

/// A semantic-only conversation must still be in scope and visible, as
/// keyword search's filters would have it.
fn semantic_row_allowed(row: &Conversation, input: &ConversationSearch, hidden: &[String]) -> bool {
    let title = row.native_title.as_deref().unwrap_or("");
    let duplicate = row.link_reason.as_deref() == Some(OPENCODE_BACKING_REASON)
        || (row.provider == "claude" && title.starts_with("<conversation-checkpoint>"));
    let approval_review = row.provider == "codex"
        && row
            .metadata
            .0
            .get("parentThreadId")
            .is_some_and(serde_json::Value::is_string)
        && title.starts_with(GUARDIAN_PROMPT);
    row.project_id.as_deref() == Some(input.project_id.as_str())
        && input
            .provider
            .is_none_or(|provider| row.provider == provider.as_str())
        && !hidden
            .iter()
            .any(|id| Some(id.as_str()) == row.session_id.as_deref())
        && (input.include_duplicates || !duplicate)
        && (input.include_approval_reviews || !approval_review)
}

/// Reciprocal rank fusion. Ties keep first-seen order.
fn fuse(lists: &[&[String]]) -> Vec<String> {
    let mut scores: Vec<(&str, f64)> = Vec::new();
    let mut at: HashMap<&str, usize> = HashMap::new();
    for list in lists {
        for (rank, id) in list.iter().enumerate() {
            let add = 1.0 / (RRF_K + rank as f64 + 1.0);
            match at.get(id.as_str()) {
                Some(index) => scores[*index].1 += add,
                None => {
                    at.insert(id, scores.len());
                    scores.push((id, add));
                }
            }
        }
    }
    scores.sort_by(|a, b| b.1.total_cmp(&a.1));
    scores.into_iter().map(|(id, _)| id.to_owned()).collect()
}

/// The matched passage's opening, without match markers: a semantic match
/// need not share a word with the query.
fn passage_preview(text: &str, chunk: i64) -> String {
    let passage = usize::try_from(chunk)
        .ok()
        .and_then(|chunk| message_passages("", 0, text).into_iter().nth(chunk))
        .map_or_else(
            || super::passages::flatten_text(text),
            |passage| passage.text,
        );
    if js::len16(&passage) > PREVIEW_UNITS {
        format!("{}…", js::slice16(&passage, 0, PREVIEW_UNITS))
    } else {
        passage
    }
}

/// `Number(score.toFixed(4))`.
fn to_fixed4(score: f64) -> f64 {
    format!("{score:.4}").parse().unwrap_or(score)
}
