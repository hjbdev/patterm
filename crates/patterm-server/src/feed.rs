//! The feed: agents post short updates and questions, and the user reads
//! them in one place and replies to the agent from there.
//!
//! A reply is sent to the author as a prompt, so it steers or queues as one
//! typed in the conversation does. An agent answers it on the feed by
//! posting with `reply_to`, since the user is reading that and not the
//! conversation. A question waits until the user replies or dismisses it, or
//! its agent follows up with something that isn't a question.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use axum::http::StatusCode;
use patterm_protocol::agents::DeliveryOutcome;
use patterm_protocol::changes::ChangeTopic;
use patterm_protocol::feed::{
    FeedAuthor, FeedImage, FeedKind, FeedPage, FeedPost, FeedReplied, FeedReply, FeedReplyInput,
};
use patterm_protocol::notifications::{NotificationKind, NotificationSource};

use crate::app::App;
use crate::database::Database;
use crate::error::{AppError, AppResult};
use crate::figures::Roots;
use crate::mcp::Caller;
use crate::notifications::{self, Dedupe, Raise, Selection};
use crate::settings;
use crate::socket::{Access, Lane, Operations};
use crate::time::now_iso;

pub const BODY_LIMIT: usize = 600;
pub const LABEL_LIMIT: usize = 40;
pub const IMAGE_LIMIT: usize = 6;
/// The key of a question's notification, before its post ID.
pub const NOTICE_KEY: &str = "feed:";
const REPLY_LIMIT: usize = 4000;
const PAGE: u32 = 100;
const MAX_PAGE: u32 = 500;
const SEEN_KEY: &str = "feed.seen_at.v1";
/// How much of a post its agent is shown with the user's reply.
const QUOTE_LIMIT: usize = 200;

/// Where posts' images are kept, for as long as the posts are.
pub fn image_directory(data_dir: &Path) -> PathBuf {
    data_dir.join("feed-images")
}

/// A reply writes to an agent's session, so its client must control it.
pub fn register(operations: &mut Operations) {
    operations.add(
        "patterm:feed:reply",
        Lane::Interruptible,
        Access::Controller,
        async |caller: crate::socket::Caller, input: FeedReplyInput| {
            reply(&caller.app, input).await
        },
    );
}

/// What an agent posts.
#[derive(Clone, Debug)]
pub struct Draft {
    pub kind: FeedKind,
    pub body: String,
    pub label: Option<String>,
    pub images: Vec<String>,
    pub reply_to: Option<String>,
    pub project_id: Option<String>,
}

