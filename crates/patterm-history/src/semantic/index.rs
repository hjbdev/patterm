//! Turns the conversations the queue triggers mark into published passages.
//!
//! Every step reads stored, redacted history. Inference runs with no
//! connection held; its vectors and the published passages go through the
//! writer, checked against the queue generation so an edit, reimport or
//! deletion during inference is never overwritten by older text.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use serde::Serialize;
use sqlx::{FromRow, QueryBuilder, Sqlite};

use super::embedder::Embedder;
use super::model::{MODEL_KEY, to_blob};
use super::passages::{EMBEDDED_MESSAGE_FILTER, Passage, message_passages};
use crate::read::{IMPORT_STALE_MS, Reader};
use crate::{Error, History, Result, Writer, js};

/// Imports append in chunks; a conversation settles this long before it is
/// read, so it is not embedded halfway through an import.
const SETTLE_MS: f64 = 10_000.0;
/// Reconciliation queues history that is already stored, so it needs no settling.
const SETTLED_LONG_AGO: &str = "1970-01-01T00:00:00.000Z";
const BATCH_SIZE: usize = 8;
/// Characters, as SQLite's `substr` counts them.
const MAX_MESSAGE_CHARS: i64 = 4_000;
const RETRY_BASE_MS: f64 = 60_000.0;
const RETRY_MAX_MS: f64 = 6.0 * 60.0 * 60_000.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum IndexStep {
    Indexed,
    /// The conversation changed during inference; it stays queued.
    Stale,
    Removed,
    Failed,
    Interrupted,
    Idle,
    /// Work is queued but not yet settled, or an import is running.
    Waiting,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, FromRow)]
#[serde(rename_all = "camelCase")]
pub struct EmbeddingCounts {
    pub conversations: i64,
    pub indexed: i64,
    pub pending: i64,
    pub failed: i64,
    pub passages: i64,
    pub last_error: Option<String>,
}

#[derive(FromRow)]
struct Queued {
    conversation_id: String,
    generation: i64,
    attempts: i64,
    existing_id: Option<String>,
}

impl History {
    /// Embeds and publishes the newest settled conversation in the queue.
    /// Stops between batches once `keep_going` returns false.
    pub async fn embed_next(
        &self,
        embedder: &Arc<Embedder>,
        keep_going: impl Fn() -> bool,
    ) -> Result<IndexStep> {
        let reader = self.reader();
        let writer = self.writer();
        if reader.imports_active().await? {
            return Ok(IndexStep::Waiting);
        }
        let now = js::now_ms();
        let next: Option<Queued> = sqlx::query_as(
            "select q.conversation_id, q.generation, q.attempts, c.id as existing_id
            from history_embedding_queue q left join conversations c on c.id = q.conversation_id
            where (q.retry_after is null or q.retry_after <= ?) and q.marked_at <= ?
            order by c.updated_at is null, c.updated_at desc limit 1",
        )
        .bind(js::iso(now))
        .bind(js::iso(now - SETTLE_MS))
        .fetch_optional(&reader.pool)
        .await?;
        let Some(next) = next else {
            let waiting = sqlx::query("select 1 from history_embedding_queue limit 1")
                .fetch_optional(&reader.pool)
                .await?;
            return Ok(if waiting.is_some() {
                IndexStep::Waiting
            } else {
                IndexStep::Idle
            });
        };
        if next.existing_id.is_none() {
            // Passages and state went with the conversation through cascades.
            sqlx::query(
                "delete from history_embedding_queue where conversation_id = ? and generation = ?",
            )
            .bind(&next.conversation_id)
            .bind(next.generation)
            .execute(&writer.pool)
            .await?;
            return Ok(IndexStep::Removed);
        }
        let attempt = async {
            let passages = reader.passages(&next.conversation_id).await?;
            if !writer
                .embed_missing(embedder, &passages, &keep_going)
                .await?
            {
                return Ok(IndexStep::Interrupted);
            }
            let published = writer
                .publish_passages(&next.conversation_id, next.generation, &passages)
                .await?;
            Ok(if published {
                IndexStep::Indexed
            } else {
                IndexStep::Stale
            })
        };
        match attempt.await {
            Err(error) if !is_busy(&error) => {
                writer.record_embedding_failure(&next, &error).await?;
                Ok(IndexStep::Failed)
            }
            result => result,
        }
    }
}

impl Reader {
    pub async fn embedding_counts(&self) -> Result<EmbeddingCounts> {
        Ok(sqlx::query_as(
            "select
              (select count(*) from conversations) as conversations,
              (select count(*) from history_embedding_state where model_key = ?1) as indexed,
              (select count(*) from history_embedding_queue) as pending,
              (select count(*) from history_embedding_queue where last_error is not null) as failed,
              (select count(*) from history_embedding_passages where model_key = ?1) as passages,
              (select last_error from history_embedding_queue where last_error is not null
                order by retry_after desc limit 1) as last_error",
        )
        .bind(MODEL_KEY)
        .fetch_one(&self.pool)
        .await?)
    }

