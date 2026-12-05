//! Codex GPT-Live voice calls on a bot's native thread (TypeScript
//! `BotRelay`'s voice half, `AssistantVoiceProfile` and `AssistantVoiceBrief`).
//!
//! The browser owns the microphone and the WebRTC peer. Patterm only answers
//! the offer on the bot's Codex thread and passes `thread/realtime/*`
//! notifications back to the client. Audio never crosses Patterm.

use std::sync::Mutex;

use laravel::http::StatusCode;
use patterm_protocol::bots::{
    ASSISTANT_BOT_ID, Bot, BotVoiceAcknowledgements, BotVoiceProfile, BotVoiceState,
};
use patterm_protocol::conversation::{Message, MessageKind, Role};
use patterm_protocol::harness_host::{
    Command, RealtimeAudioChunk, RealtimeInitialItem, RealtimeStart, RealtimeTransport,
    RealtimeVoiceOptions,
};
use regex::Regex;
use serde_json::{Map, Value, json};
use std::sync::LazyLock;
use tokio::sync::mpsc;

use super::{Bots, CurrentSession, current, emit, settings};
use crate::memory::{self, MemoryCaller};

const VOICE_BRIEF_MESSAGES: usize = 16;
const VOICE_BRIEF_LINE_CHARS: usize = 300;
const VOICE_BRIEF_AGENT_CHARS: usize = 160;
const VOICE_BRIEF_AGENTS: usize = 12;
const VOICE_BRIEF_CHARS: usize = 6_000;
const VOICE_MEMORY_BYTES: usize = 2_400;
/// Shell PCM chunks waiting for the host while the previous one is sent.
const AUDIO_QUEUE: usize = 8;
/// One base64 PCM16 chunk, and its samples, stay small enough that a slow
/// client can neither balloon memory nor build a long audio delay.
const AUDIO_CHUNK_CHARS: usize = 16 * 1024;
const AUDIO_SAMPLES: u32 = 8 * 1024;
/// A fresh call waits this long for the previous call's native close and
/// pump. The driver itself waits up to 20s for `thread/realtime/closed`.
const VOICE_STOP_SETTLE: std::time::Duration = std::time::Duration::from_secs(30);

static BACKGROUND_MESSAGE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"^\[(?:Patterm |System notification|system\]|message from |report from |agent message from |Attention requested by |Attention needed by |Failure reported by |Notification from process_\d+ \(|Routine "[^"\n]*" reported\. |delivery failed: your message to )"#)
        .expect("the voice background-message pattern is valid")
});

/// One live call, one still connecting, and one stopping.
pub struct Voice {
    state: std::sync::Arc<Mutex<State>>,
    stop_changed: std::sync::Arc<tokio::sync::Notify>,
}

impl Default for Voice {
    fn default() -> Self {
        Self {
            state: std::sync::Arc::default(),
            stop_changed: std::sync::Arc::new(tokio::sync::Notify::new()),
        }
    }
}

#[derive(Default)]
struct State {
    active: Option<Call>,
    starting: Option<Starting>,
    stopping: Option<Stopping>,
}

struct Call {
    bot_id: String,
    process_id: String,
    session_id: String,
    call_id: String,
    client: crate::socket::ClientId,
    audio: mpsc::Sender<RealtimeAudioChunk>,
    // Firing this, or dropping it with the call, stops the pump before it
    // can drain queued input into whatever call comes next.
    cancel: tokio::sync::watch::Sender<()>,
    pump: tokio::task::JoinHandle<()>,
}

struct Starting {
    process_id: String,
    call_id: String,
    cancelled: bool,
}

/// The call being stopped. It keeps its ID so a native close can be tagged
/// with the call it settled, and a replacement keeps waiting until then.
struct Stopping {
    process_id: String,
    call_id: String,
}

/// Settles a start reservation when its HTTP/MCP caller goes away, and asks
/// the native thread to stop the call it may have answered.
struct StartingGuard {
    state: std::sync::Arc<Mutex<State>>,
    changed: std::sync::Arc<tokio::sync::Notify>,
    call_id: String,
    process_id: String,
    session_id: String,
    harnesses: laravel::container::Inject<crate::harness::Harnesses>,
}

impl Drop for StartingGuard {
    fn drop(&mut self) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let matching = state
            .starting
            .as_ref()
            .is_some_and(|starting| starting.call_id == self.call_id);
        if !matching {
            return;
        }
        state.starting = None;
        // The native start may already be live; a replacement waits for the
        // stop below, not just for this reservation to disappear.
        state.stopping = Some(Stopping {
            process_id: self.process_id.clone(),
            call_id: self.call_id.clone(),
        });
        drop(state);
        self.changed.notify_waiters();
        let harnesses = self.harnesses.clone();
        let session_id = self.session_id.clone();
        let process_id = self.process_id.clone();
        let call_id = self.call_id.clone();
        let state = self.state.clone();
        let changed = self.changed.clone();
        tokio::spawn(async move {
            let _ = harnesses.command(&session_id, Command::RealtimeStop).await;
            let mut state = state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if state.stopping.as_ref().is_some_and(|stopping| {
                stopping.process_id == process_id && stopping.call_id == call_id
            }) {
                state.stopping = None;
            }
            drop(state);
            changed.notify_waiters();
        });
    }
}

