//! The Focus inbox: work held for a bot across restarts, and the digests its
//! relay claims and delivers. The TypeScript `BotInbox` storage and lifecycle,
//! without Focus controls or native digest delivery yet.
//!
//! A claim is durable. Before native I/O the dispatcher records that dispatch
//! started; recovery releases claims that never started and settles a started
//! one as uncertain instead of sending it again. Scope is stored with each item and
//! checked before counting, paging or rendering.

use laravel::db;
use laravel::db::AnyTransaction;
use patterm_protocol::bots::{Bot, BotPurview};
use serde::Deserialize;
use serde_json::json;

use crate::database::{APP, APP_READ};
use crate::time::now_iso;

const BODY_LIMIT: usize = 64 * 1024;
const RETENTION: &str = "julianday('now', '-30 days')";
const SELECT: &str =
    "select id, kind, source_process_id, source_scope, dedupe_key, title, body, occurrences,
       created_at, updated_at, digest_id, dispatch_started_at, delivered_at, delivery
     from assistant_inbox";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Notification,
    AgentMessage,
    Report,
    Timer,
    AgentNotice,
}

impl Kind {
    fn as_str(self) -> &'static str {
        match self {
            Self::Notification => "notification",
            Self::AgentMessage => "agent_message",
            Self::Report => "report",
            Self::Timer => "timer",
            Self::AgentNotice => "agent_notice",
        }
    }

    fn parse(value: &str) -> Option<Self> {
        match value {
            "notification" => Some(Self::Notification),
            "agent_message" => Some(Self::AgentMessage),
            "report" => Some(Self::Report),
            "timer" => Some(Self::Timer),
            "agent_notice" => Some(Self::AgentNotice),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Delivery {
    Delivered,
    Uncertain,
}

impl Delivery {
    fn as_str(self) -> &'static str {
        match self {
            Self::Delivered => "delivered",
            Self::Uncertain => "uncertain",
        }
    }

    fn parse(value: Option<&str>) -> Option<Self> {
        match value {
            Some("delivered") => Some(Self::Delivered),
            Some("uncertain") => Some(Self::Uncertain),
            _ => None,
        }
    }
}

/// What to hold. A producer always names its immutable enqueue-time scope.
#[derive(Clone, Debug)]
pub struct Input {
    pub kind: Kind,
    pub source_process_id: Option<String>,
    /// `workspace` or `project:<id>`.
    pub source_scope: String,
    pub title: String,
    pub body: String,
    /// Pending items with one key coalesce; null keeps every item.
    pub dedupe_key: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub id: String,
    pub kind: Kind,
    pub source_process_id: Option<String>,
    pub source_scope: Option<String>,
    pub dedupe_key: Option<String>,
    pub title: String,
    pub body: String,
    pub occurrences: i64,
    pub created_at: String,
    pub updated_at: String,
    pub digest_id: Option<String>,
    pub dispatch_started_at: Option<String>,
    pub delivered_at: Option<String>,
    pub delivery: Option<Delivery>,
}

#[derive(Clone, Debug)]
pub struct Claim {
    pub digest_id: String,
    pub items: Vec<Item>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Recovery {
    pub released: u64,
    pub uncertain: u64,
    pub pruned: u64,
}

#[derive(Clone, Debug)]
pub struct Listed {
    pub items: Vec<Item>,
    pub total: usize,
}

#[derive(db::FromRow)]
struct Row {
    id: String,
    kind: String,
    source_process_id: Option<String>,
    source_scope: Option<String>,
    dedupe_key: Option<String>,
    title: String,
    body: String,
    occurrences: i64,
    created_at: String,
    updated_at: String,
    digest_id: Option<String>,
    dispatch_started_at: Option<String>,
    delivered_at: Option<String>,
    delivery: Option<String>,
}

impl Row {
    fn item(self) -> Item {
        Item {
            id: self.id,
            kind: Kind::parse(&self.kind).unwrap_or(Kind::AgentNotice),
            source_process_id: self.source_process_id,
            source_scope: self.source_scope,
            dedupe_key: self.dedupe_key,
            title: self.title,
            body: self.body,
            occurrences: self.occurrences,
            created_at: self.created_at,
            updated_at: self.updated_at,
            digest_id: self.digest_id,
            dispatch_started_at: self.dispatch_started_at,
            delivered_at: self.delivered_at,
            delivery: Delivery::parse(self.delivery.as_deref()),
        }
    }
}

#[derive(Default, Deserialize)]
struct StoredFocus {
    #[serde(default)]
    enabled: bool,
    #[serde(default)]
    since: Option<String>,
}

/// The bot's stored Focus setting. The controls that change it arrive with
/// native digest delivery.
pub async fn focus(bot_id: &str) -> laravel::Result<StoredFocusView> {
    let stored = crate::settings::read_raw(&focus_key(bot_id)).await?;
    let focus = stored
        .as_deref()
        .and_then(|json| serde_json::from_str::<StoredFocus>(json).ok())
        .unwrap_or_default();
    Ok(StoredFocusView {
        enabled: focus.enabled,
        since: focus.since,
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredFocusView {
    pub enabled: bool,
    pub since: Option<String>,
}

/// Stores a Focus change, merging on the writer connection. Off always
/// records the intent to flush; the native digest delivery follows.
pub async fn set_focus(bot_id: &str, enabled: bool) -> laravel::Result<StoredFocusView> {
    let key = focus_key(bot_id);
    db::connection(APP)?
        .transaction(async |tx| {
            let current = read_focus(tx, &key).await?;
            if current.enabled == enabled {
                return Ok(current);
            }
            let since = enabled.then(now_iso);
            let value = json!({ "enabled": enabled, "since": since });
            crate::settings::write_raw_in(tx, &key, &value.to_string()).await?;
            Ok(StoredFocusView { enabled, since })
        })
        .await
}

async fn read_focus(tx: &mut AnyTransaction<'_>, key: &str) -> laravel::Result<StoredFocusView> {
    let stored = crate::settings::read_raw_in(tx, key).await?;
    let focus = stored
        .as_deref()
        .and_then(|json| serde_json::from_str::<StoredFocus>(json).ok())
        .unwrap_or_default();
    Ok(StoredFocusView {
        enabled: focus.enabled,
        since: focus.since,
    })
}

fn focus_key(bot_id: &str) -> String {
    format!("bot.focus.v1:{bot_id}")
}

/// Whether a producer may hold for this bot now: Focus must be allowed and
/// on, or an earlier backlog must still be waiting. The decision and the
/// insert share one writer transaction.
pub async fn hold_for(bot_id: &str, input: Input) -> laravel::Result<bool> {
    let allowed = super::settings::bot(bot_id)
        .await?
        .is_some_and(|bot| bot.focus);
    let key = focus_key(bot_id);
    db::connection(APP)?
        .transaction(async |tx| {
            let focus = read_focus(tx, &key).await?;
            let pending: i64 = tx
                .query(
                    "select count(*) from assistant_inbox
                     where bot_id = ? and delivered_at is null",
                )
                .bind(bot_id)
                .scalar()
                .await?
                .unwrap_or(0);
            if (!allowed && pending == 0) || (!focus.enabled && pending == 0) {
                return Ok(false);
            }
            if !scope_exists(tx, &input.source_scope).await? {
                return Err(crate::mcp::refused(
                    "Focus items need a workspace or existing project:<id> source scope",
                ));
            }
            enqueue_in(tx, bot_id, input).await?;
            Ok(true)
        })
        .await
}

async fn scope_exists(tx: &mut AnyTransaction<'_>, scope: &str) -> laravel::Result<bool> {
    if scope == "workspace" {
        return Ok(true);
    }
    let Some(project_id) = scope.strip_prefix("project:").filter(|id| !id.is_empty()) else {
        return Ok(false);
    };
    Ok(tx
        .query("select 1 from projects where id = ?")
        .bind(project_id)
        .scalar::<i64>()
        .await?
        .is_some())
}

async fn enqueue_in(
    tx: &mut AnyTransaction<'_>,
    bot_id: &str,
    input: Input,
) -> laravel::Result<()> {
    let mut body = input.body;
    if body.chars().count() > BODY_LIMIT {
        body = format!(
            "{}\n[truncated]",
            body.chars().take(BODY_LIMIT).collect::<String>()
        );
    }
    let at = now_iso();
    let id = format!("inbox_{}", laravel::str::uuid());
    tx.query(
        "insert into assistant_inbox
           (id, bot_id, kind, source_process_id, source_scope, title, body, dedupe_key,
            created_at, updated_at)
         values (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
         on conflict (bot_id, source_scope, dedupe_key)
           where dedupe_key is not null and digest_id is null
         do update set title = excluded.title, body = excluded.body,
           source_process_id = excluded.source_process_id,
           occurrences = occurrences + 1, updated_at = excluded.updated_at",
    )
    .bind(id)
    .bind(bot_id)
    .bind(input.kind.as_str())
    .bind(input.source_process_id)
    .bind(input.source_scope)
    .bind(input.title)
    .bind(body)
    .bind(input.dedupe_key)
    .bind(&at)
    .bind(&at)
    .statement()
    .await?;
    Ok(())
}

/// Every pending item, or one digest's items, oldest first.
pub async fn items(bot_id: &str, digest_id: Option<&str>) -> laravel::Result<Vec<Item>> {
    let rows: Vec<Row> = if let Some(digest_id) = digest_id {
        db::connection(APP_READ)?
            .query(db::sqlx::AssertSqlSafe(format!(
                "{SELECT} where bot_id = ? and digest_id = ? order by seq"
            )))
            .bind(bot_id)
            .bind(digest_id)
            .select_as()
            .await?
    } else {
        db::connection(APP_READ)?
            .query(db::sqlx::AssertSqlSafe(format!(
                "{SELECT} where bot_id = ? and delivered_at is null order by seq"
            )))
            .bind(bot_id)
            .select_as()
            .await?
    };
    Ok(rows.into_iter().map(Row::item).collect())
}

/// Items in the bot's current purview, filtered before counting or paging.
pub async fn list(
    bot_id: &str,
    digest_id: Option<&str>,
    limit: usize,
    offset: usize,
) -> laravel::Result<Listed> {
    let bot = super::settings::bot(bot_id).await?;
    let mut items = items(bot_id, digest_id).await?;
    if let Some(bot) = &bot {
        let mut allowed = Vec::with_capacity(items.len());
        for item in items {
            if in_purview(bot, &item).await? {
                allowed.push(item);
            }
        }
        items = allowed;
    } else {
        items.clear();
    }
    let total = items.len();
    Ok(Listed {
        items: items.into_iter().skip(offset).take(limit).collect(),
        total,
    })
}

/// Claims every unclaimed pending item under one digest, oldest first.
pub async fn claim(bot_id: &str) -> laravel::Result<Option<Claim>> {
    let digest_id = format!("digest_{}", laravel::str::uuid());
    db::connection(APP)?
        .transaction(async |tx| {
            let claimed = tx
                .query(
                    "update assistant_inbox set digest_id = ?
                     where bot_id = ? and digest_id is null and delivered_at is null
                       and not exists (
                         select 1 from assistant_inbox
                         where bot_id = ? and digest_id is not null and delivered_at is null
                       )",
                )
                .bind(&digest_id)
                .bind(bot_id)
                .bind(bot_id)
                .statement()
                .await?
                .rows_affected();
            if claimed == 0 {
                return Ok(None);
            }
            let rows: Vec<Row> = tx
                .query(db::sqlx::AssertSqlSafe(format!(
                    "{SELECT} where digest_id = ? order by seq"
                )))
                .bind(&digest_id)
                .select_as()
                .await?;
            Ok(Some(Claim {
                digest_id,
                items: rows.into_iter().map(Row::item).collect(),
            }))
        })
        .await
}

/// Records that native I/O is starting for this digest. Recovery treats such
/// a claim as uncertain instead of releasing it.
pub async fn dispatch_started(bot_id: &str, digest_id: &str) -> laravel::Result<bool> {
    Ok(db::connection(APP)?
        .query(
            "update assistant_inbox set dispatch_started_at = ?
             where bot_id = ? and digest_id = ? and delivered_at is null
               and dispatch_started_at is null",
        )
        .bind(now_iso())
        .bind(bot_id)
        .bind(digest_id)
        .statement()
        .await?
        .rows_affected()
        > 0)
}

/// A digest reached the bot, or may have. Either way it is never sent again.
pub async fn confirm(bot_id: &str, digest_id: &str, delivery: Delivery) -> laravel::Result<u64> {
    Ok(db::connection(APP)?
        .query(
            "update assistant_inbox set delivered_at = ?, delivery = ?
             where bot_id = ? and digest_id = ? and delivered_at is null",
        )
        .bind(now_iso())
        .bind(delivery.as_str())
        .bind(bot_id)
        .bind(digest_id)
        .statement()
        .await?
        .rows_affected())
}

/// A digest definitively did not reach the bot. Its items wait again, with
/// a newer pending repeat folded into the claimed item's place.
pub async fn release(bot_id: &str, digest_id: &str) -> laravel::Result<u64> {
    db::connection(APP)?
        .transaction(async |tx| release_in(tx, bot_id, digest_id).await)
        .await
}

async fn release_in(
    tx: &mut AnyTransaction<'_>,
    bot_id: &str,
    digest_id: &str,
) -> laravel::Result<u64> {
    let rows: Vec<(i64, Option<String>, Option<String>)> = tx
        .query(
            "select seq, dedupe_key, source_scope
             from assistant_inbox
             where bot_id = ? and digest_id = ? and delivered_at is null order by seq",
        )
        .bind(bot_id)
        .bind(digest_id)
        .select_as()
        .await?;
    for (seq, dedupe_key, source_scope) in &rows {
        let newer: Option<(i64, Option<String>, String, String, i64, String)> =
            if let Some(dedupe_key) = dedupe_key {
                tx.query(
                    "select seq, source_process_id, title, body, occurrences, updated_at
                     from assistant_inbox
                     where bot_id = ? and source_scope is ? and dedupe_key = ?
                       and digest_id is null",
                )
                .bind(bot_id)
                .bind(source_scope)
                .bind(dedupe_key)
                .select_one_as()
                .await?
            } else {
                None
            };
        if let Some((newer_seq, source_process_id, title, body, occurrences, updated_at)) = newer {
            tx.query("delete from assistant_inbox where seq = ?")
                .bind(newer_seq)
                .statement()
                .await?;
            tx.query(
                "update assistant_inbox set digest_id = null, dispatch_started_at = null,
                   delivery = null, source_process_id = ?, title = ?, body = ?,
                   occurrences = occurrences + ?, updated_at = ?
                 where seq = ?",
            )
            .bind(source_process_id)
            .bind(title)
            .bind(body)
            .bind(occurrences)
            .bind(updated_at)
            .bind(seq)
            .statement()
            .await?;
        } else {
            tx.query(
                "update assistant_inbox set digest_id = null, dispatch_started_at = null,
                   delivery = null where seq = ?",
            )
            .bind(seq)
            .statement()
            .await?;
        }
    }
    Ok(rows.len() as u64)
}

/// After a restart: release claims that never started, settle claims that
/// did as uncertain, and prune old deliveries. A released item folds any
/// newer pending repeat through the same path as an explicit release.
pub async fn recover() -> laravel::Result<Recovery> {
    db::connection(APP)?
        .transaction(async |tx| {
            let claimed: Vec<(String, String)> = tx
                .query(
                    "select distinct bot_id, digest_id from assistant_inbox
                     where digest_id is not null and delivered_at is null
                       and dispatch_started_at is null",
                )
                .select_as()
                .await?;
            let mut released = 0;
            for (bot_id, digest_id) in claimed {
                released += release_in(tx, &bot_id, &digest_id).await?;
            }
            let at = now_iso();
            let uncertain = tx
                .query(
                    "update assistant_inbox set delivered_at = ?, delivery = 'uncertain'
                     where digest_id is not null and delivered_at is null
                       and dispatch_started_at is not null",
                )
                .bind(&at)
                .statement()
                .await?
                .rows_affected();
            let pruned = tx
                .query(db::sqlx::AssertSqlSafe(format!(
                    "delete from assistant_inbox
                     where delivered_at is not null and julianday(delivered_at) < {RETENTION}"
                )))
                .statement()
                .await?
                .rows_affected();
            Ok(Recovery {
                released,
                uncertain,
                pruned,
            })
        })
        .await
}

pub async fn drop_items(ids: &[String]) -> laravel::Result<u64> {
    let mut dropped = 0;
    for id in ids {
        dropped += db::connection(APP)?
            .query("delete from assistant_inbox where id = ?")
            .bind(id)
            .statement()
            .await?
            .rows_affected();
    }
    Ok(dropped)
}

/// New items always carry an explicit workspace or project scope. Legacy
/// rows without one are hidden rather than guessed from live process state.
async fn in_purview(bot: &Bot, item: &Item) -> laravel::Result<bool> {
    let Some(scope) = item.source_scope.as_deref() else {
        return Ok(false);
    };
    scope_allowed(bot, scope).await
}

async fn scope_allowed(bot: &Bot, scope: &str) -> laravel::Result<bool> {
    if scope == "workspace" {
        return Ok(bot.purview == BotPurview::All);
    }
    let Some(project_id) = scope.strip_prefix("project:").filter(|id| !id.is_empty()) else {
        return Ok(false);
    };
    let kind: Option<String> = db::connection(APP_READ)?
        .query("select kind from projects where id = ?")
        .bind(project_id)
        .scalar()
        .await?;
    Ok(kind.is_some() && bot.purview.allows(project_id))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinds_and_deliveries_round_trip() {
        for kind in [
            Kind::Notification,
            Kind::AgentMessage,
            Kind::Report,
            Kind::Timer,
            Kind::AgentNotice,
        ] {
            assert_eq!(Kind::parse(kind.as_str()), Some(kind));
        }
        assert_eq!(
            Delivery::parse(Some("delivered")),
            Some(Delivery::Delivered)
        );
        assert_eq!(
            Delivery::parse(Some("uncertain")),
            Some(Delivery::Uncertain)
        );
        assert_eq!(Delivery::parse(None), None);
    }
}
