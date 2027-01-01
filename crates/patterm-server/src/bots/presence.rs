//! Ephemeral WhatsApp/Dot-style typing & activity indicator for direct user turns.
//!
//! Only direct user-initiated turns (`TurnOrigin::User`, from Patterm chat or
//! allowed Discord users) emit live `BotPresence` updates. Background wakeups
//! (agent messages, timers, notifications, routine/automation reports, Focus
//! digests) are intentionally invisible in the chat UI.

use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use patterm_protocol::bots::{BotEvent, BotPresence, BotPresenceCategory};
use patterm_protocol::conversation::{Change, Message, MessageKind, Role, Tool};

use serde::{Deserialize, Serialize};

use crate::app::App;

const THROTTLE_WINDOW: Duration = Duration::from_millis(350);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TurnOrigin {
    User,
    Background,
}

#[derive(Debug, Clone)]
struct Emitted {
    category: BotPresenceCategory,
    label: &'static str,
    at: Instant,
}

#[derive(Debug, Clone)]
struct ProcessState {
    bot_id: String,
    origin: TurnOrigin,
    active: bool,
    last_emitted: Option<Emitted>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

impl super::Bots {
    pub fn mark_user_turn(&self, app: &App, bot_id: &str, process_id: &str) {
        self.presence.start_user_turn(app, bot_id, process_id);
    }

    pub fn mark_background_turn(&self, app: &App, bot_id: &str, process_id: &str) {
        self.presence.start_background_turn(app, bot_id, process_id);
    }

    pub fn observe_change(&self, app: &App, process_id: &str, change: &Change) {
        self.presence.observe_change(app, process_id, change);
    }

    pub fn clear_presence(&self, app: &App, process_id: &str) {
        self.presence.clear(app, process_id);
    }

    pub fn forget_process(&self, app: &App, process_id: &str) {
        self.presence.forget(app, process_id);
    }

    pub fn mark_interrupted(&self, process_id: &str) {
        self.presence.mark_interrupted(process_id);
    }

    pub fn clear_turn_nudge(&self, process_id: &str) {
        self.presence.clear_turn_nudge(process_id);
    }

    pub fn try_claim_auto_nudge(&self, process_id: &str) -> bool {
        self.presence.try_claim_auto_nudge(process_id)
    }

    pub fn is_user_turn(&self, process_id: &str) -> bool {
        self.presence.is_user_turn(process_id)
    }

    /// Marks `process_id` as acting on untrusted external MCP event context
    /// until a direct user turn clears it, persisting across server restarts.
    pub async fn mark_external_context(
        &self,
        db: &crate::database::Database,
        bot_id: &str,
        process_id: &str,
    ) {
        lock(&self.presence.pending_external_clear).remove(process_id);
        lock(&self.presence.external_context).insert(process_id.to_owned());
        if let Err(error) =
            crate::settings::store(db, &external_context_key(bot_id), process_id).await
        {
            tracing::warn!(%error, bot_id, process_id, "could not persist bot external-context flag");
        }
    }

    /// Defers clearing untrusted external-event context until `process_id`
    /// reaches idle/error, so a mid-turn user steer never drops the gate while
    /// an external-event model step is still running.
    pub fn defer_clear_external_context(&self, process_id: &str) {
        lock(&self.presence.pending_external_clear).insert(process_id.to_owned());
    }

    /// Applies any deferred external-context clear once `process_id` reaches
    /// `idle` or `error` (unless a newer external event cancelled it).
    pub async fn finish_pending_external_clear(
        &self,
        db: &crate::database::Database,
        process_id: &str,
    ) {
        if lock(&self.presence.pending_external_clear).remove(process_id) {
            self.clear_external_context(db, None, process_id).await;
        }
    }

    /// Carries an active external-context mark across same-thread resumes
    /// (both ordinary resume and interrupted-resume recovery) by matching any
    /// ancestor process in `session_id`'s `resumed_from_session_id` chain.
    pub async fn carry_external_context_for_session(
        &self,
        db: &crate::database::Database,
        bot_id: &str,
        session_id: &str,
        new_process_id: &str,
    ) {
        let Ok(Some(stored)) = crate::settings::read_raw(db, &external_context_key(bot_id)).await
        else {
            return;
        };
        let stored = stored.trim();
        if stored.is_empty() || stored == new_process_id {
            if stored == new_process_id {
                lock(&self.presence.external_context).insert(new_process_id.to_owned());
            }
            return;
        }
        if process_in_session_ancestors(db, session_id, stored).await {
            lock(&self.presence.external_context).remove(stored);
            lock(&self.presence.pending_external_clear).remove(stored);
            self.mark_external_context(db, bot_id, new_process_id).await;
        }
    }

