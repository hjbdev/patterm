//! `/api/settings/bots` and `/api/bots`: Settings › Bots and the client's
//! bot controls. Restarting a running bot writes to its session, so that
//! goes over the controlling client's socket instead.

use laravel::container::Inject;
use laravel::http::Json;
use laravel::routing::{Params, Router};
use patterm_protocol::bots::{
    BotFocusUpdate, BotRelayState, BotStart, BotState, BotStates, BotVoiceName, BotsOverview,
    DiscordBotStatus, DiscordTokenUpdate, SavedBots,
};
use serde_json::Value;

use super::ApiJson;
use crate::bots::{Bots, discord, relay, settings};

pub fn routes(route: &mut Router) {
    route.get("/settings/bots", show);
    route.put("/settings/bots", update);
    route.get("/bots/state", states);
    route.get("/bots/{bot}/state", state);
    route.post("/bots/{bot}/start", start);
    route.put("/bots/{bot}/focus", set_focus);
    route.get("/bots/{bot}/discord", discord_status);
    route.put("/bots/{bot}/discord/token", discord_token);
}

async fn show(bots: Inject<Bots>) -> laravel::Result<Json<BotsOverview>> {
    let (settings, revision) = settings::snapshot().await?;
    Ok(Json(BotsOverview {
        settings,
        states: bots.list().await?,
        voices: BotVoiceName::ALL.to_vec(),
        remote: Vec::new(),
        revision,
    }))
}

/// Saves the bots. When that changed them, new and turned-on bots start
/// and removed and turned-off ones stop, in the background: the workbench
/// shows each when it's up.
async fn update(
    bots: Inject<Bots>,
    discord: Inject<discord::Discord>,
    relay: Inject<relay::Relay>,
    ApiJson(input): ApiJson<Value>,
) -> laravel::Result<Json<SavedBots>> {
    let saved = settings::update(&input).await?;
    if saved.changed {
        bots.reconcile();
        relay.settings_changed().await?;
        if let Err(error) = discord.reconcile().await {
            tracing::warn!(%error, "reconciling Discord connections failed");
        }
    }
    Ok(Json(SavedBots {
        settings: saved.settings,
        revision: saved.revision,
    }))
}

async fn states(bots: Inject<Bots>) -> laravel::Result<Json<BotStates>> {
    Ok(Json(BotStates {
        bots: bots.relay_states().await?,
    }))
}

async fn state(
    bots: Inject<Bots>,
    Params(bot_id): Params<String>,
) -> laravel::Result<Json<BotRelayState>> {
    Ok(Json(bots.relay_state(&bot_id).await?))
}

async fn start(
    bots: Inject<Bots>,
    Params(bot_id): Params<String>,
    ApiJson(input): ApiJson<BotStart>,
) -> laravel::Result<Json<BotState>> {
    Ok(Json(bots.ensure(&bot_id, input.fresh).await?))
}

async fn set_focus(
    bots: Inject<Bots>,
    relay: Inject<relay::Relay>,
    Params(bot_id): Params<String>,
    ApiJson(input): ApiJson<BotFocusUpdate>,
) -> laravel::Result<Json<BotRelayState>> {
    relay.set_focus_owner(&bot_id, input.enabled).await?;
    Ok(Json(bots.relay_state(&bot_id).await?))
}

async fn discord_status(
    discord: Inject<discord::Discord>,
    Params(bot_id): Params<String>,
) -> laravel::Result<Json<DiscordBotStatus>> {
    Ok(Json(discord.status(&bot_id).await?))
}

async fn discord_token(
    discord: Inject<discord::Discord>,
    Params(bot_id): Params<String>,
    ApiJson(input): ApiJson<DiscordTokenUpdate>,
) -> laravel::Result<Json<DiscordBotStatus>> {
    Ok(Json(
        discord.set_token(&bot_id, input.token.as_deref()).await?,
    ))
}
