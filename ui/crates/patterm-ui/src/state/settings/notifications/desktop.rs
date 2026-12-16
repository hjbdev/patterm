//! Native Linux desktop notifications, scheduled by the app after the same delay
//! as the server's Web Push delivery: high urgency at once, everything else
//! (including the Settings test notice) after five seconds. A notice is dropped
//! when the window is focused at delivery time, and pending notices are cleared
//! on disconnect, sign-in and host changes.
//!
//! Only what the notification shows leaves the process: title, body and
//! urgency. It is sent over the session D-Bus `org.freedesktop.Notifications`
//! service. Nothing is logged or passed on a command line.

use patterm_protocol::notifications::{
    NotificationAudience, NotificationDelivery, NotificationRecord, NotificationSource,
    NotificationUrgency,
};

/// The server's title for `POST /api/notifications/test`; it waits five seconds
/// even at high urgency so the owner can switch away.
const TEST_TITLE: &str = "Test notification";
const DELAY_SECONDS: f64 = 5.0;

/// What a native notification shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NativeNotification {
    pub id: String,
    pub title: String,
    pub body: String,
    pub urgency: NotificationUrgency,
}

#[derive(Clone, Debug)]
struct Pending {
    due_at: f64,
    note: NativeNotification,
}

/// Pending native notifications, driven by the runtime's poll clock.
#[derive(Default)]
pub struct DesktopDelivery {
    clock: f64,
    pending: Vec<Pending>,
}

impl DesktopDelivery {
    pub fn clock(&self) -> f64 {
        self.clock
    }

    pub fn clear(&mut self) {
        self.pending.clear();
    }

    /// Adds a raised notification when its record is meant for the desktop and
    /// not held, read or handled. A repeated ID replaces its earlier timer.
    pub fn schedule(&mut self, record: &NotificationRecord, now: f64) {
        if !deliverable(record) {
            return;
        }
        self.pending.retain(|pending| pending.note.id != record.id);
        let delay = if record.urgency == NotificationUrgency::High
            && !(record.source == NotificationSource::System && record.title == TEST_TITLE)
        {
            0.0
        } else {
            DELAY_SECONDS
        };
        let title = match record.host.as_deref().filter(|host| !host.is_empty()) {
            Some(host) => format!("{} on {host}", record.title),
            None => record.title.clone(),
        };
        self.pending.push(Pending {
            due_at: now + delay,
            note: NativeNotification {
                id: record.id.clone(),
                title,
                body: record.body.clone(),
                urgency: record.urgency,
            },
        });
    }

    pub fn cancel(&mut self, ids: &[String]) {
        if ids.is_empty() {
            return;
        }
        self.pending
            .retain(|pending| !ids.iter().any(|id| id == &pending.note.id));
    }

    pub fn advance_clock(&mut self, now: f64) {
        self.clock = now;
    }

    /// Removes and returns notices due at `now`. A focused window swallows its
    /// due notices instead of showing them later.
    pub fn take_due(&mut self, now: f64, focused: bool) -> Vec<NativeNotification> {
        self.clock = now;
        let mut due = Vec::new();
        let mut rest = Vec::with_capacity(self.pending.len());
        for pending in self.pending.drain(..) {
            if pending.due_at <= now {
                if !focused {
                    due.push(pending.note);
                }
            } else {
                rest.push(pending);
            }
        }
        self.pending = rest;
        due
    }

    pub fn next_deadline(&self) -> Option<f64> {
        self.pending
            .iter()
            .map(|pending| pending.due_at)
            .min_by(|left, right| left.total_cmp(right))
    }
}

/// Only notices meant for every channel and the owner become desktop notices.
pub fn deliverable(record: &NotificationRecord) -> bool {
    record.delivery == NotificationDelivery::All
        && record.audience == NotificationAudience::User
        && !record.held
        && record.read_at.is_none()
        && record.resolved_at.is_none()
}

/// Whether this build's desktop app shows native notifications itself.
pub(crate) fn supported() -> bool {
    cfg!(all(target_os = "linux", not(target_arch = "wasm32")))
}

/// Hands one due notice to the background D-Bus sender. Tests never call the
/// real sender: `take_due` is verified directly, and `deliver` is a no-op there.
pub fn deliver(note: NativeNotification) {
    #[cfg(all(target_os = "linux", not(target_arch = "wasm32"), not(test)))]
    native::send(note);
    #[cfg(not(all(target_os = "linux", not(target_arch = "wasm32"), not(test))))]
    {
        let _ = note;
    }
}

#[cfg(all(target_os = "linux", not(target_arch = "wasm32"), not(test)))]
mod native {
    use std::collections::HashMap;
    use std::sync::mpsc::{self, SyncSender};
    use std::sync::OnceLock;

    use patterm_protocol::notifications::NotificationUrgency;

    use super::NativeNotification;

    fn sender() -> &'static SyncSender<NativeNotification> {
        static SENDER: OnceLock<SyncSender<NativeNotification>> = OnceLock::new();
        SENDER.get_or_init(|| {
            let (sender, receiver) = mpsc::sync_channel(32);
            let _ = std::thread::Builder::new()
                .name("patterm-notifications".into())
                .spawn(move || {
                    let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()
                    else {
                        return;
                    };
                    let mut connection = None;
                    while let Ok(note) = receiver.recv() {
                        // A stalled notification service must not stall the UI or
                        // retain an unbounded queue of private notification text.
                        let sent = runtime.block_on(async {
                            tokio::time::timeout(std::time::Duration::from_secs(5),
                                show(&mut connection, &note)).await
                        });
                        if !matches!(sent, Ok(Ok(()))) {
                            eprintln!("patterm-ui: desktop notification failed");
                            connection = None;
                        }
                    }
                });
            sender
        })
    }

    pub(super) fn send(note: NativeNotification) {
        let _ = sender().try_send(note);
    }

    fn urgency(urgency: NotificationUrgency) -> u8 {
        match urgency {
            NotificationUrgency::Low => 0,
            NotificationUrgency::Normal => 1,
            NotificationUrgency::High => 2,
        }
    }

    async fn show(
        connection: &mut Option<zbus::Connection>,
        note: &NativeNotification,
    ) -> Result<(), String> {
        if connection.is_none() {
            *connection = Some(
                zbus::Connection::session()
                    .await
                    .map_err(|error| error.to_string())?,
            );
        }
        let mut hints: HashMap<&str, zbus::zvariant::Value<'_>> = HashMap::new();
        hints.insert("urgency", zbus::zvariant::Value::U8(urgency(note.urgency)));
        hints.insert(
            "desktop-entry",
            zbus::zvariant::Value::Str("patterm".into()),
        );
        if note.urgency == NotificationUrgency::Low {
            hints.insert("suppress-sound", zbus::zvariant::Value::Bool(true));
        }
        // Notification daemons may interpret body markup, including image tags.
        let body = note.body.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
        let result = {
            let connection = connection.as_ref().ok_or("no session bus connection")?;
            connection
                .call_method(
                    Some("org.freedesktop.Notifications"),
                    "/org/freedesktop/Notifications",
                    Some("org.freedesktop.Notifications"),
                    "Notify",
                    &(
                        "Patterm",
                        0u32,
                        "",
                        note.title.as_str(),
                        body.as_str(),
                        Vec::<&str>::new(),
                        hints,
                        -1i32,
                    ),
                )
                .await
        };
        if let Err(error) = result {
            *connection = None;
            return Err(error.to_string());
        }
        Ok(())
    }
}
