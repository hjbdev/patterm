//! Threads of other projects the owner named in a prompt, which the agent
//! that got the prompt may then read and message.
//!
//! Agents otherwise stay in their own project (`mcp::callers`). Only text
//! the owner sent makes a grant: `agents::prompts` calls [`grant`] for
//! prompts marked `from_owner` and for the owner's commands, never for what
//! another agent, bot, timer, routine or tool wrote. Text a paired host
//! relays makes none either: its process IDs may name that host's threads,
//! and would open unrelated ones here. Bots keep to the
//! projects their settings name, so they neither get grants nor are named
//! by one.
//!
//! A grant joins two sessions. Resuming a conversation starts a new session
//! and process, so each side also stands for the sessions it resumed from
//! and those that resumed it, and an old process ID reaches the thread where
//! it runs now.

use std::collections::BTreeSet;
use std::sync::LazyLock;

use regex::Regex;

use crate::database::Database;
use crate::error::{AppError, AppResult};
use crate::time::now_iso;

/// A process ID as Rune's `find_mention_tokens` reads one, with the host
/// name that may lead it.
static PROCESS_ID: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?:^|[^A-Za-z0-9_-])((?:[a-z0-9][a-z0-9-]{0,31}:)?process_[0-9]+)\b")
        .expect("a valid pattern")
});

/// What an agent wants with a thread outside its projects.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reach {
    Read,
    /// Also open to a thread answering an agent that messaged it.
    Message,
}

/// The grants one prompt added, to take back if the agent refuses it.
#[derive(Debug, Default)]
pub struct Granted {
    session_id: String,
    targets: Vec<String>,
}

/// Opens the threads `text` names to the agent running as `process_id`.
/// Only for text the owner sent.
pub async fn grant(db: &Database, process_id: &str, text: &str) -> AppResult<Granted> {
    let mut named = BTreeSet::new();
    for found in PROCESS_ID.captures_iter(text) {
        // An ID carrying this host's own name is local; another host's
        // matches no process here.
        let id = &found[1];
        named.insert(if id.contains(':') {
            crate::cross_host::local_process_id(db, id).await?
        } else {
            id.to_owned()
        });
    }
    if named.is_empty() {
        return Ok(Granted::default());
    }
    let named = serde_json::to_string(&named).map_err(AppError::internal)?;
    let added: Vec<(String, String)> = sqlx::query_as(
        "insert or ignore into mention_grants (session_id, target_session_id, created_at)
         select reader.id, target.id, ?
         from sessions reader join projects home on home.id = reader.project_id
         join sessions target on target.project_id != reader.project_id
         join projects away on away.id = target.project_id
         where reader.process_id = ? and reader.exited_at is null
           and home.kind in ('workspace', 'personal') and away.kind in ('workspace', 'personal')
           and target.process_id in (select value from json_each(?))
           and target.id = (select latest.id from sessions latest
             where latest.process_id = target.process_id
             order by latest.started_at desc, latest.rowid desc limit 1)
         returning session_id, target_session_id",
    )
    .bind(now_iso())
    .bind(process_id)
    .bind(named)
    .fetch_all(db.write())
    .await?;
    let session_id = added
        .first()
        .map(|(session_id, _)| session_id.clone())
        .unwrap_or_default();
    Ok(Granted {
        session_id,
        targets: added.into_iter().map(|(_, target)| target).collect(),
    })
}

/// Takes back what a prompt granted when the agent never got it.
pub async fn revoke(db: &Database, granted: &Granted) -> AppResult<()> {
    for target in &granted.targets {
        sqlx::query("delete from mention_grants where session_id = ? and target_session_id = ?")
            .bind(&granted.session_id)
            .bind(target)
            .execute(db.write())
            .await?;
    }
    Ok(())
}

/// `caller`: the calling session (`?1`) and those it resumed from.
/// `named`: the session of the process the call names (`?2`), and `thread`:
/// that conversation's sessions, earlier and later.
macro_rules! sides {
    () => {
        "with recursive
           caller(id) as (
             select ?1 union
             select s.resumed_from_session_id from sessions s join caller on caller.id = s.id
             where s.resumed_from_session_id is not null),
           named(id) as (
             select id from sessions where process_id = ?2
             order by started_at desc, rowid desc limit 1),
           earlier(id) as (
             select id from named union
             select s.resumed_from_session_id from sessions s join earlier on earlier.id = s.id
             where s.resumed_from_session_id is not null),
           later(id) as (
             select id from named union
             select s.id from sessions s join later on s.resumed_from_session_id = later.id),
           thread(id) as (select id from earlier union select id from later) "
    };
}

/// The process to use for `process_id`, a thread outside the caller's
/// projects, or `None` when nothing opened it to `session_id`. That is the
/// one running the conversation now, else the one named.
pub async fn reach(
    db: &Database,
    session_id: &str,
    process_id: &str,
    reach: Reach,
) -> AppResult<Option<String>> {
    let process_id = crate::cross_host::local_process_id(db, process_id).await?;
    Ok(sqlx::query_scalar(concat!(
        sides!(),
        "select s.process_id from sessions s join processes p on p.id = s.process_id
         where s.id in thread and (
           exists (select 1 from mention_grants g
             where g.session_id in caller and g.target_session_id in thread)
           or (?3 and exists (select 1 from mention_grants g
             where g.messaged and g.session_id in thread and g.target_session_id in caller)))
         order by s.exited_at is null and p.status = 'running' desc, s.id in named desc
         limit 1",
    ))
    .bind(session_id)
    .bind(process_id)
    .bind(reach == Reach::Message)
    .fetch_optional(db.read())
    .await?)
}

/// Records whether the caller has messaged a thread it was granted, which
/// lets the thread reply. Returns whether that changed anything.
pub async fn set_messaged(
    db: &Database,
    session_id: &str,
    process_id: &str,
    messaged: bool,
) -> AppResult<bool> {
    let changed = sqlx::query(concat!(
        sides!(),
        "update mention_grants set messaged = ?3
         where messaged != ?3 and session_id in caller and target_session_id in thread",
    ))
    .bind(session_id)
    .bind(process_id)
    .bind(messaged)
    .execute(db.write())
    .await?;
    Ok(changed.rows_affected() > 0)
}
