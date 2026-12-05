//! `/api/settings/bots` and `/api/bots`: Settings › Bots and the client's
//! bot controls. Restarting a running bot writes to its session, so that
//! goes over the controlling client's socket instead.

use laravel::container::Inject;
use laravel::http::Json;
use laravel::routing::{Params, Router};
use patterm_protocol::bots::{
    BotRelayState, BotStart, BotState, BotStates, BotVoiceName, BotsOverview, SavedBots,
};
use serde_json::Value;

use super::ApiJson;
use crate::bots::{Bots, settings};

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct VoiceStart {
    bot_id: String,
    #[serde(default)]
    sdp: Option<String>,
    #[serde(default)]
    transport: Option<String>,
    #[serde(default)]
    call_id: Option<String>,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct VoiceStop {
    call_id: String,
}

pub fn routes(route: &mut Router) {
    route.get("/settings/bots", show);
    route.put("/settings/bots", update);
    route.get("/bots/state", states);
    route.get("/bots/{bot}/state", state);
    route.post("/bots/{bot}/start", start);
    route.post("/bots/voice/start", voice_start);
    route.post("/bots/voice/stop", voice_stop);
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
    ApiJson(input): ApiJson<Value>,
) -> laravel::Result<Json<SavedBots>> {
    let saved = settings::update(&input).await?;
    if saved.changed {
        bots.reconcile();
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

async fn voice_start(ApiJson(input): ApiJson<VoiceStart>) -> laravel::Result<Json<Value>> {
    let bots = laravel::resolve::<Bots>().await?;
    bots.ensure(&input.bot_id, false).await?;
    let call_id = input
        .call_id
        .filter(|call_id| !call_id.is_empty())
        .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    let transport = match input.transport.as_deref() {
        Some("websocket") => patterm_protocol::harness_host::RealtimeTransport::Websocket,
        Some("webrtc") | None => patterm_protocol::harness_host::RealtimeTransport::Webrtc {
            sdp: input.sdp.ok_or_else(|| {
                laravel::abort_with(
                    axum::http::StatusCode::UNPROCESSABLE_ENTITY,
                    "Voice start needs an SDP offer",
                )
            })?,
        },
        Some(other) => {
            return Err(laravel::abort_with(
                axum::http::StatusCode::UNPROCESSABLE_ENTITY,
                format!("Unknown voice transport: {other}"),
            ));
        }
    };
    Ok(Json(
        bots.start_voice(&input.bot_id, transport, call_id).await?,
    ))
}

async fn voice_stop(ApiJson(input): ApiJson<VoiceStop>) -> laravel::Result<Json<Value>> {
    Ok(Json(
        laravel::resolve::<Bots>()
            .await?
            .stop_voice(&input.call_id)
            .await?,
    ))
}