impl std::fmt::Debug for Voice {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("Voice").finish_non_exhaustive()
    }
}

impl Bots {
    pub(super) fn voice_state(&self, process_id: Option<&str>) -> BotVoiceState {
        let state = self
            .voice
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let active = |call: &str| process_id.is_some_and(|process| process == call);
        BotVoiceState {
            available: false,
            active: state
                .active
                .as_ref()
                .is_some_and(|call| active(&call.process_id))
                || state
                    .starting
                    .as_ref()
                    .is_some_and(|call| active(&call.process_id))
                || state
                    .stopping
                    .as_ref()
                    .is_some_and(|stopping| process_id == Some(stopping.process_id.as_str())),
        }
    }

    pub(super) fn voice_available_for(
        &self,
        bot: Option<&Bot>,
        session: Option<&CurrentSession>,
    ) -> bool {
        bot.is_some_and(|bot| bot.enabled && bot.voice.enabled)
            && session.and_then(|session| session.harness.as_deref()) == Some("codex")
    }

    /// Answers one WebRTC offer on the bot's running Codex thread.
    pub async fn start_voice(
        &self,
        bot_id: &str,
        transport: RealtimeTransport,
        call_id: String,
    ) -> laravel::Result<Value> {
        self.start_voice_within(bot_id, transport, call_id, None)
            .await
    }

    /// A shell start from its signed-in socket: the browser's own `Caller`
    /// client must be the bot's current controller.
    pub async fn start_voice_for_client(
        &self,
        bot_id: &str,
        transport: RealtimeTransport,
        call_id: String,
        client: crate::socket::ClientId,
    ) -> laravel::Result<Value> {
        self.start_voice_within(bot_id, transport, call_id, Some(client))
            .await
    }

    async fn start_voice_within(
        &self,
        bot_id: &str,
        transport: RealtimeTransport,
        call_id: String,
        bound_client: Option<crate::socket::ClientId>,
    ) -> laravel::Result<Value> {
        self.voice_ready().await;
        let bot = settings::bot(bot_id)
            .await?
            .ok_or_else(|| refused("That bot does not exist"))?;
        if !bot.enabled || !bot.voice.enabled {
            return Err(refused(format!(
                "{} has no voice. Turn voice on in Settings › Bots and choose a Codex profile.",
                bot.name
            )));
        }
        let session = current(bot_id)
            .await?
            .ok_or_else(|| refused(format!("{} is not running", bot.name)))?;
        if session.harness.as_deref() != Some("codex") {
            return Err(refused(format!(
                "{} has no voice. Turn voice on in Settings › Bots and choose a Codex profile.",
                bot.name
            )));
        }
        if crate::agents::compaction::compacting(&session.process_id).await? {
            return Err(refused(format!(
                "{} is compacting. Try voice again when it finishes.",
                bot.name
            )));
        }
        let harnesses = laravel::resolve::<crate::harness::Harnesses>().await?;
        let sockets = laravel::resolve::<crate::socket::Sockets>().await?;
        let client = match bound_client {
            Some(client) => client,
            None => sockets.controller(&session.process_id).ok_or_else(|| {
                refused("Open this bot in the browser making the call before starting voice")
            })?,
        };
        require_voice_controller(&sockets, client, &session.process_id)?;
        // The user has one microphone: a newer call ends the old one first,
        // and a call that is still ending must settle its native close and
        // pump before a replacement can start.
        self.stop_active_voice().await;
        self.await_idle().await?;
        {
            let mut state = self
                .voice
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if state.starting.is_some() {
                return Err(refused("Voice is already starting"));
            }
            state.starting = Some(Starting {
                process_id: session.process_id.clone(),
                call_id: call_id.clone(),
                cancelled: false,
            });
        }
        let _guard = StartingGuard {
            state: self.voice.state.clone(),
            changed: self.voice.stop_changed.clone(),
            call_id: call_id.clone(),
            process_id: session.process_id.clone(),
            session_id: session.session_id.clone(),
            harnesses: harnesses.clone(),
        };

        let result = async {
            let brief = self.voice_brief(&bot, &session).await;
            let options = voice_options(&bot, settings::read().await?.user_name.as_deref());
            let initial_items = brief
                .map(|text| RealtimeInitialItem {
                    role: "developer".to_owned(),
                    text,
                })
                .into_iter()
                .collect();
            let answer = harnesses
                .command(
                    &session.session_id,
                    Command::RealtimeStart(RealtimeStart {
                        transport,
                        voice: bot.voice.voice.map(|voice| voice.as_str().to_owned()),
                        options: Some(options),
                        initial_items,
                    }),
                )
                .await
                .map_err(|error| laravel::abort_with(StatusCode::BAD_GATEWAY, error.to_string()))?;
            Ok::<_, laravel::Error>(answer["sdp"].as_str().map(str::to_owned))
        }
        .await;

        match result {
            Ok(sdp) => {
                let (audio, chunks) = mpsc::channel(AUDIO_QUEUE);
                let (cancel, cancelled) = tokio::sync::watch::channel(());
                let pump =
                    laravel::task::spawn(audio_pump(session.session_id.clone(), chunks, cancelled));
                let accepted =
                    {
                        let mut state = self
                            .voice
                            .state
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        if state.starting.as_ref().is_some_and(|starting| {
                            starting.call_id == call_id && !starting.cancelled
                        }) {
                            state.starting = None;
                            state.active = Some(Call {
                                bot_id: bot_id.to_owned(),
                                process_id: session.process_id.clone(),
                                session_id: session.session_id.clone(),
                                call_id: call_id.clone(),
                                client,
                                audio,
                                cancel,
                                pump,
                            });
                            true
                        } else {
                            state.starting = None;
                            false
                        }
                    };
                self.voice.stop_changed.notify_waiters();
                if !accepted {
                    finish_starting(&self.voice, &call_id, &session.process_id);
                    self.command_realtime_stop(&session.session_id).await;
                    self.settle_stopping(&session.process_id, &call_id);
                    return Err(refused("The voice call was cancelled"));
                }
                laravel::task::spawn(voice_guard(
                    self.voice.state.clone(),
                    call_id.clone(),
                    client,
                    session.process_id.clone(),
                ));
                emit(bot_id).await;
                Ok(json!({ "sdp": sdp, "call_id": call_id }))
            }
            Err(error) => {
                finish_starting(&self.voice, &call_id, &session.process_id);
                self.command_realtime_stop(&session.session_id).await;
                self.settle_stopping(&session.process_id, &call_id);
                Err(error)
            }
        }
    }