    /// Clears untrusted external-event context for `process_id` (for example
    /// when a direct user turn is admitted).
    pub async fn clear_external_context(
        &self,
        db: &crate::database::Database,
        bot_id: Option<&str>,
        process_id: &str,
    ) {
        lock(&self.presence.pending_external_clear).remove(process_id);
        lock(&self.presence.external_context).remove(process_id);
        let resolved_bot = match bot_id {
            Some(id) => Some(id.to_owned()),
            None => self.bot_for(db, process_id).await.ok().flatten(),
        };
        if let Some(bot_id) = resolved_bot {
            let key = external_context_key(&bot_id);
            if let Ok(Some(stored)) = crate::settings::read_raw(db, &key).await {
                let stored = stored.trim();
                if stored == process_id
                    || (!stored.is_empty()
                        && process_in_process_ancestors(db, process_id, stored).await)
                {
                    let _ = crate::settings::remove_raw(db, &key).await;
                }
            }
        }
    }

    /// Returns whether `process_id` is currently acting in untrusted external
    /// MCP event context (hydrating from SQLite across restarts and same-thread
    /// resumes).
    pub async fn has_external_context(
        &self,
        db: &crate::database::Database,
        bot_id: Option<&str>,
        process_id: &str,
    ) -> bool {
        if lock(&self.presence.external_context).contains(process_id) {
            return true;
        }
        let resolved_bot = match bot_id {
            Some(id) => Some(id.to_owned()),
            None => self.bot_for(db, process_id).await.ok().flatten(),
        };
        let Some(bot_id) = resolved_bot else {
            return false;
        };
        if let Ok(Some(stored)) =
            crate::settings::read_raw(db, &external_context_key(&bot_id)).await
        {
            let stored = stored.trim();
            if stored == process_id
                || (!stored.is_empty()
                    && process_in_process_ancestors(db, process_id, stored).await)
            {
                lock(&self.presence.external_context).insert(process_id.to_owned());
                return true;
            }
        }
        false
    }

    /// What each bot's chat should show right now; see [`Tracker::current`].
    pub fn current_presence(&self, bot_id: &str) -> BotPresence {
        self.presence.current(bot_id)
    }
}

/// Tracks active turn origins and throttled live presence per bot process.
#[derive(Debug, Default)]
pub struct Tracker {
    by_process: Mutex<HashMap<String, ProcessState>>,
    interrupted: Mutex<HashSet<String>>,
    auto_nudged: Mutex<HashSet<String>>,
    external_context: Mutex<HashSet<String>>,
    pending_external_clear: Mutex<HashSet<String>>,
}

fn external_context_key(bot_id: &str) -> String {
    format!("bot.external_context.v1:{bot_id}")
}

/// Returns whether `ancestor_process_id` belongs to a predecessor session in
/// `session_id`'s `resumed_from_session_id` chain.
async fn process_in_session_ancestors(
    db: &crate::database::Database,
    session_id: &str,
    ancestor_process_id: &str,
) -> bool {
    let found: Option<i64> = sqlx::query_scalar(
        "with recursive ancestors(id, process_id, prev_id, depth) as (
             select id, process_id, resumed_from_session_id, 0
             from sessions where id = ?
             union all
             select s.id, s.process_id, s.resumed_from_session_id, a.depth + 1
             from sessions s
             join ancestors a on s.id = a.prev_id
             where a.depth < 64
         )
         select 1 from ancestors
         where id != ? and process_id = ?
         limit 1",
    )
    .bind(session_id)
    .bind(session_id)
    .bind(ancestor_process_id)
    .fetch_optional(db.read())
    .await
    .ok()
    .flatten();
    found.is_some()
}

async fn process_in_process_ancestors(
    db: &crate::database::Database,
    process_id: &str,
    ancestor_process_id: &str,
) -> bool {
    let session_id: Option<String> = sqlx::query_scalar(
        "select id from sessions where process_id = ? order by started_at desc limit 1",
    )
    .bind(process_id)
    .fetch_optional(db.read())
    .await
    .ok()
    .flatten();
    match session_id {
        Some(session_id) => {
            process_in_session_ancestors(db, &session_id, ancestor_process_id).await
        }
        None => false,
    }
}

