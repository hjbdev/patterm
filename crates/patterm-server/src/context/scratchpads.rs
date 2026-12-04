//! Scratchpads: shared notes, attached to the sessions that use them.
//! Reads page the body by line, so a long one is read in parts.

use laravel::db;
use patterm_protocol::context::{Page, Scratchpad, ScratchpadStatus};
use serde_json::json;

use super::{
    Attached, ContextActor, Deleted, Paging, Table, check_revision, not_found, require, text_enum,
};
use crate::database::APP;
use crate::mcp::refused;
use crate::time::now_iso;

/// Bodies are limited to this many UTF-16 units, as in TypeScript.
const MAX_BODY: usize = 262_144;

#[derive(db::FromRow)]
struct Row {
    id: String,
    project_id: String,
    title: String,
    body: Option<String>,
    status: String,
    revision: i64,
    created_at: String,
    updated_at: String,
    created_by_actor: Option<String>,
}

impl Row {
    fn into_scratchpad(self) -> laravel::Result<Scratchpad> {
        Ok(Scratchpad {
            status: text_enum(&self.status)?,
            id: self.id,
            project_id: self.project_id,
            title: self.title,
            body: self.body,
            revision: self.revision,
            created_at: self.created_at,
            updated_at: self.updated_at,
            created_by_actor: self.created_by_actor,
            total_lines: None,
            offset: None,
            truncated: None,
        })
    }
}

/// What a read returns of the body.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReadMode {
    Full,
    Content,
    /// Markdown heading lines only.
    Headings,
}

pub struct ListFilter {
    pub status: Option<ScratchpadStatus>,
    pub query: Option<String>,
    /// Only those attached to this session.
    pub session_id: Option<String>,
}

pub struct ScratchpadChanges {
    /// Required for an update; an append may leave it out.
    pub revision: Option<i64>,
    pub title: Option<String>,
    pub body: Option<String>,
    pub status: Option<ScratchpadStatus>,
}

async fn row(actor: &ContextActor, id: &str) -> laravel::Result<Row> {
    db::connection(APP)?
        .query("select * from scratchpads where id = ? and project_id = ?")
        .bind(id)
        .bind(&actor.project_id)
        .select_one_as::<Row>()
        .await?
        .ok_or_else(|| not_found(Table::Scratchpads))
}

/// The most recently changed first, without bodies.
pub async fn list(
    actor: &ContextActor,
    filter: &ListFilter,
    page: Paging,
) -> laravel::Result<Page<Scratchpad>> {
    if let Some(session_id) = &filter.session_id {
        require(Table::Sessions, session_id, actor).await?;
    }
    macro_rules! matching {
        () => {
            "from scratchpads s where s.project_id = ?1
               and (?2 is null or s.status = ?2)
               and (?3 is null or instr(lower(s.title), lower(?3)) > 0
                    or instr(lower(s.body), lower(?3)) > 0)
               and (?4 is null or exists (select 1 from session_scratchpads a
                    where a.scratchpad_id = s.id and a.session_id = ?4))"
        };
    }
    let status = filter.status.map(|status| match status {
        ScratchpadStatus::Active => "active",
        ScratchpadStatus::Archived => "archived",
    });
    let total: i64 = db::connection(APP)?
        .query(concat!("select count(*) ", matching!()))
        .bind(&actor.project_id)
        .bind(status)
        .bind(&filter.query)
        .bind(&filter.session_id)
        .scalar()
        .await?
        .unwrap_or(0);
    let rows = db::connection(APP)?
        .query(concat!(
            "select s.id, s.project_id, s.title, null as body, s.status, s.revision,
               s.created_at, s.updated_at, null as created_by_actor ",
            matching!(),
            " order by s.updated_at desc, s.id limit ?5 offset ?6"
        ))
        .bind(&actor.project_id)
        .bind(status)
        .bind(&filter.query)
        .bind(&filter.session_id)
        .bind(page.limit)
        .bind(page.offset)
        .select_as::<Row>()
        .await?;
    Ok(Page {
        items: rows
            .into_iter()
            .map(Row::into_scratchpad)
            .collect::<laravel::Result<_>>()?,
        total,
    })
}

/// A scratchpad with `limit` lines of its body from line `offset`.
pub async fn get(
    actor: &ContextActor,
    id: &str,
    mode: ReadMode,
    page: Paging,
) -> laravel::Result<Scratchpad> {
    let row = row(actor, id).await?;
    let body = row.body.clone().unwrap_or_default();
    let lines: Vec<&str> = body
        .split('\n')
        .filter(|line| mode != ReadMode::Headings || is_heading(line))
        .collect();
    let total = lines.len() as i64;
    let start = page.offset.clamp(0, total) as usize;
    let end = (page.offset.saturating_add(page.limit)).clamp(0, total) as usize;
    let paged = lines[start..end.max(start)].join("\n");
    let mut scratchpad = row.into_scratchpad()?;
    scratchpad.body = Some(paged);
    scratchpad.total_lines = Some(total);
    scratchpad.offset = Some(page.offset);
    scratchpad.truncated = Some(page.offset.saturating_add(page.limit) < total);
    Ok(scratchpad)
}

