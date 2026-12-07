//! Conversation reads, in the shapes the TypeScript read service returned.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use sqlx::{FromRow, QueryBuilder, Row, Sqlite, SqliteConnection, SqlitePool, Transaction};
use ts_rs::TS;

use crate::link::RESUME_REASON;
use crate::redact::Redactor;
use crate::{Result, prose};

/// Admission checks must not wait behind a long search on the shared pool.
const PROJECT_LOOKUP_TIMEOUT: Duration = Duration::from_millis(250);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize, Serialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export_to = "history.ts")]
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
        Self(
            serde_json::from_str(&text).map_or_else(|_| serde_json::json!({}), crate::js::js_value),
        )
    }
}

#[derive(Debug, Clone, Serialize, FromRow, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "history.ts")]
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
    #[ts(type = "Record<string, unknown>")]
    pub metadata: Json,
    pub created_at: String,
    pub imported_at: String,
    pub message_count: i64,
    /// Only in resumable listings.
    #[sqlx(skip)]
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "string | null")]
    pub session_closed_at: Option<Option<String>>,
}

#[derive(Debug, Clone, Serialize, FromRow, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "history.ts")]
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
    #[ts(type = "Record<string, unknown>")]
    pub metadata: Json,
    pub created_at: String,
    #[sqlx(skip)]
    #[serde(skip_serializing_if = "Vec::is_empty")]
    #[ts(optional, as = "Option<Vec<Media>>")]
    pub media: Vec<Media>,
}

#[derive(Debug, Clone, Serialize, FromRow, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "history.ts")]
pub struct Media {
    #[serde(skip)]
    message_seq: i64,
    pub kind: String,
    pub mime: String,
    pub sha256: String,
    pub size_bytes: Option<i64>,
    pub name: Option<String>,
}

#[derive(Debug, Clone, Serialize, TS)]
#[ts(export_to = "history.ts")]
pub struct ConversationList {
    pub conversations: Vec<Conversation>,
}

#[derive(Debug, Clone, Serialize, TS)]
#[ts(export_to = "history.ts")]
pub struct ConversationPage {
    pub conversation: Option<Conversation>,
    pub messages: Vec<Message>,
    /// The offset actually read, after any anchor; absent when the
    /// conversation does not exist.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub offset: Option<i64>,
}