/// Posts for `caller`, or follows up on one of its own posts. Returns the
/// post's ID.
pub async fn post(app: &App, caller: &Caller, draft: Draft) -> AppResult<String> {
    let body = draft.body.trim();
    limit("body", body, BODY_LIMIT)?;
    let label = draft
        .label
        .as_deref()
        .map(str::trim)
        .filter(|label| !label.is_empty());
    if let Some(label) = label {
        limit("label", label, LABEL_LIMIT)?;
    }
    let project_id = caller
        .project_for(&app.db, draft.project_id.as_deref())
        .await?
        .unwrap_or_else(|| caller.project_id.clone());
    // Before its images are stored, so a refused follow-up leaves none.
    if let Some(post_id) = &draft.reply_to {
        check_author(&app.db, caller, post_id).await?;
    }
    let images = store_images(app, caller, &draft.images).await?;
    let waiting = draft.kind == FeedKind::Question;
    let now = now_iso();
    let mut tx = app.db.begin().await?;
    let post_id = if let Some(post_id) = draft.reply_to {
        sqlx::query(
            "insert into feed_replies (id, post_id, author, body, images, created_at)
             values (?, ?, 'agent', ?, ?, ?)",
        )
        .bind(uuid::Uuid::new_v4().to_string())
        .bind(&post_id)
        .bind(body)
        .bind(&images)
        .bind(&now)
        .execute(&mut *tx)
        .await?;
        sqlx::query("update feed_posts set waiting = ? where id = ?")
            .bind(waiting)
            .bind(&post_id)
            .execute(&mut *tx)
            .await?;
        post_id
    } else {
        let post_id = format!("post_{}", uuid::Uuid::new_v4());
        sqlx::query(
            "insert into feed_posts
               (id, project_id, session_id, author_name, author_harness, kind, label, body,
                images, waiting, created_at)
             values (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&post_id)
        .bind(&project_id)
        .bind(&caller.session_id)
        .bind(caller.title.as_deref().unwrap_or("Agent"))
        .bind(&caller.harness)
        .bind(kind_name(draft.kind))
        .bind(label)
        .bind(body)
        .bind(&images)
        .bind(waiting)
        .bind(&now)
        .execute(&mut *tx)
        .await?;
        post_id
    };
    tx.commit().await?;
    announce(app).await;
    if waiting {
        // A child's questions show on the feed, but only its parent decides
        // whether to interrupt the user.
        if caller.parent_process_id.is_none() {
            notifications::raise(
                app,
                Raise {
                    process_id: caller.process_id.as_deref(),
                    title: Some("Question on the feed"),
                    body: Some(body),
                    dedupe: Dedupe::Key(notice_key(&post_id)),
                    ..Raise::new(NotificationSource::Mcp, NotificationKind::Attention)
                },
            )
            .await?;
        }
    } else {
        settle_notice(app, &post_id).await?;
    }
    Ok(post_id)
}

/// The posts with the newest activity, and every waiting question however old.
pub async fn page(db: &Database, limit: Option<u32>) -> AppResult<FeedPage> {
    #[derive(sqlx::FromRow)]
    struct Row {
        id: String,
        project_id: String,
        project_name: String,
        session_id: Option<String>,
        author_name: String,
        author_harness: Option<String>,
        kind: String,
        label: Option<String>,
        body: String,
        images: String,
        waiting: bool,
        created_at: String,
    }
    #[derive(sqlx::FromRow)]
    struct ReplyRow {
        id: String,
        post_id: String,
        author: String,
        body: String,
        images: String,
        created_at: String,
    }
    let limit = limit.unwrap_or(PAGE).clamp(1, MAX_PAGE);
    // One snapshot, so a post and its replies agree.
    let mut tx = db.read().begin().await?;
    let rows = sqlx::query_as::<_, Row>(
        "select feed_posts.id, feed_posts.project_id, projects.name as project_name,
                feed_posts.session_id, feed_posts.author_name, feed_posts.author_harness,
                feed_posts.kind, feed_posts.label, feed_posts.body, feed_posts.images,
                feed_posts.waiting, feed_posts.created_at
         from feed_posts join projects on projects.id = feed_posts.project_id
         where feed_posts.waiting = 1
            or feed_posts.id in (
                 select id from feed_posts
                 order by max(created_at, coalesce(
                     (select max(created_at) from feed_replies where post_id = feed_posts.id), ''
                 )) desc, id desc limit ?)
         order by feed_posts.created_at desc, feed_posts.id desc",
    )
    .bind(limit)
    .fetch_all(&mut *tx)
    .await?;
    let total: i64 = sqlx::query_scalar("select count(*) from feed_posts")
        .fetch_one(&mut *tx)
        .await?;
    let ids = serde_json::to_string(&rows.iter().map(|row| &row.id).collect::<Vec<_>>())?;
    let mut replies: HashMap<String, Vec<FeedReply>> = HashMap::new();
    for row in sqlx::query_as::<_, ReplyRow>(
        "select id, post_id, author, body, images, created_at from feed_replies
         where post_id in (select value from json_each(?)) order by created_at, rowid",
    )
    .bind(&ids)
    .fetch_all(&mut *tx)
    .await?
    {
        replies.entry(row.post_id).or_default().push(FeedReply {
            id: row.id,
            author: if row.author == "user" {
                FeedAuthor::User
            } else {
                FeedAuthor::Agent
            },
            body: row.body,
            images: images(&row.images),
            created_at: row.created_at,
        });
    }
    let seen_at = settings::read_raw_in(&mut tx, SEEN_KEY)
        .await?
        .and_then(|json| serde_json::from_str(&json).ok());
    let mut current: HashMap<String, Current> = HashMap::new();
    let mut posts = Vec::with_capacity(rows.len());
    for row in rows {
        let author = match &row.session_id {
            None => None,
            Some(session_id) => Some(match current.get(session_id) {
                Some(found) => found.clone(),
                None => {
                    let found = current_session(&mut tx, session_id).await?;
                    current.insert(session_id.clone(), found.clone());
                    found
                }
            }),
        };
        posts.push(FeedPost {
            replies: replies.remove(&row.id).unwrap_or_default(),
            id: row.id,
            project_id: row.project_id,
            project_name: row.project_name,
            process_id: author.as_ref().and_then(|author| author.process_id.clone()),
            session_id: author.map(|author| author.session_id),
            author_name: row.author_name,
            author_harness: row.author_harness,
            kind: parse_kind(&row.kind),
            label: row.label,
            body: row.body,
            images: images(&row.images),
            waiting: row.waiting,
            created_at: row.created_at,
        });
    }
    Ok(FeedPage {
        has_more: total > i64::from(limit) && limit < MAX_PAGE,
        posts,
        seen_at,
    })
}

/// Sends the user's reply to the post's agent, then records it. A retry with
/// the same `message_id` is answered from the prompt ledger, so the agent
/// gets it once.
async fn reply(app: &App, input: FeedReplyInput) -> AppResult<FeedReplied> {
    let post_id = input.post_id.as_str();
    let text = input.text.trim();
    limit("text", text, REPLY_LIMIT)?;
    let message_id = uuid::Uuid::parse_str(&input.message_id)
        .map_err(|_| AppError::refused("message_id must be a UUID"))?
        .to_string();
    let post: Option<(Option<String>, String, String)> =
        sqlx::query_as("select session_id, author_name, body from feed_posts where id = ?")
            .bind(post_id)
            .fetch_optional(app.db.read())
            .await?;
    let (session_id, author_name, body) = post.ok_or_else(not_found)?;
    let running = match session_id {
        Some(session_id) => {
            let mut conn = app.db.read().acquire().await?;
            current_session(&mut conn, &session_id).await?.process_id
        }
        None => None,
    };
    let process_id = running.ok_or_else(|| {
        AppError::http(
            StatusCode::UNPROCESSABLE_ENTITY,
            format!("{author_name} has stopped. Resume its conversation to reply."),
        )
    })?;
    // The caller controls the process it named, which must be the author's.
    if process_id != input.process_id {
        return Err(AppError::http(
            StatusCode::CONFLICT,
            format!("{author_name} has restarted. Try again."),
        ));
    }
    // Never sent as the owner's own prompt: it quotes text an agent wrote,
    // whose mentions would open other projects' threads.
    let sent = app
        .agents
        .send(
            app,
            &process_id,
            crate::agents::prompts::Resolved {
                text: prompt(post_id, &body, text),
                message_id: Some(message_id.clone()),
                ..Default::default()
            },
        )
        .await?;
    // Neither is recorded as an answer. Sending an unconfirmed reply again
    // only checks for it, so the agent never gets it twice.
    let unsent = match sent.delivery {
        DeliveryOutcome::Dropped => {
            Some(format!("{author_name} didn't take the reply. Try again."))
        }
        DeliveryOutcome::Uncertain => Some(format!(
            "Patterm couldn't confirm that {author_name} got this. Send it again to check, or look in its conversation."
        )),
        _ => None,
    };
    if let Some(message) = unsent {
        return Err(AppError::http(StatusCode::UNPROCESSABLE_ENTITY, message));
    }
    let created_at = now_iso();
    let mut tx = app.db.begin().await?;
    sqlx::query(
        "insert into feed_replies (id, post_id, author, body, created_at)
         values (?, ?, 'user', ?, ?) on conflict(id) do nothing",
    )
    .bind(&message_id)
    .bind(post_id)
    .bind(text)
    .bind(&created_at)
    .execute(&mut *tx)
    .await?;
    sqlx::query("update feed_posts set waiting = 0 where id = ?")
        .bind(post_id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    notifications::close_requests::clear(app, &process_id).await?;
    crate::agents::socket::user_moved_on(app, &process_id).await;
    settle_notice(app, post_id).await?;
    announce(app).await;
    Ok(FeedReplied {
        delivery: sent.delivery,
        reply: FeedReply {
            id: message_id,
            author: FeedAuthor::User,
            body: text.to_owned(),
            images: Vec::new(),
            created_at,
        },
    })
}

/// Stops a question waiting without answering it. Its agent isn't told.
pub async fn dismiss(app: &App, post_id: &str) -> AppResult<()> {
    let found = sqlx::query("update feed_posts set waiting = 0 where id = ?")
        .bind(post_id)
        .execute(app.db.write())
        .await?
        .rows_affected();
    if found == 0 {
        return Err(not_found());
    }
    settle_notice(app, post_id).await?;
    announce(app).await;
    Ok(())
}

/// The user looked at the feed now. Open pages keep the time they loaded
/// with, so nothing is announced.
pub async fn seen(db: &Database) -> AppResult<()> {
    settings::store(db, SEEN_KEY, &serde_json::to_string(&now_iso())?).await
}

#[derive(Clone, Debug, sqlx::FromRow)]
struct Current {
    session_id: String,
    /// Its process, while it runs.
    process_id: Option<String>,
}

/// The session a post's author carries on in: its own, or the newest it was
/// resumed as, preferring one that is running.
async fn current_session(
    conn: &mut sqlx::SqliteConnection,
    session_id: &str,
) -> AppResult<Current> {
    Ok(sqlx::query_as(
        "with recursive family(id) as (
           select ? union
           select sessions.id from sessions
             join family on sessions.resumed_from_session_id = family.id
         )
         select sessions.id as session_id, processes.id as process_id
         from sessions join family on family.id = sessions.id
         left join processes on processes.id = sessions.process_id
           and processes.status = 'running' and sessions.exited_at is null
         order by processes.id is not null desc, sessions.started_at desc limit 1",
    )
    .bind(session_id)
    .fetch_one(conn)
    .await?)
}

/// Refuses a follow-up on a post `caller` didn't write, unless it is the
/// same conversation resumed.
async fn check_author(db: &Database, caller: &Caller, post_id: &str) -> AppResult<()> {
    let author: Option<Option<String>> =
        sqlx::query_scalar("select session_id from feed_posts where id = ?")
            .bind(post_id)
            .fetch_optional(db.read())
            .await?;
    let author = author.ok_or_else(|| AppError::refused(format!("unknown post: {post_id}")))?;
    let mine: bool = sqlx::query_scalar(
        "with recursive earlier(id) as (
           select ? union
           select sessions.resumed_from_session_id from sessions
             join earlier on sessions.id = earlier.id
             where sessions.resumed_from_session_id is not null
         )
         select exists(select 1 from earlier where id = ?)",
    )
    .bind(&caller.session_id)
    .bind(author)
    .fetch_one(db.read())
    .await?;
    if mine {
        Ok(())
    } else {
        Err(AppError::refused("reply_to must be one of your own posts"))
    }
}

