//! `discord_reply`: a bot answers a Discord mention or DM in the message's
//! own channel. Only the bot's own recent messages from an allowed user can
//! be answered, so an update can't land somewhere more public than the
//! request.

use patterm_protocol::bots::ASSISTANT_BOT_ID;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::Value;

use crate::bots::settings;
use crate::error::{AppError, AppResult};
use crate::mcp::{Availability, Call, Caller, Registry};

pub fn register(registry: &mut Registry) {
    registry
        .tool(
            "discord_reply",
            "bots",
            "Bots with Discord: reply to the user's [Discord message …] in 300 characters at most. Later updates on that work reply to the same message.",
        )
        .changes(&[])
        .open_world(true)
        .usage(&[
            "The user reads Discord like a pager: say what happened or what you need, not how. Keep the detail in Patterm.",
            "No threads or multi-message replies: one message per answer or update.",
        ])
        .unavailable(unavailable)
        .handle(reply);
}

fn unavailable(caller: Option<&Caller>, availability: &Availability) -> Option<String> {
    let listed = match caller {
        // An identity-free catalogue, such as OpenCode's shared bridge before
        // a call resolves the real session, lists it if any bot has Discord on.
        None => !availability.discord_bots.is_empty(),
        Some(caller) if caller.session_id.is_empty() => !availability.discord_bots.is_empty(),
        Some(caller) if caller.is_assistant() => {
            let bot_id = caller.bot_id.as_deref().unwrap_or(ASSISTANT_BOT_ID);
            availability.discord_bots.contains(bot_id)
        }
        Some(caller) if caller.is_bot() => caller
            .bot_id
            .as_deref()
            .is_some_and(|bot_id| availability.discord_bots.contains(bot_id)),
        Some(_) => false,
    };
    (!listed).then(|| "Only bots with Discord turned on can call discord_reply".to_owned())
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ReplyArgs {
    /// Plain text, 300 characters at most. Longer than 350 is rejected.
    #[schemars(length(max = 4000))]
    text: String,
    /// The ID from the [Discord message &lt;id&gt; …] line this answers, or that started the work an update is about.
    message_id: String,
}

async fn reply(call: Call, args: ReplyArgs) -> AppResult<Value> {
    let bot_id = if call.caller.is_assistant() {
        Some(
            call.caller
                .bot_id
                .clone()
                .unwrap_or_else(|| ASSISTANT_BOT_ID.to_owned()),
        )
    } else if call.caller.is_bot() {
        call.caller.bot_id.clone()
    } else {
        None
    };
    let Some(bot_id) = bot_id else {
        return Err(AppError::refused(
            "discord_reply: only bots with Discord turned on can call this",
        ));
    };
    if !settings::bot(&call.app.db, &bot_id)
        .await?
        .is_some_and(|bot| bot.discord.enabled)
    {
        return Err(AppError::refused(
            "discord_reply: only bots with Discord turned on can call this",
        ));
    }
    let message_id = args.message_id.trim();
    if !is_snowflake(message_id) {
        return Err(AppError::refused(
            "discord_reply: use the message ID from the [Discord message …] line",
        ));
    }
    call.app
        .discord
        .reply(&call.app, &bot_id, &args.text, message_id, &call.caller)
        .await
}

fn is_snowflake(value: &str) -> bool {
    (15..=22).contains(&value.len()) && value.bytes().all(|byte| byte.is_ascii_digit())
}
