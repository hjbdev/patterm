//! One shape for both ends of a peer link: the WebSocket another host opened
//! (axum) and the one this host dialled (tungstenite). Each is split into a
//! reader and a writer task, so the link itself only sees [`Incoming`] and
//! queues [`Outgoing`].

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use axum::body::Bytes;
use futures_util::{Sink, SinkExt as _, Stream, StreamExt as _};
use serde::Deserialize;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::time::Instant;

use super::{Admission, Reply};
use crate::socket::{CONFIRM_BYTES, read_payload, sent_payload};

/// Frames past this are refused by both ends.
pub const MAX_FRAME_BYTES: usize = 16 * 1024 * 1024;
/// A hello past this is a protocol error.
const HELLO_MAX_BYTES: usize = 4096;
/// A control event (`peer.unpaired`) up to this size is never refused.
const CONTROL_MAX_BYTES: usize = 4096;
/// Responses waiting to be handled, per socket. Past it the socket closes:
/// they answer this host's own requests, so they can't be refused.
const RESPONSE_BYTES: usize = 32 * 1024 * 1024;

/// Charges a text frame's bytes to the ingress bounds as it arrives, so
/// frames waiting in the inbound queue count too.
pub type Charge = Arc<dyn Fn(usize) -> Option<Admission> + Send + Sync>;

/// The calls this host is waiting on, by request ID; the reader keeps a
/// response only for one of them.
pub type Pending = Arc<Mutex<HashMap<u64, oneshot::Sender<Reply>>>>;

/// What arrives on a link.
pub enum Incoming {
    Text(Received),
    /// A request refused at receipt, by its ID, to answer 503.
    Refused(u64),
    /// A frame refused at receipt that doesn't parse as an envelope.
    Invalid,
    /// A terminal frame (Part B), charged like an event until handled.
    Binary(Bytes, Admission),
    Pong,
    /// The other host closed, with its code and reason, or the socket ended.
    Closed(Option<(u16, String)>),
}

/// A text frame and its place in the bounds, held until it is handled.
pub struct Received {
    pub text: String,
    /// When it arrived; a request's deadline counts from here.
    pub at: Instant,
    pub hold: Hold,
}

/// What a received frame counts against.
pub enum Hold {
    /// Requests and events: the ingress bounds.
    Ingress(Admission),
    /// Responses: the socket's response budget.
    Response(#[expect(dead_code, reason = "held for its Drop")] ResponseHold),
    /// The one small hello.
    Hello,
    /// A small `peer.unpaired`, which the link applies in order, before any
    /// frame after it, and never drops for pressure.
    Control,
}

/// A response's bytes in its socket's budget, given back on drop.
pub struct ResponseHold {
    budget: Arc<AtomicUsize>,
    bytes: usize,
}

impl Drop for ResponseHold {
    fn drop(&mut self) {
        self.budget.fetch_sub(self.bytes, Ordering::Relaxed);
    }
}

/// What a socket read gives, before it is charged.
pub enum Read {
    Text(String),
    Binary(Bytes),
    Pong(Bytes),
    Closed(Option<(u16, String)>),
}

/// A frame's envelope, read without decoding its params.
#[derive(Deserialize)]
struct Envelope {
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    id: Option<u64>,
    #[serde(default)]
    event: Option<String>,
}

/// Resolves when the writer must stop: at once when `stop` is set, or a
/// close grace after the transport is dropped without setting it, as when
/// its dialler is removed. Until then the writer flushes what is queued,
/// such as an unpair's event and close.
async fn halted(mut stop: watch::Receiver<bool>) {
    if stop.wait_for(|set| *set).await.is_ok() {
        return;
    }
    tokio::time::sleep(super::CLOSE_GRACE).await;
}

/// What the reader keeps track of to decide what a frame may hold.
struct Reader {
    charges: Charge,
    pending: Pending,
    responses: Arc<AtomicUsize>,
    hello: bool,
}

impl Reader {
    /// Reads a text frame's envelope, without decoding its params, and
    /// keeps the frame only within its bounds; anything else becomes a
    /// small refusal before it can queue.
    /// - A request past the ingress bounds is answered 503; an event past
    ///   them is dropped.
    /// - A response is kept only for a call this host is waiting on, within
    ///   the socket's response budget; past the budget the socket closes.
    /// - One hello, of at most 4 KiB; a second is a protocol error.
    fn read(&mut self, text: String) -> Option<Incoming> {
        let at = Instant::now();
        let bytes = text.len();
        let Ok(Envelope { kind, id, event }) = serde_json::from_str::<Envelope>(&text) else {
            return Some(Incoming::Invalid);
        };
        let hold = match (kind.as_str(), id) {
            ("hello", _) => {
                if self.hello || bytes > HELLO_MAX_BYTES {
                    return Some(Incoming::Invalid);
                }
                self.hello = true;
                Hold::Hello
            }
            ("request", Some(id)) => match (self.charges)(bytes) {
                Some(admission) => Hold::Ingress(admission),
                None => return Some(Incoming::Refused(id)),
            },
            ("event", _)
                if bytes <= CONTROL_MAX_BYTES && event.as_deref() == Some("peer.unpaired") =>
            {
                Hold::Control
            }
            ("event", _) => Hold::Ingress((self.charges)(bytes)?),
            ("response", Some(id)) => {
                // A call whose caller has gone keeps no reply.
                let waited = crate::util::lock(&self.pending)
                    .get(&id)
                    .is_some_and(|waiting| !waiting.is_closed());
                if !waited {
                    return None;
                }
                if self.responses.fetch_add(bytes, Ordering::Relaxed) + bytes > RESPONSE_BYTES {
                    self.responses.fetch_sub(bytes, Ordering::Relaxed);
                    return Some(Incoming::Invalid);
                }
                Hold::Response(ResponseHold {
                    budget: Arc::clone(&self.responses),
                    bytes,
                })
            }
            _ => return Some(Incoming::Invalid),
        };
        Some(Incoming::Text(Received { text, at, hold }))
    }