/// A running batch not heard from in this long is reported stale.
pub(crate) const IMPORT_STALE_MS: f64 = 5.0 * 60_000.0;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MessageText {
    pub conversation_id: String,
    pub seq: i64,
    pub text: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Tail {
    pub conversation: Option<Conversation>,
    pub messages: Vec<Message>,
    pub has_more: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ArchiveQuery {
    pub provider: String,
    pub resume_id: String,
    pub project_id: String,
    pub before: String,
    pub offset: i64,
    pub limit: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct Archive {
    pub count: i64,
    pub messages: Vec<Message>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct ProseQuery {
    pub imported_since: String,
    pub first_since: String,
    /// The last reviewed sequence number of each conversation.
    pub marks: HashMap<String, i64>,
    pub exclude_sessions: HashSet<String>,
    pub limit: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct ProseMessage {
    pub seq: i64,
    pub speaker: &'static str,
    pub text: String,
    pub at: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct ProseConversation {
    pub id: String,
    pub title: Option<String>,
    pub project_id: Option<String>,
    pub provider: String,
    pub session_id: Option<String>,
    pub imported_at: String,
    pub messages: Vec<ProseMessage>,
    /// The last sequence number read, which the next mark moves to.
    pub scanned: i64,
    pub truncated: bool,
}

#[derive(Debug, Clone, Serialize, FromRow, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "history.ts")]
pub struct ImportBatch {
    pub id: String,
    pub trigger: String,
    pub provider: Option<String>,
    pub source_id: Option<String>,
    pub project_id: Option<String>,
    pub started_at: String,
    pub finished_at: Option<String>,
    pub status: String,
    pub files_seen: i64,
    pub files_imported: i64,
    pub conversations_imported: i64,
    pub messages_imported: i64,
    pub skipped_count: i64,
    pub error_count: i64,
}

#[derive(Debug, Clone, Serialize, FromRow, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "history.ts")]
pub struct ImportFile {
    pub id: String,
    pub source_id: Option<String>,
    pub batch_id: Option<String>,
    pub provider: String,
    pub path: String,
    pub source_kind: String,
    pub status: String,
    pub warning: Option<String>,
    pub error: Option<String>,
    pub last_imported_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, TS)]
#[ts(export_to = "history.ts")]
pub struct ImportStatus {
    pub batches: Vec<ImportBatch>,
    pub files: Vec<ImportFile>,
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
    search_timeout: Duration,
    redactor: Arc<Redactor>,
}

/// A conversation's current tenant and display label, without its messages or
/// other columns, for bounded admission checks.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct ConversationIdentity {
    pub project_id: Option<String>,
    /// The session's title when it has one, else the native title.
    pub title: Option<String>,
}

impl Reader {
    pub(crate) fn new(
        pool: SqlitePool,
        quiet: bool,
        search_timeout: Duration,
        redactor: Arc<Redactor>,
    ) -> Self {
        Self {
            pool,
            quiet,
            search_timeout,
            redactor,
        }
    }

    /// The same redactor publication used, so summary reads normalise and
    /// redact stored prose consistently.
    pub(crate) fn redactor(&self) -> Arc<Redactor> {
        self.redactor.clone()
    }

    /// A read transaction, so every query in a search sees one snapshot,
    /// whose statements fail with [`crate::Error::SearchTimeout`] once the
    /// search timeout passes.
    pub(crate) async fn search_snapshot(&self) -> Result<Transaction<'static, Sqlite>> {
        let mut snapshot = self.pool.begin().await?;
        crate::codec::set_deadline(&mut snapshot, Some(self.search_timeout)).await?;
        Ok(snapshot)
    }

    /// A conversation's current project and display title only. Bounded so
    /// admission never waits behind a long search.
    pub async fn conversation_identity(&self, id: &str) -> Result<Option<ConversationIdentity>> {
        let lookup = async {
            let mut connection = self.pool.acquire().await?;
            sqlx::query_as(
                "select project_id,
                   case when session_title <> '' then session_title else title end as title
                 from conversations where id = ?",
            )
            .bind(id)
            .fetch_optional(&mut *connection)
            .await
        };
        match tokio::time::timeout(PROJECT_LOOKUP_TIMEOUT, lookup).await {
            Ok(result) => Ok(result?),
            Err(_) => Err(crate::Error::SearchTimeout),
        }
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
        attach_media(&mut snapshot, &query.conversation_id, &mut messages).await?;
        Ok(ConversationPage {
            conversation: Some(conversation),
            messages,
            offset: Some(offset),
        })
    }

    /// Conversations by ID, for results semantic search found that keyword
    /// search did not.
    pub async fn conversations_by_ids(&self, ids: &[String]) -> Result<Vec<Conversation>> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let sql = format!(
            "select {} from conversations c where c.id in (select value from json_each(?))",
            conversation_columns(self.quiet)
        );
        Ok(sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(serde_json::to_string(ids).unwrap_or_default())
            .fetch_all(&self.pool)
            .await?)
    }

    /// Visible messages' text by message ID.
    pub async fn message_texts(&self, ids: &[String]) -> Result<HashMap<String, MessageText>> {
        if ids.is_empty() {
            return Ok(HashMap::new());
        }
        let sql = format!(
            "select m.id, m.conversation_id, m.seq, history_text(m.text, m.dict_id) as text from conversation_messages m
            where m.id in (select value from json_each(?)) and {}",
            visible(self.quiet, "m")
        );
        let rows: Vec<(String, String, i64, String)> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(serde_json::to_string(ids).unwrap_or_default())
            .fetch_all(&self.pool)
            .await?;
        Ok(rows
            .into_iter()
            .map(|(id, conversation_id, seq, text)| {
                (
                    id,
                    MessageText {
                        conversation_id,
                        seq,
                        text,
                    },
                )
            })
            .collect())
    }

    /// The imported conversation for a Patterm session, by the session or by
    /// its native resume ID. The resume ID wins: other threads, such as a
    /// harness's reviewers, link to the session by directory.
    pub async fn conversation_for_session(
        &self,
        project_id: &str,
        session_id: &str,
        provider: Option<&str>,
        resume_id: Option<&str>,
    ) -> Result<Option<String>> {
        let mut connection = self.pool.acquire().await?;
        self.conversation_id_for_session_in(
            &mut connection,
            project_id,
            session_id,
            provider,
            resume_id,
        )
        .await
    }

    async fn conversation_id_for_session_in(
        &self,
        connection: &mut SqliteConnection,
        project_id: &str,
        session_id: &str,
        provider: Option<&str>,
        resume_id: Option<&str>,
    ) -> Result<Option<String>> {
        Ok(sqlx::query_scalar(
            "select id from conversations where project_id = ?1 and (session_id = ?2 or (provider = ?3 and provider_conversation_id = ?4))
            order by (provider = ?3 and provider_conversation_id = ?4) desc, updated_at desc limit 1",
        )
        .bind(project_id)
        .bind(session_id)
        .bind(provider.unwrap_or_default())
        .bind(resume_id.unwrap_or_default())
        .fetch_optional(&mut *connection)
        .await?)
    }

    /// A conversation's newest visible messages, oldest first, before a
    /// sequence number when given. Readers page backwards with it.
    pub async fn tail(
        &self,
        conversation_id: &str,
        limit: i64,
        before_seq: Option<i64>,
    ) -> Result<Tail> {
        let mut snapshot = self.pool.begin().await?;
        self.tail_in(&mut snapshot, conversation_id, limit, before_seq)
            .await
    }

    /// A bounded read transaction for one non-live output request. The
    /// identity and every history batch are read from this same snapshot, so
    /// a writer commit between batches cannot mix versions.
    pub async fn tail_view(&self) -> Result<TailView<'_>> {
        Ok(TailView {
            reader: self,
            transaction: self.search_snapshot().await?,
        })
    }

    /// A session's imported conversation and its newest visible messages,
    /// resolved and read in one snapshot. This is the convenience form; one
    /// output request uses [`Reader::tail_view`] to keep the whole request on
    /// one snapshot.
    pub async fn tail_for_session(
        &self,
        project_id: &str,
        session_id: &str,
        provider: Option<&str>,
        resume_id: Option<&str>,
        limit: i64,
        before_seq: Option<i64>,
    ) -> Result<Tail> {
        self.tail_view()
            .await?
            .tail_for_session(
                project_id, session_id, provider, resume_id, limit, before_seq,
            )
            .await
    }

    async fn output_conversation_id_in(
        &self,
        connection: &mut SqliteConnection,
        project_id: &str,
        session_id: &str,
        provider: Option<&str>,
        resume_id: Option<&str>,
    ) -> Result<Option<String>> {
        Ok(sqlx::query_scalar(
            "select id from conversations
             where project_id = ?1
               and (
                 (?4 <> '' and ?3 <> '' and provider = ?3 and provider_conversation_id = ?4)
                 or (?4 = '' and session_id = ?2 and link_confidence = 1 and link_reason = ?5)
               )
             order by updated_at desc limit 1",
        )
        .bind(project_id)
        .bind(session_id)
        .bind(provider.unwrap_or_default())
        .bind(resume_id.unwrap_or_default())
        .bind(RESUME_REASON)
        .fetch_optional(&mut *connection)
        .await?)
    }

    async fn tail_in(
        &self,
        snapshot: &mut SqliteConnection,
        conversation_id: &str,
        limit: i64,
        before_seq: Option<i64>,
    ) -> Result<Tail> {
        let Some(conversation) = self.conversation_in(snapshot, conversation_id).await? else {
            return Ok(Tail {
                conversation: None,
                messages: Vec::new(),
                has_more: false,
            });
        };
        let sql = format!(
            "select {MESSAGE_COLUMNS} from conversation_messages m
            where m.conversation_id = ? and m.seq < ? and {} order by m.seq desc limit ?",
            visible(self.quiet, "m")
        );
        let mut messages: Vec<Message> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(conversation_id)
            .bind(before_seq.unwrap_or(i64::MAX))
            .bind(limit + 1)
            .fetch_all(&mut *snapshot)
            .await?;
        let has_more = messages.len() as i64 > limit;
        messages.truncate(limit.max(0) as usize);
        messages.reverse();
        attach_media(snapshot, conversation_id, &mut messages).await?;
        Ok(Tail {
            conversation: Some(conversation),
            messages,
            has_more,
        })
    }

    /// A native conversation's visible messages from before `before`, for
    /// turns an Integrated session cannot read back from its runtime.
    pub async fn archive(&self, query: &ArchiveQuery) -> Result<Archive> {
        let mut snapshot = self.pool.begin().await?;
        let id: Option<String> = sqlx::query_scalar(
            "select id from conversations where provider = ? and provider_conversation_id = ? and project_id = ?",
        )
        .bind(&query.provider)
        .bind(&query.resume_id)
        .bind(&query.project_id)
        .fetch_optional(&mut *snapshot)
        .await?;
        let Some(id) = id else {
            return Ok(Archive {
                count: 0,
                messages: Vec::new(),
            });
        };
        let predicate = format!(
            "m.conversation_id = ? and coalesce(m.provider_created_at, m.created_at) < ? and {}",
            visible(self.quiet, "m")
        );
        let count: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "select count(*) from conversation_messages m where {predicate}"
        )))
        .bind(&id)
        .bind(&query.before)
        .fetch_one(&mut *snapshot)
        .await?;
        let mut messages: Vec<Message> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "select {MESSAGE_COLUMNS} from conversation_messages m where {predicate} order by m.seq limit ? offset ?"
        )))
        .bind(&id)
        .bind(&query.before)
        .bind(query.limit)
        .bind(query.offset)
        .fetch_all(&mut *snapshot)
        .await?;
        attach_media(&mut snapshot, &id, &mut messages).await?;
        Ok(Archive { count, messages })
    }

    /// Prose (see [`crate::prose`]) that conversations imported since
    /// `imported_since` gained after their reviewed mark, oldest import
    /// first. A conversation without a mark starts at `first_since`, so a
    /// long session first seen midway is not read from its start. Unfinished
    /// OpenCode prose is a boundary: nothing from it on is returned until it
    /// is final, so a mark never passes text that is still changing.
    pub async fn new_prose(&self, query: &ProseQuery) -> Result<Vec<ProseConversation>> {
        type Row = (
            String,
            Option<String>,
            Option<String>,
            String,
            Option<String>,
            String,
        );
        let conversations: Vec<Row> = sqlx::query_as(
            "select id, title, project_id, provider, session_id, imported_at from conversations
            where imported_at >= ? order by imported_at, id",
        )
        .bind(&query.imported_since)
        .fetch_all(&self.pool)
        .await?;
        let sql = format!(
            "select m.seq, m.role, m.kind, history_text(m.text, m.dict_id), history_text(m.metadata, m.dict_id),
              coalesce(m.provider_created_at, m.created_at)
            from conversation_messages m
            where m.conversation_id = ? and m.seq > ? and m.kind = 'message' and m.role in ('user', 'assistant') and {}
              and (? or coalesce(m.provider_created_at, m.created_at) >= ?)
            order by m.seq limit ?",
            visible(self.quiet, "m")
        );
        let mut out = Vec::new();
        for (id, title, project_id, provider, session_id, imported_at) in conversations {
            if session_id
                .as_ref()
                .is_some_and(|session| query.exclude_sessions.contains(session))
            {
                continue;
            }
            let mark = query.marks.get(&id).copied();
            let found: Vec<(i64, String, String, String, String, String)> =
                sqlx::query_as(sqlx::AssertSqlSafe(sql.clone()))
                    .bind(&id)
                    .bind(mark.unwrap_or(-1))
                    .bind(mark.is_some())
                    .bind(&query.first_since)
                    .bind(query.limit)
                    .fetch_all(&self.pool)
                    .await?;
            let mut messages = Vec::new();
            // The last row read before any boundary, prose or not, so rows
            // that are all filtered out still move the mark on.
            let mut scanned = None;
            let mut boundary = false;
            for (seq, role, kind, text, metadata, at) in &found {
                let parsed = crate::js::parse_json(metadata).unwrap_or_default();
                if role == "assistant"
                    && parsed.get("source").and_then(serde_json::Value::as_str)
                        == Some("opencode-sqlite")
                    && parsed.get("prose_finalized") != Some(&serde_json::Value::Bool(true))
                {
                    boundary = true;
                    break;
                }
                scanned = Some(*seq);
                let Some(speaker) = prose::label(role, kind, text, metadata) else {
                    continue;
                };
                let text = prose::text(&self.redactor, text);
                if !text.is_empty() {
                    messages.push(ProseMessage {
                        seq: *seq,
                        speaker,
                        text,
                        at: at.clone(),
                    });
                }
            }
            let Some(scanned) = scanned else { continue };
            out.push(ProseConversation {
                truncated: !boundary && found.len() as i64 == query.limit,
                id,
                title,
                project_id,
                provider,
                session_id,
                imported_at,
                messages,
                scanned,
            });
        }
        Ok(out)
    }

    /// Recent import batches and the files that failed or were skipped with
    /// a warning. A running batch the server does not name as active, and
    /// that started long ago, is reported stale.
    pub async fn import_status(
        &self,
        limit: i64,
        active_batches: &[String],
    ) -> Result<ImportStatus> {
        let mut batches: Vec<ImportBatch> = sqlx::query_as(
            "select id, trigger, provider, source_id, project_id, started_at, finished_at, status, files_seen, files_imported,
              conversations_imported, messages_imported, skipped_count, error_count
            from conversation_import_batches order by started_at desc limit ?",
        )
        .bind(limit)
        .fetch_all(&self.pool)
        .await?;
        let now = crate::js::now_ms();
        for batch in &mut batches {
            if batch.status != "running" || active_batches.contains(&batch.id) {
                continue;
            }
            let stale = crate::js::parse_date(&batch.started_at)
                .is_none_or(|started| now - started > IMPORT_STALE_MS);
            if stale {
                batch.status = "stale".to_owned();
            }
        }
        let files = sqlx::query_as(
            "select id, source_id, batch_id, provider, path, source_kind, status, warning, error, last_imported_at
            from conversation_import_files where status = 'error' or (status = 'skipped' and warning is not null)
            order by last_imported_at desc limit ?",
        )
        .bind(limit)
        .fetch_all(&self.pool)
        .await?;
        Ok(ImportStatus { batches, files })
    }
}