impl Tracker {
    /// Marks a direct user-initiated turn on `process_id` and immediately emits
    /// the initial `Thinking` presence so the UI reflects activity at once.
    pub fn start_user_turn(&self, app: &App, bot_id: &str, process_id: &str) {
        self.clear_turn_nudge(process_id);
        let now = Instant::now();
        {
            let mut guard = lock(&self.by_process);
            if let Some(existing) = guard.get(process_id)
                && existing.active
                && existing.origin == TurnOrigin::User
                && existing.bot_id == bot_id
            {
                return;
            }
            guard.insert(
                process_id.to_owned(),
                ProcessState {
                    bot_id: bot_id.to_owned(),
                    origin: TurnOrigin::User,
                    active: true,
                    last_emitted: Some(Emitted {
                        category: BotPresenceCategory::Thinking,
                        label: "Thinking",
                        at: now,
                    }),
                },
            );
        }
        emit_presence(
            app,
            BotPresence {
                bot_id: bot_id.to_owned(),
                active: true,
                category: Some(BotPresenceCategory::Thinking),
                emoji: Some(category_emoji(BotPresenceCategory::Thinking).to_owned()),
                label: Some("Thinking".to_owned()),
            },
        );
    }

    /// Marks a background wakeup on `process_id`, suppressing any live presence
    /// updates and clearing any stale user presence if one was left active.
    pub fn start_background_turn(&self, app: &App, bot_id: &str, process_id: &str) {
        self.clear_turn_nudge(process_id);
        let clear_bot = {
            let mut guard = lock(&self.by_process);
            let was_active = guard
                .get(process_id)
                .is_some_and(|state| state.active && state.origin == TurnOrigin::User);
            guard.insert(
                process_id.to_owned(),
                ProcessState {
                    bot_id: bot_id.to_owned(),
                    origin: TurnOrigin::Background,
                    active: false,
                    last_emitted: None,
                },
            );
            was_active.then(|| bot_id.to_owned())
        };
        if let Some(bot_id) = clear_bot {
            emit_inactive(app, bot_id);
        }
    }

    /// Observes a live conversation stream `Change` and emits a throttled
    /// `BotPresence` update when `process_id` is in an active `TurnOrigin::User`
    /// turn.
    pub fn observe_change(&self, app: &App, process_id: &str, change: &Change) {
        let Change::Replace { message } = change else {
            return;
        };
        let Some((category, label)) = classify_message(message) else {
            return;
        };
        let now = Instant::now();
        let next = {
            let mut guard = lock(&self.by_process);
            let Some(state) = guard.get_mut(process_id) else {
                return;
            };
            if state.origin != TurnOrigin::User || !state.active {
                return;
            }
            if let Some(prev) = &state.last_emitted {
                if prev.category == category && prev.label == label {
                    return;
                }
                if category != BotPresenceCategory::Replying
                    && now.duration_since(prev.at) < THROTTLE_WINDOW
                {
                    return;
                }
            }
            state.last_emitted = Some(Emitted {
                category,
                label,
                at: now,
            });
            BotPresence {
                bot_id: state.bot_id.clone(),
                active: true,
                category: Some(category),
                emoji: Some(category_emoji(category).to_owned()),
                label: Some(label.to_owned()),
            }
        };
        emit_presence(app, next);
    }

    /// Returns whether the tracked turn on `process_id` originated from the user.
    /// Defaults to `false` (background/unknown) if untracked.
    pub fn is_user_turn(&self, process_id: &str) -> bool {
        lock(&self.by_process)
            .get(process_id)
            .is_some_and(|state| state.origin == TurnOrigin::User)
    }

    /// The presence `bot_id`'s chat should show now: the last update of its
    /// active user turn, or inactive. Presence otherwise reaches clients
    /// only as events, and background turns deliberately send none, so a
    /// client that missed the final inactive update would keep showing the
    /// indicator through later background work until it read this.
    pub fn current(&self, bot_id: &str) -> BotPresence {
        let guard = lock(&self.by_process);
        let live = guard
            .values()
            .filter(|state| {
                state.bot_id == bot_id && state.active && state.origin == TurnOrigin::User
            })
            .find_map(|state| state.last_emitted.as_ref());
        match live {
            Some(emitted) => BotPresence {
                bot_id: bot_id.to_owned(),
                active: true,
                category: Some(emitted.category),
                emoji: Some(category_emoji(emitted.category).to_owned()),
                label: Some(emitted.label.to_owned()),
            },
            None => inactive(bot_id.to_owned()),
        }
    }

