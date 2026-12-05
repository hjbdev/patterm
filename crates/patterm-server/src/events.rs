//! Domain events and explicit listener dispatch.

use std::any::Any;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};

use patterm_protocol::changes::ChangeTopic;

use crate::app::App;
use crate::cross_host::PeerMessageBounced;
use crate::notifications::NotificationsChanged;
use crate::pairing::PeerRefused;

/// Data that clients show changed.
#[derive(Clone, Debug)]
pub struct DataChanged {
    pub topics: Vec<ChangeTopic>,
}

/// An Integrated agent's activity changed, such as from working to waiting
/// on a permission. `snapshot` says a snapshot read set it rather than a
/// streamed status. `preserve_attention` says a prompt from someone other
/// than the user or the agent's parent started the turn, so the agent's
/// open notices stay open.
#[derive(Clone, Debug)]
pub struct ActivityChanged {
    pub process_id: String,
    pub previous: String,
    pub activity: String,
    pub snapshot: bool,
    pub preserve_attention: bool,
}

/// What an Integrated agent waits on the user for, read from a snapshot:
/// its pending permissions, questions and forms.
#[derive(Clone, Debug)]
pub struct PendingChanged {
    pub process_id: String,
    pub permissions: Vec<patterm_protocol::conversation::Permission>,
    pub questions: Vec<patterm_protocol::conversation::QuestionRequest>,
    pub forms: Vec<patterm_protocol::conversation::FormRequest>,
}

/// An agent asked for a secret, or asked again while it still waits.
/// `notifications::listeners` raises the owner's "Needs a secret"
/// notification from it, as the TypeScript server did: source `mcp`, kind
/// `attention`, urgency `high`, title "Needs a secret", body `<name>:
/// <purpose>`, dedupe key `secret:<id>`.
#[derive(Clone, Debug)]
pub struct SecretRequested {
    pub process_id: String,
    pub secret: patterm_protocol::secrets::SessionSecret,
}

/// A request was answered or declined, or a secret removed.
/// `notifications::listeners` resolves the notification with dedupe key
/// `secret:<secret_id>` for `process_id`.
#[derive(Clone, Debug)]
pub struct SecretSettled {
    pub process_id: String,
    pub secret_id: String,
}

/// Text for an agent, starting `[secrets] `. `notifications::listeners`
/// sends it as the agent's input, submitted, as the TypeScript server's
/// `sendAgentInput` did. It names secrets but never holds a value.
#[derive(Clone, Debug)]
pub struct SecretAgentMessage {
    pub process_id: String,
    pub text: String,
}

/// An agent asked the owner to take over its browser.
/// `notifications::listeners` raises the notification from it, as the
/// TypeScript server did: source `mcp`, kind `attention`, urgency `high`,
/// title "Needs you in its browser", body the reason, dedupe key `browser-
/// help`.
#[derive(Clone, Debug)]
pub struct BrowserHelpRequested {
    pub process_id: String,
    pub reason: String,
}

/// The owner finished or declined, or the browser stopped.
/// `notifications::listeners` resolves the notification with dedupe key
/// `browser-help` for `process_id`.
#[derive(Clone, Debug)]
pub struct BrowserHelpSettled {
    pub process_id: String,
}

/// Text for an agent, starting `[browser] `. `notifications::listeners`
/// sends it as the agent's input, submitted, leaving its other requests
/// open, as the TypeScript server's `sendAgentInput` with
/// `preserve_attention` did.
#[derive(Clone, Debug)]
pub struct BrowserAgentMessage {
    pub process_id: String,
    pub text: String,
}

/// A newer Patterm release was found, once per version. It raises the
/// owner's "Patterm <version> is available" notice, as the TypeScript
/// server's `updateAvailable` did.
#[derive(Clone, Debug)]
pub struct UpdateAvailable {
    pub version: String,
    /// Whether this install can apply it from Settings › About.
    pub can_apply: bool,
}

type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Per-application event bus holding an optional test spy.
#[derive(Clone, Default)]
pub struct Events {
    spy: Arc<Mutex<Option<Arc<EventSpy>>>>,
}

struct EventSpy {
    recorded: Mutex<Vec<Box<dyn Any + Send + Sync>>>,
}

/// Drop guard that records dispatched events on one `Events` bus while active.
pub struct EventFakeGuard {
    slot: Arc<Mutex<Option<Arc<EventSpy>>>>,
    spy: Arc<EventSpy>,
}

impl EventFakeGuard {
    pub fn dispatched<E: Clone + 'static>(&self) -> Vec<E> {
        let recorded = self
            .spy
            .recorded
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        recorded
            .iter()
            .filter_map(|item| item.downcast_ref::<E>().cloned())
            .collect()
    }

    pub fn assert_dispatched_times<E: Clone + 'static>(&self, expected: usize) {
        let count = self.dispatched::<E>().len();
        assert_eq!(
            count,
            expected,
            "expected {expected} {} events, saw {count}",
            std::any::type_name::<E>()
        );
    }
}

impl Drop for EventFakeGuard {
    fn drop(&mut self) {
        let mut slot = self.slot.lock().unwrap_or_else(PoisonError::into_inner);
        if slot.as_ref().is_some_and(|active| Arc::ptr_eq(active, &self.spy)) {
            *slot = None;
        }
    }
}

