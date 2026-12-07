//! The single history writer. Every change that alters what the keyword
//! index reads removes the old projection from the index, changes the rows
//! and indexes the new projection in one transaction, so the index always
//! matches the rows.

use std::sync::{Arc, Mutex};

use serde::Deserialize;
use serde_json::Value;
use sqlx::{Sqlite, SqliteConnection, SqlitePool, Transaction};

use crate::codec::{Dictionaries, Encoder, RAW_BELOW, Stored, train};
use crate::link::OPENCODE_BACKING_REASON;
use crate::{HEADER_DOCS, Result};

/// Messages per transaction when appending, as the TypeScript importer did.
const APPEND_CHUNK: usize = 500;
/// Recent messages sampled when retraining the dictionary.
const TRAINING_MESSAGES: i64 = 6000;

#[derive(Debug, Clone, Default, Deserialize)]
pub struct NewConversation {
    pub id: String,
    pub provider: String,
    pub provider_conversation_id: Option<String>,
    pub project_id: Option<String>,
    pub session_id: Option<String>,
    pub process_id: Option<String>,
    pub worktree_id: Option<String>,
    pub source_file_id: Option<String>,
    pub title: Option<String>,
    pub cwd: Option<String>,
    pub provider_version: Option<String>,
    pub started_at: Option<String>,
    pub updated_at: Option<String>,
    pub ended_at: Option<String>,
    pub status: String,
    pub link_confidence: Option<f64>,
    pub link_reason: Option<String>,
    pub metadata: String,
    pub created_at: String,
    pub imported_at: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct NewMessage {
    pub id: String,
    pub provider_message_id: Option<String>,
    pub parent_provider_message_id: Option<String>,
    pub turn_id: Option<String>,
    pub seq: i64,
    pub role: String,
    pub kind: String,
    pub text: String,
    pub tool_name: Option<String>,
    pub tool_status: Option<String>,
    pub tool_input_summary: Option<String>,
    pub tool_output_summary: Option<String>,
    pub redaction_count: i64,
    pub token_count: Option<i64>,
    pub provider_created_at: Option<String>,
    pub metadata: String,
    pub created_at: String,
}

#[derive(Clone, Copy)]
pub(crate) enum MessageWrite<'a> {
    Replace(&'a [NewMessage]),
    Append(&'a [NewMessage]),
}

/// Index rows a change affects, as a filter on `history_search_documents`.
pub(crate) enum Documents<'a> {
    /// A conversation's header and messages.
    Conversation(&'a str),
    /// A conversation's messages.
    Messages(&'a str),
    /// One header or message.
    One(i64),
    /// Messages with doc IDs in a range.
    Range(i64, i64),
}

impl Documents<'_> {
    async fn change(&self, tx: &mut SqliteConnection, delete: bool) -> Result<()> {
        let (insert, select) = if delete {
            (
                "conversation_history_fts, rowid, kind, owner_id, conversation_id, project_id, title, body",
                "'delete', rowid, kind, owner_id, conversation_id, project_id, title, body",
            )
        } else {
            (
                "rowid, kind, owner_id, conversation_id, project_id, title, body",
                "rowid, kind, owner_id, conversation_id, project_id, title, body",
            )
        };
        let filter = match self {
            Self::Conversation(_) => "conversation_id = ?1",
            Self::Messages(_) => "conversation_id = ?1 and rowid <= ?2",
            Self::One(_) => "rowid = ?1",
            Self::Range(..) => "rowid between ?1 and ?2",
        };
        let sql = format!(
            "insert into conversation_history_fts ({insert}) select {select} from history_search_documents where {filter}"
        );
        let query = sqlx::query(sqlx::AssertSqlSafe(sql));
        let query = match *self {
            Self::Conversation(id) => query.bind(id),
            Self::Messages(id) => query.bind(id).bind(HEADER_DOCS),
            Self::One(doc) => query.bind(doc),
            Self::Range(first, last) => query.bind(first).bind(last),
        };
        query.execute(tx).await?;
        Ok(())
    }

    pub(crate) async fn unindex(&self, tx: &mut SqliteConnection) -> Result<()> {
        self.change(tx, true).await
    }

    pub(crate) async fn index(&self, tx: &mut SqliteConnection) -> Result<()> {
        self.change(tx, false).await
    }
}

/// A stored conversation's header document, and whether its message
/// documents change with the new row: they carry its title, and a backing
/// transcript has none (see `history_search_documents`).
async fn existing(
    tx: &mut SqliteConnection,
    conversation: &NewConversation,
) -> Result<Option<(i64, bool)>> {
    Ok(sqlx::query_as(
        "select doc_id, title is not ?2 or (link_reason is ?3) <> (?4 is ?3) from conversations where id = ?1",
    )
    .bind(&conversation.id)
    .bind(&conversation.title)
    .bind(OPENCODE_BACKING_REASON)
    .bind(&conversation.link_reason)
    .fetch_optional(tx)
    .await?)
}

/// Owns every write to `history.db`, through a pool of one connection.
pub struct Writer {
    pub(crate) pool: SqlitePool,
    dictionaries: Arc<Dictionaries>,
    encoder: Mutex<Option<Encoder>>,
}

impl Writer {
    pub(crate) async fn new(pool: SqlitePool, dictionaries: Arc<Dictionaries>) -> Result<Self> {
        let stored: Vec<(i64, Vec<u8>)> =
            sqlx::query_as("select id, dictionary from history_dictionaries order by id")
                .fetch_all(&pool)
                .await?;
        for (id, bytes) in &stored {
            dictionaries.insert(*id, bytes);
        }
        let encoder = stored.last().map(|(id, bytes)| Encoder::new(*id, bytes));
        Ok(Self {
            pool,
            dictionaries,
            encoder: Mutex::new(encoder),
        })
    }

    pub(crate) async fn begin(&self) -> Result<Transaction<'static, Sqlite>> {
        Ok(self.pool.begin_with("begin immediate").await?)
    }

    /// Inserts a conversation, or refreshes an existing one's fields. The
    /// provider identity, creation time and session title stay as they were.
    pub async fn upsert_conversation(&self, conversation: &NewConversation) -> Result<()> {
        let mut tx = self.begin().await?;
        let existing = existing(&mut tx, conversation).await?;
        let redo_messages = existing.is_some_and(|(_, redo)| redo);
        if let Some((doc, _)) = existing {
            Documents::One(doc).unindex(&mut tx).await?;
            if redo_messages {
                Documents::Messages(&conversation.id)
                    .unindex(&mut tx)
                    .await?;
            }
        }
        let doc = write_conversation(&mut tx, conversation).await?;
        Documents::One(doc).index(&mut tx).await?;
        if redo_messages {
            Documents::Messages(&conversation.id).index(&mut tx).await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// Replaces all of a conversation's messages.
    pub async fn replace_messages(
        &self,
        conversation_id: &str,
        messages: &[NewMessage],
    ) -> Result<()> {
        let mut tx = self.begin().await?;
        Documents::Messages(conversation_id)
            .unindex(&mut tx)
            .await?;
        sqlx::query("delete from conversation_messages where conversation_id = ?")
            .bind(conversation_id)
            .execute(&mut *tx)
            .await?;
        for message in messages {
            let encoded = self.encode(message)?;
            write_message(&mut tx, conversation_id, message, encoded).await?;
        }
        Documents::Messages(conversation_id).index(&mut tx).await?;
        tx.commit().await?;
        Ok(())
    }

    /// Adds messages after a conversation's last, a chunk per transaction.
    pub async fn append_messages(
        &self,
        conversation_id: &str,
        messages: &[NewMessage],
    ) -> Result<()> {
        for chunk in messages.chunks(APPEND_CHUNK) {
            let mut tx = self.begin().await?;
            let mut docs = Vec::with_capacity(chunk.len());
            for message in chunk {
                let encoded = self.encode(message)?;
                docs.push(write_message(&mut tx, conversation_id, message, encoded).await?);
            }
            if let (Some(first), Some(last)) = (docs.first(), docs.last()) {
                Documents::Range(*first, *last).index(&mut tx).await?;
            }
            tx.commit().await?;
        }
        Ok(())
    }

    /// Deletes a conversation and everything stored with it, leaving a
    /// tombstone so a later import does not bring it back.
    pub async fn delete_conversation(&self, id: &str) -> Result<bool> {
        let mut tx = self.begin().await?;
        let found: Option<(String, Option<String>, Option<String>)> =
            sqlx::query_as("select provider, provider_conversation_id, source_file_id from conversations where id = ?")
                .bind(id)
                .fetch_optional(&mut *tx)
                .await?;
        let Some((provider, provider_conversation_id, source_file_id)) = found else {
            return Ok(false);
        };
        if let Some(provider_conversation_id) = provider_conversation_id {
            sqlx::query(
                "insert into conversation_deletions (id, provider, provider_conversation_id, source_file_id, deleted_at, reason)
                values (?, ?, ?, ?, strftime('%Y-%m-%dT%H:%M:%fZ', 'now'), 'user_deleted_local_copy')
                on conflict(provider, provider_conversation_id) do update set source_file_id = excluded.source_file_id,
                  deleted_at = excluded.deleted_at, reason = excluded.reason",
            )
            .bind(uuid::Uuid::new_v4().to_string())
            .bind(provider)
            .bind(provider_conversation_id)
            .bind(source_file_id)
            .execute(&mut *tx)
            .await?;
        }
        Documents::Conversation(id).unindex(&mut tx).await?;
        sqlx::query("delete from conversations where id = ?")
            .bind(id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(true)
    }

    /// Writes a conversation's row and its messages in one transaction, so a
    /// failed write cannot leave a fresh row over stale messages. `Append`
    /// adds messages after the stored ones; `Replace` swaps them all.
    pub(crate) async fn save_conversation(
        &self,
        conversation: &NewConversation,
        messages: MessageWrite<'_>,
    ) -> Result<()> {
        let id = conversation.id.as_str();
        let mut tx = self.begin().await?;
        let existing = existing(&mut tx, conversation).await?;
        let redo_messages = existing.is_some_and(|(_, redo)| redo);
        if let Some((doc, _)) = existing {
            Documents::One(doc).unindex(&mut tx).await?;
        }
        let rows = match messages {
            MessageWrite::Replace(rows) => {
                if existing.is_some() {
                    Documents::Messages(id).unindex(&mut tx).await?;
                    sqlx::query("delete from conversation_messages where conversation_id = ?")
                        .bind(id)
                        .execute(&mut *tx)
                        .await?;
                }
                rows
            }
            MessageWrite::Append(rows) => {
                if redo_messages {
                    Documents::Messages(id).unindex(&mut tx).await?;
                }
                rows
            }
        };
        let doc = write_conversation(&mut tx, conversation).await?;
        let mut docs = Vec::with_capacity(rows.len());
        for message in rows {
            let encoded = self.encode(message)?;
            docs.push(write_message(&mut tx, id, message, encoded).await?);
        }
        Documents::One(doc).index(&mut tx).await?;
        match (messages, docs.first(), docs.last()) {
            (MessageWrite::Replace(_), ..) => Documents::Messages(id).index(&mut tx).await?,
            (MessageWrite::Append(_), ..) if redo_messages => {
                Documents::Messages(id).index(&mut tx).await?
            }
            (MessageWrite::Append(_), Some(first), Some(last)) => {
                Documents::Range(*first, *last).index(&mut tx).await?;
            }
            _ => {}
        }
        tx.commit().await?;
        Ok(())
    }

    /// Strips an OpenCode backing transcript to its usage: no messages,
    /// media or session link, filed under the OpenCode conversation's project.
    pub(crate) async fn clear_backing_transcript(
        &self,
        id: &str,
        project_id: Option<&str>,
        reason: &str,
    ) -> Result<()> {
        let mut tx = self.begin().await?;
        let Some(doc): Option<i64> =
            sqlx::query_scalar("select doc_id from conversations where id = ?")
                .bind(id)
                .fetch_optional(&mut *tx)
                .await?
        else {
            return Ok(());
        };
        Documents::Conversation(id).unindex(&mut tx).await?;
        for sql in [
            "delete from conversation_messages where conversation_id = ?",
            "delete from conversation_media where conversation_id = ?",
        ] {
            sqlx::query(sql).bind(id).execute(&mut *tx).await?;
        }
        sqlx::query(
            "update conversations set project_id = ?, session_id = null, process_id = null, worktree_id = null,
              link_confidence = 1, link_reason = ? where id = ?",
        )
        .bind(project_id)
        .bind(reason)
        .bind(id)
        .execute(&mut *tx)
        .await?;
        Documents::One(doc).index(&mut tx).await?;
        tx.commit().await?;
        Ok(())
    }

    /// Deletes a project's conversations, each leaving a tombstone, and its
    /// import batches. Returns how many conversations went.
    pub async fn delete_project_history(&self, project_id: &str) -> Result<u64> {
        let ids: Vec<String> =
            sqlx::query_scalar("select id from conversations where project_id = ?")
                .bind(project_id)
                .fetch_all(&self.pool)
                .await?;
        for id in &ids {
            self.delete_conversation(id).await?;
        }
        sqlx::query("delete from conversation_import_batches where project_id = ?")
            .bind(project_id)
            .execute(&self.pool)
            .await?;
        Ok(ids.len() as u64)
    }

    /// Forgets every imported conversation and import record, tombstones
    /// and quota windows included, so the next import starts from nothing.
    pub async fn reset_imports(&self) -> Result<u64> {
        let mut tx = self.begin().await?;
        let count: i64 = sqlx::query_scalar("select count(*) from conversations")
            .fetch_one(&mut *tx)
            .await?;
        sqlx::query(
            "insert into conversation_history_fts (conversation_history_fts) values ('delete-all')",
        )
        .execute(&mut *tx)
        .await?;
        for stmt in [
            "delete from conversations",
            "delete from conversation_deletions",
            "delete from conversation_import_watermarks",
            "delete from conversation_import_files",
            "delete from conversation_import_batches",
            "delete from provider_rate_limits",
            "delete from provider_rate_limit_readings",
        ] {
            sqlx::query(stmt).execute(&mut *tx).await?;
        }
        tx.commit().await?;
        Ok(count as u64)
    }

    /// Trains a dictionary on recent messages and writes new rows with it,
    /// returning its ID, or `None` when there is too little text to train on.
    /// Older rows keep theirs until [`Writer::prune_dictionaries`] finds it
    /// unused.
    pub async fn train_dictionary(&self) -> Result<Option<i64>> {
        let rows: Vec<(String, Option<String>, Option<String>, String)> = sqlx::query_as(
            "select history_text(text, dict_id), history_text(tool_input_summary, dict_id),
              history_text(tool_output_summary, dict_id), history_text(metadata, dict_id)
            from conversation_messages order by doc_id desc limit ?",
        )
        .bind(TRAINING_MESSAGES)
        .fetch_all(&self.pool)
        .await?;
        let samples: Vec<Vec<u8>> = rows
            .into_iter()
            .flat_map(|(text, input, output, metadata)| [Some(text), input, output, Some(metadata)])
            .flatten()
            .filter(|value| value.len() >= RAW_BELOW)
            .map(String::into_bytes)
            .collect();
        match train(&samples) {
            Some(dictionary) => Ok(Some(self.install_dictionary(&dictionary).await?)),
            None => Ok(None),
        }
    }

    /// Stores a dictionary and makes it the one new rows use.
    pub(crate) async fn install_dictionary(&self, bytes: &[u8]) -> Result<i64> {
        let id: i64 = sqlx::query_scalar(
            "insert into history_dictionaries (dictionary, created_at)
            values (?, strftime('%Y-%m-%dT%H:%M:%fZ', 'now')) returning id",
        )
        .bind(bytes)
        .fetch_one(&self.pool)
        .await?;
        // Only after the commit: a rolled-back ID could be reused.
        self.dictionaries.insert(id, bytes);
        *self
            .encoder
            .lock()
            .unwrap_or_else(|poison| poison.into_inner()) = Some(Encoder::new(id, bytes));
        Ok(id)
    }

    /// Deletes dictionaries no row uses, other than the current one. Their
    /// decoders stay cached: a reader's older snapshot may still need them,
    /// and IDs are never reused.
    pub async fn prune_dictionaries(&self) -> Result<u64> {
        let current = self
            .encoder
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .as_ref()
            .map(|e| e.id);
        let deleted = sqlx::query(
            "delete from history_dictionaries where id is not ?
            and not exists (select 1 from conversation_messages where dict_id = history_dictionaries.id)",
        )
        .bind(current)
        .execute(&self.pool)
        .await?;
        Ok(deleted.rows_affected())
    }

    pub(crate) fn encode(&self, message: &NewMessage) -> Result<Encoded> {
        let mut guard = self
            .encoder
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let Some(encoder) = guard.as_mut() else {
            return Ok(Encoded {
                dict_id: None,
                text: Stored::Text(message.text.clone()),
                input: message.tool_input_summary.clone().map(Stored::Text),
                output: message.tool_output_summary.clone().map(Stored::Text),
                metadata: Stored::Text(message.metadata.clone()),
            });
        };
        let mut encode = |value: &String| encoder.encode(value.clone());
        Ok(Encoded {
            text: encode(&message.text)?,
            input: message
                .tool_input_summary
                .as_ref()
                .map(&mut encode)
                .transpose()?,
            output: message
                .tool_output_summary
                .as_ref()
                .map(&mut encode)
                .transpose()?,
            metadata: encode(&message.metadata)?,
            dict_id: Some(encoder.id),
        })
    }
}

/// A message's payloads as stored.
pub(crate) struct Encoded {
    dict_id: Option<i64>,
    text: Stored,
    input: Option<Stored>,
    output: Option<Stored>,
    metadata: Stored,
}

impl Encoded {
    pub(crate) fn stored_bytes(&self) -> u64 {
        let size = |value: &Stored| match value {
            Stored::Text(text) => text.len(),
            Stored::Frame(frame) => frame.len(),
        };
        (size(&self.text)
            + self.input.as_ref().map_or(0, size)
            + self.output.as_ref().map_or(0, size)
            + size(&self.metadata)) as u64
    }
}

type Query<'q> = sqlx::query::Query<'q, Sqlite, sqlx::sqlite::SqliteArguments>;

fn bind_stored(query: Query<'_>, value: Option<Stored>) -> Query<'_> {
    match value {
        None => query.bind(None::<String>),
        Some(Stored::Text(text)) => query.bind(text),
        Some(Stored::Frame(frame)) => query.bind(frame),
    }
}

/// Inserts or refreshes a conversation row, returning its doc ID. The index
/// is the caller's to update.
pub(crate) async fn write_conversation(
    tx: &mut SqliteConnection,
    c: &NewConversation,
) -> Result<i64> {
    Ok(sqlx::query_scalar(
        "insert into conversations (id, provider, provider_conversation_id, project_id, session_id, process_id,
          worktree_id, source_file_id, title, cwd, provider_version, started_at, updated_at, ended_at, status,
          link_confidence, link_reason, metadata, created_at, imported_at, search_metadata)
        values (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
        on conflict(id) do update set project_id = excluded.project_id, session_id = excluded.session_id,
          process_id = excluded.process_id, worktree_id = excluded.worktree_id, source_file_id = excluded.source_file_id,
          title = excluded.title, cwd = excluded.cwd, provider_version = excluded.provider_version,
          started_at = excluded.started_at, updated_at = excluded.updated_at, ended_at = excluded.ended_at,
          status = excluded.status, link_confidence = excluded.link_confidence, link_reason = excluded.link_reason,
          metadata = excluded.metadata, imported_at = excluded.imported_at, search_metadata = excluded.search_metadata
        returning doc_id",
    )
    .bind(&c.id)
    .bind(&c.provider)
    .bind(&c.provider_conversation_id)
    .bind(&c.project_id)
    .bind(&c.session_id)
    .bind(&c.process_id)
    .bind(&c.worktree_id)
    .bind(&c.source_file_id)
    .bind(&c.title)
    .bind(&c.cwd)
    .bind(&c.provider_version)
    .bind(&c.started_at)
    .bind(&c.updated_at)
    .bind(&c.ended_at)
    .bind(&c.status)
    .bind(c.link_confidence)
    .bind(&c.link_reason)
    .bind(&c.metadata)
    .bind(&c.created_at)
    .bind(&c.imported_at)
    .bind(search_metadata(&c.metadata))
    .fetch_one(tx)
    .await?)
}

/// Inserts one message row, returning its doc ID. The index is the caller's
/// to update.
pub(crate) async fn write_message(
    tx: &mut SqliteConnection,
    conversation_id: &str,
    m: &NewMessage,
    encoded: Encoded,
) -> Result<i64> {
    let query = sqlx::query(
        "insert into conversation_messages (id, conversation_id, provider_message_id, parent_provider_message_id,
          turn_id, seq, role, kind, tool_name, tool_status, redaction_count, token_count, provider_created_at,
          created_at, dict_id, text, tool_input_summary, tool_output_summary, metadata)
        values (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
        returning doc_id",
    )
    .bind(&m.id)
    .bind(conversation_id)
    .bind(&m.provider_message_id)
    .bind(&m.parent_provider_message_id)
    .bind(&m.turn_id)
    .bind(m.seq)
    .bind(&m.role)
    .bind(&m.kind)
    .bind(&m.tool_name)
    .bind(&m.tool_status)
    .bind(m.redaction_count)
    .bind(m.token_count)
    .bind(&m.provider_created_at)
    .bind(&m.created_at)
    .bind(encoded.dict_id);
    let query = bind_stored(query, Some(encoded.text));
    let query = bind_stored(query, encoded.input);
    let query = bind_stored(query, encoded.output);
    let row = bind_stored(query, Some(encoded.metadata))
        .fetch_one(tx)
        .await?;
    Ok(sqlx::Row::try_get(&row, 0)?)
}

/// The metadata's keys and values, one per line, in the order the
/// TypeScript index flattened `JSON.parse`'s result. Unparsable metadata is
/// indexed as it is.
pub(crate) fn search_metadata(metadata: &str) -> String {
    let mut parts = Vec::new();
    match serde_json::from_str::<Value>(metadata) {
        Ok(value) => flatten(&crate::js::js_value(value), &mut parts),
        Err(_) => parts.push(metadata.to_owned()),
    }
    parts.retain(|part| !part.is_empty());
    parts.join("\n")
}

fn flatten(value: &Value, out: &mut Vec<String>) {
    match value {
        Value::Null => {}
        Value::Bool(flag) => out.push(flag.to_string()),
        Value::Number(number) => {
            out.push(crate::js::js_number(number.as_f64().unwrap_or(f64::NAN)))
        }
        Value::String(text) => out.push(text.clone()),
        Value::Array(items) => items.iter().for_each(|item| flatten(item, out)),
        Value::Object(object) => {
            for (key, nested) in object {
                out.push(key.clone());
                flatten(nested, out);
            }
        }
    }
}
