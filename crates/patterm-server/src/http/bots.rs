//! `/api/settings/bots` and `/api/bots`: Settings › Bots and the client's
//! bot controls. Restarting a running bot writes to its session, so that
//! goes over the controlling client's socket instead.

use axum::extract::{Path, State};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use patterm_protocol::bots::{
    BotFocusUpdate, BotRelayState, BotStart, BotState, BotStates, BotVoiceName, BotsOverview,
    DiscordBotStatus, DiscordTokenUpdate, SavedBots,
};
use serde_json::Value;

use super::{ApiJson, PeerRelayed};
use crate::app::App;
use crate::bots::settings;
use crate::error::AppResult;

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct VoiceStart {
    bot_id: String,
    sdp: String,
    #[serde(default)]
    call_id: Option<String>,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct VoiceStop {
    call_id: String,
}

pub fn routes() -> Router<App> {
    Router::new()
        .route("/api/settings/bots", get(show).put(update))
        .route("/api/bots/state", get(states))
        .route("/api/bots/{bot}/state", get(state))
        .route("/api/bots/{bot}/start", post(start))
        .route("/api/bots/{bot}/focus", put(set_focus))
        .route("/api/bots/{bot}/discord", get(discord_status))
        .route("/api/bots/{bot}/discord/token", put(discord_token))
        .route("/api/bots/voice/start", post(voice_start))
        .route("/api/bots/voice/stop", post(voice_stop))
}

async fn show(
    State(app): State<App>,
    PeerRelayed(relayed): PeerRelayed,
) -> AppResult<Json<BotsOverview>> {
    let (settings, revision) = settings::snapshot(&app.db).await?;
    let remote = if relayed {
        Vec::new()
    } else {
        crate::relay::workbench::remote_bots(&app)
            .await?
            .into_iter()
            .filter_map(|bot| serde_json::from_value(bot).ok())
            .collect()
    };
    Ok(Json(BotsOverview {
        settings,
        states: app.bots.list(&app.db).await?,
        voices: BotVoiceName::ALL.to_vec(),
        remote,
        revision,
    }))
}

/// Saves the bots. When that changed them, new and turned-on bots start
/// and removed and turned-off ones stop, in the background: the workbench
/// shows each when it's up.
async fn update(
    State(app): State<App>,
    ApiJson(input): ApiJson<Value>,
) -> AppResult<Json<SavedBots>> {
    let saved = settings::update(&app, &input).await?;
    if saved.changed {
        app.mcp_tools.refresh_availability(&app.db).await?;
        app.bots.reconcile(&app);
        app.bots_relay.settings_changed(&app).await?;
        if let Err(error) = app.discord.reconcile(&app).await {
            tracing::warn!(%error, "reconciling Discord connections failed");
        }
    }
    Ok(Json(SavedBots {
        settings: saved.settings,
        revision: saved.revision,
    }))
}

async fn states(State(app): State<App>) -> AppResult<Json<BotStates>> {
    Ok(Json(BotStates {
        bots: app.bots.relay_states(&app.db).await?,
    }))
}

async fn state(
    State(app): State<App>,
    Path(bot_id): Path<String>,
) -> AppResult<Json<BotRelayState>> {
    Ok(Json(app.bots.relay_state(&app.db, &bot_id).await?))
}

async fn start(
    State(app): State<App>,
    Path(bot_id): Path<String>,
    ApiJson(input): ApiJson<BotStart>,
) -> AppResult<Json<BotState>> {
    Ok(Json(app.bots.ensure(&app, &bot_id, input.fresh).await?))
}

async fn set_focus(
    State(app): State<App>,
    Path(bot_id): Path<String>,
    ApiJson(input): ApiJson<BotFocusUpdate>,
) -> AppResult<Json<BotRelayState>> {
    app.bots_relay
        .set_focus_owner(&app, &bot_id, input.enabled)
        .await?;
    Ok(Json(app.bots.relay_state(&app.db, &bot_id).await?))
}

async fn discord_status(
    State(app): State<App>,
    Path(bot_id): Path<String>,
) -> AppResult<Json<DiscordBotStatus>> {
    Ok(Json(app.discord.status(&app.db, &bot_id).await?))
}

async fn discord_token(
    State(app): State<App>,
    Path(bot_id): Path<String>,
    ApiJson(input): ApiJson<DiscordTokenUpdate>,
) -> AppResult<Json<DiscordBotStatus>> {
    Ok(Json(
        app.discord
            .set_token(&app, &bot_id, input.token.as_deref())
            .await?,
    ))
}

async fn voice_start(
    State(app): State<App>,
    ApiJson(input): ApiJson<VoiceStart>,
) -> AppResult<Json<Value>> {
    app.bots.ensure(&app, &input.bot_id, false).await?;
    let call_id = input
        .call_id
        .filter(|call_id| !call_id.is_empty())
        .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    let transport = patterm_protocol::harness_host::RealtimeTransport::Webrtc { sdp: input.sdp };
    Ok(Json(
        app.bots
            .start_voice(&app, &input.bot_id, transport, call_id)
            .await?,
    ))
}

async fn voice_stop(
    State(app): State<App>,
    ApiJson(input): ApiJson<VoiceStop>,
) -> AppResult<Json<Value>> {
    Ok(Json(app.bots.stop_voice(&app, &input.call_id).await?))
}
