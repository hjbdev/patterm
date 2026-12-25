//! Native desktop notifications and the unread badge on Linux, macOS and Windows.
//!
//! Notices are scheduled by the app after the same delay as the server's Web Push
//! delivery: high urgency at once, everything else (including the Settings test notice)
//! after five seconds. A notice is dropped when the window is focused at delivery time,
//! and pending notices are cleared on disconnect, sign-in and host changes.
//!
//! Only the title, body, urgency, ID and Patterm page of a notice leave the process, for the
//! system's notification service. Nothing is logged. Only a click on Windows puts anything on a
//! command line: the ID and page, in the link that opens Patterm.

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
    /// The Patterm page a click opens.
    pub url: String,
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
                url: record.url.clone(),
                urgency: record.urgency,
            },
        });
    }

    pub fn cancel(&mut self, ids: &[String]) {
        if ids.is_empty() {
            return;
        }
        self.pending.retain(|pending| !ids.iter().any(|id| id == &pending.note.id));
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
    cfg!(not(any(target_arch = "wasm32", target_os = "android")))
}

#[cfg(windows)]
pub(crate) use native::open_url;
#[cfg(not(any(target_arch = "wasm32", target_os = "android")))]
pub(crate) use native::{check, deliver, listen, register, show_unread, window_opened};

/// Browsers and Android have their own push notifications, so nothing is ever due here.
#[cfg(any(target_arch = "wasm32", target_os = "android"))]
pub(crate) fn deliver(_: NativeNotification) {}

/// What the desktop app asks of the system. Rune talks to each one: D-Bus on Linux,
/// `UNUserNotificationCenter` on macOS and toasts on Windows.
#[cfg(not(any(target_arch = "wasm32", target_os = "android")))]
mod native {
    use std::cell::{Cell, RefCell};
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    use rune_notify::{Click, Identity, Notification, Permission, Urgency};

    use super::{NativeNotification, NotificationUrgency};
    use crate::state::AppState;

    /// The desktop entry's name on Linux. On Windows, the `AppUserModelID` the installer gives
    /// the Start menu entry, so the taskbar sees one app. macOS takes it from the app bundle.
    const IDENTITY: &str = if cfg!(windows) {
        "Patterm.Desktop"
    } else {
        "patterm"
    };
    const URL: &str = "url";
    /// The links a click on Windows opens, so one can start Patterm after it quit.
    const SCHEME: &str = "patterm";

    /// Names this process to the system. Windows needs it before a window opens. With
    /// `takes_links`, Windows starts this executable for clicks from now on, so each start
    /// follows an update.
    pub(crate) fn register(takes_links: bool) {
        let mut identity = Identity::new(IDENTITY, "Patterm");
        if cfg!(windows)
            && let Some(icon) = installed_icon()
        {
            identity = identity.icon(icon);
        }
        if cfg!(windows) && takes_links {
            identity = identity.activation(SCHEME);
        }
        if let Err(why) = rune_notify::register(&identity) {
            eprintln!("patterm-ui: notifications are unavailable: {why}");
        }
        // Linux connects in the background, so the first notification finds it ready.
        rune_notify::prepare();
    }

    /// An installed binary sits three levels below its release's browser client.
    fn installed_icon() -> Option<std::path::PathBuf> {
        let exe = std::env::current_exe().ok()?;
        let icon = exe.ancestors().nth(3)?.join("dist/renderer/icons/icon-192.png");
        icon.exists().then_some(icon)
    }

    /// Opens what a clicked notification is about, with the window in front.
    pub(crate) fn listen(handle: rune::AppHandle<AppState>) {
        rune_notify::on_click(move |click| {
            // A Wayland window needs the server's token to take the focus.
            handle.activate(click.activation_token().unwrap_or_default());
            handle.update(move |st, tx| open(&click, st, tx));
        });
    }

    /// A click that Windows delivers as a link. Any website can open one, so it does no more
    /// than a click: its page goes through `notification_target`, and other links do nothing.
    #[cfg(windows)]
    pub(crate) fn open_url(st: &mut AppState, url: &str, tx: &mut rune::Tx) {
        if let Some(click) = rune_notify::click_from_url(url) {
            open(&click, st, tx);
        }
    }

    fn open(click: &Click, st: &mut AppState, tx: &mut rune::Tx) {
        // Windows refuses `AppHandle::activate` to an app that isn't in front already.
        rune_notify::bring_to_front();
        tx.instant();
        st.open_desktop_notification(&click.id, click.get(URL).unwrap_or_default());
    }

    fn notification(note: &NativeNotification) -> Notification {
        Notification::new(&note.id, &note.title)
            .body(&note.body)
            .info(URL, &note.url)
            .sound(note.urgency != NotificationUrgency::Low)
            .urgency(match note.urgency {
                NotificationUrgency::Low => Urgency::Low,
                // Windows would ask whether Patterm may interrupt Do Not Disturb.
                NotificationUrgency::High if cfg!(target_os = "linux") => Urgency::TimeSensitive,
                NotificationUrgency::Normal | NotificationUrgency::High => Urgency::Normal,
            })
    }

    /// Shows one due notice. Windows answers only once it has the notice, so this never
    /// waits on the UI thread. Tests show nothing.
    pub(crate) fn deliver(note: NativeNotification) {
        if cfg!(test) {
            return;
        }
        let _ = rune::task::spawn("patterm-notification", move || {
            if !rune_notify::post(&notification(&note)) {
                eprintln!("patterm-ui: desktop notification failed");
            }
        });
    }

    thread_local! {
        static WINDOW: RefCell<Option<rune::WindowHandle>> = const { RefCell::new(None) };
        static SHOWN: Cell<u32> = const { Cell::new(0) };
    }

    /// The window whose taskbar button or Dock icon carries the unread count.
    pub(crate) fn window_opened(window: &rune::WindowHandle) {
        WINDOW.set(Some(window.clone()));
        SHOWN.set(0);
    }

    /// The unread count on the Dock icon, taskbar button or launcher entry; 0 clears it.
    pub(crate) fn show_unread(total: u32) {
        WINDOW.with_borrow(|window| {
            if let Some(window) = window
                && SHOWN.replace(total) != total
            {
                let label = format!("{total} unread notifications");
                window.set_taskbar(rune::Taskbar::new().badge(total, label));
            }
        });
    }

    /// `--check-notifications`: shows one through the same calls, and says whether the system
    /// lists it.
    pub(crate) fn check() -> Result<(), String> {
        const ID: &str = "patterm-check";
        register(false);
        let (answer, answered) = mpsc::channel();
        rune_notify::request_permission(move |permission| {
            let _ = answer.send(permission);
        });
        match answered.recv_timeout(Duration::from_secs(60)) {
            Ok(Permission::Allowed | Permission::Provisional) => {}
            Ok(other) => return Err(format!("the system answered {other:?}")),
            Err(_) => return Err("nobody answered the system's permission request".into()),
        }
        let posted = rune_notify::post(&notification(&NativeNotification {
            id: ID.into(),
            title: "Patterm".into(),
            body: "Notifications work.".into(),
            url: String::new(),
            urgency: NotificationUrgency::Normal,
        }));
        if !posted {
            return Err("the system refused the notification".into());
        }
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            let (list, listed) = mpsc::channel();
            rune_notify::delivered(move |notes| {
                let _ = list.send(notes.iter().any(|note| note.id == ID));
            });
            if listed.recv_timeout(Duration::from_secs(5)) == Ok(true) {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(250));
        }
        Err("the system took the notification but doesn't list it".into())
    }
}
