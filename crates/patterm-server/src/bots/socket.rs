//! The bot operation a browser sends over its socket: a restart writes to
//! the bot's session, so only the client controlling it may ask.

use patterm_protocol::bots::{BotRestart, BotSendRequest, BotState};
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
        "patterm:bot:send",
        Lane::Interruptible,
        Access::Controller,
        async |caller: Caller, request: BotSendRequest| -> AppResult<serde_json::Value> {
            let process_id = request
                .process_id
                .as_deref()
                .filter(|pid| !pid.trim().is_empty())
                .ok_or_else(|| {
                    AppError::http(
                        axum::http::StatusCode::UNPROCESSABLE_ENTITY,
                        "process_id is required",
                    )
                })?;
            let owner_bot = caller
                .app
                .bots
                .bot_for(&caller.app.db, process_id)
                .await?;
            if owner_bot.as_deref() != Some(request.bot_id.as_str()) {
                return Err(AppError::http(
                    axum::http::StatusCode::CONFLICT,
                    "Process does not belong to this bot",
                ));
            }
            if request.text.trim().is_empty() && request.attachments.is_empty() {
                return Err(AppError::refused("Message is empty"));
            }
            let attachment_meta: Vec<serde_json::Value> = request
                .attachments
                .iter()
                .map(|attachment| {
                    serde_json::json!({
                        "path": attachment.path,
                        "name": attachment.name,
                        "mime": attachment.mime,
                    })
                })
                .collect();
            let session_id = caller.app.agents.session_of(process_id);
            let delivery = caller
                .app
                .agents
                .send_bot_input(
                    &caller.app,
                    process_id,
                    request.text.clone(),
                    request.attachments,
                )
                .await?;
            let mut metadata = serde_json::Map::new();
            if !attachment_meta.is_empty() {
                metadata.insert(
                    "attachments".to_owned(),
                    serde_json::Value::Array(attachment_meta),
                );
            }
            let body = if request.text.trim().is_empty() {
                ""
            } else {
                request.text.trim()
            };
            let message = crate::bots::messages::append(
                &caller.app,
                crate::bots::messages::NewMessage {
                    bot_id: &request.bot_id,
                    role: patterm_protocol::bots::BotMessageRole::User,
                    channel: patterm_protocol::bots::BotMessageChannel::Patterm,
                    text: body,
                    metadata,
                    session_id: session_id.as_deref(),
                    turn_started_at: None,
                },
            )
            .await?;
            Ok(serde_json::json!({
                "message": message,
                "delivery": delivery,
            }))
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