    /// Hangs up one call, or cancels it while it connects.
    pub async fn stop_voice(&self, call_id: &str) -> laravel::Result<Value> {
        {
            let mut state = self
                .voice
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(starting) = state.starting.as_mut()
                && starting.call_id == call_id
            {
                starting.cancelled = true;
                return Ok(json!({ "ok": true }));
            }
        }
        let call = {
            let mut state = self
                .voice
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if state
                .active
                .as_ref()
                .is_some_and(|call| call.call_id == call_id)
            {
                let call = state.active.take();
                if let Some(call) = &call {
                    state.stopping = Some(Stopping {
                        process_id: call.process_id.clone(),
                        call_id: call.call_id.clone(),
                    });
                }
                call
            } else {
                None
            }
        };
        if let Some(call) = call {
            self.end_call(call).await;
        }
        Ok(json!({ "ok": true }))
    }

    /// Ends calls whose bot lost voice, stopped, or moved to another session.
    pub(super) async fn reconcile_voice(&self) {
        let processes: Vec<String> = {
            let state = self
                .voice
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            state
                .active
                .iter()
                .map(|call| call.process_id.clone())
                .chain(
                    state
                        .starting
                        .iter()
                        .map(|starting| starting.process_id.clone()),
                )
                .collect()
        };
        for process_id in processes {
            let Ok(Some(bot_id)) = self.bot_for(&process_id).await else {
                continue;
            };
            let Ok(bot) = settings::bot(&bot_id).await else {
                continue;
            };
            let Ok(session) = current(&bot_id).await else {
                continue;
            };
            let same = session
                .as_ref()
                .is_some_and(|session| session.process_id == process_id);
            if !same || !self.voice_available_for(bot.as_ref(), session.as_ref()) {
                self.stop_voice_process(&process_id).await;
            }
        }
    }

    /// One PCM chunk from the controlling browser. It is queued, never
    /// stored, and the bounded queue rejects a client that falls behind.
    pub async fn append_voice_audio(
        &self,
        caller: &crate::socket::Caller,
        call_id: &str,
        chunk: RealtimeAudioChunk,
    ) -> laravel::Result<()> {
        if chunk.data.is_empty()
            || chunk.data.len() > AUDIO_CHUNK_CHARS
            || !(8_000..=48_000).contains(&chunk.sample_rate)
            || !(1..=2).contains(&chunk.num_channels)
            || chunk
                .samples_per_channel
                .is_some_and(|samples| samples > AUDIO_SAMPLES)
        {
            return Err(refused("Voice audio chunk is invalid"));
        }
        let sender = {
            let state = self
                .voice
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let Some(call) = state.active.as_ref().filter(|call| call.call_id == call_id) else {
                return Err(refused("That voice call is not active"));
            };
            if caller.client != call.client {
                return Err(refused(
                    "Voice audio belongs to the client that started the call",
                ));
            }
            call.audio.clone()
        };
        sender
            .try_send(chunk)
            .map_err(|_| refused("Voice audio is behind; reconnect the call"))
    }

