//! One shape for both ends of a peer link: the WebSocket another host opened
//! (axum) and the one this host dialled (tungstenite). Each is split into a
//! reader and a writer task, so the link itself only sees [`Incoming`] and
//! queues [`Outgoing`].

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use futures_util::{Sink, SinkExt as _, Stream, StreamExt as _};
use serde::Deserialize;
use tokio::sync::{mpsc, watch};
use tokio::time::Instant;

use super::Admission;

/// Frames past this are refused by both ends.
pub const MAX_FRAME_BYTES: usize = 16 * 1024 * 1024;

/// Charges a text frame's bytes to the ingress bounds as it arrives, so
/// frames waiting in the inbound queue count too. `true` charges past the
/// bounds, for the frames this host waits on.
pub type Charge = Arc<dyn Fn(usize, bool) -> Option<Admission> + Send + Sync>;

/// What arrives on a link.
pub enum Incoming {
    Text(Received),
    /// A request refused at receipt, by its ID, to answer 503.
    Refused(u64),
    /// A frame refused at receipt that doesn't parse as an envelope.
    Invalid,
    Binary,
    Pong,
    /// The other host closed, with its code and reason, or the socket ended.
    Closed(Option<(u16, String)>),
}

/// A text frame and its place in the ingress bounds, held until it is
/// handled.
pub struct Received {
    pub text: String,
    /// When it arrived; a request's deadline counts from here.
    pub at: Instant,
    pub admission: Admission,
}

/// What a socket read gives, before it is charged.
pub enum Read {
    Text(String),
    Binary,
    Pong,
    Closed(Option<(u16, String)>),
}

/// A frame's envelope, read without decoding its params.
#[derive(Deserialize)]
struct Envelope {
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    id: Option<u64>,
}

/// Charges a text frame, or turns it into a small refusal so the bytes
/// are dropped before they queue. Requests past the bounds are answered
/// 503 and events past them are dropped; responses and hellos, which this
/// host waits on, are charged past the bounds.
fn charge(charge: &Charge, text: String) -> Option<Incoming> {
    let at = Instant::now();
    let bytes = text.len();
    if let Some(admission) = charge(bytes, false) {
        return Some(Incoming::Text(Received {
            text,
            at,
            admission,
        }));
    }
    let envelope = serde_json::from_str::<Envelope>(&text);
    Some(match envelope {
        Ok(Envelope { kind, id }) if kind == "request" => match id {
            Some(id) => Incoming::Refused(id),
            None => Incoming::Invalid,
        },
        Ok(Envelope { kind, .. }) if kind == "event" => return None,
        Ok(_) => match charge(bytes, true) {
            Some(admission) => Incoming::Text(Received {
                text,
                at,
                admission,
            }),
            None => Incoming::Invalid,
        },
        Err(_) => Incoming::Invalid,
    })
}

/// What a link sends.
pub enum Outgoing {
    /// A frame, and the bytes it counts against the egress bound.
    Text(String, usize),
    Ping,
    Close(u16, String),
}

/// A link's socket, as channels.
pub struct Transport {
    pub incoming: mpsc::Receiver<Incoming>,
    pub outgoing: mpsc::UnboundedSender<Outgoing>,
    /// Bytes queued for the writer and not yet written.
    pub buffered: Arc<AtomicUsize>,
    /// Ends both tasks at once, dropping the socket without a close frame.
    pub stop: watch::Sender<bool>,
}

/// The conversions between a socket's own messages and the link's.
pub trait Frames: Sized + Send + 'static {
    fn incoming(self) -> Option<Read>;
    fn outgoing(outgoing: Outgoing) -> Self;
}

impl Frames for axum::extract::ws::Message {
    fn incoming(self) -> Option<Read> {
        use axum::extract::ws::Message;
        match self {
            Message::Text(text) => Some(Read::Text(text.as_str().to_owned())),
            Message::Binary(_) => Some(Read::Binary),
            Message::Pong(_) => Some(Read::Pong),
            Message::Ping(_) => None,
            Message::Close(frame) => Some(Read::Closed(
                frame.map(|frame| (frame.code, frame.reason.as_str().to_owned())),
            )),
        }
    }

