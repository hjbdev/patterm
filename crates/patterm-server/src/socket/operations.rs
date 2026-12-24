use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use axum::http::StatusCode;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;

use super::{ClientId, Sockets};
use crate::app::App;
use crate::error::{AppError, AppResult};

/// How a request runs beside the others from the same client. Each process has
/// its own ordered lane, so one that's slow to answer doesn't hold up the rest.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lane {
    /// One at a time for each process, in the order they arrived.
    Ordered,
    /// Ordered, but an [`Lane::Interrupt`] for the same process may run while
    /// it does: Stop must be able to end the turn that Send started.
    Interruptible,
    /// Runs at once when the request in flight is an
    /// [`Lane::Interruptible`] one for the same process and nothing waits
    /// behind it; otherwise ordered. That request's lane waits for it, so a
    /// late interrupt never reaches a later request.
    Interrupt,
    /// Beside the ordered lane, up to four at a time per client, such as a
    /// subscription that reads a snapshot; past four, ordered.
    Concurrent,
    /// Runs on receipt, beside the ordered queue. For presence and other
    /// in-memory work that can finish before reading the next frame.
    Unordered,
}

/// Who may call an operation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    /// Any signed-in client.
    Any,
    /// Only the client controlling the process named by the request's
    /// `process_id`. Every write to a terminal or agent session uses this.
    Controller,
}

/// The client a request came from.
#[derive(Clone)]
pub struct Caller {
    pub app: App,
    pub client: ClientId,
    pub sockets: Sockets,
    /// It came over a paired host's link, not from a browser here. The IDs
    /// in its text may have been written for the other host.
    pub relayed: bool,
    /// Dropped as soon as the membership change commits. Paired calls keep
    /// the guard until acknowledgement, including older-host fallback.
    pub(crate) membership: Option<tokio::sync::watch::Sender<()>>,
}

type Reply = Pin<Box<dyn Future<Output = AppResult<Value>> + Send>>;
type Handler = Arc<dyn Fn(Caller, Value) -> Reply + Send + Sync>;

#[derive(Clone)]
pub(super) struct Operation {
    pub(super) lane: Lane,
    pub(super) access: Access,
    pub(super) handler: Handler,
}

/// The socket's operations, by channel name.
#[derive(Clone, Default)]
pub struct Operations(HashMap<&'static str, Operation>);

impl Operations {
    /// Registers `handler` for `channel`. Its arguments are read from the
    /// request's `args`; ones that don't fit are refused with a 422-style
    /// error before it runs.
    pub fn add<A, R, F, Fut>(
        &mut self,
        channel: &'static str,
        lane: Lane,
        access: Access,
        handler: F,
    ) -> &mut Self
    where
        A: DeserializeOwned + Send + 'static,
        R: Serialize + 'static,
        F: Fn(Caller, A) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = AppResult<R>> + Send + 'static,
    {
        let handler = Arc::new(handler);
        let erased: Handler = Arc::new(move |caller, args| {
            let handler = Arc::clone(&handler);
            Box::pin(async move {
                let args = serde_json::from_value(args).map_err(|error| {
                    AppError::http(StatusCode::UNPROCESSABLE_ENTITY, error.to_string())
                })?;
                Ok(serde_json::to_value(handler(caller, args).await?)?)
            })
        });
        self.0.insert(
            channel,
            Operation {
                lane,
                access,
                handler: erased,
            },
        );
        self
    }

    pub(super) fn get(&self, channel: &str) -> Option<&Operation> {
        self.0.get(channel)
    }
}