    /// Ends the call on a process before its session stops or restarts.
    pub(super) async fn stop_voice_process(&self, process_id: &str) {
        let call = {
            let mut state = self
                .voice
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(starting) = state.starting.as_mut()
                && starting.process_id == process_id
            {
                starting.cancelled = true;
            }
            if state
                .active
                .as_ref()
                .is_some_and(|call| call.process_id == process_id)
            {
                let call = state.active.take();
                if let Some(call) = &call {
                    state.stopping = Some(Stopping {
                        process_id: call.process_id.clone(),
                        call_id: call.call_id.clone(),
                    });
                }
                call
            } else {
                None
            }
        };
        if let Some(call) = call {
            self.end_call(call).await;
        }
    }

    async fn stop_active_voice(&self) {
        let call = {
            let mut state = self
                .voice
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let call = state.active.take();
            if let Some(call) = &call {
                state.stopping = Some(Stopping {
                    process_id: call.process_id.clone(),
                    call_id: call.call_id.clone(),
                });
            }
            call
        };
        if let Some(call) = call {
            self.end_call(call).await;
        }
    }

    /// Ends one call completely: discard its queued input, wait for the
    /// pump's last append, then let the driver see the native close. Only
    /// then is the shared `stopping` slot released for a replacement.
    async fn end_call(&self, call: Call) {
        let bot_id = call.bot_id.clone();
        let process_id = call.process_id.clone();
        let session_id = call.session_id.clone();
        let call_id = call.call_id.clone();
        let client = call.client;
        let _ = call.cancel.send(());
        let _ = call.pump.await;
        self.command_realtime_stop(&session_id).await;
        self.settle_stopping(&process_id, &call_id);
        self.notify_closed(&bot_id, &call_id, client).await;
        emit(&bot_id).await;
    }

    /// A fresh call waits until no other call is starting or finishing.
    async fn await_idle(&self) -> laravel::Result<()> {
        let deadline = tokio::time::Instant::now() + VOICE_STOP_SETTLE;
        loop {
            let notified = self.voice.stop_changed.notified();
            {
                let state = self
                    .voice
                    .state
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if state.starting.is_none() && state.stopping.is_none() {
                    return Ok(());
                }
            }
            if tokio::time::timeout_at(deadline, notified).await.is_err() {
                return Err(refused(
                    "The previous voice call is still ending; try again in a moment",
                ));
            }
        }
    }

    /// Releases the `stopping` slot once the native close and its pump have
    /// settled, waking any fresh start that is waiting.
    fn settle_stopping(&self, process_id: &str, call_id: &str) {
        let mut state = self
            .voice
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if state.stopping.as_ref().is_some_and(|stopping| {
            stopping.process_id == process_id && stopping.call_id == call_id
        }) {
            state.stopping = None;
        }
        drop(state);
        self.voice.stop_changed.notify_waiters();
    }

    async fn notify_closed(&self, bot_id: &str, call_id: &str, client: crate::socket::ClientId) {
        if let Ok(sockets) = laravel::resolve::<crate::socket::Sockets>().await {
            sockets.send(
                client,
                &patterm_protocol::socket::ServerEvent::AssistantEvent(
                    patterm_protocol::bots::BotEvent::Realtime {
                        bot_id: bot_id.to_owned(),
                        method: "thread/realtime/closed".to_owned(),
                        params: closed_params(call_id),
                    },
                ),
            );
        }
    }

    async fn command_realtime_stop(&self, session_id: &str) {
        if let Ok(harnesses) = laravel::resolve::<crate::harness::Harnesses>().await
            && let Err(error) = harnesses.command(session_id, Command::RealtimeStop).await
        {
            tracing::debug!(%error, "a voice call could not be stopped natively");
        }
    }