impl Events {
    /// Intercepts subsequent [`dispatch`] calls on this `App` until the guard drops.
    pub fn fake(&self) -> EventFakeGuard {
        let spy = Arc::new(EventSpy {
            recorded: Mutex::new(Vec::new()),
        });
        let mut slot = self.spy.lock().unwrap_or_else(PoisonError::into_inner);
        *slot = Some(Arc::clone(&spy));
        EventFakeGuard {
            slot: Arc::clone(&self.spy),
            spy,
        }
    }

    /// Records `event` when a test fake is attached, returning whether one was active.
    pub fn record_if_faked<E: Clone + Send + Sync + 'static>(&self, event: &E) -> bool {
        let spy = self
            .spy
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let Some(spy) = spy else {
            return false;
        };
        spy.recorded
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(Box::new(event.clone()));
        true
    }
}

/// Trait implemented by each domain event so listeners run in deterministic order.
pub trait Dispatchable: Clone + Send + Sync + 'static {
    fn run_listeners<'a>(app: &'a App, event: &'a Self) -> BoxFuture<'a, ()>;
}

/// Dispatches an event to the app's compiled listeners, or records it if a test
/// fake is active on `app.events`.
pub async fn dispatch<E: Dispatchable>(app: &App, event: E) {
    if app.events.record_if_faked(&event) {
        return;
    }
    E::run_listeners(app, &event).await;
}

impl Dispatchable for DataChanged {
    fn run_listeners<'a>(app: &'a App, event: &'a Self) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            crate::http::send_data_changes(app, event).await;
            crate::workbench::invalidate_on_change(app, event).await;
            crate::secrets::reap_on_change(app, event).await;
            crate::browser::reap_on_change(app, event).await;
            crate::relay::workbench::announce_topics(app, event).await;
        })
    }
}

impl Dispatchable for NotificationsChanged {
    fn run_listeners<'a>(app: &'a App, event: &'a Self) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            crate::notifications::notifications_changed(app, event).await;
            crate::relay::notifications::forward(app, event).await;
            crate::push::delivery::notification_raised(app, event).await;
            crate::bots::relay::notification_changed(app, event).await;
        })
    }
}

impl Dispatchable for PeerMessageBounced {
    fn run_listeners<'a>(app: &'a App, event: &'a Self) -> BoxFuture<'a, ()> {
        Box::pin(crate::notifications::peer_message_bounced(app, event))
    }
}

impl Dispatchable for PeerRefused {
    fn run_listeners<'a>(app: &'a App, event: &'a Self) -> BoxFuture<'a, ()> {
        Box::pin(crate::notifications::peer_refused(app, event))
    }
}

impl Dispatchable for ActivityChanged {
    fn run_listeners<'a>(app: &'a App, event: &'a Self) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            crate::notifications::activity::activity_changed(app, event).await;
            crate::auto_summaries::service::activity_changed(app, event).await;
            // After the notifications, which read a compaction's notice.
            crate::agents::compaction::activity_changed(app, event).await;
            crate::history::checkpoints::activity_changed(app, event).await;
        })
    }
}

impl Dispatchable for PendingChanged {
    fn run_listeners<'a>(app: &'a App, event: &'a Self) -> BoxFuture<'a, ()> {
        Box::pin(crate::agents::requests::pending_changed(app, event))
    }
}

impl Dispatchable for SecretRequested {
    fn run_listeners<'a>(app: &'a App, event: &'a Self) -> BoxFuture<'a, ()> {
        Box::pin(crate::notifications::listeners::secret_requested(
            app, event,
        ))
    }
}

impl Dispatchable for SecretSettled {
    fn run_listeners<'a>(app: &'a App, event: &'a Self) -> BoxFuture<'a, ()> {
        Box::pin(crate::notifications::listeners::secret_settled(app, event))
    }
}

impl Dispatchable for SecretAgentMessage {
    fn run_listeners<'a>(app: &'a App, event: &'a Self) -> BoxFuture<'a, ()> {
        Box::pin(crate::notifications::listeners::secret_agent_message(
            app, event,
        ))
    }
}

impl Dispatchable for BrowserHelpRequested {
    fn run_listeners<'a>(app: &'a App, event: &'a Self) -> BoxFuture<'a, ()> {
        Box::pin(crate::notifications::listeners::browser_help_requested(
            app, event,
        ))
    }
}

impl Dispatchable for BrowserHelpSettled {
    fn run_listeners<'a>(app: &'a App, event: &'a Self) -> BoxFuture<'a, ()> {
        Box::pin(crate::notifications::listeners::browser_help_settled(
            app, event,
        ))
    }
}

impl Dispatchable for BrowserAgentMessage {
    fn run_listeners<'a>(app: &'a App, event: &'a Self) -> BoxFuture<'a, ()> {
        Box::pin(crate::notifications::listeners::browser_agent_message(
            app, event,
        ))
    }
}

impl Dispatchable for UpdateAvailable {
    fn run_listeners<'a>(app: &'a App, event: &'a Self) -> BoxFuture<'a, ()> {
        Box::pin(crate::notifications::listeners::update_available(
            app, event,
        ))
    }
}