    /// A terminal frame (Part B), charged as an event is. Past the bounds
    /// it is dropped, and the terminal resyncs at the gap.
    fn binary(&self, bytes: Bytes) -> Option<Incoming> {
        let admission = (self.charges)(bytes.len())?;
        Some(Incoming::Binary(bytes, admission))
    }
}

/// What a link sends.
pub enum Outgoing {
    /// A frame, and the bytes it counts against the egress bound.
    Text(String, usize),
    /// A terminal frame (Part B), counted by its length.
    Binary(Bytes),
    Ping,
    /// The writer's own ping, with the bytes sent before it: its pong tells
    /// how far the other host has read.
    Measure(usize),
    Close(u16, String),
}

/// A link's socket, as channels.
pub struct Transport {
    pub incoming: mpsc::Receiver<Incoming>,
    pub outgoing: mpsc::UnboundedSender<Outgoing>,
    /// Bytes queued for the writer and not yet written.
    pub buffered: Arc<AtomicUsize>,
    /// Bytes written that the other host hasn't confirmed reading.
    pub in_flight: watch::Receiver<usize>,
    /// Ends both tasks at once, dropping the socket without a close frame.
    pub stop: watch::Sender<bool>,
    /// The calls waiting on this socket's responses; the link fills it.
    pub pending: Pending,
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
            Message::Binary(bytes) => Some(Read::Binary(bytes)),
            Message::Pong(payload) => Some(Read::Pong(payload)),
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
            Outgoing::Binary(bytes) => Message::Binary(bytes),
            Outgoing::Ping => Message::Ping(Default::default()),
            Outgoing::Measure(sent) => Message::Ping(sent_payload(sent)),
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
            Message::Binary(bytes) => Some(Read::Binary(bytes)),
            Message::Pong(payload) => Some(Read::Pong(payload)),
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
            Outgoing::Binary(bytes) => Message::Binary(bytes),
            Outgoing::Ping => Message::Ping(Default::default()),
            Outgoing::Measure(sent) => Message::Ping(sent_payload(sent)),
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
    let (unconfirmed, in_flight) = watch::channel(0_usize);
    let unconfirmed = Arc::new(unconfirmed);
    let confirmed = Arc::clone(&unconfirmed);
    let pending = Pending::default();
    let mut reader = Reader {
        charges,
        pending: Arc::clone(&pending),
        responses: Arc::new(AtomicUsize::new(0)),
        hello: false,
    };
    let halt = halted(stopped.clone());
    tokio::spawn(async move {
        tokio::pin!(halt);
        let (mut total, mut measured) = (0_usize, 0_usize);
        loop {
            let next = if total - measured >= CONFIRM_BYTES {
                measured = total;
                Some(Outgoing::Measure(total))
            } else {
                tokio::select! {
                    next = outgoing_receiver.recv() => next,
                    () = &mut halt => return,
                }
            };
            let Some(next) = next else {
                break;
            };
            let (counted, closing) = match &next {
                Outgoing::Text(_, bytes) => (*bytes, false),
                Outgoing::Binary(bytes) => (bytes.len(), false),
                Outgoing::Ping | Outgoing::Measure(_) => (0, false),
                Outgoing::Close(..) => (0, true),
            };
            // Stopping interrupts a write a slow socket holds up, so a
            // terminated link drops its outbox.
            let sent = tokio::select! {
                sent = sink.send(M::outgoing(next)) => sent,
                () = &mut halt => return,
            };
            written.fetch_sub(counted, Ordering::Relaxed);
            total += counted;
            unconfirmed.send_modify(|bytes| *bytes += counted);
            if sent.is_err() || closing {
                break;
            }
        }
        tokio::select! {
            _ = sink.close() => {}
            () = &mut halt => {}
        }
    });
    let mut reader_stopped = stopped;
    tokio::spawn(async move {
        let mut read_there = 0_usize;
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
                Read::Text(text) => match reader.read(text) {
                    Some(incoming) => incoming,
                    None => continue,
                },
                Read::Binary(bytes) => match reader.binary(bytes) {
                    Some(incoming) => incoming,
                    None => continue,
                },
                Read::Pong(payload) => {
                    if let Some(total) = read_payload(&payload)
                        && let Some(newly) = total.checked_sub(read_there)
                    {
                        read_there = total;
                        confirmed.send_modify(|bytes| *bytes = bytes.saturating_sub(newly));
                    }
                    Incoming::Pong
                }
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
        in_flight,
        stop,
        pending,
    }
}
