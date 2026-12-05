//! The nightly memory review's reads: new conversation activity across every
//! project, in pages. A port of `MemoryReviewService.ts`.
//!
//! Each conversation keeps the last message reviewed (`memory_review_marks`),
//! so a long-running session is read only from where the last review
//! stopped. A page counts as reviewed only once the caller checkpoints it.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, PoisonError, RwLock};

use axum::http::StatusCode;
use jiff::{SignedDuration, Timestamp};
use patterm_history::{History, ProseQuery};
use serde::Serialize;

use crate::database::Database;
use crate::error::{AppError, AppResult};
use crate::settings;
use crate::time::iso;

fn refused(message: impl Into<String>) -> AppError {
    AppError::http(StatusCode::UNPROCESSABLE_ENTITY, message)
}

/// When the review last covered everything imported. Conversations imported
/// before it have nothing new unless their mark says otherwise.
const COVERED_KEY: &str = "memory.review.covered.v1";
/// A first review, and a conversation first seen mid-way, look back this far.
const FIRST_LOOKBACK_MS: i64 = 7 * 86_400_000;
/// An import stamps `imported_at` when it starts, and a large one can finish
/// well after a review began. Each review looks this far behind the last
/// covered time; marks keep the overlap from being read twice.
const IMPORT_OVERLAP_MS: i64 = 86_400_000;
/// Bytes counted per message for its seq, speaker and time.
const MESSAGE_OVERHEAD: usize = 80;
const MESSAGES_PER_CONVERSATION: i64 = 200;

/// Who is reviewing: its session, and its process for finding earlier runs
/// of the same routine.
pub struct Reviewer {
    pub session_id: String,
    pub process_id: Option<String>,
}

#[derive(Clone, Debug)]
struct Page {
    marks: Vec<(String, i64)>,
    complete: bool,
    started_at: String,
}

/// The pages each reviewer has read but not checkpointed, and the history
/// they read from. Held in memory: after a restart the next review reads
/// the same activity again, which is safe.
#[derive(Default)]
pub struct MemoryReview {
    history: RwLock<Option<Arc<History>>>,
    pending: Mutex<HashMap<String, Page>>,
}

#[derive(Debug, Serialize)]
pub struct Activity {
    pub coverage: &'static str,
    pub conversations: Vec<ConversationActivity>,
    pub remaining_conversations: usize,
    pub next: &'static str,
}

#[derive(Debug, Serialize)]
pub struct ConversationActivity {
    pub conversation_id: String,
    pub title: Option<String>,
    pub project_id: Option<String>,
    pub project_name: Option<String>,
    pub provider: String,
    pub session_role: Option<String>,
    pub from_seq: i64,
    pub through_seq: i64,
    pub more: bool,
    pub messages: Vec<ActivityMessage>,
}

#[derive(Debug, Serialize)]
pub struct ActivityMessage {
    pub seq: i64,
    pub speaker: &'static str,
    pub at: String,
    pub text: String,
}

#[derive(Debug, Serialize)]
pub struct Checkpoint {
    pub ok: bool,
    pub conversations: usize,
    pub coverage: &'static str,
}

impl MemoryReview {
    /// The history the review reads, once the server has opened it. Until
    /// then a review reports history as unavailable.
    pub fn set_history(&self, history: Option<Arc<History>>) {
        *self.history.write().unwrap_or_else(PoisonError::into_inner) = history;
    }

