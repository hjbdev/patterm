//! The imported archive beside a live Integrated conversation.
//!
//! Runtimes that cannot read back their own older turns (Claude always,
//! Codex when its native history is unavailable) continue into the imported
//! conversation. Pages are bounded exactly as the TypeScript archive reader
//! did, and every lookup is scoped to the session's project, provider and
//! native resume ID.

use jiff::Timestamp;
use patterm_history::History;
use patterm_protocol::conversation::Snapshot;
use serde_json::Value;

use crate::error::{AppError, AppResult};
use crate::time::now_iso;

/// Archived rows come in pages this size, newest first.
pub const PAGE: i64 = 80;
pub const PREFIX: &str = "archive:";
pub const HANDOFF_PREFIX: &str = "handoff:";
/// Read every imported row before this.
pub const END: &str = "9999-12-31T23:59:59.999Z";
pub const INVALID: &str = "Invalid history cursor";
pub const EXPIRED: &str = "get_conversation_output: cursor expired; read again without before";

/// How a harness reaches its imported archive.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fallback {
    Never,
    Always,
    WhenUnavailable,
}

impl Fallback {
    pub fn of(harness: &str) -> Self {
        match harness {
            "claude" => Self::Always,
            "codex" => Self::WhenUnavailable,
            _ => Self::Never,
        }
    }
}

pub struct Position {
    pub before: String,
    pub end: i64,
    /// The row at `end`, the next page's adjacent row.
    pub anchor: String,
}

pub struct Page {
    pub messages: Vec<patterm_history::Message>,
    pub older: Option<String>,
    /// Reads this page again from its own start.
    pub opened: Option<String>,
}

pub fn cursor(before: &str, end: i64, anchor: &str) -> String {
    format!(
        "{PREFIX}{}",
        serde_json::json!({ "before": before, "end": end, "anchor": anchor })
    )
}

pub fn decode(cursor: &str) -> AppResult<Position> {
    let raw = cursor
        .strip_prefix(PREFIX)
        .ok_or_else(|| AppError::refused(INVALID))?;
    let value: Value = serde_json::from_str(raw).map_err(|_| AppError::refused(INVALID))?;
    let before = value["before"]
        .as_str()
        .filter(|before| !before.is_empty())
        .ok_or_else(|| AppError::refused(INVALID))?;
    let end = value["end"]
        .as_i64()
        .filter(|end| *end >= 0)
        .ok_or_else(|| AppError::refused(INVALID))?;
    let anchor = value["anchor"]
        .as_str()
        .filter(|anchor| !anchor.is_empty())
        .ok_or_else(|| AppError::refused(INVALID))?;
    Ok(Position {
        before: before.to_owned(),
        end,
        anchor: anchor.to_owned(),
    })
}

/// The earliest live row's time, or the session's start when the host gives
/// no timestamps. A full 400-row window is treated as clipped, so overlapping
/// the archive is safer than losing evicted messages.
pub fn boundary(snapshot: &Snapshot, started_at: &str) -> String {
    if snapshot.messages.is_empty() {
        return now_iso();
    }
    if let Some(created) = snapshot
        .messages
        .iter()
        .filter_map(|message| message.created_at.as_deref())
        .find(|created| created.parse::<Timestamp>().is_ok())
    {
        return created.to_owned();
    }
    if snapshot.messages.len() >= 400 {
        now_iso()
    } else {
        started_at.to_owned()
    }
}

pub async fn count(
    history: &History,
    provider: &str,
    resume_id: &str,
    project_id: &str,
    before: &str,
) -> AppResult<i64> {
    Ok(history
        .reader()
        .archive(&patterm_history::ArchiveQuery {
            provider: provider.to_owned(),
            resume_id: resume_id.to_owned(),
            project_id: project_id.to_owned(),
            before: before.to_owned(),
            offset: 0,
            limit: 0,
        })
        .await?
        .count)
}