    /// Clears active presence for `process_id` (for example on `idle`, `error`,
    /// or process exit).
    pub fn clear(&self, app: &App, process_id: &str) {
        let clear_bot = {
            let mut guard = lock(&self.by_process);
            let Some(state) = guard.get_mut(process_id) else {
                return;
            };
            let was_active = state.active;
            state.active = false;
            state.last_emitted = None;
            was_active.then(|| state.bot_id.clone())
        };
        if let Some(bot_id) = clear_bot {
            emit_inactive(app, bot_id);
        }
    }

    /// Drops tracking for an exited process and clears any active indicator.
    pub fn forget(&self, app: &App, process_id: &str) {
        self.clear_turn_nudge(process_id);
        lock(&self.external_context).remove(process_id);
        lock(&self.pending_external_clear).remove(process_id);
        let clear_bot = {
            let mut guard = lock(&self.by_process);
            guard
                .remove(process_id)
                .filter(|state| state.active)
                .map(|state| state.bot_id)
        };
        if let Some(bot_id) = clear_bot {
            emit_inactive(app, bot_id);
        }
    }

    /// Marks `process_id` as explicitly stopped/interrupted by the user so an
    /// incomplete turn isn't auto-nudged.
    pub fn mark_interrupted(&self, process_id: &str) {
        lock(&self.interrupted).insert(process_id.to_owned());
    }

    /// Clears interrupt/nudge state when a new non-nudge turn or explicit
    /// completion (`send_chat_message`, `discord_reply`, `stay_quiet`) runs.
    pub fn clear_turn_nudge(&self, process_id: &str) {
        lock(&self.interrupted).remove(process_id);
        lock(&self.auto_nudged).remove(process_id);
    }

    /// Attempts to claim the single automatic nudge for `process_id`'s current
    /// episode. Returns `false` if interrupted or already nudged once.
    pub fn try_claim_auto_nudge(&self, process_id: &str) -> bool {
        if lock(&self.interrupted).contains(process_id) {
            return false;
        }
        lock(&self.auto_nudged).insert(process_id.to_owned())
    }
}

fn emit_presence(app: &App, presence: BotPresence) {
    super::broadcast_event(app, BotEvent::Presence { presence });
}

fn emit_inactive(app: &App, bot_id: String) {
    emit_presence(app, inactive(bot_id));
}

fn inactive(bot_id: String) -> BotPresence {
    BotPresence {
        bot_id,
        active: false,
        category: None,
        emoji: None,
        label: None,
    }
}

pub fn category_emoji(category: BotPresenceCategory) -> &'static str {
    match category {
        BotPresenceCategory::Thinking => "💭",
        BotPresenceCategory::Memory => "🗂️",
        BotPresenceCategory::Lookup => "🔍",
        BotPresenceCategory::Helpers => "🤝",
        BotPresenceCategory::Browser => "🌐",
        BotPresenceCategory::Tools => "⚙️",
        BotPresenceCategory::Visual => "🎨",
        BotPresenceCategory::Replying => "💬",
    }
}

pub fn classify_message(message: &Message) -> Option<(BotPresenceCategory, &'static str)> {
    if message.parent_id.is_some() {
        return Some((BotPresenceCategory::Helpers, "Working with helpers"));
    }
    match (message.role, message.kind) {
        (Role::Assistant, MessageKind::Reasoning | MessageKind::Text) => {
            Some((BotPresenceCategory::Thinking, "Thinking"))
        }
        (Role::Assistant, MessageKind::Tool) => {
            let tool = message.tool.as_ref()?;
            Some(classify_tool(tool))
        }
        _ => None,
    }
}

pub fn classify_tool(tool: &Tool) -> (BotPresenceCategory, &'static str) {
    let raw_name = tool
        .tool
        .as_deref()
        .filter(|name| !name.is_empty())
        .unwrap_or(tool.name.as_str());
    let name = strip_mcp_prefix(raw_name).to_ascii_lowercase();
    if name == "execute"
        && let Some(code) = tool
            .input
            .as_ref()
            .and_then(|value| value.get("code"))
            .and_then(serde_json::Value::as_str)
    {
        return classify_execute_code(code);
    }
    classify_tool_name(&name)
}