    fn history(&self) -> Option<Arc<History>> {
        self.history
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// `memory_review_activity`: a page of new activity, at most `max_bytes`.
    pub async fn activity(
        &self,
        db: &Database,
        max_bytes: usize,
        caller: &Reviewer,
    ) -> AppResult<Activity> {
        let unavailable = || {
            refused(
                "Conversation history is unavailable, so activity cannot be reviewed. Report the review as failed.",
            )
        };
        let now = Timestamp::now();
        let started_at = iso(now);
        let lookback = iso(now - SignedDuration::from_millis(FIRST_LOOKBACK_MS));
        let covered = settings::read_raw(db, COVERED_KEY)
            .await?
            .unwrap_or_else(|| lookback.clone());
        let imported_since = covered
            .parse::<Timestamp>()
            .map(|at| iso(at - SignedDuration::from_millis(IMPORT_OVERLAP_MS)))
            .map_err(|_| refused("Invalid time value"))?;
        let marks: HashMap<String, i64> =
            sqlx::query_as::<_, (String, i64)>("select conversation_id, seq from memory_review_marks")
                .fetch_all(db.read())
                .await?
                .into_iter()
                .collect();
        let history = self.history().ok_or_else(unavailable)?;
        let found = history
            .reader()
            .new_prose(&ProseQuery {
                imported_since,
                first_since: lookback,
                marks,
                exclude_sessions: own_sessions(db, caller).await?,
                limit: MESSAGES_PER_CONVERSATION,
            })
            .await
            .map_err(|error| {
                tracing::warn!(%error, "the memory review could not read history");
                unavailable()
            })?;
        let projects: HashMap<String, String> =
            sqlx::query_as::<_, (String, String)>("select id, name from projects")
                .fetch_all(db.read())
                .await?
                .into_iter()
                .collect();
        let roles =
            session_roles(db, found.iter().filter_map(|row| row.session_id.clone())).await?;

        let mut conversations = Vec::new();
        let mut reviewed = Vec::new();
        let mut used = 0usize;
        let mut full = false;
        let mut remaining = 0usize;
        let mut visited = 0usize;
        for row in &found {
            visited += 1;
            let mut messages = Vec::new();
            for message in &row.messages {
                // Messages are whole. Only one larger than a whole page is
                // cut, and it says where to read the rest, so nothing past a
                // mark goes unread.
                let mut text = message.text.clone();
                if used == 0 && text.len() + MESSAGE_OVERHEAD > max_bytes {
                    let keep = max_bytes.saturating_sub(MESSAGE_OVERHEAD + 200);
                    text = format!(
                        "{}… [cut: read the whole message with history_get conversation_id={} offset={} limit=1]",
                        utf8_prefix(&text, keep),
                        row.id,
                        message.seq
                    );
                }
                let size = text.len() + MESSAGE_OVERHEAD;
                if used > 0 && used + size > max_bytes {
                    full = true;
                    break;
                }
                messages.push(ActivityMessage {
                    seq: message.seq,
                    speaker: message.speaker,
                    at: message.at.clone(),
                    text,
                });
                used += size;
            }
            let whole = messages.len() == row.messages.len();
            // A conversation read to the end of its rows is marked there,
            // even past rows that held no prose.
            let through = if whole {
                Some(row.scanned)
            } else {
                messages.last().map(|message| message.seq)
            };
            match through {
                None => remaining += 1,
                Some(through) => {
                    let more = !whole || row.truncated;
                    if more {
                        remaining += 1;
                    }
                    reviewed.push((row.id.clone(), through));
                    if let Some(first) = messages.first() {
                        conversations.push(ConversationActivity {
                            conversation_id: row.id.clone(),
                            title: row.title.clone(),
                            project_id: row.project_id.clone(),
                            project_name: row
                                .project_id
                                .as_ref()
                                .and_then(|id| projects.get(id).cloned()),
                            provider: row.provider.clone(),
                            session_role: row
                                .session_id
                                .as_ref()
                                .and_then(|id| roles.get(id).cloned()),
                            from_seq: first.seq,
                            through_seq: through,
                            more,
                            messages,
                        });
                    }
                }
            }
            if full {
                break;
            }
        }
        // Conversations this page never reached remain too.
        remaining += found.len() - visited;
        self.pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(
                caller.session_id.clone(),
                Page {
                    marks: reviewed,
                    complete: remaining == 0,
                    started_at,
                },
            );
        Ok(Activity {
            coverage: if remaining == 0 {
                "complete"
            } else {
                "partial"
            },
            conversations,
            remaining_conversations: remaining,
            next: if remaining == 0 {
                "This is all new activity. Record what is worth keeping, then call memory_review_checkpoint."
            } else {
                "More activity remains. Record what is worth keeping from this page, call memory_review_checkpoint, then call memory_review_activity again."
            },
        })
    }

    /// `memory_review_checkpoint`: marks the caller's last page as reviewed.
    /// Without one, the next review reads the same activity again.
    pub async fn checkpoint(&self, db: &Database, caller: &Reviewer) -> AppResult<Checkpoint> {
        let page = self
            .pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&caller.session_id)
            .cloned()
            .ok_or_else(|| {
                refused("No activity page to checkpoint. Call memory_review_activity first.")
            })?;
        let mut tx = db.begin().await?;
        for (conversation_id, seq) in &page.marks {
            sqlx::query(
                "insert into memory_review_marks (conversation_id, seq, reviewed_at) values (?, ?, ?)
                 on conflict(conversation_id) do update set seq = max(seq, excluded.seq), reviewed_at = excluded.reviewed_at",
            )
            .bind(conversation_id)
            .bind(*seq)
            .bind(&page.started_at)
            .execute(&mut *tx)
            .await?;
        }
        // Imports still running at started_at are caught by the next
        // review's overlap.
        if page.complete {
            settings::write_raw_in(&mut tx, COVERED_KEY, &page.started_at).await?;
        }
        tx.commit().await?;
        self.pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&caller.session_id);
        Ok(Checkpoint {
            ok: true,
            conversations: page.marks.len(),
            coverage: if page.complete { "complete" } else { "partial" },
        })
    }
}

/// A review never reads its own conversations, or earlier runs of the same
/// routine. Routine runs arrive in M7; until then only its own session.
async fn own_sessions(db: &Database, caller: &Reviewer) -> AppResult<HashSet<String>> {
    let mut sessions = HashSet::from([caller.session_id.clone()]);
    let Some(process_id) = &caller.process_id else {
        return Ok(sessions);
    };
    let routines: Option<i64> = sqlx::query_scalar(
        "select 1 from sqlite_master where type = 'table' and name = 'routine_runs'",
    )
    .fetch_optional(db.read())
    .await?;
    if routines.is_some() {
        let rows: Vec<String> = sqlx::query_scalar(
            "select sessions.id from routine_runs mine
             join routine_runs runs on runs.routine_id = mine.routine_id
             join sessions on sessions.process_id = runs.process_id
             where mine.process_id = ?",
        )
        .bind(process_id)
        .fetch_all(db.read())
        .await?;
        sessions.extend(rows);
    }
    Ok(sessions)
}

async fn session_roles(
    db: &Database,
    ids: impl Iterator<Item = String>,
) -> AppResult<HashMap<String, String>> {
    let ids: Vec<String> = ids.collect::<HashSet<_>>().into_iter().collect();
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    Ok(sqlx::query_as::<_, (String, String)>(
        "select id, session_role from sessions where id in (select value from json_each(?))",
    )
    .bind(serde_json::to_string(&ids)?)
    .fetch_all(db.read())
    .await?
    .into_iter()
    .collect())
}

/// At most `bytes` of `text`, ending on a character boundary, as
/// `Buffer.subarray(..).toString()` with its trailing replacement removed.
fn utf8_prefix(text: &str, bytes: usize) -> &str {
    let mut end = bytes.min(text.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}
