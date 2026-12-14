//! What the page asks of the desktop through `window.pattermShell`.

use gtk::gio;
use gtk::glib;
use gtk::prelude::*;
use serde::Deserialize;

use crate::APP_ID;

#[derive(Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Message {
    Notify(Notification),
    Badge { count: u32 },
    ReadClipboard { id: u64 },
    WriteClipboard { text: String },
}

#[derive(Debug, Deserialize)]
pub struct Notification {
    /// The notification record's ID; a repeat replaces the earlier one.
    id: String,
    title: String,
    #[serde(default)]
    body: String,
    pub urgency: Urgency,
    /// The page to open when it is clicked.
    url: String,
}

#[derive(Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Urgency {
    Low,
    Normal,
    High,
}

/// Clicking the notification runs the application's `open` action with its
/// page, which `main` forwards to the client.
pub fn notify(app: &gtk::Application, notification: &Notification) {
    let shown = gio::Notification::new(&notification.title);
    if !notification.body.is_empty() {
        shown.set_body(Some(&notification.body));
    }
    shown.set_priority(match notification.urgency {
        Urgency::Low => gio::NotificationPriority::Low,
        Urgency::Normal => gio::NotificationPriority::Normal,
        Urgency::High => gio::NotificationPriority::Urgent,
    });
    shown.set_default_action_and_target_value("app.open", Some(&notification.url.to_variant()));
    app.send_notification(Some(&notification.id), &shown);
}

/// The unread count on the launcher icon, through the Unity LauncherEntry
/// signal that KDE and several docks read. GNOME shows it only with an
/// extension; the window title carries the count everywhere.
pub fn set_badge(app: &gtk::Application, count: u32) {
    let Some(connection) = app.dbus_connection() else {
        return;
    };
    let properties = glib::VariantDict::new(None);
    properties.insert("count", i64::from(count));
    properties.insert("count-visible", count > 0);
    let parameters = glib::Variant::tuple_from_iter([
        format!("application://{APP_ID}.desktop").to_variant(),
        properties.end(),
    ]);
    if let Err(error) = connection.emit_signal(
        None,
        "/",
        "com.canonical.Unity.LauncherEntry",
        "Update",
        Some(&parameters),
    ) {
        tracing::warn!(%error, "could not update the launcher badge");
    }
}

/// The clipboard's text, and whether it holds an image instead, which a
/// terminal passes on to the agent CLI as Ctrl+V. WebKit's `readText()` returns
/// nothing for another application's text.
pub fn read_clipboard(reply: impl FnOnce(String, bool) + 'static) {
    gtk::Clipboard::get(&gtk::gdk::SELECTION_CLIPBOARD).request_text(move |clipboard, text| {
        match text {
            Some(text) => reply(text.into(), false),
            None => reply(String::new(), clipboard.wait_is_image_available()),
        }
    });
}

/// Terminal copies arrive as server events, outside a key press, where
/// WebKit's `writeText()` needs JavaScript clipboard access. Turning that on
/// would let figure frames read the clipboard too.
pub fn write_clipboard(text: &str) {
    gtk::Clipboard::get(&gtk::gdk::SELECTION_CLIPBOARD).set_text(text);
}

/// Opens a web or mail link with the desktop's default handler. GIO launches
/// it directly, never through a shell, and the display's launch context lets
/// the compositor raise the browser. GIO only reads the `mimeapps.list`
/// defaults, which many window-manager sessions never set, so `xdg-open`
/// (what native Rune uses, with `$BROWSER` and its own fallbacks) gets the
/// link next, as a single argument. When neither can open it, the window says
/// so and offers the link to copy.
pub fn open_in_browser(url: &str, parent: &gtk::ApplicationWindow) {
    let Some(url) = external_link(url) else {
        tracing::info!("refused to open a link that is not web or mail");
        return;
    };
    tracing::info!("opening a link in the system browser");
    let context = gtk::gdk::Display::default().and_then(|display| display.app_launch_context());
    let Err(error) = gio::AppInfo::launch_default_for_uri(url.as_str(), context.as_ref()) else {
        return;
    };
    tracing::info!(%error, "no default handler opened the link; trying xdg-open");
    // `external_link` gives a scheme first, so the argument never reads as an option.
    let opener = gio::Subprocess::newv(
        &[
            std::ffi::OsStr::new("xdg-open"),
            std::ffi::OsStr::new(url.as_str()),
        ],
        gio::SubprocessFlags::STDOUT_SILENCE | gio::SubprocessFlags::STDERR_SILENCE,
    );
    let opener = match opener {
        Ok(opener) => opener,
        Err(error) => {
            tracing::warn!(%error, "could not open the link");
            link_failed(url.as_str(), parent);
            return;
        }
    };
    let parent = parent.clone();
    opener.wait_check_async(gio::Cancellable::NONE, move |result| {
        if let Err(error) = result {
            tracing::warn!(%error, "could not open the link");
            link_failed(url.as_str(), &parent);
        }
    });
}

fn link_failed(url: &str, parent: &gtk::ApplicationWindow) {
    let mail = url.starts_with("mailto:");
    let dialog = gtk::MessageDialog::new(
        Some(parent),
        gtk::DialogFlags::MODAL | gtk::DialogFlags::DESTROY_WITH_PARENT,
        gtk::MessageType::Warning,
        gtk::ButtonsType::None,
        "Couldn't open the link",
    );
    dialog.set_secondary_text(Some(&format!(
        "No app is set to open {} links, or it didn't start. Copy the link to open it yourself, or set a default {} in your system settings.\n\n{url}",
        if mail { "mail" } else { "web" },
        if mail { "mail app" } else { "web browser" },
    )));
    dialog.add_button("Close", gtk::ResponseType::Close);
    dialog.add_button("Copy link", gtk::ResponseType::Accept);
    dialog.set_default_response(gtk::ResponseType::Accept);
    let url = url.to_owned();
    dialog.connect_response(move |dialog, response| {
        if response == gtk::ResponseType::Accept {
            write_clipboard(&url);
        }
        dialog.close();
    });
    dialog.show();
}

/// The link, normalised, when it is `http:` or `https:` with a host, or
/// `mailto:`. Everything else, `file:` and custom schemes included, stays in.
fn external_link(url: &str) -> Option<url::Url> {
    let url = url::Url::parse(url).ok()?;
    match url.scheme() {
        "http" | "https" => url.host().is_some().then_some(url),
        "mailto" => (!url.path().is_empty()).then_some(url),
        _ => None,
    }
}