/// A Markdown heading: one to six `#`, then whitespace.
fn is_heading(line: &str) -> bool {
    let hashes = line.bytes().take_while(|byte| *byte == b'#').count();
    (1..=6).contains(&hashes) && line[hashes..].starts_with(char::is_whitespace)
}

/// Creates a scratchpad, attached to a session in the same transaction
/// when asked.
pub async fn create(
    actor: &ContextActor,
    title: &str,
    body: &str,
    session_id: Option<&str>,
) -> laravel::Result<Scratchpad> {
    let id = format!("scratchpad_{}", laravel::str::uuid());
    let now = now_iso();
    db::connection(APP)?
        .query(
            "insert into scratchpads (id, project_id, title, body, created_at, updated_at, created_by_actor)
             values (?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&id)
        .bind(&actor.project_id)
        .bind(title)
        .bind(body)
        .bind(&now)
        .bind(&now)
        .bind(&actor.actor_id)
        .statement()
        .await?;
    actor
        .event("scratchpad.created", json!({ "scratchpad_id": id }))
        .await?;
    if let Some(session_id) = session_id {
        attach(actor, &id, session_id, false).await?;
    }
    row(actor, &id).await?.into_scratchpad()
}

/// Replaces a scratchpad's fields, or appends `changes.body` to its body.
pub async fn update(
    actor: &ContextActor,
    id: &str,
    changes: ScratchpadChanges,
    append: bool,
) -> laravel::Result<Scratchpad> {
    let row = row(actor, id).await?;
    if let Some(revision) = changes.revision {
        check_revision(row.revision, revision)?;
    }
    let current = row.body.unwrap_or_default();
    let body = match (append, changes.body) {
        (true, Some(more)) => current + &more,
        (false, Some(body)) => body,
        (_, None) => current,
    };
    if body.encode_utf16().count() > MAX_BODY {
        return Err(refused(format!(
            "Scratchpad body exceeds {MAX_BODY} characters"
        )));
    }
    let status = match changes.status {
        Some(ScratchpadStatus::Active) => "active".to_owned(),
        Some(ScratchpadStatus::Archived) => "archived".to_owned(),
        None => row.status,
    };
    db::connection(APP)?
        .query(
            "update scratchpads set title = ?, body = ?, status = ?, revision = revision + 1,
               updated_at = ?
             where id = ?",
        )
        .bind(changes.title.unwrap_or(row.title))
        .bind(&body)
        .bind(&status)
        .bind(now_iso())
        .bind(id)
        .statement()
        .await?;
    let event = if append {
        "scratchpad.appended"
    } else {
        "scratchpad.updated"
    };
    actor.event(event, json!({ "scratchpad_id": id })).await?;
    self::row(actor, id).await?.into_scratchpad()
}

/// Deletes a scratchpad read at `revision`.
pub async fn delete(actor: &ContextActor, id: &str, revision: i64) -> laravel::Result<Deleted> {
    check_revision(row(actor, id).await?.revision, revision)?;
    db::connection(APP)?
        .query("delete from scratchpads where id = ?")
        .bind(id)
        .statement()
        .await?;
    actor
        .event("scratchpad.deleted", json!({ "scratchpad_id": id }))
        .await?;
    Ok(Deleted { deleted: true })
}

/// Attaches a scratchpad to a session in the project, or detaches it.
/// Either is idempotent.
pub async fn attach(
    actor: &ContextActor,
    id: &str,
    session_id: &str,
    remove: bool,
) -> laravel::Result<Attached> {
    require(Table::Scratchpads, id, actor).await?;
    require(Table::Sessions, session_id, actor).await?;
    let changed = if remove {
        db::connection(APP)?
            .query("delete from session_scratchpads where session_id = ? and scratchpad_id = ?")
            .bind(session_id)
            .bind(id)
            .update()
            .await?
    } else {
        db::connection(APP)?
            .query(
                "insert or ignore into session_scratchpads (session_id, scratchpad_id) values (?, ?)",
            )
            .bind(session_id)
            .bind(id)
            .update()
            .await?
    };
    if changed > 0 {
        actor
            .event(
                "scratchpad.attachment_changed",
                json!({ "scratchpad_id": id, "session_id": session_id, "removed": remove }),
            )
            .await?;
    }
    Ok(Attached { attached: !remove })
}