/// Copies the images into the feed's own store, all or an error naming each
/// that can't be. Returns their hashes as JSON.
async fn store_images(app: &App, caller: &Caller, requested: &[String]) -> AppResult<String> {
    if requested.len() > IMAGE_LIMIT {
        return Err(AppError::refused(format!(
            "images holds at most {IMAGE_LIMIT} files"
        )));
    }
    if requested.is_empty() {
        return Ok("[]".to_owned());
    }
    let roots = Roots::of(caller).await;
    let directory = image_directory(&app.config.data_dir);
    let mut stored = Vec::new();
    let mut errors = Vec::new();
    for path in requested {
        let Some(file) = roots.file(path).await else {
            errors.push(crate::figures::outside(path));
            continue;
        };
        match crate::figures::images::store_file(&directory, &file).await {
            Some(sha256) => stored.push(sha256),
            None => errors.push(format!(
                "\"{path}\" is not a PNG, JPEG, GIF or WebP image under 10 MB"
            )),
        }
    }
    if errors.is_empty() {
        Ok(serde_json::to_string(&stored)?)
    } else {
        Err(AppError::refused(format!(
            "feed_post: nothing was posted. {}",
            errors.join("; ")
        )))
    }
}

fn images(json: &str) -> Vec<FeedImage> {
    serde_json::from_str::<Vec<String>>(json)
        .unwrap_or_default()
        .into_iter()
        .map(|sha256| FeedImage { sha256 })
        .collect()
}

