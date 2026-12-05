//! One Discord bot's gateway connection: the documented Hello, identify or
//! resume, heartbeat and reconnect lifecycle, without a client library. REST
//! calls live beside the service so a reply never waits on the socket.

use std::time::Duration;

use futures_util::{SinkExt as _, StreamExt as _};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::{mpsc, watch};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest as _;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_tungstenite::tungstenite::protocol::{CloseFrame, WebSocketConfig};

use super::{DiscordApplication, DiscordMessage, DiscordUser, Event, GatewayStatus};

pub(super) const GATEWAY_URL: &str = "wss://gateway.discord.gg/?v=10&encoding=json";
pub(super) const USER_AGENT: &str = "DiscordBot (patterm, 1)";
/// GUILD_MESSAGES and DIRECT_MESSAGES.
const INTENTS: u64 = (1 << 9) | (1 << 12);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_MESSAGE: usize = 4 << 20;
const DEFAULT_HEARTBEAT_MS: u64 = 41_250;
const RECONNECT_DELAYS_MS: [u64; 6] = [1_000, 2_000, 5_000, 15_000, 30_000, 60_000];

type Io = dyn AsyncIo;

trait AsyncIo: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send {}
impl<T: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send> AsyncIo for T {}

type Socket = tokio_tungstenite::WebSocketStream<Box<Io>>;

#[derive(Clone)]
struct Session {
    id: String,
    resume_url: String,
}

#[derive(Deserialize)]
struct Hello {
    #[serde(rename = "heartbeat_interval", default)]
    heartbeat_ms: Option<f64>,
}

#[derive(Deserialize)]
struct Ready {
    session_id: Option<String>,
    resume_gateway_url: Option<String>,
    user: Option<GatewayUser>,
    application: Option<Application>,
}

#[derive(Deserialize)]
struct GatewayUser {
    id: String,
    #[serde(default)]
    username: String,
}

#[derive(Deserialize)]
struct Application {
    id: String,
}

#[derive(Deserialize)]
struct Payload {
    op: u8,
    #[serde(default)]
    d: Value,
    #[serde(default)]
    s: Option<i64>,
    #[serde(default)]
    t: Option<String>,
}

enum End {
    Stopped,
    Closed(u16),
    Failed(String),
}

/// Runs one bot's connection until `stop` asks it to close. A fatal token or
/// intent close ends it; anything else reconnects with Discord's delays and
/// resumes the session when there is one.
pub(super) async fn run(
    token: String,
    events: mpsc::UnboundedSender<Event>,
    stop: watch::Receiver<bool>,
) {
    run_at(GATEWAY_URL.to_owned(), token, events, stop).await;
}