fn strip_mcp_prefix(raw: &str) -> &str {
    // Handles names like `mcp__patterm__send_chat_message` or `patterm.send_chat_message`.
    if let Some(rest) = raw.strip_prefix("mcp__")
        && let Some((_, tool)) = rest.split_once("__")
    {
        return tool;
    }
    raw.rsplit('.').next().unwrap_or(raw)
}

fn classify_execute_code(code: &str) -> (BotPresenceCategory, &'static str) {
    let lower = code.to_ascii_lowercase();
    for needle in [
        "send_chat_message",
        "discord_reply",
        "browser_",
        "html_render",
        "figure_render",
        "spawn_agent",
        "send_message",
    ] {
        if lower.contains(needle) {
            return classify_tool_name(needle);
        }
    }
    (BotPresenceCategory::Tools, "Running tools")
}

pub fn classify_tool_name(name: &str) -> (BotPresenceCategory, &'static str) {
    if name == "send_chat_message" || name == "discord_reply" {
        return (BotPresenceCategory::Replying, "Replying");
    }
    if name == "session_context" || name.starts_with("todo_") || name.starts_with("scratchpad_") {
        return (BotPresenceCategory::Memory, "Checking notes");
    }
    if name.starts_with("spawn_agent")
        || name == "invoke_subagent"
        || name == "send_message"
        || name.starts_with("timer_fire_when_")
        || name == "wait_for_pattern"
        || name == "manage_subagents"
    {
        return (BotPresenceCategory::Helpers, "Coordinating helpers");
    }
    if name.starts_with("browser_") || name.contains("playwright") || name == "web_fetch" {
        return (BotPresenceCategory::Browser, "Browsing");
    }
    if matches!(
        name,
        "html_render"
            | "html_preview"
            | "template_list"
            | "template_get"
            | "template_publish"
            | "figure_render"
            | "image-generator"
            | "generate_image"
    ) {
        return (BotPresenceCategory::Visual, "Preparing visual");
    }
    if matches!(
        name,
        "read"
            | "read_file"
            | "grep"
            | "glob"
            | "find"
            | "search"
            | "list_files"
            | "list_processes"
            | "get_project_status"
            | "get_conversation_output"
            | "get_process_output"
            | "history_grep"
            | "history_outline"
            | "history_get"
            | "history_list"
            | "search_web"
            | "web_search"
            | "git_status"
            | "diff_current"
    ) || name.contains("search")
        || name.starts_with("find_")
    {
        return (BotPresenceCategory::Lookup, "Searching");
    }
    (BotPresenceCategory::Tools, "Running tools")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn classifies_representative_tools_and_reasoning() {
        assert_eq!(
            classify_tool_name("send_chat_message"),
            (BotPresenceCategory::Replying, "Replying")
        );
        assert_eq!(
            classify_tool_name("todo_list"),
            (BotPresenceCategory::Memory, "Checking notes")
        );
        assert_eq!(
            classify_tool_name("spawn_agent"),
            (BotPresenceCategory::Helpers, "Coordinating helpers")
        );
        assert_eq!(
            classify_tool_name("browser_open"),
            (BotPresenceCategory::Browser, "Browsing")
        );
        assert_eq!(
            classify_tool_name("html_render"),
            (BotPresenceCategory::Visual, "Preparing visual")
        );
        assert_eq!(
            classify_tool_name("read_file"),
            (BotPresenceCategory::Lookup, "Searching")
        );
        assert_eq!(
            classify_tool_name("run_command"),
            (BotPresenceCategory::Tools, "Running tools")
        );

        let mut exec = Tool::new("mcp__patterm__execute");
        exec.input = Some(json!({ "code": "await patterm.browser_open({ url: 'https://x' })" }));
        assert_eq!(
            classify_tool(&exec),
            (BotPresenceCategory::Browser, "Browsing")
        );

        let subagent_msg = Message {
            parent_id: Some("tool_1".to_owned()),
            ..Message::new("m1", Role::Assistant, MessageKind::Text, "inner")
        };
        assert_eq!(
            classify_message(&subagent_msg),
            Some((BotPresenceCategory::Helpers, "Working with helpers"))
        );

        let reasoning = Message::new("m2", Role::Assistant, MessageKind::Reasoning, "pondering");
        assert_eq!(
            classify_message(&reasoning),
            Some((BotPresenceCategory::Thinking, "Thinking"))
        );
    }
}
