//! Owner voice controls for a bot's Codex thread. The browser owns the
//! WebRTC peer; these tools only relay the offer and answer.

use crate::bots::Bots;
use crate::mcp::{Call, Registry, refused};
use patterm_protocol::harness_host::RealtimeTransport;
use schemars::JsonSchema;
use serde::Deserialize;

pub fn register(registry: &mut Registry) {
    registry
        .tool(
            "bot_voice_start",
            "bots",
            "Answer a WebRTC offer with a GPT-Live voice call on a bot's thread. The bot needs voice on and a Codex profile.",
        )
        .hidden()
        .changes(&[])
        .handle(async |_call: Call, args: VoiceStart| {
            let bots = laravel::resolve::<Bots>().await?;
            bots.ensure(&args.bot_id, false).await?;
            let call_id = args
                .call_id
                .filter(|call_id| !call_id.is_empty())
                .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
            let transport = match args.transport.as_deref() {
                Some("websocket") => RealtimeTransport::Websocket,
                Some("webrtc") | None => RealtimeTransport::Webrtc {
                    sdp: args.sdp.ok_or_else(|| refused("bot_voice_start needs an SDP offer"))?,
                },
                Some(other) => {
                    return Err(refused(format!("Unknown voice transport: {other}")));
                }
            };
            bots.start_voice(&args.bot_id, transport, call_id).await
        });

    registry
        .tool(
            "bot_voice_stop",
            "bots",
            "End the voice call call_id names, or cancel it while it connects.",
        )
        .hidden()
        .changes(&[])
        .handle(async |_call: Call, args: VoiceStop| {
            laravel::resolve::<Bots>()
                .await?
                .stop_voice(&args.call_id)
                .await
        });
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct VoiceStart {
    #[schemars(length(min = 1, max = 200))]
    bot_id: String,
    #[schemars(length(min = 1))]
    sdp: Option<String>,
    #[schemars(length(min = 1, max = 20))]
    transport: Option<String>,
    #[schemars(length(min = 1, max = 200))]
    call_id: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct VoiceStop {
    #[schemars(length(min = 1, max = 200))]
    call_id: String,
}