/// The last page before `end`, moved on to a user row when a cut would
/// otherwise start with a reply.
pub async fn read(
    history: &History,
    provider: &str,
    resume_id: &str,
    project_id: &str,
    before: &str,
    end: i64,
    anchor: Option<&str>,
) -> AppResult<Page> {
    if let Some(anchor) = anchor {
        let row = first_at(history, provider, resume_id, project_id, before, end - PAGE).await?;
        if row.as_deref() != Some(anchor) {
            return Err(AppError::refused(EXPIRED));
        }
    }
    let mut offset = (end - PAGE).max(0);
    let mut archive = history
        .reader()
        .archive(&patterm_history::ArchiveQuery {
            provider: provider.to_owned(),
            resume_id: resume_id.to_owned(),
            project_id: project_id.to_owned(),
            before: before.to_owned(),
            offset,
            limit: end - offset,
        })
        .await?;
    // The cursor anchors the unadjusted page start, so a user-row adjustment
    // below still verifies against the same archive boundary.
    let page_anchor = archive.messages.first().map(|message| message.id.clone());
    if offset > 0
        && archive
            .messages
            .first()
            .is_some_and(|message| message.role != "user")
        && let Some(index) = archive
            .messages
            .iter()
            .position(|message| message.role == "user")
        && index > 0
    {
        offset += index as i64;
        archive.messages.drain(..index);
    }
    if offset > 0 && archive.messages.is_empty() {
        return Err(AppError::refused(EXPIRED));
    }
    let opened = page_anchor
        .as_deref()
        .map(|anchor| cursor(before, end, anchor));
    let older = if offset > 0 {
        let next = (offset - PAGE).max(0);
        match first_at(history, provider, resume_id, project_id, before, next).await? {
            Some(anchor) => Some(cursor(before, offset, &anchor)),
            None => return Err(AppError::refused(EXPIRED)),
        }
    } else {
        None
    };
    Ok(Page {
        older,
        opened,
        messages: archive.messages,
    })
}

/// The ID at one archive offset, for the cursor's adjacent-row anchor.
async fn first_at(
    history: &History,
    provider: &str,
    resume_id: &str,
    project_id: &str,
    before: &str,
    offset: i64,
) -> AppResult<Option<String>> {
    Ok(history
        .reader()
        .archive(&patterm_history::ArchiveQuery {
            provider: provider.to_owned(),
            resume_id: resume_id.to_owned(),
            project_id: project_id.to_owned(),
            before: before.to_owned(),
            offset: offset.max(0),
            limit: 1,
        })
        .await?
        .messages
        .first()
        .map(|message| message.id.clone()))
}

/// Imported rows as the typed older page carries them, in the renderer's
/// history shape.
pub fn values(messages: &[patterm_history::Message]) -> AppResult<Vec<Value>> {
    messages
        .iter()
        .map(|message| Ok(serde_json::to_value(message)?))
        .collect()
}

/// Cursor pointing into a spliced predecessor conversation in `history.db`.
pub struct HandoffPosition {
    pub conversation_id: String,
    pub end: i64,
    /// When set, the session whose handoff divider sits immediately below
    /// this page's messages (used when crossing from a newer session into its
    /// predecessor).
    pub divider_session_id: Option<String>,
    /// Remaining multi-hop depth guard.
    pub depth: u8,
}

pub fn handoff_cursor(
    conversation_id: &str,
    end: i64,
    divider_session_id: Option<&str>,
    depth: u8,
) -> String {
    let mut obj = serde_json::json!({
        "conversation_id": conversation_id,
        "end": end,
        "depth": depth,
    });
    if let Some(sid) = divider_session_id {
        obj["divider_session_id"] = serde_json::Value::String(sid.to_owned());
    }
    format!("{HANDOFF_PREFIX}{obj}")
}

pub fn decode_handoff(cursor: &str) -> AppResult<HandoffPosition> {
    let raw = cursor
        .strip_prefix(HANDOFF_PREFIX)
        .ok_or_else(|| AppError::refused(INVALID))?;
    let value: Value = serde_json::from_str(raw).map_err(|_| AppError::refused(INVALID))?;
    let conversation_id = value["conversation_id"]
        .as_str()
        .filter(|id| !id.is_empty())
        .ok_or_else(|| AppError::refused(INVALID))?
        .to_owned();
    let end = value["end"]
        .as_i64()
        .filter(|end| *end >= 0)
        .ok_or_else(|| AppError::refused(INVALID))?;
    let divider_session_id = value["divider_session_id"]
        .as_str()
        .filter(|id| !id.is_empty())
        .map(str::to_owned);
    let depth = value["depth"].as_u64().unwrap_or(0).min(16) as u8;
    Ok(HandoffPosition {
        conversation_id,
        end,
        divider_session_id,
        depth,
    })
}

