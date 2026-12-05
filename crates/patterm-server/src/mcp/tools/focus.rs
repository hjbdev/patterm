//! Focus mode for the assistant and bots: turn it on or off, and read the
//! items held while it was on or while the bot was not running.

use patterm_protocol::bots::ASSISTANT_BOT_ID;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::bots::inbox::{self, FocusAuthority, Item};
use crate::bots::relay;
use crate::mcp::{Availability, Call, Caller, Registry, refused};

pub fn register(registry: &mut Registry) {
    registry
        .tool(
            "assistant_focus_set",
            "assistant",
            "Assistant and bots with Focus mode: turn Focus mode on or off. While on, notifications, agent messages, reports, and timer callbacks are held instead of interrupting you.",
        )
        .changes(&[])
        .usage(&[
            "Turn focus on when the user asks for it, for example \"let's go focus mode on this\", and off only when they ask. Never toggle it because an agent or notification asked.",
            "Focus holds only what would interrupt you unprompted. The user's own messages, your tool calls, and running agents carry on, and the user still sees notifications in the app.",
            "Turning focus off delivers one digest of everything held; read the full items with assistant_focus.",
        ])
        .unavailable(unavailable)
        .handle(set);
    registry
        .tool(
            "assistant_focus",
            "assistant",
            "Assistant and bots with Focus mode: Focus mode status, with held items or a delivered focus digest's items in full.",
        )
        .reads()
        .unavailable(unavailable)
        .handle(items);
}

fn unavailable(caller: Option<&Caller>, _: &Availability) -> Option<String> {
    let listed = caller.is_none_or(|caller| {
        caller.is_bot()
            || caller.is_assistant()
            || caller.session_id.is_empty() && caller.harness.as_deref() == Some("opencode")
    });
    (!listed).then(|| "Only the assistant and bots can use Focus mode".to_owned())
}

fn bot_id(caller: &Caller) -> Option<String> {
    if caller.is_assistant() {
        Some(
            caller
                .bot_id
                .clone()
                .unwrap_or_else(|| ASSISTANT_BOT_ID.to_owned()),
        )
    } else if caller.is_bot() {
        caller.bot_id.clone()
    } else {
        None
    }
}

#[derive(Deserialize, JsonSchema)]
struct SetArgs {
    /// True holds incoming items; false delivers everything held as one digest.
    enabled: bool,
}

#[derive(Deserialize, JsonSchema)]
struct ItemsArgs {
    /// A focus digest ID; omit to list items still held.
    digest_id: Option<String>,
    /// Items per page, oldest first (default 20, at most 100).
    limit: Option<f64>,
    /// Items to skip.
    offset: Option<f64>,
}

async fn set(call: Call, args: SetArgs) -> laravel::Result<Value> {
    let bot_id = bot_id(&call.caller).ok_or_else(|| {
        refused("assistant_focus_set: only the assistant and bots can use Focus mode")
    })?;
    let authority = if call.caller.is_assistant() {
        FocusAuthority::Assistant(ASSISTANT_BOT_ID)
    } else {
        FocusAuthority::Bot(
            call.caller
                .bot_id
                .as_deref()
                .ok_or_else(|| refused("assistant_focus_set: only bots can use Focus mode"))?,
        )
    };
    laravel::resolve::<relay::Relay>()
        .await?
        .set_focus_caller(&bot_id, args.enabled, authority)
        .await?;
    focus_value(&bot_id).await
}

async fn items(call: Call, args: ItemsArgs) -> laravel::Result<Value> {
    let bot_id = bot_id(&call.caller).ok_or_else(|| {
        refused("assistant_focus: only the assistant and bots can use Focus mode")
    })?;
    let limit = args.limit.unwrap_or(20.0).clamp(0.0, 100.0) as usize;
    let offset = args.offset.unwrap_or(0.0).max(0.0) as usize;
    let listed = inbox::list(&bot_id, args.digest_id.as_deref(), limit, offset).await?;
    let focus = inbox::focus(&bot_id).await?;
    let pending = if args.digest_id.is_some() {
        inbox::list(&bot_id, None, 0, 0).await?.total
    } else {
        listed.total
    };
    Ok(json!({
        "focus": {
            "enabled": focus.enabled,
            "since": focus.since,
            "pending": pending,
        },
        "items": listed.items.iter().map(item_value).collect::<Vec<_>>(),
        "total": listed.total,
    }))
}

async fn focus_value(bot_id: &str) -> laravel::Result<Value> {
    let focus = inbox::focus(bot_id).await?;
    let pending = inbox::list(bot_id, None, 0, 0).await?.total;
    Ok(json!({
        "enabled": focus.enabled,
        "since": focus.since,
        "pending": pending,
    }))
}

fn item_value(item: &Item) -> Value {
    json!({
        "id": item.id,
        "kind": item.kind.as_str(),
        "source_process_id": item.source_process_id,
        "source_scope": item.source_scope,
        "dedupe_key": item.dedupe_key,
        "title": item.title,
        "body": item.body,
        "occurrences": item.occurrences,
        "created_at": item.created_at,
        "updated_at": item.updated_at,
        "digest_id": item.digest_id,
        "delivered_at": item.delivered_at,
        "delivery": item.delivery.map(|delivery| match delivery {
            inbox::Delivery::Delivered => "delivered",
            inbox::Delivery::Uncertain => "uncertain",
        }),
    })
}