async fn run_at(
    gateway_url: String,
    token: String,
    events: mpsc::UnboundedSender<Event>,
    mut stop: watch::Receiver<bool>,
) {
    let mut session: Option<Session> = None;
    let mut sequence: Option<i64> = None;
    let mut attempts = 0usize;
    let mut self_user: Option<DiscordUser> = None;
    let mut application: Option<DiscordApplication> = None;
    loop {
        if stopping(&mut stop) {
            let _ = events.send(Event::Status(GatewayStatus::Stopped));
            return;
        }
        let _ = events.send(Event::Status(GatewayStatus::Connecting));
        let url = session.as_ref().map_or_else(
            || gateway_url.clone(),
            |session| format!("{}/?v=10&encoding=json", session.resume_url),
        );
        let outcome = match connect(&url).await {
            Ok(mut socket) => {
                session_loop(
                    &mut socket,
                    &token,
                    &mut stop,
                    &mut session,
                    &mut sequence,
                    &mut self_user,
                    &mut application,
                    &mut attempts,
                    &events,
                )
                .await
            }
            Err(message) => {
                if stopping(&mut stop) {
                    let _ = events.send(Event::Status(GatewayStatus::Stopped));
                    return;
                }
                End::Failed(message)
            }
        };
        let reason = match outcome {
            End::Stopped => {
                let _ = events.send(Event::Status(GatewayStatus::Stopped));
                return;
            }
            End::Closed(code) => {
                if let Some(message) = fatal_close(code) {
                    let _ = events.send(Event::Status(GatewayStatus::Error {
                        message,
                        retrying: false,
                    }));
                    return;
                }
                if matches!(code, 4007 | 4009) {
                    session = None;
                    sequence = None;
                }
                format!("Disconnected from Discord ({code})")
            }
            End::Failed(message) => message,
        };
        let delay = RECONNECT_DELAYS_MS[attempts.min(RECONNECT_DELAYS_MS.len() - 1)];
        attempts += 1;
        if attempts > 1 {
            let _ = events.send(Event::Status(GatewayStatus::Error {
                message: reason,
                retrying: true,
            }));
        }
        tokio::select! {
            _ = tokio::time::sleep(Duration::from_millis(delay)) => {}
            _ = stop.changed() => {
                if *stop.borrow() {
                    let _ = events.send(Event::Status(GatewayStatus::Stopped));
                    return;
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn session_loop(
    socket: &mut Socket,
    token: &str,
    stop: &mut watch::Receiver<bool>,
    session: &mut Option<Session>,
    sequence: &mut Option<i64>,
    self_user: &mut Option<DiscordUser>,
    application: &mut Option<DiscordApplication>,
    attempts: &mut usize,
    events: &mpsc::UnboundedSender<Event>,
) -> End {
    let mut heartbeat: Option<Duration> = None;
    let mut next_beat: Option<tokio::time::Instant> = None;
    let mut acked = true;
    loop {
        let beat_at = next_beat;
        let beat = async {
            match beat_at {
                Some(at) => tokio::time::sleep_until(at).await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            _ = stop.changed() => {
                if *stop.borrow() {
                    close(socket, 1000).await;
                    return End::Stopped;
                }
            }
            _ = beat => {
                if !acked {
                    close(socket, 4000).await;
                    return End::Closed(4000);
                }
                acked = false;
                if write(socket, json!({"op": 1, "d": sequence})).await.is_err() {
                    return End::Closed(4000);
                }
                next_beat = heartbeat.map(|interval| tokio::time::Instant::now() + interval);
            }
            message = socket.next() => {
                let text = match message {
                    Some(Ok(Message::Text(text))) => text,
                    Some(Ok(Message::Close(frame))) => {
                        return End::Closed(frame.map_or(4000, |frame| u16::from(frame.code)));
                    }
                    Some(Ok(Message::Ping(payload))) => {
                        if socket.send(Message::Pong(payload)).await.is_err() {
                            return End::Closed(4000);
                        }
                        continue;
                    }
                    Some(Ok(Message::Binary(_) | Message::Pong(_) | Message::Frame(_))) => continue,
                    Some(Err(_)) | None => return End::Closed(4000),
                };
                let payload: Payload = match serde_json::from_str(&text) {
                    Ok(payload) => payload,
                    Err(_) => continue,
                };
                if let Some(seq) = payload.s {
                    *sequence = Some(seq);
                }
                match payload.op {
                    10 => {
                        let hello: Hello = match serde_json::from_value(payload.d) {
                            Ok(hello) => hello,
                            Err(_) => continue,
                        };
                        let milliseconds = hello
                            .heartbeat_ms
                            .filter(|ms| ms.is_finite() && *ms > 0.0)
                            .unwrap_or(DEFAULT_HEARTBEAT_MS as f64);
                        let interval = Duration::from_millis(milliseconds as u64);
                        heartbeat = Some(interval);
                        let jitter = (milliseconds * rand::random::<f64>()) as u64;
                        next_beat = Some(
                            tokio::time::Instant::now() + Duration::from_millis(jitter),
                        );
                        let identify = match session {
                            Some(session) => json!({
                                "op": 6,
                                "d": {"token": token, "session_id": session.id, "seq": *sequence}
                            }),
                            None => json!({
                                "op": 2,
                                "d": {
                                    "token": token,
                                    "intents": INTENTS,
                                    "properties": {
                                        "os": std::env::consts::OS,
                                        "browser": "patterm",
                                        "device": "patterm"
                                    }
                                }
                            }),
                        };
                        if write(socket, identify).await.is_err() {
                            return End::Closed(4000);
                        }
                    }
                    11 => acked = true,
                    1 => {
                        if write(socket, json!({"op": 1, "d": sequence})).await.is_err() {
                            return End::Closed(4000);
                        }
                    }
                    7 => {
                        close(socket, 4000).await;
                        return End::Closed(4000);
                    }
                    9 => {
                        if payload.d.as_bool() != Some(true) {
                            *session = None;
                            *sequence = None;
                        }
                        close(socket, 4000).await;
                        return End::Closed(4000);
                    }
                    0 => {
                        let kind = payload.t.unwrap_or_default();
                        if kind == "READY" {
                            if let Ok(ready) = serde_json::from_value::<Ready>(payload.d) {
                                if let (Some(id), Some(url)) = (ready.session_id, ready.resume_gateway_url) {
                                    *session = Some(Session {
                                        id,
                                        resume_url: url.trim_end_matches('/').to_owned(),
                                    });
                                }
                                if let Some(user) = ready.user {
                                    *self_user = Some(DiscordUser {
                                        id: user.id,
                                        username: user.username,
                                        global_name: None,
                                        bot: Some(true),
                                    });
                                }
                                if let Some(ready_application) = ready.application {
                                    *application = Some(DiscordApplication {
                                        id: ready_application.id,
                                    });
                                }
                            }
                            *attempts = 0;
                            connected(events, self_user, application);
                        } else if kind == "RESUMED" {
                            *attempts = 0;
                            connected(events, self_user, application);
                        } else if kind == "MESSAGE_CREATE"
                            && let (Some(user), Ok(message)) = (
                                self_user.clone(),
                                serde_json::from_value::<DiscordMessage>(payload.d),
                            )
                        {
                            let _ = events.send(Event::Message(Box::new(message), user));
                        }
                    }
                    _ => {}
                }
            }
        }
    }
}

fn connected(
    events: &mpsc::UnboundedSender<Event>,
    self_user: &Option<DiscordUser>,
    application: &Option<DiscordApplication>,
) {
    if let Some(user) = self_user.clone() {
        let _ = events.send(Event::Status(GatewayStatus::Connected {
            user,
            application: application.clone(),
        }));
    }
}

async fn connect(url: &str) -> Result<Socket, String> {
    tokio::time::timeout(CONNECT_TIMEOUT, connect_inner(url))
        .await
        .map_err(|_| "Timed out connecting to Discord".to_owned())?
}

async fn connect_inner(url: &str) -> Result<Socket, String> {
    let uri: axum::http::Uri = url
        .parse()
        .map_err(|error: axum::http::uri::InvalidUri| error.to_string())?;
    let host = uri
        .host()
        .ok_or_else(|| "Discord's gateway URL has no host".to_owned())?;
    let secure = uri.scheme_str() == Some("wss");
    let port = uri
        .port_u16()
        .or_else(|| secure.then_some(443))
        .unwrap_or(80);
    let tcp = tokio::net::TcpStream::connect((host, port))
        .await
        .map_err(|error| error.to_string())?;
    let stream: Box<Io> = if secure {
        use rustls_platform_verifier::ConfigVerifierExt as _;
        let config =
            rustls::ClientConfig::with_platform_verifier().map_err(|error| error.to_string())?;
        let name = rustls::pki_types::ServerName::try_from(host.to_owned())
            .map_err(|error| error.to_string())?;
        Box::new(
            tokio_rustls::TlsConnector::from(std::sync::Arc::new(config))
                .connect(name, tcp)
                .await
                .map_err(|error| error.to_string())?,
        )
    } else {
        Box::new(tcp)
    };
    let mut request = url
        .into_client_request()
        .map_err(|error| error.to_string())?;
    request.headers_mut().insert(
        "User-Agent",
        axum::http::HeaderValue::from_static(USER_AGENT),
    );
    let config = WebSocketConfig::default()
        .max_message_size(Some(MAX_MESSAGE))
        .max_frame_size(Some(MAX_MESSAGE));
    tokio_tungstenite::client_async_with_config(request, stream, Some(config))
        .await
        .map(|(socket, _)| socket)
        .map_err(|error| error.to_string())
}

async fn write(socket: &mut Socket, value: Value) -> Result<(), ()> {
    socket
        .send(Message::Text(value.to_string().into()))
        .await
        .map_err(|_| ())
}

async fn close(socket: &mut Socket, code: u16) {
    let frame = CloseFrame {
        code: CloseCode::from(code),
        reason: "".into(),
    };
    let _ = socket.send(Message::Close(Some(frame))).await;
}

fn fatal_close(code: u16) -> Option<String> {
    Some(match code {
        4004 => "Discord rejected the bot token".to_owned(),
        4010 => "Discord rejected the shard".to_owned(),
        4011 => "The bot is in too many servers to run without sharding".to_owned(),
        4012 => "Discord rejected the gateway version".to_owned(),
        4013 => "Discord rejected the gateway intents".to_owned(),
        4014 => "The Discord application isn't allowed the intents it needs".to_owned(),
        _ => return None,
    })
}

fn stopping(stop: &mut watch::Receiver<bool>) -> bool {
    *stop.borrow()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn identifies_ready_and_delivers_a_message_from_a_local_gateway() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("listener");
        let address = listener.local_addr().expect("address");
        let (events, mut received) = mpsc::unbounded_channel();
        let (stop, stopped) = watch::channel(false);
        let gateway = tokio::spawn(run_at(
            format!("ws://{address}/?v=10&encoding=json"),
            "test-token".to_owned(),
            events,
            stopped,
        ));
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.expect("connection");
            let mut socket = tokio_tungstenite::accept_async(stream)
                .await
                .expect("handshake");
            socket
                .send(Message::Text(
                    json!({"op": 10, "d": {"heartbeat_interval": 60_000}})
                        .to_string()
                        .into(),
                ))
                .await
                .expect("hello");
            let identify: Value = match socket.next().await {
                Some(Ok(Message::Text(text))) => {
                    serde_json::from_str(&text).expect("identify JSON")
                }
                _ => panic!("expected identify"),
            };
            assert_eq!(identify["op"], 2);
            assert_eq!(identify["d"]["token"], "test-token");
            socket
                .send(Message::Text(
                    json!({
                        "op": 0,
                        "s": 1,
                        "t": "READY",
                        "d": {
                            "session_id": "session-1",
                            "resume_gateway_url": format!("ws://{address}/resume"),
                            "user": {"id": "bot-1", "username": "Patterm"},
                            "application": {"id": "app-1"}
                        }
                    })
                    .to_string()
                    .into(),
                ))
                .await
                .expect("ready");
            socket
                .send(Message::Text(
                    json!({
                        "op": 0,
                        "s": 2,
                        "t": "MESSAGE_CREATE",
                        "d": {
                            "id": "100000000000000001",
                            "channel_id": "channel-1",
                            "author": {"id": "user-1", "username": "Ada"},
                            "content": "hello",
                            "mentions": [],
                            "attachments": []
                        }
                    })
                    .to_string()
                    .into(),
                ))
                .await
                .expect("message");
            let _ = socket.next().await;
        });
        let mut connected = false;
        let mut message = None;
        while !connected || message.is_none() {
            let event = tokio::time::timeout(Duration::from_secs(5), received.recv())
                .await
                .expect("an event")
                .expect("the gateway stays open");
            match event {
                Event::Status(GatewayStatus::Connected { user, application }) => {
                    assert_eq!(user.id, "bot-1");
                    assert_eq!(application.expect("application").id, "app-1");
                    connected = true;
                }
                Event::Message(delivered, _) => message = Some(*delivered),
                Event::Status(_) => {}
            }
        }
        let message = message.expect("a message");
        assert_eq!(message.id, "100000000000000001");
        assert_eq!(message.content, "hello");
        stop.send(true).expect("stop");
        tokio::time::timeout(Duration::from_secs(5), gateway)
            .await
            .expect("gateway stops")
            .expect("gateway task");
        server.await.expect("server task");
    }

    #[tokio::test]
    async fn resumes_the_session_after_a_reconnect() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("listener");
        let address = listener.local_addr().expect("address");
        let (events, mut received) = mpsc::unbounded_channel();
        let (stop, stopped) = watch::channel(false);
        let gateway = tokio::spawn(run_at(
            format!("ws://{address}/?v=10&encoding=json"),
            "test-token".to_owned(),
            events,
            stopped,
        ));
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.expect("first connection");
            let mut first = tokio_tungstenite::accept_async(stream)
                .await
                .expect("first handshake");
            first
                .send(Message::Text(
                    json!({"op": 10, "d": {"heartbeat_interval": 60_000}})
                        .to_string()
                        .into(),
                ))
                .await
                .expect("hello");
            let _ = first.next().await;
            first
                .send(Message::Text(
                    json!({
                        "op": 0,
                        "s": 7,
                        "t": "READY",
                        "d": {
                            "session_id": "session-1",
                            "resume_gateway_url": format!("ws://{address}/resume"),
                            "user": {"id": "bot-1", "username": "Patterm"}
                        }
                    })
                    .to_string()
                    .into(),
                ))
                .await
                .expect("ready");
            first
                .send(Message::Close(Some(CloseFrame {
                    code: CloseCode::from(4000),
                    reason: "".into(),
                })))
                .await
                .expect("close");
            let (stream, _) = listener.accept().await.expect("second connection");
            let mut second = tokio_tungstenite::accept_async(stream)
                .await
                .expect("second handshake");
            second
                .send(Message::Text(
                    json!({"op": 10, "d": {"heartbeat_interval": 60_000}})
                        .to_string()
                        .into(),
                ))
                .await
                .expect("hello");
            let resume: Value = match second.next().await {
                Some(Ok(Message::Text(text))) => serde_json::from_str(&text).expect("resume JSON"),
                _ => panic!("expected resume"),
            };
            assert_eq!(resume["op"], 6);
            assert_eq!(resume["d"]["session_id"], "session-1");
            assert_eq!(resume["d"]["seq"], 7);
            second
                .send(Message::Text(
                    json!({
                        "op": 0,
                        "s": 8,
                        "t": "MESSAGE_CREATE",
                        "d": {
                            "id": "100000000000000002",
                            "channel_id": "channel-1",
                            "author": {"id": "user-1", "username": "Ada"},
                            "content": "replayed",
                            "mentions": [],
                            "attachments": []
                        }
                    })
                    .to_string()
                    .into(),
                ))
                .await
                .expect("replayed message");
            second
                .send(Message::Text(
                    json!({"op": 0, "s": 9, "t": "RESUMED", "d": {}})
                        .to_string()
                        .into(),
                ))
                .await
                .expect("resumed");
            let _ = second.next().await;
        });
        let mut connected = 0;
        let mut replayed = false;
        while connected < 2 || !replayed {
            let event = tokio::time::timeout(Duration::from_secs(5), received.recv())
                .await
                .expect("an event")
                .expect("the gateway stays open");
            match event {
                Event::Status(GatewayStatus::Connected { .. }) => connected += 1,
                Event::Message(message, _) => {
                    assert_eq!(
                        (message.id.as_str(), message.content.as_str()),
                        ("100000000000000002", "replayed")
                    );
                    replayed = true;
                }
                Event::Status(_) => {}
            }
        }
        stop.send(true).expect("stop");
        tokio::time::timeout(Duration::from_secs(5), gateway)
            .await
            .expect("gateway stops")
            .expect("gateway task");
        server.await.expect("server task");
    }
}
