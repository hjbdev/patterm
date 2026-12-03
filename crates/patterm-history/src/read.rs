//! Conversation reads: the shapes `history_list` and `history_get` return.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use sqlx::{FromRow, QueryBuilder, Row, Sqlite, SqliteConnection, SqlitePool};

use crate::Result;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Provider {
    Claude,
    Codex,
    Opencode,
    Agy,
}

impl Provider {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
            Self::Opencode => "opencode",
            Self::Agy => "agy",
        }
    }
}

/// What the app database knows about a conversation's Patterm session, for
/// the resumable overlay.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionState {
    pub id: String,
    pub role: String,
    pub exited_at: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct ListQuery {
    pub project_id: Option<String>,
    pub provider: Option<Provider>,
    pub session_id: Option<String>,
    /// The /resume picker: hides subagent and routine conversations and
    /// orders by the later of last activity and when the session closed.
    pub resumable: bool,
    pub limit: i64,
    pub offset: i64,
}

impl Default for ListQuery {
    fn default() -> Self {
        Self {
            project_id: None,
            provider: None,
            session_id: None,
            resumable: false,
            limit: 30,
            offset: 0,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct GetQuery {
    pub conversation_id: String,
    /// Centres the page on this message.
    pub anchor_message_id: Option<String>,
    pub limit: i64,
    pub offset: i64,
}

impl Default for GetQuery {
    fn default() -> Self {
        Self {
            conversation_id: String::new(),
            anchor_message_id: None,
            limit: 80,
            offset: 0,
        }
    }
}

/// A JSON column as `JSON.parse` would read it, or `{}` when it does not parse.
#[derive(Debug, Clone, Serialize)]
#[serde(transparent)]
pub struct Json(pub serde_json::Value);

impl From<String> for Json {
    fn from(text: String) -> Self {
        Self(serde_json::from_str(&text).map_or_else(|_| serde_json::json!({}), js_value))
    }
}

/// A parsed value as JavaScript holds it: objects list array-index keys
/// first, in numeric order, and `-0` reads back as `0`.
pub(crate) fn js_value(value: serde_json::Value) -> serde_json::Value {
    use serde_json::Value;
    match value {
        Value::Number(n) if n.as_f64() == Some(0.0) && n.is_f64() => Value::from(0),
        Value::Array(items) => Value::Array(items.into_iter().map(js_value).collect()),
        Value::Object(object) => {
            let index = |key: &str| {
                key.parse::<u32>()
                    .ok()
                    .filter(|n| *n != u32::MAX && n.to_string() == key)
            };
            let mut entries: Vec<_> = object.into_iter().collect();
            entries.sort_by_key(|(key, _)| index(key).map_or((1, 0), |n| (0, n)));
            Value::Object(
                entries
                    .into_iter()
                    .map(|(key, value)| (key, js_value(value)))
                    .collect(),
            )
        }
        other => other,
    }
}

#[derive(Debug, Clone, Serialize, FromRow)]
#[serde(rename_all = "camelCase")]
pub struct Conversation {
    pub id: String,
    pub provider: String,
    pub provider_conversation_id: Option<String>,
    pub project_id: Option<String>,
    pub session_id: Option<String>,
    pub process_id: Option<String>,
    pub worktree_id: Option<String>,
    pub source_file_id: Option<String>,
    /// The session's title when it has one, else the native title.
    pub title: Option<String>,
    pub native_title: Option<String>,
    pub cwd: Option<String>,
    pub provider_version: Option<String>,
    pub started_at: Option<String>,
    pub updated_at: Option<String>,
    pub ended_at: Option<String>,
    pub status: String,
    pub link_confidence: Option<f64>,
    pub link_reason: Option<String>,
    #[sqlx(try_from = "String")]
    pub metadata: Json,
    pub created_at: String,
    pub imported_at: String,
    pub message_count: i64,
    /// Only in resumable listings.
    #[sqlx(skip)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_closed_at: Option<Option<String>>,
}

#[derive(Debug, Clone, Serialize, FromRow)]
#[serde(rename_all = "camelCase")]
pub struct Message {
    pub id: String,
    pub conversation_id: String,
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
    #[sqlx(try_from = "String")]
    pub metadata: Json,
    pub created_at: String,
    #[sqlx(skip)]
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub media: Vec<Media>,
}

#[derive(Debug, Clone, Serialize, FromRow)]
#[serde(rename_all = "camelCase")]
pub struct Media {
    #[serde(skip)]
    message_seq: i64,
    pub kind: String,
    pub mime: String,
    pub sha256: String,
    pub size_bytes: Option<i64>,
    pub name: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ConversationList {
    pub conversations: Vec<Conversation>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ConversationPage {
    pub conversation: Option<Conversation>,
    pub messages: Vec<Message>,
    /// The offset actually read, after any anchor; absent when the
    /// conversation does not exist.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub offset: Option<i64>,
}

/// A conversation's columns as `c`, with its visible message count.
pub(crate) fn conversation_columns(quiet: bool) -> String {
    format!(
        "c.id, c.provider, c.provider_conversation_id, c.project_id, c.session_id, c.process_id, c.worktree_id,
        c.source_file_id, case when c.session_title <> '' then c.session_title else c.title end as title,
        c.title as native_title, c.cwd, c.provider_version, c.started_at, c.updated_at, c.ended_at, c.status,
        c.link_confidence, c.link_reason, c.metadata, c.created_at, c.imported_at,
        (select count(*) from conversation_messages m where m.conversation_id = c.id and {}) as message_count",
        visible(quiet, "m")
    )
}

const MESSAGE_COLUMNS: &str = "m.id, m.conversation_id, m.provider_message_id, m.parent_provider_message_id, m.turn_id,
    m.seq, m.role, m.kind, history_text(m.text, m.dict_id) as text, m.tool_name, m.tool_status,
    history_text(m.tool_input_summary, m.dict_id) as tool_input_summary,
    history_text(m.tool_output_summary, m.dict_id) as tool_output_summary, m.redaction_count, m.token_count,
    m.provider_created_at, history_text(m.metadata, m.dict_id) as metadata, m.created_at";

/// Messages a reader may see, `m` naming a `conversation_messages` row.
/// An early import can store a Claude reply before Patterm records it as a
/// quiet `NO_REPLY`; those stay hidden once recorded. `NO_REPLY` is shorter
/// than the compression threshold, so it is always stored as plain text and
/// the typeof test skips every compressed value without reading it.
pub(crate) fn visible(quiet: bool, m: &str) -> String {
    if !quiet {
        return "1".to_owned();
    }
    format!(
        "(case when {m}.role = 'assistant' and {m}.kind = 'message' and typeof({m}.text) = 'text' and {m}.text = 'NO_REPLY'
          and json_extract(history_text({m}.metadata, {m}.dict_id), '$.source') = 'claude-jsonl'
        then not history_quiet_reply((select provider_conversation_id from conversations where id = {m}.conversation_id),
          json_extract(history_text({m}.metadata, {m}.dict_id), '$.nativeMessageId'))
        else 1 end)"
    )
}

/// Search's quiet replies: the few `NO_REPLY` rows, through their partial
/// index, that the overlay hides.
pub(crate) fn hidden_messages(quiet: bool) -> Option<String> {
    quiet.then(|| {
        format!(
            "select m.doc_id from conversation_messages m where m.text = 'NO_REPLY' and not {}",
            visible(true, "m")
        )
    })
}

/// Read-only access to history, over a pool of WAL readers.
pub struct Reader {
    pub(crate) pool: SqlitePool,
    pub(crate) quiet: bool,
}

impl Reader {
    pub(crate) fn new(pool: SqlitePool, quiet: bool) -> Self {
        Self { pool, quiet }
    }

    pub async fn find_conversation(&self, id: &str) -> Result<Option<Conversation>> {
        self.conversation_in(&mut *self.pool.acquire().await?, id)
            .await
    }

    async fn conversation_in(
        &self,
        connection: &mut SqliteConnection,
        id: &str,
    ) -> Result<Option<Conversation>> {
        let sql = format!(
            "select {} from conversations c where c.id = ?",
            conversation_columns(self.quiet)
        );
        Ok(sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(id)
            .fetch_optional(connection)
            .await?)
    }

    /// Conversations with at least one message, newest first.
    pub async fn list(
        &self,
        query: &ListQuery,
        sessions: &[SessionState],
    ) -> Result<ConversationList> {
        let mut sql = QueryBuilder::<Sqlite>::new("");
        if query.resumable {
            let closed: Vec<_> = sessions
                .iter()
                .filter_map(|s| {
                    s.exited_at
                        .as_deref()
                        .filter(|at| !at.is_empty())
                        .map(|at| [s.id.as_str(), at])
                })
                .collect();
            sql.push(
                "with session_closed as materialized (select json_extract(value, '$[0]') as id,
                json_extract(value, '$[1]') as exited_at from json_each(",
            )
            .push_bind(serde_json::to_string(&closed).unwrap_or_default())
            .push(")) ");
        }
        sql.push("select ").push(conversation_columns(self.quiet));
        if query.resumable {
            sql.push(", session_closed.exited_at as session_closed_at from conversations c")
                .push(" left join session_closed on session_closed.id = c.session_id");
        } else {
            sql.push(" from conversations c");
        }
        sql.push(
            " where exists (select 1 from conversation_messages where conversation_id = c.id)",
        );
        if let Some(project) = &query.project_id {
            sql.push(" and c.project_id = ").push_bind(project.clone());
        }
        if let Some(provider) = query.provider {
            sql.push(" and c.provider = ").push_bind(provider.as_str());
        }
        if let Some(session) = &query.session_id {
            sql.push(" and c.session_id = ").push_bind(session.clone());
        }
        if query.resumable {
            sql.push(" and ");
            not_hidden(&mut sql, sessions);
            sql.push(" order by max(coalesce(c.updated_at, c.imported_at), coalesce(session_closed.exited_at, '')) desc");
        } else {
            sql.push(" order by coalesce(c.updated_at, c.imported_at) desc");
        }
        sql.push(" limit ")
            .push_bind(query.limit)
            .push(" offset ")
            .push_bind(query.offset);
        let rows = sql.build().fetch_all(&self.pool).await?;
        let mut conversations = Vec::with_capacity(rows.len());
        for row in rows {
            let mut conversation = Conversation::from_row(&row)?;
            if query.resumable {
                conversation.session_closed_at = Some(row.try_get("session_closed_at")?);
            }
            conversations.push(conversation);
        }
        Ok(ConversationList { conversations })
    }

    /// One conversation and a page of its visible messages, oldest first.
    pub async fn get(&self, query: &GetQuery) -> Result<ConversationPage> {
        // One read transaction, so the page and its media match.
        let mut snapshot = self.pool.begin().await?;
        let mut offset = query.offset;
        if let Some(anchor) = &query.anchor_message_id {
            let sql = format!(
                "select (select count(*) from conversation_messages m
                  where m.conversation_id = a.conversation_id and m.seq < a.seq and {})
                from conversation_messages a where a.id = ? and a.conversation_id = ?",
                visible(self.quiet, "m")
            );
            let before: Option<i64> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
                .bind(anchor)
                .bind(&query.conversation_id)
                .fetch_optional(&mut *snapshot)
                .await?;
            if let Some(before) = before {
                offset = (before - query.limit.div_euclid(2)).max(0);
            }
        }
        let Some(conversation) = self
            .conversation_in(&mut snapshot, &query.conversation_id)
            .await?
        else {
            return Ok(ConversationPage {
                conversation: None,
                messages: Vec::new(),
                offset: None,
            });
        };
        let sql = format!(
            "select {MESSAGE_COLUMNS} from conversation_messages m
            where m.conversation_id = ? and {} order by m.seq limit ? offset ?",
            visible(self.quiet, "m")
        );
        let mut messages: Vec<Message> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(&query.conversation_id)
            .bind(query.limit)
            .bind(offset)
            .fetch_all(&mut *snapshot)
            .await?;
        self.attach_media(&mut snapshot, &query.conversation_id, &mut messages)
            .await?;
        Ok(ConversationPage {
            conversation: Some(conversation),
            messages,
            offset: Some(offset),
        })
    }

    /// Each message's images, once per hash.
    async fn attach_media(
        &self,
        connection: &mut SqliteConnection,
        conversation_id: &str,
        messages: &mut [Message],
    ) -> Result<()> {
        let (Some(first), Some(last)) = (messages.first(), messages.last()) else {
            return Ok(());
        };
        let rows: Vec<Media> = sqlx::query_as(
            "select message_seq, kind, mime, sha256, size_bytes, name from conversation_media
            where conversation_id = ? and message_seq is not null and message_seq between ? and ? order by id",
        )
        .bind(conversation_id)
        .bind(first.seq)
        .bind(last.seq)
        .fetch_all(connection)
        .await?;
        let mut by_seq: HashMap<i64, Vec<Media>> = HashMap::new();
        for media in rows {
            let list = by_seq.entry(media.message_seq).or_default();
            if !list.iter().any(|item| item.sha256 == media.sha256) {
                list.push(media);
            }
        }
        for message in messages {
            if let Some(media) = by_seq.remove(&message.seq) {
                message.media = media;
            }
        }
        Ok(())
    }
}

/// Excludes sessions Patterm started for someone else (children and
/// routines) and threads a harness started itself, which record a parent.
pub(crate) fn not_hidden(sql: &mut QueryBuilder<Sqlite>, sessions: &[SessionState]) {
    let hidden: Vec<&str> = sessions
        .iter()
        .filter(|s| matches!(s.role.as_str(), "child" | "routine"))
        .map(|s| s.id.as_str())
        .collect();
    sql.push("coalesce(c.session_id, '') not in (select value from json_each(")
        .push_bind(serde_json::to_string(&hidden).unwrap_or_default())
        .push(
            ")) and json_extract(c.metadata, '$.parentThreadId') is null
            and json_extract(c.metadata, '$.parentId') is null",
        );
}
