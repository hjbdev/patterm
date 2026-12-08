//! Persistent user-facing bot chat messages (`bot_messages` table).
//!
//! Only explicit chat messages (`send_chat_message`), user prompts, mirrored
//! Discord turns/replies, and voice call event pills live here. Background
//! wakeups, private tool calls, and raw harness transcripts stay in the
//! underlying `IntegratedConversation`.

use patterm_protocol::bots::{
    BotEvent, BotMessage, BotMessageChannel, BotMessageRole, BotMessagesPage, BotMessagesQuery,
};
use serde_json::{Map, Value};

use crate::app::App;
use crate::database::Database;
use crate::error::AppResult;
use crate::time::now_iso;

const DEFAULT_PAGE_LIMIT: i64 = 50;
const MAX_PAGE_LIMIT: i64 = 100;

/// Fields for inserting a new row into `bot_messages`.
pub struct NewMessage<'a> {
    pub bot_id: &'a str,
    pub role: BotMessageRole,
    pub channel: BotMessageChannel,
    pub text: &'a str,
    pub metadata: Map<String, Value>,
    pub session_id: Option<&'a str>,
    pub turn_started_at: Option<&'a str>,
}

#[derive(sqlx::FromRow)]
struct MessageRow {
    id: String,
    bot_id: String,
    role: String,
    channel: String,
    text: String,
    metadata: String,
    session_id: Option<String>,
    turn_started_at: Option<String>,
    created_at: String,
}

impl MessageRow {
    fn into_protocol(self) -> BotMessage {
        BotMessage {
            id: self.id,
            bot_id: self.bot_id,
            role: parse_role(&self.role),
            channel: parse_channel(&self.channel),
            text: self.text,
            metadata: parse_metadata(&self.metadata),
            session_id: self.session_id,
            turn_started_at: self.turn_started_at,
            created_at: self.created_at,
        }
    }
}

pub fn role_str(role: BotMessageRole) -> &'static str {
    match role {
        BotMessageRole::User => "user",
        BotMessageRole::Bot => "bot",
        BotMessageRole::Event => "event",
    }
}

pub fn parse_role(value: &str) -> BotMessageRole {
    match value {
        "user" => BotMessageRole::User,
        "event" => BotMessageRole::Event,
        _ => BotMessageRole::Bot,
    }
}

pub fn channel_str(channel: BotMessageChannel) -> &'static str {
    match channel {
        BotMessageChannel::Patterm => "patterm",
        BotMessageChannel::Discord => "discord",
        BotMessageChannel::Voice => "voice",
    }
}

pub fn parse_channel(value: &str) -> BotMessageChannel {
    match value {
        "discord" => BotMessageChannel::Discord,
        "voice" => BotMessageChannel::Voice,
        _ => BotMessageChannel::Patterm,
    }
}

fn parse_metadata(raw: &str) -> Map<String, Value> {
    match serde_json::from_str::<Value>(raw) {
        Ok(Value::Object(map)) => map,
        _ => Map::new(),
    }
}

/// Persists a message to `bot_messages` and broadcasts it to connected clients.
pub async fn append(app: &App, new: NewMessage<'_>) -> AppResult<BotMessage> {
    let message = insert_db(&app.db, new).await?;
    super::broadcast_event(
        app,
        BotEvent::Message {
            message: message.clone(),
        },
    );
    Ok(message)
}