    fn outgoing(outgoing: Outgoing) -> Self {
        use axum::extract::ws::{CloseFrame, Message};
        match outgoing {
            Outgoing::Text(text, _) => Message::Text(text.into()),
            Outgoing::Ping => Message::Ping(Default::default()),
            Outgoing::Close(code, reason) => Message::Close(Some(CloseFrame {
                code,
                reason: reason.into(),
            })),
        }
    }
}

impl Frames for tokio_tungstenite::tungstenite::Message {
    fn incoming(self) -> Option<Read> {
        use tokio_tungstenite::tungstenite::Message;
        match self {
            Message::Text(text) => Some(Read::Text(text.as_str().to_owned())),
            Message::Binary(_) => Some(Read::Binary),
            Message::Pong(_) => Some(Read::Pong),
            Message::Ping(_) | Message::Frame(_) => None,
            Message::Close(frame) => {
                Some(Read::Closed(frame.map(|frame| {
                    (u16::from(frame.code), frame.reason.as_str().to_owned())
                })))
            }
        }
    }

    fn outgoing(outgoing: Outgoing) -> Self {
        use tokio_tungstenite::tungstenite::Message;
        use tokio_tungstenite::tungstenite::protocol::CloseFrame;
        match outgoing {
            Outgoing::Text(text, _) => Message::Text(text.into()),
            Outgoing::Ping => Message::Ping(Default::default()),
            Outgoing::Close(code, reason) => Message::Close(Some(CloseFrame {
                code: code.into(),
                reason: reason.into(),
            })),
        }
    }
}

/// Splits `socket` into its reader and writer tasks. The reader charges
/// each text frame with `charges` as it arrives.
pub fn split<S, M, E>(socket: S, charges: Charge) -> Transport
where
    S: Stream<Item = Result<M, E>> + Sink<M> + Send + 'static,
    <S as Sink<M>>::Error: Send,
    M: Frames,
    E: Send + 'static,
{
    let (mut sink, mut stream) = socket.split();
    let (incoming_sender, incoming) = mpsc::channel(64);
    let (outgoing, mut outgoing_receiver) = mpsc::unbounded_channel::<Outgoing>();
    let buffered = Arc::new(AtomicUsize::new(0));
    let (stop, stopped) = watch::channel(false);
    let written = Arc::clone(&buffered);
    let mut writer_stopped = stopped.clone();
    tokio::spawn(async move {
        loop {
            let next = tokio::select! {
                next = outgoing_receiver.recv() => next,
                () = super::until(&mut writer_stopped) => return,
            };
            let Some(next) = next else {
                break;
            };
            let (counted, closing) = match &next {
                Outgoing::Text(_, bytes) => (*bytes, false),
                Outgoing::Ping => (0, false),
                Outgoing::Close(..) => (0, true),
            };
            // Stopping interrupts a write a slow socket holds up, so a
            // retired link drops its outbox.
            let sent = tokio::select! {
                sent = sink.send(M::outgoing(next)) => sent,
                () = super::until(&mut writer_stopped) => return,
            };
            written.fetch_sub(counted, Ordering::Relaxed);
            if sent.is_err() || closing {
                break;
            }
        }
        let _ = sink.close().await;
    });
    let mut reader_stopped = stopped;
    tokio::spawn(async move {
        loop {
            let next = tokio::select! {
                next = stream.next() => next,
                () = super::until(&mut reader_stopped) => return,
            };
            let read = match next {
                Some(Ok(message)) => match message.incoming() {
                    Some(read) => read,
                    None => continue,
                },
                Some(Err(_)) | None => Read::Closed(None),
            };
            let incoming = match read {
                Read::Text(text) => match charge(&charges, text) {
                    Some(incoming) => incoming,
                    None => continue,
                },
                Read::Binary => Incoming::Binary,
                Read::Pong => Incoming::Pong,
                Read::Closed(frame) => Incoming::Closed(frame),
            };
            let closed = matches!(incoming, Incoming::Closed(_));
            if incoming_sender.send(incoming).await.is_err() || closed {
                return;
            }
        }
    });
    Transport {
        incoming,
        outgoing,
        buffered,
        stop,
    }
}