/// One bounded read transaction for a non-live output request.
pub struct TailView<'a> {
    reader: &'a Reader,
    transaction: Transaction<'static, Sqlite>,
}

impl TailView<'_> {
    /// A session's imported conversation and its newest visible messages,
    /// scoped by exact project plus native ID, or a canonical session link.
    pub async fn tail_for_session(
        &mut self,
        project_id: &str,
        session_id: &str,
        provider: Option<&str>,
        resume_id: Option<&str>,
        limit: i64,
        before_seq: Option<i64>,
    ) -> Result<Tail> {
        let id = self
            .reader
            .output_conversation_id_in(
                &mut self.transaction,
                project_id,
                session_id,
                provider,
                resume_id,
            )
            .await?;
        let Some(id) = id else {
            return Ok(Tail {
                conversation: None,
                messages: Vec::new(),
                has_more: false,
            });
        };
        self.reader
            .tail_in(&mut self.transaction, &id, limit, before_seq)
            .await
    }

    /// A pinned conversation's newest visible messages in this view.
    pub async fn tail(
        &mut self,
        conversation_id: &str,
        limit: i64,
        before_seq: Option<i64>,
    ) -> Result<Tail> {
        self.reader
            .tail_in(&mut self.transaction, conversation_id, limit, before_seq)
            .await
    }
}

/// Each message's images, once per hash.
async fn attach_media(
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