/// Inserts a row into `bot_messages` without broadcasting over WebSocket.
pub async fn insert_db(db: &Database, new: NewMessage<'_>) -> AppResult<BotMessage> {
    let id = format!("msg_{}", uuid::Uuid::new_v4());
    let created_at = now_iso();
    let role = role_str(new.role);
    let channel = channel_str(new.channel);
    let metadata_json = Value::Object(new.metadata.clone()).to_string();

    sqlx::query(
        "insert into bot_messages
           (id, bot_id, role, channel, text, metadata, session_id, turn_started_at, created_at)
         values (?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&id)
    .bind(new.bot_id)
    .bind(role)
    .bind(channel)
    .bind(new.text)
    .bind(&metadata_json)
    .bind(new.session_id)
    .bind(new.turn_started_at)
    .bind(&created_at)
    .execute(db.write())
    .await?;

    Ok(BotMessage {
        id,
        bot_id: new.bot_id.to_owned(),
        role: new.role,
        channel: new.channel,
        text: new.text.to_owned(),
        metadata: new.metadata,
        session_id: new.session_id.map(str::to_owned),
        turn_started_at: new.turn_started_at.map(str::to_owned),
        created_at,
    })
}

/// The user's message a client sent with this `clientMessageId`, if it was
/// stored.
pub async fn find_by_client_id(
    db: &Database,
    bot_id: &str,
    client_message_id: &str,
) -> AppResult<Option<BotMessage>> {
    let row = sqlx::query_as::<_, MessageRow>(
        "select id, bot_id, role, channel, text, metadata, session_id, turn_started_at, created_at
           from bot_messages
          where bot_id = ? and role = 'user'
            and json_extract(metadata, '$.clientMessageId') = ?
          limit 1",
    )
    .bind(bot_id)
    .bind(client_message_id)
    .fetch_optional(db.read())
    .await?;
    Ok(row.map(MessageRow::into_protocol))
}

/// Updates an existing message's text and/or merges keys into its metadata and
/// broadcasts `BotEvent::MessageUpdated`.
pub async fn update(
    app: &App,
    id: &str,
    text: Option<&str>,
    merge: Map<String, Value>,
) -> AppResult<Option<BotMessage>> {
    let updated = update_db(&app.db, id, text, merge).await?;
    if let Some(message) = &updated {
        super::broadcast_event(
            app,
            BotEvent::MessageUpdated {
                message: message.clone(),
            },
        );
    }
    Ok(updated)
}

/// Updates an existing message in SQLite without broadcasting.
pub async fn update_db(
    db: &Database,
    id: &str,
    text: Option<&str>,
    merge: Map<String, Value>,
) -> AppResult<Option<BotMessage>> {
    let mut tx = db.begin().await?;
    let row: Option<MessageRow> = sqlx::query_as(
        "select id, bot_id, role, channel, text, metadata, session_id, turn_started_at, created_at
         from bot_messages where id = ?",
    )
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(mut row) = row else {
        return Ok(None);
    };

    let mut metadata = parse_metadata(&row.metadata);
    for (key, value) in merge {
        metadata.insert(key, value);
    }
    if let Some(next_text) = text {
        next_text.clone_into(&mut row.text);
    }
    let metadata_json = Value::Object(metadata.clone()).to_string();

    sqlx::query("update bot_messages set text = ?, metadata = ? where id = ?")
        .bind(&row.text)
        .bind(&metadata_json)
        .bind(id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;

    Ok(Some(BotMessage {
        id: row.id,
        bot_id: row.bot_id,
        role: parse_role(&row.role),
        channel: parse_channel(&row.channel),
        text: row.text,
        metadata,
        session_id: row.session_id,
        turn_started_at: row.turn_started_at,
        created_at: row.created_at,
    }))
}

/// Reads a chronological (`oldest..newest`) page of `bot_messages` for `bot_id`,
/// paginating backwards with `before` (message ID).
pub async fn page(
    db: &Database,
    bot_id: &str,
    query: &BotMessagesQuery,
) -> AppResult<BotMessagesPage> {
    let limit = query
        .limit
        .unwrap_or(DEFAULT_PAGE_LIMIT)
        .clamp(1, MAX_PAGE_LIMIT);
    let fetch_limit = limit + 1;

    let mut rows: Vec<MessageRow> = if let Some(before_id) = query.before.as_deref() {
        let cursor: Option<(String, i64)> = sqlx::query_as(
            "select created_at, rowid from bot_messages where id = ? and bot_id = ?",
        )
        .bind(before_id)
        .bind(bot_id)
        .fetch_optional(db.read())
        .await?;
        let Some((cursor_time, cursor_rowid)) = cursor else {
            return Ok(BotMessagesPage {
                messages: Vec::new(),
                has_more: false,
                next_before: None,
            });
        };
        sqlx::query_as(
            "select id, bot_id, role, channel, text, metadata, session_id, turn_started_at, created_at
             from bot_messages
             where bot_id = ?
               and (created_at < ? or (created_at = ? and rowid < ?))
             order by created_at desc, rowid desc
             limit ?",
        )
        .bind(bot_id)
        .bind(&cursor_time)
        .bind(&cursor_time)
        .bind(cursor_rowid)
        .bind(fetch_limit)
        .fetch_all(db.read())
        .await?
    } else {
        sqlx::query_as(
            "select id, bot_id, role, channel, text, metadata, session_id, turn_started_at, created_at
             from bot_messages
             where bot_id = ?
             order by created_at desc, rowid desc
             limit ?",
        )
        .bind(bot_id)
        .bind(fetch_limit)
        .fetch_all(db.read())
        .await?
    };

    let limit_usize = usize::try_from(limit).unwrap_or(usize::MAX);
    let has_more = rows.len() > limit_usize;
    if has_more {
        rows.truncate(limit_usize);
    }
    rows.reverse();
    let messages: Vec<BotMessage> = rows.into_iter().map(MessageRow::into_protocol).collect();
    let next_before = if has_more {
        messages.first().map(|message| message.id.clone())
    } else {
        None
    };

    Ok(BotMessagesPage {
        messages,
        has_more,
        next_before,
    })
}

/// Returns the last `limit` user/bot chat messages (`role in ('user', 'bot')`)
/// in chronological order (`oldest..newest`) for handoff and voice briefs.
pub async fn recent_text(db: &Database, bot_id: &str, limit: i64) -> AppResult<Vec<BotMessage>> {
    let limit = limit.clamp(1, 200);
    let mut rows: Vec<MessageRow> = sqlx::query_as(
        "select id, bot_id, role, channel, text, metadata, session_id, turn_started_at, created_at
         from bot_messages
         where bot_id = ? and role in ('user', 'bot') and trim(text) != ''
         order by created_at desc, rowid desc
         limit ?",
    )
    .bind(bot_id)
    .bind(limit)
    .fetch_all(db.read())
    .await?;
    rows.reverse();
    Ok(rows.into_iter().map(MessageRow::into_protocol).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use patterm_protocol::bots::ASSISTANT_BOT_ID;

    async fn test_db() -> (tempfile::TempDir, Database) {
        let dir = tempfile::tempdir().expect("tempdir");
        let db = Database::open(&dir.path().join("app.db"))
            .await
            .expect("open db");
        db.migrate().await.expect("migrate db");
        (dir, db)
    }

    #[tokio::test]
    async fn pagination_and_recent_text_follow_chronological_order() {
        let (_dir, db) = test_db().await;

        let mut inserted = Vec::new();
        for index in 0..4 {
            let role = if index % 2 == 0 {
                BotMessageRole::User
            } else {
                BotMessageRole::Bot
            };
            let msg = insert_db(
                &db,
                NewMessage {
                    bot_id: ASSISTANT_BOT_ID,
                    role,
                    channel: BotMessageChannel::Patterm,
                    text: &format!("message {index}"),
                    metadata: Map::new(),
                    session_id: Some("session_1"),
                    turn_started_at: None,
                },
            )
            .await
            .expect("insert message");
            inserted.push(msg);
        }

        // Insert a voice event pill in between; recent_text skips events.
        let event = insert_db(
            &db,
            NewMessage {
                bot_id: ASSISTANT_BOT_ID,
                role: BotMessageRole::Event,
                channel: BotMessageChannel::Voice,
                text: "Voice call · 1m 05s",
                metadata: Map::new(),
                session_id: None,
                turn_started_at: None,
            },
        )
        .await
        .expect("insert event");

        let first = page(
            &db,
            ASSISTANT_BOT_ID,
            &BotMessagesQuery {
                before: None,
                limit: Some(3),
            },
        )
        .await
        .expect("first page");
        assert!(first.has_more);
        assert_eq!(first.messages.len(), 3);
        assert_eq!(first.messages[0].id, inserted[2].id);
        assert_eq!(first.messages[1].id, inserted[3].id);
        assert_eq!(first.messages[2].id, event.id);
        assert_eq!(first.next_before.as_deref(), Some(inserted[2].id.as_str()));

        let older = page(
            &db,
            ASSISTANT_BOT_ID,
            &BotMessagesQuery {
                before: first.next_before.clone(),
                limit: Some(3),
            },
        )
        .await
        .expect("older page");
        assert!(!older.has_more);
        assert_eq!(older.messages.len(), 2);
        assert_eq!(older.messages[0].id, inserted[0].id);
        assert_eq!(older.messages[1].id, inserted[1].id);
        assert!(older.next_before.is_none());

        let recent = recent_text(&db, ASSISTANT_BOT_ID, 10)
            .await
            .expect("recent_text");
        assert_eq!(recent.len(), 4);
        assert!(recent.iter().all(|m| m.role != BotMessageRole::Event));

        let mut patch = Map::new();
        patch.insert("durationSecs".to_owned(), Value::from(65));
        patch.insert("status".to_owned(), Value::from("ended"));
        let updated = update_db(&db, &event.id, Some("Voice call · 1m 05s"), patch)
            .await
            .expect("update")
            .expect("row existed");
        assert_eq!(
            updated.metadata.get("durationSecs").and_then(Value::as_i64),
            Some(65)
        );
    }
}
