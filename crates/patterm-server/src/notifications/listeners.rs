//! What the secrets, browser and update services' events produce, as the
//! TypeScript `App` wired them: the owner's notifications and the text
//! typed into agents.

use laravel::container::Inject;
use laravel::event::Event;
use patterm_protocol::notifications::{NotificationKind, NotificationSource, NotificationUrgency};

use super::{Dedupe, Raise, Selection};
use crate::agent_messages::{AgentMessages, type_into};
use crate::events::{
    BrowserAgentMessage, BrowserHelpRequested, BrowserHelpSettled, SecretAgentMessage,
    SecretRequested, SecretSettled, UpdateAvailable,
};

/// "Needs a secret", one per request.
pub async fn secret_requested(event: Event<SecretRequested>, messages: Inject<AgentMessages>) {
    let body = format!("{}: {}", event.secret.name, event.secret.purpose);
    let raised = super::raise(
        &messages,
        Raise {
            process_id: Some(&event.process_id),
            urgency: Some(NotificationUrgency::High),
            title: Some("Needs a secret"),
            body: Some(&body),
            dedupe: Dedupe::Key(format!("secret:{}", event.secret.id)),
            ..Raise::new(NotificationSource::Mcp, NotificationKind::Attention)
        },
    )
    .await;
    if let Err(error) = raised {
        tracing::warn!(process = %event.process_id, %error, "a secret request's notification failed");
    }
}

pub async fn secret_settled(event: Event<SecretSettled>) {
    let key = format!("secret:{}", event.secret_id);
    settle(&event.process_id, &key).await;
}

/// `[secrets] ` text answers the agent like any prompt from Patterm.
pub async fn secret_agent_message(event: Event<SecretAgentMessage>) {
    message(&event.process_id, &event.text, false).await;
}

/// "Needs you in its browser", one per agent.
pub async fn browser_help_requested(
    event: Event<BrowserHelpRequested>,
    messages: Inject<AgentMessages>,
) {
    let raised = super::raise(
        &messages,
        Raise {
            process_id: Some(&event.process_id),
            urgency: Some(NotificationUrgency::High),
            title: Some("Needs you in its browser"),
            body: Some(&event.reason),
            dedupe: Dedupe::Key("browser-help".to_owned()),
            ..Raise::new(NotificationSource::Mcp, NotificationKind::Attention)
        },
    )
    .await;
    if let Err(error) = raised {
        tracing::warn!(process = %event.process_id, %error, "a browser help notification failed");
    }
}

pub async fn browser_help_settled(event: Event<BrowserHelpSettled>) {
    settle(&event.process_id, "browser-help").await;
}

/// Answering the browser request leaves the agent's other requests open.
pub async fn browser_agent_message(event: Event<BrowserAgentMessage>) {
    message(&event.process_id, &event.text, true).await;
}

/// A newer Patterm release, announced once per version.
pub async fn update_available(event: Event<UpdateAvailable>, messages: Inject<AgentMessages>) {
    let title = format!("Patterm {} is available", event.version);
    let body = if event.can_apply {
        "Restart to update from Settings › About."
    } else {
        "See Settings › About for the release."
    };
    let raised = super::raise(
        &messages,
        Raise {
            urgency: Some(NotificationUrgency::Normal),
            title: Some(&title),
            body: Some(body),
            dedupe: Dedupe::Key(format!(
                "{}{}",
                super::text::UPDATE_NOTICE_KEY,
                event.version
            )),
            ..Raise::new(NotificationSource::System, NotificationKind::Message)
        },
    )
    .await;
    if let Err(error) = raised {
        tracing::warn!(version = %event.version, %error, "the update notification failed");
    }
}

async fn settle(process_id: &str, dedupe_key: &str) {
    let resolved = super::resolve(Selection {
        ids: &[],
        process_id: Some(process_id),
        session_id: None,
        all: false,
        kinds: &[],
        dedupe_key: Some(dedupe_key),
    })
    .await;
    if let Err(error) = resolved {
        tracing::warn!(process = %process_id, %error, dedupe_key, "a notification could not be resolved");
    }
}

async fn message(process_id: &str, text: &str, preserve_attention: bool) {
    if let Err(error) = type_into(process_id, text, preserve_attention).await {
        tracing::warn!(process = %process_id, %error, "a message for an agent was not delivered");
    }
}
