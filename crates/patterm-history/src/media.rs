//! Images indexed from imported conversations. The bytes stay in the native
//! transcript; they are read back on request and checked against the hash.

use std::io::{Read, Seek, SeekFrom};
use std::sync::LazyLock;

use base64::Engine;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use sqlx::{Connection, FromRow, QueryBuilder, Sqlite};
use ts_rs::TS;

use crate::sources::{field, node_base64, value_at};
use crate::{Reader, Result, js};

/// A transcript line holding an image is rarely more than a few megabytes.
const MAX_RECORD_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct MediaQuery {
    pub project_id: String,
    pub session_id: Option<String>,
    /// `pasted` or `viewed`.
    pub kind: Option<String>,
    pub limit: i64,
    pub offset: i64,
}

impl Default for MediaQuery {
    fn default() -> Self {
        Self {
            project_id: String::new(),
            session_id: None,
            kind: None,
            limit: 48,
            offset: 0,
        }
    }
}

/// The native conversation a session resumes, whose images count as the
/// session's too.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct ResumedConversation {
    pub provider: Option<String>,
    pub resume_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, FromRow, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "history.ts")]
pub struct MediaItem {
    pub sha256: String,
    pub mime: String,
    pub size_bytes: i64,
    #[ts(type = "\"pasted\" | \"viewed\"")]
    pub kind: String,
    pub name: Option<String>,
    pub occurred_at: Option<String>,
    pub conversation_id: String,
    pub conversation_title: Option<String>,
    pub session_id: Option<String>,
    pub message_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, TS)]
#[ts(export_to = "history.ts")]
pub struct MediaList {
    pub items: Vec<MediaItem>,
    pub total: i64,
}

/// An image's bytes, base64 encoded.
#[derive(Debug, Clone, Serialize, TS)]
#[ts(export_to = "history.ts")]
pub struct MediaData {
    pub mime: String,
    pub data: String,
}

static DATA_URI_PREFIX: LazyLock<Regex> =
    LazyLock::new(|| Regex::new("^data:[^,]*,").expect("a valid pattern"));

impl Reader {
    /// A project's images, each listed once per conversation at its first
    /// appearance, newest first. With a session, only those from
    /// conversations linked to it or to the conversation it resumes.
    pub async fn media(
        &self,
        query: &MediaQuery,
        resumed: &ResumedConversation,
    ) -> Result<MediaList> {
        let firsts = |sql: &mut QueryBuilder<Sqlite>| {
            sql.push(
                "select min(conversation_media.id) as id from conversation_media
                join conversations on conversations.id = conversation_media.conversation_id
                where conversations.project_id = ",
            )
            .push_bind(query.project_id.clone());
            if let Some(session) = &query.session_id {
                sql.push(" and (conversations.session_id = ")
                    .push_bind(session.clone())
                    .push(" or (conversations.provider = ")
                    .push_bind(resumed.provider.clone().unwrap_or_default())
                    .push(" and conversations.provider_conversation_id = ")
                    .push_bind(resumed.resume_id.clone().unwrap_or_default())
                    .push("))");
            }
            if let Some(kind) = &query.kind {
                sql.push(" and conversation_media.kind = ")
                    .push_bind(kind.clone());
            }
            sql.push(" group by conversation_media.conversation_id, conversation_media.sha256");
        };
        let mut count = QueryBuilder::new("select count(*) from (");
        firsts(&mut count);
        count.push(")");
        let total: i64 = count.build_query_scalar().fetch_one(&self.pool).await?;
        let mut sql = QueryBuilder::new(
            "select conversation_media.sha256, conversation_media.mime, conversation_media.size_bytes, conversation_media.kind,
              conversation_media.name, conversation_media.occurred_at, conversations.id as conversation_id,
              conversations.title as conversation_title, conversations.session_id, conversation_messages.id as message_id
            from (",
        );
        firsts(&mut sql);
        sql.push(
            ") firsts
            join conversation_media on conversation_media.id = firsts.id
            join conversations on conversations.id = conversation_media.conversation_id
            left join conversation_messages on conversation_messages.conversation_id = conversation_media.conversation_id
              and conversation_messages.seq = conversation_media.message_seq
            order by coalesce(conversation_media.occurred_at, conversations.updated_at) desc, conversation_media.id desc limit ",
        )
        .push_bind(query.limit)
        .push(" offset ")
        .push_bind(query.offset);
        let items = sql.build_query_as().fetch_all(&self.pool).await?;
        Ok(MediaList { items, total })
    }

    /// An image's bytes from the first place it was indexed that still holds
    /// it, or `None` when none does.
    pub async fn media_data(&self, project_id: &str, sha256: &str) -> Result<Option<MediaData>> {
        let sources: Vec<(String, String, String)> = sqlx::query_as(
            "select conversation_media.mime, conversation_media.source_path, conversation_media.locator from conversation_media
            join conversations on conversations.id = conversation_media.conversation_id
            where conversation_media.sha256 = ? and conversations.project_id = ? order by conversation_media.id desc",
        )
        .bind(sha256)
        .bind(project_id)
        .fetch_all(&self.pool)
        .await?;
        for (mime, path, locator) in sources {
            let Ok(locator) = js::parse_json(&locator) else {
                continue;
            };
            let Some(bytes) = read_image(&path, &locator).await else {
                continue;
            };
            if hex::encode(Sha256::digest(&bytes)) == sha256 {
                return Ok(Some(MediaData {
                    mime,
                    data: base64::engine::general_purpose::STANDARD.encode(bytes),
                }));
            }
        }
        Ok(None)
    }
}

/// `None` when the transcript has moved, shrunk or been rewritten.
async fn read_image(path: &str, locator: &Value) -> Option<Vec<u8>> {
    let pointer = field(locator, "pointer").as_array()?;
    let record = match field(locator, "type").as_str()? {
        "jsonl" => {
            let offset = field(locator, "offset").as_u64()?;
            let length = field(locator, "length").as_u64()?;
            let path = path.to_owned();
            tokio::task::spawn_blocking(move || jsonl_record(&path, offset, length))
                .await
                .ok()??
        }
        "sqlite" => {
            sqlite_record(
                path,
                field(locator, "table").as_str()?,
                field(locator, "rowId").as_str()?,
            )
            .await?
        }
        _ => return None,
    };
    let text = value_at(&record, pointer)?.as_str()?;
    Some(node_base64(&DATA_URI_PREFIX.replace(text, "")))
}

fn jsonl_record(path: &str, offset: u64, length: u64) -> Option<Value> {
    if length == 0 || length > MAX_RECORD_BYTES {
        return None;
    }
    let mut file = std::fs::File::open(path).ok()?;
    file.seek(SeekFrom::Start(offset)).ok()?;
    let mut buffer = Vec::new();
    file.take(length).read_to_end(&mut buffer).ok()?;
    js::parse_json(&String::from_utf8_lossy(&buffer)).ok()
}

async fn sqlite_record(path: &str, table: &str, row_id: &str) -> Option<Value> {
    let sql = match table {
        "part" => "select data from part where id = ?",
        _ => "select data from session_message where id = ?",
    };
    let options = sqlx::sqlite::SqliteConnectOptions::new()
        .filename(path)
        .read_only(true);
    let mut db = sqlx::SqliteConnection::connect_with(&options).await.ok()?;
    let data: Option<String> = sqlx::query_scalar(sql)
        .bind(row_id)
        .fetch_optional(&mut db)
        .await
        .ok()?;
    let _ = db.close().await;
    js::parse_json(&data?).ok()
}
