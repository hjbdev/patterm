//! When a notification goes beyond the app, ported from
//! `NotificationDelivery`: a raised notice meant for every channel is
//! pushed to the owner's devices while no client is in view.
//!
//! Normal and low urgency wait five seconds first, so a request answered
//! straight away never reaches a phone; high urgency goes at once. Then it
//! must still be unread, unresolved, not held by a snooze and still meant
//! for every channel, as a repeat may have changed that meanwhile.
//!
//! Desktop notifications are the client's: each client shows its own after
//! the same delay. A bot's notice reads like a text from the bot in
//! TypeScript (its name and face, one thread per bot); that waits for bots
//! (M7), and until then it pushes as any notice does.

use std::time::Duration;

use laravel::container::Inject;
use laravel::event::Event;
use patterm_protocol::notifications::{
    NotificationChange, NotificationDelivery, NotificationSource, NotificationUrgency,
};

use super::Push;
use super::presence::Presence;
use crate::notifications::{NotificationsChanged, TEST_TITLE};
use crate::socket::Sockets;

pub async fn notification_raised(event: Event<NotificationsChanged>) {
    let NotificationChange::Raised { notification } = &event.change else {
        return;
    };
    if notification.delivery != NotificationDelivery::All {
        return;
    }
    let id = notification.id.clone();
    let delivery_test =
        notification.source == NotificationSource::System && notification.title == TEST_TITLE;
    let delay = if notification.urgency == NotificationUrgency::High && !delivery_test {
        Duration::ZERO
    } else {
        Duration::from_secs(5)
    };
    laravel::task::spawn(async move {
        tokio::time::sleep(delay).await;
        if let Err(error) = deliver(&id).await {
            tracing::warn!(notification = %id, %error, "a push failed");
        }
    });
}

async fn deliver(id: &str) -> laravel::Result<()> {
    let Some(notification) = crate::notifications::get(id).await? else {
        return Ok(());
    };
    if notification.resolved_at.is_some()
        || notification.read_at.is_some()
        || notification.held
        || notification.delivery != NotificationDelivery::All
    {
        return Ok(());
    }
    let presence: Inject<Presence> = laravel::resolve().await?;
    let sockets: Inject<Sockets> = laravel::resolve().await?;
    if presence.present(&sockets) {
        return Ok(());
    }
    laravel::resolve::<Push>()
        .await?
        .deliver(&notification)
        .await
}
