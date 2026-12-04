//! One shape for both ends of a peer link: the WebSocket another host opened
//! (axum) and the one this host dialled (tungstenite). Each is split into a
//! reader and a writer task, so the link itself only sees [`Incoming`] and
//! queues [`Outgoing`].

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use futures_util::{Sink, SinkExt as _, Stream, StreamExt as _};
use tokio::sync::{mpsc, watch};

/// Frames past this are refused by both ends.
pub const MAX_FRAME_BYTES: usize = 16 * 1024 * 1024;

/// What arrives on a link.
pub enum Incoming {
    Text(String),
    Binary,
    Pong,
    /// The other host closed, with its code and reason, or the socket ended.
    Closed(Option<(u16, String)>),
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
    fn incoming(self) -> Option<Incoming>;
    fn outgoing(outgoing: Outgoing) -> Self;
}

impl Frames for axum::extract::ws::Message {
    fn incoming(self) -> Option<Incoming> {
        use axum::extract::ws::Message;
        match self {
            Message::Text(text) => Some(Incoming::Text(text.as_str().to_owned())),
            Message::Binary(_) => Some(Incoming::Binary),
            Message::Pong(_) => Some(Incoming::Pong),
            Message::Ping(_) => None,
            Message::Close(frame) => Some(Incoming::Closed(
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
    fn incoming(self) -> Option<Incoming> {
        use tokio_tungstenite::tungstenite::Message;
        match self {
            Message::Text(text) => Some(Incoming::Text(text.as_str().to_owned())),
            Message::Binary(_) => Some(Incoming::Binary),
            Message::Pong(_) => Some(Incoming::Pong),
            Message::Ping(_) | Message::Frame(_) => None,
            Message::Close(frame) => {
                Some(Incoming::Closed(frame.map(|frame| {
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

/// Splits `socket` into its reader and writer tasks.
pub fn split<S, M, E>(socket: S) -> Transport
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
            let sent = sink.send(M::outgoing(next)).await;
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
            let incoming = match next {
                Some(Ok(message)) => match message.incoming() {
                    Some(incoming) => incoming,
                    None => continue,
                },
                Some(Err(_)) | None => Incoming::Closed(None),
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