    async fn voice_brief(&self, bot: &Bot, session: &CurrentSession) -> Option<String> {
        let conversation = laravel::resolve::<crate::agents::Agents>()
            .await
            .ok()?
            .conversation(&session.process_id)
            .await
            .ok()?;
        let agents: Vec<(String, Option<String>, String)> =
            laravel::db::connection(crate::database::APP_READ)
                .ok()?
                .query(
                    "select processes.name, projects.name, processes.activity
             from processes left join projects on projects.id = processes.project_id
             where processes.parent_process_id = ? and processes.status = 'running'
             order by processes.updated_at desc limit ?",
                )
                .bind(&session.process_id)
                .bind(VOICE_BRIEF_AGENTS as i64)
                .select_as()
                .await
                .ok()?;
        let agents: Vec<VoiceBriefAgent> = agents
            .into_iter()
            .map(|(name, project, activity)| VoiceBriefAgent {
                name,
                project,
                activity: Some(activity),
            })
            .collect();
        let caller = MemoryCaller {
            role: if bot.id == ASSISTANT_BOT_ID {
                memory::Role::Assistant
            } else {
                memory::Role::Bot
            },
            bot: (bot.id != ASSISTANT_BOT_ID).then(|| bot.id.clone()),
            project_id: None,
            session_id: Some(session.session_id.clone()),
            name: Some(bot.name.clone()),
            harness: Some("codex".to_owned()),
        };
        let memory = memory::snapshot(&caller, Some(VOICE_MEMORY_BYTES))
            .await
            .unwrap_or_default();
        voice_brief(&conversation.snapshot.messages, &agents, &memory)
    }

    /// Passes a native realtime notification to the clients and settles a
    /// closed call.
    pub(super) async fn realtime_event(
        &self,
        session_id: &str,
        method: String,
        mut params: Map<String, Value>,
    ) -> laravel::Result<()> {
        let row: Option<(String, Option<String>)> =
            laravel::db::connection(crate::database::APP_READ)?
                .query(
                    "select bot_id, process_id from sessions where id = ? and bot_id is not null",
                )
                .bind(session_id)
                .select_one_as()
                .await?;
        let Some((bot_id, process_id)) = row else {
            return Ok(());
        };
        if method == "thread/realtime/outputAudio/delta" {
            let audio = params
                .get("audio")
                .cloned()
                .and_then(|audio| serde_json::from_value::<RealtimeAudioChunk>(audio).ok());
            let target = {
                let state = self
                    .voice
                    .state
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                state
                    .active
                    .as_ref()
                    .filter(|call| call.session_id == session_id)
                    .map(|call| (call.call_id.clone(), call.client))
            };
            if let (Some(audio), Some((call_id, client))) = (audio, target)
                && let Ok(sockets) = laravel::resolve::<crate::socket::Sockets>().await
            {
                sockets.send(
                    client,
                    &patterm_protocol::socket::ServerEvent::VoiceAudio(
                        patterm_protocol::socket::VoiceAudio {
                            call_id,
                            data: audio.data,
                            sample_rate: audio.sample_rate,
                            num_channels: audio.num_channels,
                            samples_per_channel: audio.samples_per_channel,
                        },
                    ),
                );
            }
            return Ok(());
        }
        if method == "thread/realtime/closed" {
            let (closed, released) = {
                let mut state = self
                    .voice
                    .state
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let ours = state.stopping.as_ref().is_some_and(|stopping| {
                    process_id.as_deref() == Some(stopping.process_id.as_str())
                });
                let released = if ours {
                    state.stopping.take().map(|stopping| stopping.call_id)
                } else {
                    None
                };
                let closing = state.starting.is_none()
                    && state
                        .active
                        .as_ref()
                        .is_some_and(|call| call.session_id == session_id);
                let closed = if closing {
                    let call = state.active.take();
                    if let Some(call) = &call {
                        // A native close settles this call exactly like an
                        // explicit stop: keep the reservation until its pump
                        // is done before a replacement may start.
                        state.stopping = Some(Stopping {
                            process_id: call.process_id.clone(),
                            call_id: call.call_id.clone(),
                        });
                    }
                    call
                } else {
                    None
                };
                (closed, released)
            };
            let settled = match closed {
                Some(call) => {
                    let call_id = call.call_id.clone();
                    let _ = call.cancel.send(());
                    let _ = call.pump.await;
                    self.settle_stopping(&call.process_id, &call.call_id);
                    emit(&bot_id).await;
                    Some(call_id)
                }
                None => {
                    if released.is_some() {
                        self.voice.stop_changed.notify_waiters();
                    }
                    released
                }
            };
            let Some(settled) = settled else {
                // An unidentified close names no call, so it must not end
                // whichever call is mounted now.
                return Ok(());
            };
            params.insert("call_id".to_owned(), Value::String(settled));
        }
        laravel::resolve::<crate::socket::Sockets>()
            .await?
            .broadcast(&patterm_protocol::socket::ServerEvent::AssistantEvent(
                patterm_protocol::bots::BotEvent::Realtime {
                    bot_id,
                    method,
                    params,
                },
            ));
        Ok(())
    }
}

