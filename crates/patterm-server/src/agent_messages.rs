//! Typing a notice into another agent's conversation, such as a child's
//! `notify_user` or `request_close` reaching its parent, or the user's reason
//! for keeping an agent open.
//!
//! [`AgentMessages::live`] types into Integrated agents through the prompt
//! ledger and into terminals through their host. [`AgentMessages::default`]
//! refuses every message, for servers without agents.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use axum::http::StatusCode;

use crate::app::App;
use crate::error::{AppError, AppResult};

#[derive(Debug, thiserror::Error)]
pub enum DeliveryError {
    /// No service can type into agent conversations yet.
    #[error("Agent messages are unavailable")]
    Unavailable,
    /// The agent can't take the message, such as when it has stopped.
    #[error("{0}")]
    Refused(String),
    #[error("{0}")]
    Failed(AppError),
}

impl From<AppError> for DeliveryError {
    fn from(error: AppError) -> Self {
        Self::Failed(error)
    }
}

impl DeliveryError {
    /// The error a caller sees. Agents and clients show only 4xx messages,
    /// so an unavailable service is a 422 that says so; a fault stays a
    /// server error.
    pub fn into_http(self) -> AppError {
        match self {
            Self::Unavailable | Self::Refused(_) => {
                AppError::http(StatusCode::UNPROCESSABLE_ENTITY, self.to_string())
            }
            Self::Failed(error) => error,
        }
    }
}

pub type Delivery<'a> = Pin<Box<dyn Future<Output = Result<Typed, DeliveryError>> + Send + 'a>>;

/// Something that types a notice into an agent's conversation and submits
/// it, as the user would.
pub trait Deliver: Send + Sync {
    /// Delivers `text` to `process_id`'s agent. `from_process_id` is the
    /// process the notice is about, so a held delivery (a bot in Focus mode)
    /// can say who sent it.
    fn deliver<'a>(
        &'a self,
        app: &'a App,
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
        app: &App,
        process_id: &str,
        text: &str,
        from_process_id: &str,
    ) -> Result<Typed, DeliveryError> {
        self.inner
            .deliver(app, process_id, text, from_process_id)
            .await
    }
}

impl Default for AgentMessages {
    fn default() -> Self {
        Self::new(Unavailable)
    }
}

impl AgentMessages {
    /// Delivers into running agents and terminals.
    pub fn live() -> Self {
        Self::new(Live)
    }
}

/// Refuses every message.
struct Unavailable;

impl Deliver for Unavailable {
    fn deliver<'a>(&'a self, _: &'a App, _: &'a str, _: &'a str, _: &'a str) -> Delivery<'a> {
        Box::pin(async { Err(DeliveryError::Unavailable) })
    }
}

/// Types into agents and terminals, as the TypeScript `messageProcess` did:
/// an agent takes it as a prompt that answers nothing of the user's. A notice
/// to a bot in Focus mode is held in its inbox before any native prompt.
struct Live;

impl Deliver for Live {
    fn deliver<'a>(
        &'a self,
        app: &'a App,
        process_id: &'a str,
        text: &'a str,
        from_process_id: &'a str,
    ) -> Delivery<'a> {
        Box::pin(async move {
            match crate::bots::relay::Relay::deliver_notice(
                app,
                process_id,
                text,
                from_process_id,
            )
            .await
            {
                Ok(typed) => Ok(typed),
                Err(error) if error.status_code().is_client_error() => {
                    Err(DeliveryError::Refused(error.to_string()))
                }
                Err(error) => Err(DeliveryError::Failed(error)),
            }
        })
    }
}

/// What became of text typed into a process.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Typed {
    /// Sent, or dropped by the agent's own prompt guard.
    Sent,
    /// Held behind a turn that takes no input; it is sent when that ends.
    Queued(String),
    /// The agent may or may not have received it. Never resend it blindly.
    Uncertain,
    /// Its source project was revoked or the bot no longer accepts it.
    Dropped,
}

/// Types `text` into a running process and submits it: an Integrated agent
/// takes it as a prompt, anything else as terminal input. A stopped
/// process is refused.
pub async fn type_into(
    app: &App,
    process_id: &str,
    text: &str,
    preserve_attention: bool,
) -> AppResult<Typed> {
    use patterm_protocol::agents::DeliveryOutcome;

    #[derive(sqlx::FromRow)]
    struct Target {
        id: String,
        kind: String,
        status: String,
        session: i64,
    }
    let target = sqlx::query_as::<_, Target>(
        "select processes.id, processes.kind, processes.status,
            exists(select 1 from sessions where sessions.process_id = processes.id) as session
         from processes where processes.id = ? or processes.pty_process_id = ?
         order by processes.status = 'running' desc limit 1",
    )
    .bind(process_id)
    .bind(process_id)
    .fetch_optional(app.db.read())
    .await?
    .ok_or_else(|| {
        AppError::http(
            StatusCode::UNPROCESSABLE_ENTITY,
            format!("unknown process: {process_id}"),
        )
    })?;
    if target.status != "running" {
        return Err(AppError::http(
            StatusCode::UNPROCESSABLE_ENTITY,
            format!("process {} is not running", target.id),
        ));
    }
    if target.kind == "agent" || target.session != 0 {
        let sent = app
            .agents
            .input(app, &target.id, text, preserve_attention)
            .await?;
        return Ok(match sent.delivery {
            DeliveryOutcome::Uncertain => Typed::Uncertain,
            DeliveryOutcome::Held => match sent.error {
                Some(detail) => Typed::Queued(detail),
                None => Typed::Sent,
            },
            DeliveryOutcome::Accepted => Typed::Sent,
            DeliveryOutcome::Dropped => Typed::Dropped,
        });
    }
    crate::processes::send_input(app, &target.id, "text", text, true).await?;
    Ok(Typed::Sent)
}
