//! The Focus inbox: work held for a bot across restarts, and the digests its
//! relay claims and delivers. The TypeScript `BotInbox` storage and lifecycle,
//! without Focus controls or native digest delivery yet.
//!
//! A claim is durable. Before native I/O the dispatcher records that dispatch
//! started; recovery releases claims that never started and settles a started
//! one as uncertain instead of sending it again. Scope is stored with each item and
//! checked before counting, paging or rendering.

use patterm_protocol::bots::{Bot, BotPurview};
use serde::Deserialize;
use serde_json::json;
use sqlx::SqliteConnection;
use uuid::Uuid;

use crate::app::App;
use crate::database::Database;
use crate::error::AppResult;
use crate::mcp::Caller;
use crate::time::now_iso;
use crate::timeline::{Actor, ActorKind, TimelineEvent};

const BODY_LIMIT: usize = 64 * 1024;
const RETENTION: &str = "julianday('now', '-30 days')";
const SELECT: &str =
    "select id, kind, source_process_id, source_scope, source_scopes, dedupe_key, title, body,
       occurrences, created_at, updated_at, digest_id, dispatch_started_at, delivered_at, delivery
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
    pub fn as_str(self) -> &'static str {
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
    /// `workspace` or `project:<id>`; the primary scope for dedupe and older
    /// rows.
    pub source_scope: String,
    /// Every project this item draws from. Empty means `source_scope` alone.
    pub source_scopes: Vec<String>,
    pub title: String,
    pub body: String,
    /// Pending items with one key coalesce; null keeps every item.
    pub dedupe_key: Option<String>,
}

/// A held direct message: the inbox row and its non-counted timeline mark.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HeldDirect {
    pub item_id: String,
    pub event_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub id: String,
    pub kind: Kind,
    pub source_process_id: Option<String>,
    pub source_scope: Option<String>,
    /// The full set, or `source_scope` alone for older rows.
    pub source_scopes: Vec<String>,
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

/// An opaque claim. Payloads are read only through a guarded dispatch or a
/// scoped page; the identity is for confirm/release.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Claim {
    pub digest_id: String,
}

/// The exact live route a digest may be admitted to. The process and session
/// are bound together, so a caller that supplies a digest cannot redirect it
/// to another live session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub process_id: String,
    pub session_id: String,
}

/// A fenced digest, ready for one native prompt on the acknowledged session.
/// Rendering stays with the dispatcher: the inbox owns the marker and items,
/// not persisted prompt text.
#[derive(Clone, Debug)]
pub struct Dispatch {
    pub digest_id: String,
    pub session_id: String,
    /// The harness of the fenced session, read with the route in the same
    /// writer. The dispatcher must use this, never a later in-memory lookup.
    pub harness: String,
    pub items: Vec<Item>,
}

