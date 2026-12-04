//! A minimal Chrome DevTools Protocol client for Patterm's own use of a
//! managed browser: the screencast, the user's input and secret fills, and
//! page previews. Only previews enable the Runtime domain, whose events
//! pages can detect.

use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use futures_util::{SinkExt as _, StreamExt as _};
use serde_json::{Map, Value, json};
use tokio::sync::{mpsc, oneshot};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;

/// A browser busy with a hung page may never answer, and the user's input
/// waits on these calls, so each gives up after this long.
pub const CALL_TIMEOUT: Duration = Duration::from_secs(10);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// Screencast frames and screenshots of tall pages exceed the default limit.
const MAX_MESSAGE: usize = 64 * 1024 * 1024;
const CLOSED: &str = "The browser connection closed";

#[derive(Clone, Debug)]
pub struct CdpEvent {
    pub method: String,
    pub params: Value,
    pub session_id: Option<String>,
}

type Reply = oneshot::Sender<Result<Value, String>>;
type Sink = futures_util::stream::SplitSink<
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>,
    Message,
>;

pub struct Cdp {
    sink: tokio::sync::Mutex<Sink>,
    pending: Mutex<HashMap<u64, Reply>>,
    next: AtomicU64,
    closed: AtomicBool,
}

impl std::fmt::Debug for Cdp {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Cdp")
            .field("open", &self.is_open())
            .finish_non_exhaustive()
    }
}

impl Cdp {
    /// Connects to `url`, a `ws://` DevTools endpoint, and returns the
    /// client with the browser's events.
    pub async fn connect(
        url: &str,
    ) -> Result<(std::sync::Arc<Self>, mpsc::UnboundedReceiver<CdpEvent>), String> {
        let config = WebSocketConfig::default()
            .max_message_size(Some(MAX_MESSAGE))
            .max_frame_size(Some(MAX_MESSAGE));
        let (socket, _) = tokio::time::timeout(
            CONNECT_TIMEOUT,
            tokio_tungstenite::connect_async_with_config(url, Some(config), false),
        )
        .await
        .map_err(|_| "Timed out connecting to the browser".to_owned())?
        .map_err(|error| error.to_string())?;
        let (sink, mut stream) = socket.split();
        let cdp = std::sync::Arc::new(Self {
            sink: tokio::sync::Mutex::new(sink),
            pending: Mutex::default(),
            next: AtomicU64::new(0),
            closed: AtomicBool::new(false),
        });
        let (events, received) = mpsc::unbounded_channel();
        let reader = std::sync::Arc::clone(&cdp);
        tokio::spawn(async move {
            while let Some(Ok(message)) = stream.next().await {
                let text = match message {
                    Message::Text(text) => text.to_string(),
                    Message::Binary(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
                    Message::Close(_) => break,
                    _ => continue,
                };
                let Ok(Value::Object(message)) = serde_json::from_str::<Value>(&text) else {
                    continue;
                };
                reader.receive(message, &events);
            }
            reader.fail();
        });
        Ok((cdp, received))
    }

    fn receive(&self, mut message: Map<String, Value>, events: &mpsc::UnboundedSender<CdpEvent>) {
        if let Some(id) = message.get("id").and_then(Value::as_u64) {
            let waiter = self
                .pending
                .lock()
                .ok()
                .and_then(|mut pending| pending.remove(&id));
            let reply = match message.remove("error") {
                Some(error) => Err(error
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("CDP request failed")
                    .to_owned()),
                None => Ok(message.remove("result").unwrap_or_else(|| json!({}))),
            };
            if let Some(waiter) = waiter {
                let _ = waiter.send(reply);
            }
        } else if let Some(Value::String(method)) = message.remove("method") {
            let _ = events.send(CdpEvent {
                method,
                params: message.remove("params").unwrap_or_else(|| json!({})),
                session_id: message
                    .remove("sessionId")
                    .and_then(|id| id.as_str().map(str::to_owned)),
            });
        }
    }

    pub fn is_open(&self) -> bool {
        !self.closed.load(Ordering::Acquire)
    }

    pub async fn send(
        &self,
        method: &str,
        params: Value,
        session_id: Option<&str>,
    ) -> Result<Value, String> {
        self.send_within(method, params, session_id, CALL_TIMEOUT)
            .await
    }

    pub async fn send_within(
        &self,
        method: &str,
        params: Value,
        session_id: Option<&str>,
        timeout: Duration,
    ) -> Result<Value, String> {
        if !self.is_open() {
            return Err(CLOSED.to_owned());
        }
        let id = self.next.fetch_add(1, Ordering::Relaxed) + 1;
        let (reply, answer) = oneshot::channel();
        self.pending
            .lock()
            .map_err(|_| CLOSED.to_owned())?
            .insert(id, reply);
        let mut request = json!({ "id": id, "method": method, "params": params });
        if let Some(session_id) = session_id {
            request["sessionId"] = json!(session_id);
        }
        let sent = self
            .sink
            .lock()
            .await
            .send(Message::Text(request.to_string().into()))
            .await;
        if sent.is_err() {
            self.forget(id);
            return Err(CLOSED.to_owned());
        }
        match tokio::time::timeout(timeout, answer).await {
            Ok(Ok(reply)) => reply,
            Ok(Err(_)) => Err(CLOSED.to_owned()),
            Err(_) => {
                self.forget(id);
                Err(format!("The browser did not answer {method}"))
            }
        }
    }

    fn forget(&self, id: u64) {
        if let Ok(mut pending) = self.pending.lock() {
            pending.remove(&id);
        }
    }

    pub async fn close(&self) {
        let _ = self.sink.lock().await.close().await;
        self.fail();
    }

    fn fail(&self) {
        if self.closed.swap(true, Ordering::AcqRel) {
            return;
        }
        let waiters: Vec<Reply> = self
            .pending
            .lock()
            .map(|mut pending| pending.drain().map(|(_, reply)| reply).collect())
            .unwrap_or_default();
        for waiter in waiters {
            let _ = waiter.send(Err(CLOSED.to_owned()));
        }
    }
}