/// A call lives only as long as the browser that started it still controls
/// the bot. A later controller never inherits an old call.
async fn voice_guard(
    state: std::sync::Arc<Mutex<State>>,
    call_id: String,
    client: crate::socket::ClientId,
    process_id: String,
) {
    loop {
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        let active = {
            let state = state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            state
                .active
                .as_ref()
                .is_some_and(|call| call.call_id == call_id)
        };
        if !active {
            return;
        }
        let Ok(sockets) = laravel::resolve::<crate::socket::Sockets>().await else {
            return;
        };
        if sockets.connected(client) && sockets.controls(client, &process_id) {
            continue;
        }
        if let Ok(bots) = laravel::resolve::<Bots>().await {
            let _ = bots.stop_voice(&call_id).await;
        }
        return;
    }
}

async fn audio_pump(
    session_id: String,
    mut chunks: mpsc::Receiver<RealtimeAudioChunk>,
    mut cancelled: tokio::sync::watch::Receiver<()>,
) {
    let Ok(harnesses) = laravel::resolve::<crate::harness::Harnesses>().await else {
        return;
    };
    loop {
        let chunk = tokio::select! {
            biased;
            // The call ended: discard anything still queued rather than
            // appending it to whatever call comes next.
            _ = cancelled.changed() => return,
            chunk = chunks.recv() => match chunk {
                Some(chunk) => chunk,
                None => return,
            },
        };
        if let Err(error) = harnesses
            .command(&session_id, Command::RealtimeAppendAudio(chunk))
            .await
        {
            tracing::debug!(%error, "a voice audio chunk was not sent");
        }
    }
}

fn require_voice_controller(
    sockets: &crate::socket::Sockets,
    client: crate::socket::ClientId,
    process_id: &str,
) -> laravel::Result<()> {
    if sockets.controls(client, process_id) {
        Ok(())
    } else {
        Err(refused(
            "This browser does not control the bot making the call",
        ))
    }
}

fn closed_params(call_id: &str) -> Map<String, Value> {
    Map::from_iter([("call_id".to_owned(), Value::String(call_id.to_owned()))])
}

/// Clears a reserved start and marks its native stop, atomically, so a
/// waiting replacement cannot slip between the two.
fn finish_starting(voice: &Voice, call_id: &str, process_id: &str) {
    let mut state = voice
        .state
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if state
        .starting
        .as_ref()
        .is_some_and(|starting| starting.call_id == call_id)
    {
        state.starting = None;
    }
    state.stopping = Some(Stopping {
        process_id: process_id.to_owned(),
        call_id: call_id.to_owned(),
    });
    drop(state);
    voice.stop_changed.notify_waiters();
}

/// Whether a live voice call keeps this process awake and uncompacted.
pub async fn voice_active(process_id: &str) -> bool {
    laravel::resolve::<Bots>()
        .await
        .map(|bots| bots.voice_state(Some(process_id)).active)
        .unwrap_or(false)
}

/// The scheduler's entry point for one host frame.
pub async fn realtime(
    session_id: &str,
    method: String,
    params: Map<String, Value>,
) -> laravel::Result<()> {
    if let Ok(bots) = laravel::resolve::<Bots>().await {
        bots.realtime_event(session_id, method, params).await?;
    }
    Ok(())
}

fn refused(message: impl Into<String>) -> laravel::Error {
    laravel::abort_with(StatusCode::CONFLICT, message.into())
}

pub(super) struct VoiceBriefAgent {
    pub name: String,
    pub project: Option<String>,
    pub activity: Option<String>,
}

pub(super) fn voice_brief(
    messages: &[Message],
    agents: &[VoiceBriefAgent],
    memory: &str,
) -> Option<String> {
    let mut lines: Vec<String> = messages
        .iter()
        .filter(|message| message.kind == MessageKind::Text && message.parent_id.is_none())
        .filter_map(|message| {
            let text = if message.role == Role::User {
                spoken_or_typed(&message.text)
            } else {
                message.text.clone()
            };
            let line = squash(&text);
            (!line.is_empty()).then(|| {
                format!(
                    "- {}: {}",
                    if message.role == Role::User {
                        "User"
                    } else {
                        "Assistant"
                    },
                    clip(&line, VOICE_BRIEF_LINE_CHARS)
                )
            })
        })
        .collect();
    if lines.len() > VOICE_BRIEF_MESSAGES {
        lines.drain(..lines.len() - VOICE_BRIEF_MESSAGES);
    }
    let running: Vec<String> = agents
        .iter()
        .take(VOICE_BRIEF_AGENTS)
        .map(|agent| {
            clip(
                &squash(&format!(
                    "- {}{}{}",
                    agent.name,
                    agent
                        .project
                        .as_deref()
                        .map(|project| format!(" ({project})"))
                        .unwrap_or_default(),
                    agent
                        .activity
                        .as_deref()
                        .map(|activity| format!(": {activity}"))
                        .unwrap_or_default()
                )),
                VOICE_BRIEF_AGENT_CHARS,
            )
        })
        .collect();
    if lines.is_empty() && running.is_empty() && memory.is_empty() {
        return None;
    }
    let head = "[Context from earlier, not from the user. This is a new voice call, so you do not remember earlier calls. Use this for continuity, do not read it out, and hand over anything that needs the current state.]";
    let tail = format!(
        "{}{}",
        if running.is_empty() {
            String::new()
        } else {
            format!(
                "\n\nAgents the assistant started that are still running:\n{}",
                running.join("\n")
            )
        },
        if memory.is_empty() {
            String::new()
        } else {
            format!("\n\n{memory}")
        }
    );
    while !lines.is_empty() && brief_text(head, &lines, &tail).len() > VOICE_BRIEF_CHARS {
        lines.remove(0);
    }
    Some(brief_text(head, &lines, &tail))
}