/// Who asks for a Focus change. The owner may change any bot; a session may
/// change only its own bot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FocusAuthority<'a> {
    Owner,
    Assistant(&'a str),
    Bot(&'a str),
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

#[derive(sqlx::FromRow)]
struct Row {
    id: String,
    kind: String,
    source_process_id: Option<String>,
    source_scope: Option<String>,
    source_scopes: Option<String>,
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
        let mut source_scopes: Vec<String> = self
            .source_scopes
            .as_deref()
            .and_then(|scopes| serde_json::from_str(scopes).ok())
            .unwrap_or_default();
        if source_scopes.is_empty()
            && let Some(scope) = &self.source_scope
        {
            source_scopes.push(scope.clone());
        }
        Item {
            id: self.id,
            kind: Kind::parse(&self.kind).unwrap_or(Kind::AgentNotice),
            source_process_id: self.source_process_id,
            source_scope: self.source_scope,
            source_scopes,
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
pub async fn focus(db: &Database, bot_id: &str) -> AppResult<StoredFocusView> {
    let stored = crate::settings::read_raw(db, &focus_key(bot_id)).await?;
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
pub async fn set_focus(
    db: &Database,
    bot_id: &str,
    enabled: bool,
) -> AppResult<StoredFocusView> {
    let key = focus_key(bot_id);
    let mut tx = db.begin().await?;
    let view = write_focus_in(&mut tx, &key, enabled).await?;
    tx.commit().await?;
    Ok(view)
}

async fn write_focus_in(
    tx: &mut SqliteConnection,
    key: &str,
    enabled: bool,
) -> AppResult<StoredFocusView> {
    let current = read_focus(tx, key).await?;
    if current.enabled == enabled {
        return Ok(current);
    }
    let since = enabled.then(now_iso);
    let value = json!({ "enabled": enabled, "since": since });
    crate::settings::write_raw_in(tx, key, &value.to_string()).await?;
    Ok(StoredFocusView { enabled, since })
}

/// The owner and self-bot control seam. The capability and the flag write
/// share one APP writer, so a capability change between a caller's consent
/// read and the write cannot slip through. Enabling needs the bot's Focus
/// capability; turning it off is always allowed so a backlog can be
/// released after a capability change. This is not registered as a public
/// tool until native digest delivery lands.
pub async fn set_focus_as(
    db: &Database,
    bot_id: &str,
    enabled: bool,
    authority: FocusAuthority<'_>,
) -> AppResult<StoredFocusView> {
    let key = focus_key(bot_id);
    let mut tx = db.begin().await?;
    let bot = super::settings::bot_in(&mut tx, bot_id)
        .await?
        .ok_or_else(|| crate::mcp::refused(format!("unknown bot: {bot_id}")))?;
    let permitted = match authority {
        FocusAuthority::Owner => true,
        FocusAuthority::Assistant(caller) => {
            bot_id == patterm_protocol::bots::ASSISTANT_BOT_ID
                && caller == patterm_protocol::bots::ASSISTANT_BOT_ID
        }
        FocusAuthority::Bot(caller) => bot_id == caller,
    };
    if !permitted {
        return Err(crate::mcp::refused(
            "Focus mode can only be changed by the owner or by the bot itself",
        ));
    }
    if enabled && !bot.focus {
        return Err(crate::mcp::refused(format!(
            "{} doesn't use Focus mode. Turn it on in Settings › Bots.",
            bot.name
        )));
    }
    let view = write_focus_in(&mut tx, &key, enabled).await?;
    tx.commit().await?;
    Ok(view)
}

async fn read_focus(tx: &mut SqliteConnection, key: &str) -> AppResult<StoredFocusView> {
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

impl Input {
    /// Every scope this item draws from, primary first.
    fn scopes(&self) -> Vec<&str> {
        let mut scopes = vec![self.source_scope.as_str()];
        for scope in &self.source_scopes {
            if !scopes.contains(&scope.as_str()) {
                scopes.push(scope);
            }
        }
        scopes
    }
}

/// Whether a producer may hold for this bot now: Focus must be allowed and
/// on, or an earlier backlog must still be waiting. The decision and the
/// insert share one writer transaction.
pub async fn hold_for(db: &Database, bot_id: &str, input: Input) -> AppResult<bool> {
    let mut tx = db.begin().await?;
    let held = hold_for_in(&mut tx, bot_id, input).await?;
    if held {
        tx.commit().await?;
    }
    Ok(held)
}

/// Transactional variant sharing an open writer transaction with its caller.
pub(crate) async fn hold_for_in(
    tx: &mut SqliteConnection,
    bot_id: &str,
    input: Input,
) -> AppResult<bool> {
    if !hold_allowed_in(tx, bot_id).await? {
        return Ok(false);
    }
    for scope in input.scopes() {
        if !scope_is_live_in(tx, scope).await? {
            return Err(crate::mcp::refused(
                "Focus items need a workspace or existing project:<id> source scope",
            ));
        }
    }
    enqueue_in(tx, bot_id, input).await?;
    Ok(true)
}

/// Whether the bot may hold now inside `tx`, reading its config in the same
/// transaction as any backlog check.
pub(crate) async fn hold_allowed_in(
    tx: &mut SqliteConnection,
    bot_id: &str,
) -> AppResult<bool> {
    let bot = super::settings::bot_in(tx, bot_id).await?;
    hold_allowed(tx, bot_id, bot.as_ref()).await
}

/// Whether the bot may hold now: its Focus capability is on and the stored
/// Focus is on, or an earlier backlog is still waiting.
async fn hold_allowed(
    tx: &mut SqliteConnection,
    bot_id: &str,
    bot: Option<&Bot>,
) -> AppResult<bool> {
    let focus = read_focus(tx, &focus_key(bot_id)).await?;
    let pending: i64 = sqlx::query_scalar(
        "select count(*) from assistant_inbox
         where bot_id = ? and delivered_at is null",
    )
    .bind(bot_id)
    .fetch_one(tx)
    .await?;
    let allowed = bot.is_some_and(|bot| bot.enabled && bot.focus);
    // The backlog exception is historical: a missing or non-Focus config
    // with pending items still keeps later items behind them.
    Ok(pending > 0 || (allowed && focus.enabled))
}

/// Holds one direct message for a bot. The caller is only the authenticated
/// `Caller`; the writer re-reads its session, process and project, the
/// enabled bot's current route and purview, Focus/backlog and the immutable
/// source scope before inserting the row and its non-counted `message.held`
/// mark in one APP transaction. It does not touch report timers or write
/// `message.sent`, and no rendered body enters the event.
pub async fn hold_direct(
    app: &App,
    sender: &Caller,
    bot_id: &str,
    body: &str,
) -> AppResult<Option<HeldDirect>> {
    if body.len() > super::relay::BOT_MESSAGE_MAX_BYTES {
        return Err(crate::mcp::refused(
            "send_message: messages to a bot are limited to 8 KB; put details in a scratchpad and link it",
        ));
    }
    let Some(process_id) = sender.process_id.as_deref() else {
        return Err(crate::mcp::refused(
            "send_message: only a local agent can send a held bot message",
        ));
    };
    if process_id.contains(':') {
        return Err(crate::mcp::refused(
            "send_message: a held bot message must come from this host",
        ));
    }
    let (session_id, project_id) = (sender.session_id.as_str(), sender.project_id.as_str());
    let mut tx = app.db.begin().await?;
    let Some(bot) = super::settings::bot_in(&mut tx, bot_id).await? else {
        return Err(crate::mcp::refused(format!("unknown bot: {bot_id}")));
    };
    if !bot.enabled {
        return Err(crate::mcp::refused(format!(
            "send_message: {} is turned off",
            bot.name
        )));
    }
    if !hold_allowed(&mut tx, bot_id, Some(&bot)).await? {
        return Ok(None);
    }
    let Some((target_process_id, target_session_id)) = bot_route(&mut tx, bot_id).await? else {
        return Err(crate::mcp::refused(format!(
            "send_message: {} is not running",
            bot.name
        )));
    };
    if target_process_id == process_id {
        return Err(crate::mcp::refused(
            "send_message: a bot cannot message itself",
        ));
    }
    let source = direct_source(&mut tx, session_id, process_id, project_id).await?;
    // A bot's own hidden project has no user-facing scope. Deliver
    // directly rather than inventing a scope it might escape.
    let Some(source_scope) = source.scope else {
        return Ok(None);
    };
    if !bot.purview.allows(&source.project_id) {
        return Err(crate::mcp::refused(
            "send_message: the caller's project is outside the bot's purview",
        ));
    }
    let item_id = enqueue_in(
        &mut tx,
        bot_id,
        Input {
            kind: Kind::AgentMessage,
            source_process_id: Some(process_id.to_owned()),
            source_scope,
            source_scopes: Vec::new(),
            title: source.title,
            body: body.to_owned(),
            dedupe_key: None,
        },
    )
    .await?;
    let actor = Actor {
        kind: ActorKind::Agent,
        id: Some(session_id.to_owned()),
    };
    let event_id = TimelineEvent {
        event_type: "message.held",
        project_id: Some(&source.project_id),
        session_id: Some(session_id),
        process_id: Some(process_id),
        actor: &actor,
        metadata: json!({
            "to_bot_id": bot_id,
            "to_process_id": target_process_id,
            "to_session_id": target_session_id,
            "hold_id": item_id,
        }),
    }
    .append_in(&mut tx)
    .await?;
    tx.commit().await?;
    // The row and its mark are committed; let clients read the
    // new pending state. No body is carried here.
    super::emit(app, bot_id).await;
    Ok(Some(HeldDirect { item_id, event_id }))
}

/// The bot's current running route, read in the writer so a moved session
/// cannot be bound to an old process.
async fn bot_route(
    tx: &mut SqliteConnection,
    bot_id: &str,
) -> AppResult<Option<(String, String)>> {
    let sql = format!(
        "select process_id, session_id from ({}) current_route limit 1",
        super::CURRENT_SESSION
    );
    Ok(sqlx::query_as(sqlx::AssertSqlSafe(sql))
        .bind(super::role(bot_id))
        .bind(bot_id)
        .fetch_optional(tx)
        .await?)
}

struct DirectSource {
    project_id: String,
    /// `workspace`, `project:<id>`, or none for a bot's hidden project.
    scope: Option<String>,
    title: String,
}

/// Re-reads the authenticated caller, process and project in the writer. A
/// moved session, stopped process, missing/revoked project or non-user
/// project fails closed before anything is inserted.
async fn direct_source(
    tx: &mut SqliteConnection,
    session_id: &str,
    process_id: &str,
    project_id: &str,
) -> AppResult<DirectSource> {
    #[derive(sqlx::FromRow)]
    struct Row {
        project_kind: String,
        exited_at: Option<String>,
        process_project_id: String,
        process_status: String,
        project_name: String,
        name: Option<String>,
    }
    let row: Option<Row> = sqlx::query_as(
        "select projects.kind as project_kind,
           sessions.exited_at, processes.project_id as process_project_id,
           processes.status as process_status, projects.name as project_name,
           coalesce(sessions.title, processes.name) as name
         from sessions
         join processes on processes.id = sessions.process_id
         join projects on projects.id = sessions.project_id
         where sessions.id = ? and sessions.process_id = ?
           and sessions.project_id = ?",
    )
    .bind(session_id)
    .bind(process_id)
    .bind(project_id)
    .fetch_optional(tx)
    .await?;
    let Some(row) = row else {
        return Err(crate::mcp::refused(
            "send_message: the caller is no longer the same running session and project",
        ));
    };
    if row.exited_at.is_some()
        || row.process_status != "running"
        || row.process_project_id != project_id
        || !matches!(
            row.project_kind.as_str(),
            "workspace" | "personal" | "assistant" | "bots"
        )
    {
        return Err(crate::mcp::refused(
            "send_message: the caller session or project is no longer valid for a held message",
        ));
    }
    let where_text = [Some(row.project_name), row.name]
        .into_iter()
        .flatten()
        .filter(|part| !part.trim().is_empty())
        .collect::<Vec<_>>()
        .join(" / ");
    let title = if where_text.is_empty() {
        "Message".to_owned()
    } else {
        format!("Message from {where_text}")
    };
    let scope = match row.project_kind.as_str() {
        "assistant" => Some("workspace".to_owned()),
        "workspace" | "personal" => Some(format!("project:{project_id}")),
        _ => None,
    };
    Ok(DirectSource {
        project_id: project_id.to_owned(),
        scope,
        title,
    })
}

/// The immutable scope a producer stores for a project, as the TypeScript
/// relay did: none for a workspace-wide item, `project:<id>` for a user
/// project, and none for a bot's own hidden project.
pub async fn scope_for_project(
    db: &Database,
    project_id: Option<&str>,
) -> AppResult<Option<String>> {
    let mut conn = db.read().acquire().await?;
    scope_for_project_in(&mut conn, project_id).await
}

pub(crate) async fn scope_for_project_in(
    conn: &mut SqliteConnection,
    project_id: Option<&str>,
) -> AppResult<Option<String>> {
    let Some(project_id) = project_id else {
        return Ok(Some("workspace".to_owned()));
    };
    let kind: Option<String> = sqlx::query_scalar("select kind from projects where id = ?")
        .bind(project_id)
        .fetch_optional(&mut *conn)
        .await?;
    Ok(match kind.as_deref() {
        Some("assistant") => Some("workspace".to_owned()),
        Some("workspace" | "personal") => Some(format!("project:{project_id}")),
        _ => None,
    })
}

pub async fn project_kind(db: &Database, project_id: &str) -> AppResult<Option<String>> {
    Ok(sqlx::query_scalar("select kind from projects where id = ?")
        .bind(project_id)
        .fetch_optional(db.read())
        .await?)
}

/// Whether any item would be held for this bot now: Focus is allowed and on,
/// or an earlier backlog still waits. Evaluated inside a single transaction.
pub async fn holds_now(db: &Database, bot_id: &str) -> AppResult<bool> {
    let mut tx = db.begin().await?;
    hold_allowed_in(&mut tx, bot_id).await
}

/// The bot whose session, live or stopped, ran in `process_id`.
pub async fn bot_for(db: &Database, process_id: &str) -> AppResult<Option<String>> {
    let mut conn = db.read().acquire().await?;
    bot_for_in(&mut conn, process_id).await
}

pub(crate) async fn bot_for_in(
    conn: &mut SqliteConnection,
    process_id: &str,
) -> AppResult<Option<String>> {
    Ok(sqlx::query_scalar(
        "select bot_id from sessions
         where process_id = ? and session_role in ('assistant', 'bot') and bot_id is not null
         order by started_at desc limit 1",
    )
    .bind(process_id)
    .fetch_optional(&mut *conn)
    .await?)
}

/// The immutable scope of the project a process works in: `workspace` for the
/// assistant, `project:<id>` for a user project, and none for a hidden bot
/// project or one that no longer exists.
pub async fn scope_for_process(
    db: &Database,
    process_id: &str,
) -> AppResult<Option<String>> {
    let mut conn = db.read().acquire().await?;
    scope_for_process_in(&mut conn, process_id).await
}

pub(crate) async fn scope_for_process_in(
    conn: &mut SqliteConnection,
    process_id: &str,
) -> AppResult<Option<String>> {
    let project_id: Option<String> =
        sqlx::query_scalar("select project_id from processes where id = ?")
            .bind(process_id)
            .fetch_optional(&mut *conn)
            .await?;
    match project_id {
        Some(project_id) => scope_for_project_in(conn, Some(&project_id)).await,
        None => Ok(Some("workspace".to_owned())),
    }
}

/// Whether `scope` still names this server's workspace or a live user
/// project. A report from a removed project falls back to the user instead.
pub async fn scope_is_live(db: &Database, scope: &str) -> AppResult<bool> {
    let mut conn = db.read().acquire().await?;
    scope_is_live_in(&mut conn, scope).await
}

pub(crate) async fn scope_is_live_in(
    conn: &mut SqliteConnection,
    scope: &str,
) -> AppResult<bool> {
    if scope == "workspace" {
        return Ok(true);
    }
    let Some(project_id) = scope.strip_prefix("project:").filter(|id| !id.is_empty()) else {
        return Ok(false);
    };
    Ok(sqlx::query_scalar::<_, i64>(
        "select 1 from projects where id = ? and kind in ('workspace', 'personal')",
    )
    .bind(project_id)
    .fetch_optional(&mut *conn)
    .await?
    .is_some())
}

/// Whether every `scope` is still live and inside `bot`'s current purview.
pub async fn scopes_allowed<S: AsRef<str>>(
    db: &Database,
    bot: &Bot,
    scopes: &[S],
) -> AppResult<bool> {
    let mut conn = db.read().acquire().await?;
    scopes_allowed_in(&mut conn, bot, scopes).await
}

pub(crate) async fn scopes_allowed_in<S: AsRef<str>>(
    conn: &mut SqliteConnection,
    bot: &Bot,
    scopes: &[S],
) -> AppResult<bool> {
    for scope in scopes {
        if !scope_allowed_in(conn, bot, scope.as_ref()).await? {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Whether `scope` is still live and inside `bot`'s current purview.
pub async fn scope_allowed(db: &Database, bot: &Bot, scope: &str) -> AppResult<bool> {
    let mut conn = db.read().acquire().await?;
    scope_allowed_in(&mut conn, bot, scope).await
}

pub(crate) async fn scope_allowed_in(
    conn: &mut SqliteConnection,
    bot: &Bot,
    scope: &str,
) -> AppResult<bool> {
    if scope == "workspace" {
        return Ok(bot.purview == BotPurview::All);
    }
    let Some(project_id) = scope.strip_prefix("project:").filter(|id| !id.is_empty()) else {
        return Ok(false);
    };
    if !bot.purview.allows(project_id) {
        return Ok(false);
    }
    Ok(sqlx::query_scalar::<_, i64>(
        "select 1 from projects where id = ? and kind in ('workspace', 'personal')",
    )
    .bind(project_id)
    .fetch_optional(&mut *conn)
    .await?
    .is_some())
}

async fn enqueue_in(
    tx: &mut SqliteConnection,
    bot_id: &str,
    input: Input,
) -> AppResult<String> {
    let scopes = serde_json::to_string(&input.scopes())?;
    let mut body = input.body;
    if body.chars().count() > BODY_LIMIT {
        body = format!(
            "{}\n[truncated]",
            body.chars().take(BODY_LIMIT).collect::<String>()
        );
    }
    let at = now_iso();
    let id = format!("inbox_{}", Uuid::new_v4());
    let persisted: Option<String> = sqlx::query_scalar(
        "insert into assistant_inbox
           (id, bot_id, kind, source_process_id, source_scope, source_scopes, title, body,
            dedupe_key, created_at, updated_at)
         values (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
         on conflict (bot_id, source_scope, dedupe_key)
           where dedupe_key is not null and digest_id is null
         do update set title = excluded.title, body = excluded.body,
           source_process_id = excluded.source_process_id,
           source_scopes = excluded.source_scopes,
           occurrences = occurrences + 1, updated_at = excluded.updated_at
         returning id",
    )
    .bind(id)
    .bind(bot_id)
    .bind(input.kind.as_str())
    .bind(input.source_process_id)
    .bind(input.source_scope)
    .bind(scopes)
    .bind(input.title)
    .bind(body)
    .bind(input.dedupe_key)
    .bind(&at)
    .bind(&at)
    .fetch_optional(tx)
    .await?;
    persisted.ok_or_else(|| crate::mcp::refused("the held item was not persisted"))
}

fn scope_predicate(bot: &Bot) -> (String, i64, i64, String) {
    let all = i64::from(bot.purview == BotPurview::All);
    let visible = match &bot.purview {
        BotPurview::Projects { project_ids } => {
            serde_json::to_string(project_ids).unwrap_or_else(|_| "[]".to_owned())
        }
        _ => "[]".to_owned(),
    };
    (
        "not exists (
           select 1 from json_each(
             coalesce(source_scopes, json_array(source_scope))
           ) scope
           where not coalesce(
             (scope.value = 'workspace' and ?)
             or scope.value in (
               select 'project:' || id from projects
               where kind in ('workspace', 'personal')
                 and (? or id in (select value from json_each(?)))
             ), 0
           )
         )"
        .to_owned(),
        all,
        all,
        visible,
    )
}

/// The bot's current trusted live route for `process_id`, as Bots selects
/// it, including a hibernated session (wake clears the mark later). Used
/// before wake and memory so an arbitrary process cannot be woken or given
/// memory with a digest ID.
pub async fn current_route(
    db: &Database,
    bot_id: &str,
    process_id: &str,
) -> AppResult<Option<String>> {
    let sql = format!(
        "select current_route.session_id from ({}) current_route
         join sessions current on current.id = current_route.session_id
         where current_route.process_id = ?
           and json_extract(current.runtime_state, '$.hostKind') = 'harness'
         limit 1",
        super::CURRENT_SESSION
    );
    Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
        .bind(super::role(bot_id))
        .bind(bot_id)
        .bind(process_id)
        .fetch_optional(db.read())
        .await?)
}

/// A purview-filtered page: one read transaction snapshots the policy,
/// count and page, the count and page are filtered in SQL before offset, and
/// only the page's bodies are loaded. A zero limit runs the count only.
pub async fn list(
    db: &Database,
    bot_id: &str,
    digest_id: Option<&str>,
    limit: usize,
    offset: usize,
) -> AppResult<Listed> {
    let mut tx = db.read().begin().await?;
    let Some(bot) = super::settings::bot_in(&mut tx, bot_id).await? else {
        return Ok(Listed {
            items: Vec::new(),
            total: 0,
        });
    };
    let (scope, workspace, all, visible) = scope_predicate(&bot);
    let mut filter = format!("bot_id = ? and {scope}");
    if digest_id.is_some() {
        filter.push_str(" and digest_id = ?");
    } else {
        filter.push_str(" and delivered_at is null");
    }
    let count_sql = format!("select count(*) from assistant_inbox where {filter}");
    let mut count = sqlx::query_scalar::<_, i64>(sqlx::AssertSqlSafe(count_sql))
        .bind(bot_id)
        .bind(workspace)
        .bind(all)
        .bind(visible.clone());
    if let Some(digest_id) = digest_id {
        count = count.bind(digest_id);
    }
    let total = count.fetch_one(&mut *tx).await?;
    let total = usize::try_from(total).unwrap_or(0);
    if limit == 0 {
        tx.commit().await?;
        return Ok(Listed {
            items: Vec::new(),
            total,
        });
    }
    let page_sql = format!("{SELECT} where {filter} order by seq limit ? offset ?");
    let mut page = sqlx::query_as::<_, Row>(sqlx::AssertSqlSafe(page_sql))
        .bind(bot_id)
        .bind(workspace)
        .bind(all)
        .bind(visible);
    if let Some(digest_id) = digest_id {
        page = page.bind(digest_id);
    }
    page = page
        .bind(i64::try_from(limit.min(100)).unwrap_or(100))
        .bind(i64::try_from(offset).unwrap_or(i64::MAX));
    let rows = page.fetch_all(&mut *tx).await?;
    tx.commit().await?;
    Ok(Listed {
        items: rows.into_iter().map(Row::item).collect(),
        total,
    })
}

/// Claims every unclaimed pending item under one digest, oldest first.
pub async fn claim(db: &Database, bot_id: &str) -> AppResult<Option<Claim>> {
    let digest_id = format!("digest_{}", Uuid::new_v4());
    let claimed = sqlx::query(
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
    .execute(db.write())
    .await?
    .rows_affected();
    Ok((claimed > 0).then_some(Claim { digest_id }))
}

/// Whether `process_id` and `session_id` are the same live session and are
/// the bot's current running session, using the same selection Bots uses for
/// `current_process`. The session must carry the host's acknowledged
/// `hostKind: "harness"` marker and must not still be hibernated; a woken
/// session clears `hibernatedAt` before admission. The process and session
/// are checked together in the writer that fences, so a digest cannot be
/// redirected to an older or arbitrary process.
async fn target_in(
    tx: &mut SqliteConnection,
    bot_id: &str,
    process_id: &str,
    session_id: &str,
) -> AppResult<Option<String>> {
    let sql = format!(
        "select current_route.harness from ({}) current_route
         join sessions current on current.id = current_route.session_id
         where current_route.session_id = ? and current_route.process_id = ?
           and json_extract(current.runtime_state, '$.hostKind') = 'harness'
           and json_extract(current.runtime_state, '$.hibernatedAt') is null
         limit 1",
        super::CURRENT_SESSION
    );
    Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
        .bind(super::role(bot_id))
        .bind(bot_id)
        .bind(session_id)
        .bind(process_id)
        .fetch_optional(tx)
        .await?)
}

/// Admits one active digest for one exact live target and returns only the
/// still-scoped payload once its dispatch fence is taken. Current bot
/// enablement, Focus, purview and the target session are re-read in the
/// writer transaction; revoked rows are dropped before the fence, and a
/// settled, uncertain or already-started digest is never admitted. The
/// returned session is the one the native command must use.
pub async fn begin_dispatch(
    db: &Database,
    bot_id: &str,
    target: &Target,
    digest_id: &str,
) -> AppResult<Option<Dispatch>> {
    let mut tx = db.begin().await?;
    let Some(bot) = super::settings::bot_in(&mut tx, bot_id).await? else {
        return Ok(None);
    };
    if !bot.enabled || read_focus(&mut tx, &focus_key(bot_id)).await?.enabled {
        return Ok(None);
    }
    let Some(harness) = target_in(&mut tx, bot_id, &target.process_id, &target.session_id).await?
    else {
        return Ok(None);
    };
    if !matches!(harness.as_str(), "codex" | "claude" | "opencode" | "agy") {
        return Ok(None);
    }
    // An ordinary held prompt goes first, checked in the same writer
    // as the fence so one held during the pre-admission wait cannot
    // be overtaken.
    let held: Option<i64> = sqlx::query_scalar(
        "select 1 from integrated_held_prompts
         where process_id = ? and state = 'held' limit 1",
    )
    .bind(&target.process_id)
    .fetch_optional(&mut *tx)
    .await?;
    if held.is_some() {
        return Ok(None);
    }
    let active: Option<i64> = sqlx::query_scalar(
        "select 1 from assistant_inbox
         where bot_id = ? and digest_id = ? and delivered_at is null
           and dispatch_started_at is null and delivery is null
           and not exists (
             select 1 from assistant_inbox started
             where started.bot_id = ? and started.digest_id = ?
               and started.dispatch_started_at is not null
           ) limit 1",
    )
    .bind(bot_id)
    .bind(digest_id)
    .bind(bot_id)
    .bind(digest_id)
    .fetch_optional(&mut *tx)
    .await?;
    if active.is_none() {
        return Ok(None);
    }
    let (scope, workspace, all, visible) = scope_predicate(&bot);
    let delete_sql = format!(
        "delete from assistant_inbox
         where bot_id = ? and digest_id = ? and delivered_at is null
           and dispatch_started_at is null and ({scope}) = 0"
    );
    sqlx::query(sqlx::AssertSqlSafe(delete_sql))
        .bind(bot_id)
        .bind(digest_id)
        .bind(workspace)
        .bind(all)
        .bind(visible.clone())
        .execute(&mut *tx)
        .await?;
    let fence_sql = format!(
        "update assistant_inbox set dispatch_started_at = ?
         where bot_id = ? and digest_id = ? and delivered_at is null
           and dispatch_started_at is null and delivery is null and ({scope}) = 1"
    );
    let fenced = sqlx::query(sqlx::AssertSqlSafe(fence_sql))
        .bind(now_iso())
        .bind(bot_id)
        .bind(digest_id)
        .bind(workspace)
        .bind(all)
        .bind(visible.clone())
        .execute(&mut *tx)
        .await?
        .rows_affected();
    if fenced == 0 {
        tx.commit().await?;
        return Ok(None);
    }
    let payload_sql = format!(
        "{SELECT} where bot_id = ? and digest_id = ?
         and dispatch_started_at is not null and delivered_at is null
         and delivery is null and ({scope}) = 1 order by seq"
    );
    let rows: Vec<Row> = sqlx::query_as(sqlx::AssertSqlSafe(payload_sql))
        .bind(bot_id)
        .bind(digest_id)
        .bind(workspace)
        .bind(all)
        .bind(visible)
        .fetch_all(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(Some(Dispatch {
        digest_id: digest_id.to_owned(),
        session_id: target.session_id.clone(),
        harness,
        items: rows.into_iter().map(Row::item).collect(),
    }))
}

/// A digest reached the bot, or may have. Either way it is never sent again.
pub async fn confirm(
    db: &Database,
    bot_id: &str,
    digest_id: &str,
    delivery: Delivery,
) -> AppResult<u64> {
    Ok(sqlx::query(
        "update assistant_inbox set delivered_at = ?, delivery = ?
         where bot_id = ? and digest_id = ? and delivered_at is null",
    )
    .bind(now_iso())
    .bind(delivery.as_str())
    .bind(bot_id)
    .bind(digest_id)
    .execute(db.write())
    .await?
    .rows_affected())
}

/// A digest definitively did not reach the bot. Its items wait again, with
/// a newer pending repeat folded into the claimed item's place.
pub async fn release(db: &Database, bot_id: &str, digest_id: &str) -> AppResult<u64> {
    let mut tx = db.begin().await?;
    let released = release_in(&mut tx, bot_id, digest_id).await?;
    tx.commit().await?;
    Ok(released)
}

async fn release_in(
    tx: &mut SqliteConnection,
    bot_id: &str,
    digest_id: &str,
) -> AppResult<u64> {
    let rows: Vec<(i64, Option<String>, Option<String>)> = sqlx::query_as(
        "select seq, dedupe_key, source_scope
         from assistant_inbox
         where bot_id = ? and digest_id = ? and delivered_at is null order by seq",
    )
    .bind(bot_id)
    .bind(digest_id)
    .fetch_all(&mut *tx)
    .await?;
    #[derive(sqlx::FromRow)]
    struct NewerRow {
        seq: i64,
        source_process_id: Option<String>,
        source_scopes: Option<String>,
        title: String,
        body: String,
        occurrences: i64,
        updated_at: String,
    }
    for (seq, dedupe_key, source_scope) in &rows {
        let newer: Option<NewerRow> = if let Some(dedupe_key) = dedupe_key {
            sqlx::query_as(
                "select seq, source_process_id, source_scopes, title, body, occurrences, updated_at
                 from assistant_inbox
                 where bot_id = ? and source_scope is ? and dedupe_key = ?
                   and digest_id is null",
            )
            .bind(bot_id)
            .bind(source_scope)
            .bind(dedupe_key)
            .fetch_optional(&mut *tx)
            .await?
        } else {
            None
        };
        if let Some(newer) = newer {
            sqlx::query("delete from assistant_inbox where seq = ?")
                .bind(newer.seq)
                .execute(&mut *tx)
                .await?;
            sqlx::query(
                "update assistant_inbox set digest_id = null, dispatch_started_at = null,
                   delivery = null, source_process_id = ?, source_scopes = ?, title = ?, body = ?,
                   occurrences = occurrences + ?, updated_at = ?
                 where seq = ?",
            )
            .bind(newer.source_process_id)
            .bind(newer.source_scopes)
            .bind(newer.title)
            .bind(newer.body)
            .bind(newer.occurrences)
            .bind(newer.updated_at)
            .bind(seq)
            .execute(&mut *tx)
            .await?;
        } else {
            sqlx::query(
                "update assistant_inbox set digest_id = null, dispatch_started_at = null,
                   delivery = null where seq = ?",
            )
            .bind(seq)
            .execute(&mut *tx)
            .await?;
        }
    }
    Ok(rows.len() as u64)
}

/// After a restart: release claims that never started, settle claims that
/// did as uncertain, and prune old deliveries. A released item folds any
/// newer pending repeat through the same path as an explicit release.
pub async fn recover(db: &Database) -> AppResult<Recovery> {
    let mut tx = db.begin().await?;
    let claimed: Vec<(String, String)> = sqlx::query_as(
        "select distinct bot_id, digest_id from assistant_inbox
         where digest_id is not null and delivered_at is null
           and dispatch_started_at is null",
    )
    .fetch_all(&mut *tx)
    .await?;
    let mut released = 0;
    for (bot_id, digest_id) in claimed {
        released += release_in(&mut tx, &bot_id, &digest_id).await?;
    }
    let at = now_iso();
    let uncertain = sqlx::query(
        "update assistant_inbox set delivered_at = ?, delivery = 'uncertain'
         where digest_id is not null and delivered_at is null
           and dispatch_started_at is not null",
    )
    .bind(&at)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    let pruned_sql = format!(
        "delete from assistant_inbox
         where delivered_at is not null and julianday(delivered_at) < {RETENTION}"
    );
    let pruned = sqlx::query(sqlx::AssertSqlSafe(pruned_sql))
        .execute(&mut *tx)
        .await?
        .rows_affected();
    tx.commit().await?;
    Ok(Recovery {
        released,
        uncertain,
        pruned,
    })
}

pub async fn drop_items(db: &Database, ids: &[String]) -> AppResult<u64> {
    let mut dropped = 0;
    for id in ids {
        dropped += sqlx::query("delete from assistant_inbox where id = ?")
            .bind(id)
            .execute(db.write())
            .await?
            .rows_affected();
    }
    Ok(dropped)
}

/// New items always carry an explicit workspace or project scope. Legacy
/// rows without one are hidden rather than guessed from live process state.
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

    #[tokio::test]
    async fn release_in_folds_newer_source_scopes() {
        let dir = tempfile::tempdir().expect("tempdir");
        let db = crate::database::Database::open(&dir.path().join("app.db"))
            .await
            .unwrap_or_else(|e| panic!("db open: {e}"));
        db.migrate().await.expect("migrate");
        let mut tx = db.begin().await.expect("tx");
        sqlx::query(
            "insert into assistant_inbox
               (id, bot_id, kind, source_process_id, source_scope, source_scopes, dedupe_key,
                title, body, occurrences, digest_id, dispatch_started_at, created_at, updated_at)
             values
               ('old_row', 'assistant', 'timer', null, 'project:p1', '[\"project:p1\"]',
                'timer:t1', 'T1', 'old body', 1, 'digest_1', null,
                '2026-12-01T00:00:00.000Z', '2026-12-01T00:00:00.000Z'),
               ('new_row', 'assistant', 'timer', null, 'project:p1', '[\"project:p1\",\"project:p2\"]',
                'timer:t1', 'T1', 'new body', 2, null, null,
                '2026-12-01T00:00:01.000Z', '2026-12-01T00:00:01.000Z')",
        )
        .execute(&mut *tx)
        .await
        .expect("seed inbox rows");
        let released = release_in(&mut tx, "assistant", "digest_1")
            .await
            .expect("release");
        assert_eq!(released, 1);
        let (body, scopes, occurrences): (String, Option<String>, i64) = sqlx::query_as(
            "select body, source_scopes, occurrences from assistant_inbox where id = 'old_row'",
        )
        .fetch_one(&mut *tx)
        .await
        .expect("fetch folded");
        assert_eq!(body, "new body");
        assert_eq!(scopes.as_deref(), Some("[\"project:p1\",\"project:p2\"]"));
        assert_eq!(occurrences, 3);
        let gone: Option<String> =
            sqlx::query_scalar("select id from assistant_inbox where id = 'new_row'")
                .fetch_optional(&mut *tx)
                .await
                .expect("check deleted");
        assert!(gone.is_none());
    }
}
