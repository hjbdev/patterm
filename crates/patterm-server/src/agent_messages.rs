//! Typing a notice into another agent's conversation, such as a child's
//! `notify_user` or `request_close` reaching its parent, or the user's reason
//! for keeping an agent open.
//!
//! Delivery needs the Integrated session service. Until it is registered,
//! [`AgentMessages::default`] refuses every message, so callers report the
//! failure rather than claim a delivery that never happened.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use axum::http::StatusCode;

#[derive(Debug, thiserror::Error)]
pub enum DeliveryError {
    /// No service can type into agent conversations yet.
    #[error("Agent messages are unavailable")]
    Unavailable,
    /// The agent can't take the message, such as when it has stopped.
    #[error("{0}")]
    Refused(String),
    #[error("{0}")]
    Failed(laravel::Error),
}

impl From<laravel::Error> for DeliveryError {
    fn from(error: laravel::Error) -> Self {
        Self::Failed(error)
    }
}

impl DeliveryError {
    /// The error a caller sees. Agents and clients show only 4xx messages,
    /// so an unavailable service is a 422 that says so; a fault stays a
    /// server error.
    pub fn into_http(self) -> laravel::Error {
        match self {
            Self::Unavailable | Self::Refused(_) => {
                laravel::abort_with(StatusCode::UNPROCESSABLE_ENTITY, self.to_string())
            }
            Self::Failed(error) => error,
        }
    }
}

pub type Delivery<'a> = Pin<Box<dyn Future<Output = Result<(), DeliveryError>> + Send + 'a>>;

/// Something that types a notice into an agent's conversation and submits
/// it, as the user would.
pub trait Deliver: Send + Sync {
    /// Delivers `text` to `process_id`'s agent. `from_process_id` is the
    /// process the notice is about, so a held delivery (a bot in Focus mode)
    /// can say who sent it.
    fn deliver<'a>(
        &'a self,
        process_id: &'a str,
        text: &'a str,
        from_process_id: &'a str,
    ) -> Delivery<'a>;
}

/// The container's agent message service.
#[derive(Clone)]
pub struct AgentMessages {
    inner: Arc<dyn Deliver>,
}

impl AgentMessages {
    pub fn new(deliver: impl Deliver + 'static) -> Self {
        Self {
            inner: Arc::new(deliver),
        }
    }

    pub async fn deliver(
        &self,
        process_id: &str,
        text: &str,
        from_process_id: &str,
    ) -> Result<(), DeliveryError> {
        self.inner.deliver(process_id, text, from_process_id).await
    }
}

impl Default for AgentMessages {
    fn default() -> Self {
        Self::new(Unavailable)
    }
}

/// Refuses every message until the Integrated session service replaces it.
struct Unavailable;

impl Deliver for Unavailable {
    fn deliver<'a>(&'a self, _: &'a str, _: &'a str, _: &'a str) -> Delivery<'a> {
        Box::pin(async { Err(DeliveryError::Unavailable) })
    }
}