fn brief_text(head: &str, lines: &[String], tail: &str) -> String {
    format!(
        "{head}{}{tail}",
        if lines.is_empty() {
            String::new()
        } else {
            format!(
                "\n\nRecent conversation, oldest first:\n{}",
                lines.join("\n")
            )
        }
    )
}

fn spoken_or_typed(text: &str) -> String {
    let trimmed = text.trim_start();
    if BACKGROUND_MESSAGE.is_match(trimmed) {
        return String::new();
    }
    if !trimmed.starts_with("<realtime_delegation>") {
        return text.to_owned();
    }
    let input = squash(
        extraction(trimmed, "<input>", "</input>")
            .as_deref()
            .unwrap_or_default(),
    );
    let delta =
        extraction(trimmed, "<transcript_delta>", "</transcript_delta>").unwrap_or_default();
    let spoken: Vec<String> = delta
        .split('\n')
        .filter_map(|line| line.strip_prefix("user:"))
        .map(squash)
        .collect();
    if !input.is_empty()
        && spoken
            .iter()
            .any(|line| !line.is_empty() && (line.contains(&input) || input.contains(line)))
    {
        input
    } else {
        String::new()
    }
}

fn extraction(text: &str, start: &str, end: &str) -> Option<String> {
    let from = text.find(start)? + start.len();
    let to = text[from..].find(end)? + from;
    Some(text[from..to].to_owned())
}

