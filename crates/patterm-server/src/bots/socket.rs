//! The bot operation a browser sends over its socket: a restart writes to
//! the bot's session, so only the client controlling it may ask.

use patterm_protocol::bots::{BotRestart, BotState};
use patterm_protocol::harness_host::{RealtimeAudioChunk, RealtimeTransport};
use serde::Deserialize;

use crate::error::{AppError, AppResult};
use crate::socket::{Access, Caller, Lane, Operations};

pub fn register(operations: &mut Operations) {
    operations.add(
        "patterm:bot:restart",
        Lane::Ordered,
        Access::Controller,
        async |caller: Caller, request: BotRestart| -> AppResult<BotState> {
            caller
                .app
                .bots
                .restart_process(&caller.app, &request.process_id, request.fresh)
                .await
        },
    );
    operations.add(
        "patterm:voice:start",
        Lane::Ordered,
        Access::Any,
        async |caller: Caller, request: VoiceStart| -> AppResult<serde_json::Value> {
            if request.call_id.trim().is_empty() {
                return Err(AppError::refused("A voice call ID is required"));
            }
            let transport = match request.sdp {
                Some(sdp) => {
                    if sdp.trim().is_empty() {
                        return Err(AppError::refused("A WebRTC offer is required"));
                    }
                    RealtimeTransport::Webrtc { sdp }
                }
                None => RealtimeTransport::Websocket,
            };
            caller
                .app
                .bots
                .ensure(&caller.app, &request.bot_id, false)
                .await?;
            caller
                .app
                .bots
                .start_voice_for_client(
                    &caller.app,
                    &request.bot_id,
                    transport,
                    request.call_id,
                    caller.client,
                )
                .await
        },
    );
    operations.add(
        "patterm:voice:audio",
        Lane::Ordered,
        Access::Any,
        async |caller: Caller, request: VoiceAudio| -> AppResult<serde_json::Value> {
            caller
                .app
                .bots
                .append_voice_audio(
                    &caller,
                    &request.call_id,
                    RealtimeAudioChunk {
                        data: request.data,
                        sample_rate: request.sample_rate,
                        num_channels: request.num_channels,
                        samples_per_channel: request.samples_per_channel,
                        item_id: None,
                    },
                )
                .await?;
            Ok(serde_json::json!({ "ok": true }))
        },
    );
}

#[derive(Deserialize)]
struct VoiceStart {
    bot_id: String,
    call_id: String,
    #[serde(default)]
    sdp: Option<String>,
    #[serde(default)]
    #[allow(dead_code)] // Used by peer relay control check before unqualification.
    process_id: Option<String>,
}

#[derive(Deserialize)]
struct VoiceAudio {
    call_id: String,
    data: String,
    sample_rate: u32,
    num_channels: u16,
    #[serde(default)]
    samples_per_channel: Option<u32>,
}