/// Reads one backward page (`[offset..end)`) of a spliced predecessor
/// conversation, adjusting to a user row when possible.
pub async fn read_handoff_page(
    history: &History,
    conversation_id: &str,
    project_id: &str,
    end: i64,
    page_size: i64,
) -> AppResult<(Vec<patterm_history::Message>, i64)> {
    let Some(conv) = history.reader().find_conversation(conversation_id).await? else {
        return Ok((Vec::new(), 0));
    };
    if conv.project_id.as_deref() != Some(project_id) {
        return Ok((Vec::new(), 0));
    }
    let clamped_end = end.min(conv.message_count.max(0));
    if clamped_end <= 0 {
        return Ok((Vec::new(), 0));
    }
    let mut offset = (clamped_end - page_size.max(1)).max(0);
    let mut page = history
        .reader()
        .get(&patterm_history::GetQuery {
            conversation_id: conversation_id.to_owned(),
            anchor_message_id: None,
            limit: clamped_end - offset,
            offset,
        })
        .await?;
    if offset > 0
        && page.messages.first().is_some_and(|m| m.role != "user")
        && let Some(idx) = page.messages.iter().position(|m| m.role == "user")
        && idx > 0
    {
        offset += idx as i64;
        page.messages.drain(..idx);
    }
    Ok((page.messages, offset))
}

#[cfg(test)]
mod tests {
    use super::*;
    use patterm_protocol::conversation::{
        Controls, DeliveryStatus, Message, MessageKind, Role, Snapshot,
    };

    fn message(created_at: Option<&str>) -> Message {
        let mut message = Message::new("message_1", Role::User, MessageKind::Text, "hello");
        message.created_at = created_at.map(str::to_owned);
        message
    }

    fn snapshot(messages: Vec<Message>) -> Snapshot {
        Snapshot {
            revision: 1,
            status: DeliveryStatus::Idle,
            status_detail: None,
            messages,
            history_cursor: None,
            permissions: Vec::new(),
            questions: Vec::new(),
            forms: Vec::new(),
            usage: None,
            tasks: Vec::new(),
            queue: Vec::new(),
            goal: None,
            controls: Controls::default(),
            last_turn_boundary_at: None,
            mcp_failures: Vec::new(),
            history_unavailable: None,
            auto_managed: None,
            auto_reviewing: None,
            auto_approved: Vec::new(),
        }
    }

    #[test]
    fn fallback_policy_and_boundary_match_the_runtime() {
        assert_eq!(Fallback::of("claude"), Fallback::Always);
        assert_eq!(Fallback::of("codex"), Fallback::WhenUnavailable);
        assert_eq!(Fallback::of("opencode"), Fallback::Never);

        assert_eq!(
            boundary(
                &snapshot(vec![message(Some("2026-12-01T10:00:00.000Z"))]),
                "ignored"
            ),
            "2026-12-01T10:00:00.000Z"
        );
        assert_eq!(
            boundary(&snapshot(vec![message(None)]), "2026-12-01T09:00:00.000Z"),
            "2026-12-01T09:00:00.000Z"
        );
        assert!(boundary(&snapshot(Vec::new()), "ignored").ends_with('Z'));
        let full: Vec<Message> = (0..400).map(|_| message(None)).collect();
        assert_ne!(
            boundary(&snapshot(full), "2026-12-01T09:00:00.000Z"),
            "2026-12-01T09:00:00.000Z"
        );
    }

    #[test]
    fn archive_cursors_round_trip() {
        let cursor = cursor(END, 42, "message_42");
        let position = decode(&cursor).expect("decoded");
        assert_eq!(position.before, END);
        assert_eq!(position.end, 42);
        assert_eq!(position.anchor, "message_42");
        assert!(decode("archive:{oops}").is_err());
        assert!(decode("archive:{\"before\":\"x\",\"end\":1}").is_err());
    }

    #[test]
    fn older_pages_without_archive_fields_still_decode() {
        let page: patterm_protocol::conversation::OlderPage =
            serde_json::from_value(serde_json::json!({ "messages": [] })).expect("decoded");
        assert!(page.archived_messages.is_empty());
    }
}