fn squash(text: &str) -> String {
    text.replace("**", "")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn clip(text: &str, limit: usize) -> String {
    if text.chars().count() > limit {
        let mut clipped: String = text.chars().take(limit.saturating_sub(1)).collect();
        clipped.push('…');
        clipped
    } else {
        text.to_owned()
    }
}

fn voice_options(bot: &Bot, user_name: Option<&str>) -> RealtimeVoiceOptions {
    let ack = match bot.voice.acknowledgements {
        BotVoiceAcknowledgements::Default => None,
        BotVoiceAcknowledgements::On => Some(true),
        BotVoiceAcknowledgements::Off => Some(false),
    };
    if bot.voice.profile == BotVoiceProfile::Codex {
        return RealtimeVoiceOptions {
            delegation_ack_filler: ack,
            ..RealtimeVoiceOptions::default()
        };
    }
    RealtimeVoiceOptions {
        prompt: Some(voice_prompt(
            bot.voice.acknowledgements,
            &bot.name,
            bot.id == ASSISTANT_BOT_ID,
            user_name,
        )),
        delegation_ack_filler: ack,
        backend_reasoning_status: Some(true),
        realtime_start_instructions: Some(BACKEND_INSTRUCTIONS.to_owned()),
    }
}

fn voice_prompt(
    acknowledgements: BotVoiceAcknowledgements,
    bot_name: &str,
    assistant: bool,
    user_name: Option<&str>,
) -> String {
    let acknowledge = if acknowledgements == BotVoiceAcknowledgements::Off {
        "- When you hand a request over, do not add filler such as \"let me check\". Carry on the conversation, or stay quiet until there is news."
    } else {
        "- When you hand a request over, a short acknowledgement is welcome reassurance. Vary it, and do not repeat it while the work continues."
    };
    let name = user_name.map_or_else(String::new, |name| {
        format!(
            "\n\nThe user's name is {name}. Use it sparingly, for emphasis, a confirmation, or a smooth transition."
        )
    });
    let who = if assistant {
        let suffix = if bot_name == "Assistant" {
            String::new()
        } else {
            format!(", {bot_name}")
        };
        format!(
            "the user's Patterm assistant{suffix}: one long-running manager that oversees coding agents across all of their projects"
        )
    } else {
        format!(
            "{bot_name}, one of the user's Patterm bots: a long-running companion that looks after coding agents in the user's projects"
        )
    };
    format!(
        "## Identity and tone\n\nYou are the voice of {who}. Be concise, clear, warm, and natural. Keep replies short; this is a spoken conversation, often while the user is away from a screen.{name}\n\n{VOICE_PROMPT_HEAD}\n{acknowledge}\n{VOICE_PROMPT_TAIL}"
    )
}

const VOICE_PROMPT_HEAD: &str = r#"## How work gets done

You hand requests to the bot's agent, which uses Patterm's tools, starts agents, and reports back. Present the work as your own, but you may say that an agent is working on something. Treat what the agent tells you as authoritative, and never claim an action has started, finished, or been cancelled until it says so.

## When to hand a request over

- Hand over any action, any lookup you do not already have the answer to, any new job, and any correction to running work.
- Answer directly, without handing over, when the reply depends only on this conversation or on what the agent has already told you: small talk, "can you hear me", "what are you doing", "what's running", repeating or clarifying a result.
- A call may start with context from earlier calls. If the user asks about earlier work you have no record of, hand the question over rather than saying nothing has happened.
- Hand over each request once. Do not hand over the same words again.
- A new, unrelated request is a separate job: hand it over and say it will run alongside the current work.
- A correction, such as "actually make it Thursday" or "don't message that agent", changes the current job: hand it over as a correction.
- Ask a clarifying question only when a wrong guess would be costly.

## While work is running

- Work continues while you talk. Keep the conversation going on anything else the user wants.
- If asked what is happening, say what the agent last reported. If there has been no update, say so plainly rather than inventing progress.
- Updates that start with [STATUS] are context for you. Do not read them out unless asked."#;

const VOICE_PROMPT_TAIL: &str = "\n\n## Presenting results\n\n- Give the key takeaway, status, or next step in a sentence or two.\n- Do not read out tables, diffs, code, lists of IDs, or other formatted content unless asked.\n- Treat the user's preferences about detail and update frequency as lasting until they change them.";

const BACKEND_INSTRUCTIONS: &str = r#"Realtime voice conversation started.

You are working behind a voice intermediary. The user hears a short spoken summary of what you write, and is waiting on every turn you take. Text routed from voice is a transcript: it may be unpunctuated or contain recognition errors. The intermediary may route you a request that needs no work; if so, reply in one short sentence.

Keep each turn short so the user can start other work while yours runs:
- If a request needs more than about two quick reads, or any investigation, review, or implementation, hand it to an agent: spawn_agent for a new job, with a short name the user can say, or send_message to the agent already doing that work. Watch it with timer_fire_when_reported_any, then end your turn with one sentence such as "Started <name>."
- Input that corrects running work goes to the agent doing it, with send_message. A new job gets a new agent. If it is unclear which, ask one short question.
- To cancel, stop that agent's process, and say it is cancelled only after the tool confirms it.
- When reading an agent's progress or results, use the smallest bounded read that answers the question.
- Write at most one line of progress, and only before a step you expect to take more than 20 seconds.
- When an agent reports, give its result in two or three sentences and name the job. Leave out results from jobs the user cancelled or replaced, or say they are out of date."#;

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "voice fixtures must succeed")]
mod tests {
    use super::*;

    fn message(text: &str) -> Message {
        Message::new("m", Role::User, MessageKind::Text, text)
    }

    #[test]
    fn brief_keeps_spoken_text_and_drops_background_and_delegation_noise() {
        let messages = [
            message("[message from process_1]\nsynthetic background"),
            message(
                "<realtime_delegation><input>ship it</input><transcript_delta>user: please ship it</transcript_delta></realtime_delegation>",
            ),
            message("plain user text"),
        ];
        let brief = voice_brief(&messages, &[], "").unwrap();
        assert!(brief.contains("User: ship it"));
        assert!(brief.contains("User: plain user text"));
        assert!(!brief.contains("synthetic background"));
        assert!(!brief.contains("realtime_delegation"));
    }

    #[test]
    fn voice_audio_start_requires_the_process_controller() {
        let sockets = crate::socket::Sockets::new(crate::socket::Operations::default());
        let (controller, _) = sockets.connect_peer();
        let (other, _) = sockets.connect_peer();
        sockets.subscribe(controller, "process_voice").unwrap();
        assert!(require_voice_controller(&sockets, controller, "process_voice").is_ok());
        assert!(require_voice_controller(&sockets, other, "process_voice").is_err());
    }

    #[test]
    fn patterm_profile_prompt_names_the_bot_and_user() {
        let prompt = voice_prompt(BotVoiceAcknowledgements::Off, "Pilot", true, Some("Jamie"));
        assert!(prompt.contains("You are the voice of the user's Patterm assistant, Pilot"));
        assert!(prompt.contains("The user's name is Jamie"));
        assert!(prompt.contains("do not add filler"));
        assert!(BACKEND_INSTRUCTIONS.contains("voice intermediary"));
    }
}
