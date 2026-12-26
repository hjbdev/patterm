//! The bot operation a browser sends over its socket: a restart writes to
//! the bot's session, so only the client controlling it may ask.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex, PoisonError};

use patterm_protocol::bots::{BotRestart, BotSendRequest, BotState};
use patterm_protocol::harness_host::{RealtimeAudioChunk, RealtimeTransport};
use serde::Deserialize;

use crate::app::App;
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
            send(&caller.app, request).await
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

/// Sends the user's message to the bot, then stores it for the chat. With a
/// client message ID, a repeat (a retry after a lost reply, or the same send
/// from a second connection) returns the stored message and delivers nothing.
/// The ID is also the prompt's native message ID, so a repeat after the bot
/// got the message but before it was stored is answered from the prompt
/// ledger rather than sent again.
pub(crate) async fn send(app: &App, request: BotSendRequest) -> AppResult<serde_json::Value> {
    let process_id = request
        .process_id
        .as_deref()
        .filter(|pid| !pid.trim().is_empty())
        .ok_or_else(|| {
            AppError::http(
                axum::http::StatusCode::UNPROCESSABLE_ENTITY,
                "process_id is required",
            )
        })?
        .to_owned();
    let owner_bot = app.bots.bot_for(&app.db, &process_id).await?;
    if owner_bot.as_deref() != Some(request.bot_id.as_str()) {
        return Err(AppError::http(
            axum::http::StatusCode::CONFLICT,
            "Process does not belong to this bot",
        ));
    }
    if request.text.trim().is_empty() && request.attachments.is_empty() {
        return Err(AppError::refused("Message is empty"));
    }
    // A UUID, as the prompt ledger keys native message IDs by it.
    let client_id = match request.client_message_id.as_deref().map(str::trim) {
        None | Some("") => None,
        Some(id) => match uuid::Uuid::parse_str(id) {
            Ok(id) => Some(id.to_string()),
            Err(_) => return Err(AppError::refused("Client message ID must be a UUID")),
        },
    };
    // One send per client message ID at a time: a repeat waits, then finds
    // the stored message.
    let _held = match &client_id {
        Some(id) => {
            let held = Claim::take(&request.bot_id, id).await;
            if let Some(message) =
                crate::bots::messages::find_by_client_id(&app.db, &request.bot_id, id).await?
            {
                return Ok(serde_json::json!({ "message": message, "delivery": null }));
            }
            Some(held)
        }
        None => None,
    };
    let mut metadata = serde_json::Map::new();
    if !request.attachments.is_empty() {
        let attachments = request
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
        metadata.insert(
            "attachments".to_owned(),
            serde_json::Value::Array(attachments),
        );
    }
    if let Some(id) = &client_id {
        metadata.insert(
            "clientMessageId".to_owned(),
            serde_json::Value::String(id.clone()),
        );
    }
    let session_id = app.agents.session_of(&process_id);
    let delivery = app
        .agents
        .send_bot_input(
            app,
            &process_id,
            request.text.clone(),
            request.attachments,
            client_id.clone(),
        )
        .await?;
    let message = crate::bots::messages::append(
        app,
        crate::bots::messages::NewMessage {
            bot_id: &request.bot_id,
            role: patterm_protocol::bots::BotMessageRole::User,
            channel: patterm_protocol::bots::BotMessageChannel::Patterm,
            text: request.text.trim(),
            metadata,
            session_id: session_id.as_deref(),
            turn_started_at: None,
        },
    )
    .await?;
    Ok(serde_json::json!({ "message": message, "delivery": delivery }))
}

type Key = (String, String);
type Gate = Arc<tokio::sync::Mutex<()>>;
static IN_FLIGHT: LazyLock<Mutex<HashMap<Key, Gate>>> = LazyLock::new(Mutex::default);

/// Holds the one send of a client message ID. Its gate is forgotten when the
/// last send waiting on it is done.
struct Claim {
    key: Key,
    gate: Gate,
    _held: tokio::sync::OwnedMutexGuard<()>,
}

impl Claim {
    async fn take(bot_id: &str, client_id: &str) -> Self {
        let key = (bot_id.to_owned(), client_id.to_owned());
        let gate = IN_FLIGHT
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entry(key.clone())
            .or_default()
            .clone();
        let held = Arc::clone(&gate).lock_owned().await;
        Self {
            key,
            gate,
            _held: held,
        }
    }
}

impl Drop for Claim {
    fn drop(&mut self) {
        let mut gates = IN_FLIGHT.lock().unwrap_or_else(PoisonError::into_inner);
        // The map's handle, this one and the held lock's: nobody else waits.
        if Arc::strong_count(&self.gate) <= 3 {
            gates.remove(&self.key);
        }
    }
}