    /// A running import batch that is not yet stale holds back embedding.
    async fn imports_active(&self) -> Result<bool> {
        let since = js::iso(js::now_ms() - IMPORT_STALE_MS);
        Ok(sqlx::query(
            "select 1 from conversation_import_batches where status = 'running' and started_at > ? limit 1",
        )
        .bind(since)
        .fetch_optional(&self.pool)
        .await?
        .is_some())
    }

    async fn passages(&self, conversation_id: &str) -> Result<Vec<Passage>> {
        let sql = format!(
            "select id, seq, substr(history_text(text, dict_id), 1, {MAX_MESSAGE_CHARS}) from conversation_messages
            where conversation_id = ? and {EMBEDDED_MESSAGE_FILTER} order by seq"
        );
        let messages: Vec<(String, i64, String)> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(conversation_id)
            .fetch_all(&self.pool)
            .await?;
        Ok(messages
            .iter()
            .flat_map(|(id, seq, text)| message_passages(id, *seq, text))
            .collect())
    }
}

impl Writer {
    /// Catches what the triggers could not see: history from before
    /// embeddings, and queue rows for deleted conversations. Drops other
    /// model keys' vectors. Returns how many conversations it queued.
    pub async fn reconcile_embeddings(&self) -> Result<u64> {
        let mut tx = self.begin().await?;
        for table in [
            "history_embedding_passages",
            "history_embedding_state",
            "history_embedding_vectors",
        ] {
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "delete from {table} where model_key != ?"
            )))
            .bind(MODEL_KEY)
            .execute(&mut *tx)
            .await?;
        }
        sqlx::query(
            "delete from history_embedding_queue where conversation_id not in (select id from conversations)",
        )
        .execute(&mut *tx)
        .await?;
        let queued = sqlx::query(
            "insert into history_embedding_queue (conversation_id, marked_at)
            select id, ? from conversations
            where not exists (select 1 from history_embedding_state where conversation_id = conversations.id)
            on conflict(conversation_id) do nothing",
        )
        .bind(SETTLED_LONG_AGO)
        .execute(&mut *tx)
        .await?
        .rows_affected();
        tx.commit().await?;
        Ok(queued)
    }

    /// Drops every passage and vector and queues all history again. Queued
    /// generations advance, so a step embedding against the old vectors goes
    /// stale instead of publishing.
    pub async fn rebuild_embeddings(&self) -> Result<u64> {
        let mut tx = self.begin().await?;
        delete_embeddings(&mut tx).await?;
        sqlx::query(
            "update history_embedding_queue set generation = generation + 1, attempts = 0, retry_after = null, last_error = null",
        )
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        self.reconcile_embeddings().await
    }

    /// Drops every passage and vector, leaving all history queued.
    pub async fn clear_embeddings(&self) -> Result<()> {
        let mut tx = self.begin().await?;
        delete_embeddings(&mut tx).await?;
        sqlx::query(
            "insert into history_embedding_queue (conversation_id, marked_at) select id, ? from conversations where true
            on conflict(conversation_id) do update set generation = generation + 1",
        )
        .bind(SETTLED_LONG_AGO)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    /// Removes vectors no passage uses. Does nothing while anything is
    /// queued: a reimported conversation waits there to reuse its vectors.
    pub async fn collect_embedding_garbage(&self) -> Result<u64> {
        let mut tx = self.begin().await?;
        if sqlx::query("select 1 from history_embedding_queue limit 1")
            .fetch_optional(&mut *tx)
            .await?
            .is_some()
        {
            return Ok(0);
        }
        let removed = sqlx::query(
            "delete from history_embedding_vectors where model_key = ?1 and not exists (
              select 1 from history_embedding_passages p
              where p.model_key = ?1 and p.content_hash = history_embedding_vectors.content_hash)",
        )
        .bind(MODEL_KEY)
        .execute(&mut *tx)
        .await?
        .rows_affected();
        tx.commit().await?;
        Ok(removed)
    }

    /// Embeds the passages without a stored vector, a batch at a time.
    /// Vectors are keyed by content, so they are kept even if the
    /// conversation then changes. False when `keep_going` stopped it.
    async fn embed_missing(
        &self,
        embedder: &Arc<Embedder>,
        passages: &[Passage],
        keep_going: &impl Fn() -> bool,
    ) -> Result<bool> {
        let mut texts: HashMap<&str, &str> = HashMap::new();
        let mut hashes = Vec::new();
        for passage in passages {
            if texts.insert(&passage.content_hash, &passage.text).is_none() {
                hashes.push(passage.content_hash.as_str());
            }
        }
        let mut known = HashSet::new();
        for chunk in hashes.chunks(500) {
            let mut sql = QueryBuilder::<Sqlite>::new(
                "select content_hash from history_embedding_vectors where model_key = ",
            );
            sql.push_bind(MODEL_KEY).push(" and content_hash in (");
            let mut list = sql.separated(", ");
            for hash in chunk {
                list.push_bind(*hash);
            }
            sql.push(")");
            let rows: Vec<(String,)> = sql.build_query_as().fetch_all(&self.pool).await?;
            known.extend(rows.into_iter().map(|(hash,)| hash));
        }
        let missing: Vec<&str> = hashes
            .into_iter()
            .filter(|hash| !known.contains(*hash))
            .collect();
        for batch in missing.chunks(BATCH_SIZE) {
            if !keep_going() {
                return Ok(false);
            }
            let vectors = embedder
                .embed_passages(batch.iter().map(|hash| texts[hash].to_owned()).collect())
                .await?;
            let mut tx = self.begin().await?;
            for (hash, vector) in batch.iter().zip(vectors) {
                let Some(vector) = vector else { continue };
                sqlx::query(
                    "insert or ignore into history_embedding_vectors (model_key, content_hash, vector) values (?, ?, ?)",
                )
                .bind(MODEL_KEY)
                .bind(*hash)
                .bind(to_blob(&vector))
                .execute(&mut *tx)
                .await?;
            }
            tx.commit().await?;
        }
        Ok(true)
    }

    /// Replaces the conversation's passages, unless its queue generation
    /// moved on during inference. Passages without a vector are left out.
    async fn publish_passages(
        &self,
        conversation_id: &str,
        generation: i64,
        passages: &[Passage],
    ) -> Result<bool> {
        let mut tx = self.begin().await?;
        let current: Option<i64> = sqlx::query_scalar(
            "select generation from history_embedding_queue where conversation_id = ?",
        )
        .bind(conversation_id)
        .fetch_optional(&mut *tx)
        .await?;
        if current != Some(generation) {
            return Ok(false);
        }
        sqlx::query("delete from history_embedding_passages where conversation_id = ?")
            .bind(conversation_id)
            .execute(&mut *tx)
            .await?;
        let mut count = 0;
        for passage in passages {
            count += sqlx::query(
                "insert into history_embedding_passages (conversation_id, message_id, seq, chunk, model_key, content_hash)
                select ?1, ?2, ?3, ?4, ?5, ?6
                where exists (select 1 from history_embedding_vectors where model_key = ?5 and content_hash = ?6)",
            )
            .bind(conversation_id)
            .bind(&passage.message_id)
            .bind(passage.seq)
            .bind(passage.chunk)
            .bind(MODEL_KEY)
            .bind(&passage.content_hash)
            .execute(&mut *tx)
            .await?
            .rows_affected();
        }
        sqlx::query(
            "insert into history_embedding_state (conversation_id, model_key, passage_count, indexed_at) values (?, ?, ?, ?)
            on conflict(conversation_id) do update set model_key = excluded.model_key,
              passage_count = excluded.passage_count, indexed_at = excluded.indexed_at",
        )
        .bind(conversation_id)
        .bind(MODEL_KEY)
        .bind(i64::try_from(count).unwrap_or(i64::MAX))
        .bind(js::now_iso())
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            "delete from history_embedding_queue where conversation_id = ? and generation = ?",
        )
        .bind(conversation_id)
        .bind(generation)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(true)
    }

    async fn record_embedding_failure(&self, queued: &Queued, error: &Error) -> Result<()> {
        let delay = RETRY_MAX_MS.min(RETRY_BASE_MS * 2f64.powf(queued.attempts as f64));
        let message = error.to_string();
        sqlx::query(
            "update history_embedding_queue set attempts = attempts + 1, last_error = ?, retry_after = ?
            where conversation_id = ? and generation = ?",
        )
        .bind(js::slice16(&message, 0, 500).as_ref())
        .bind(js::iso(js::now_ms() + delay))
        .bind(&queued.conversation_id)
        .bind(queued.generation)
        .execute(&self.pool)
        .await?;
        Ok(())
    }
}

async fn delete_embeddings(tx: &mut sqlx::Transaction<'static, Sqlite>) -> Result<()> {
    for table in [
        "history_embedding_passages",
        "history_embedding_state",
        "history_embedding_vectors",
    ] {
        sqlx::query(sqlx::AssertSqlSafe(format!("delete from {table}")))
            .execute(&mut **tx)
            .await?;
    }
    Ok(())
}

/// Contention with an import, which the caller retries, not a failure.
fn is_busy(error: &Error) -> bool {
    let Error::Database(error) = error else {
        return false;
    };
    error
        .as_database_error()
        .and_then(|error| error.code())
        .and_then(|code| code.parse::<i32>().ok())
        .is_some_and(|code| {
            matches!(
                code & 0xff,
                libsqlite3_sys::SQLITE_BUSY | libsqlite3_sys::SQLITE_LOCKED
            )
        })
}