/// The reply as its agent reads it.
fn prompt(post_id: &str, body: &str, text: &str) -> String {
    let mut quote: String = body.chars().take(QUOTE_LIMIT).collect();
    if quote.len() < body.len() {
        quote.push('…');
    }
    format!(
        "[feed reply] The user replied to your feed post \"{quote}\":\n\n{text}\n\n(The user is reading the feed, not this conversation. If this needs an answer, use feed_post with reply_to \"{post_id}\".)"
    )
}

fn notice_key(post_id: &str) -> String {
    format!("{NOTICE_KEY}{post_id}")
}

/// The notice is found by its key alone: the agent may have been resumed as
/// another process since.
async fn settle_notice(app: &App, post_id: &str) -> AppResult<()> {
    let key = notice_key(post_id);
    notifications::resolve(
        app,
        Selection {
            all: true,
            dedupe_key: Some(&key),
            ..Selection::default()
        },
    )
    .await?;
    Ok(())
}

async fn announce(app: &App) {
    settings::announce(app, &[ChangeTopic::Feed]).await;
}

fn limit(field: &str, value: &str, max: usize) -> AppResult<()> {
    if value.is_empty() {
        return Err(AppError::refused(format!("{field} must not be blank")));
    }
    let length = value.chars().count();
    if length > max {
        return Err(AppError::refused(format!(
            "{field} must be at most {max} characters; this is {length}"
        )));
    }
    Ok(())
}

fn not_found() -> AppError {
    AppError::http(StatusCode::NOT_FOUND, "This post no longer exists")
}

fn kind_name(kind: FeedKind) -> &'static str {
    match kind {
        FeedKind::Change => "change",
        FeedKind::Fix => "fix",
        FeedKind::Routine => "routine",
        FeedKind::Question => "question",
    }
}

fn parse_kind(kind: &str) -> FeedKind {
    match kind {
        "fix" => FeedKind::Fix,
        "routine" => FeedKind::Routine,
        "question" => FeedKind::Question,
        _ => FeedKind::Change,
    }
}
