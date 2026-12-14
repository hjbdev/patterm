//! Patterm's desktop shell: one window onto a Patterm server. The server owns
//! every agent, process and timer, so closing the window stops nothing.

#[cfg(not(target_os = "linux"))]
compile_error!("patterm-shell supports Linux only until after cutover (PLAN.md, Platforms)");

mod config;
mod desktop;
mod frame_rate;

use anyhow::{Context, Result};
use gtk::gio;
use gtk::prelude::*;
use tao::dpi::LogicalSize;
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder};
use tao::platform::unix::{EventLoopBuilderExtUnix, EventLoopWindowTargetExtUnix, WindowExtUnix};
use tao::window::{UserAttentionType, WindowBuilder};
use wry::{
    NewWindowResponse, PermissionKind, PermissionResponse, WebContext, WebViewBuilder,
    WebViewBuilderExtUnix,
};

use crate::desktop::{Message, Urgency};

/// The GApplication ID. It makes the shell a single instance per session, and
/// desktop integration (notifications, the badge, the window icon on Wayland)
/// finds `com.patterm.Patterm.desktop` by it.
pub const APP_ID: &str = "com.patterm.Patterm";

/// The client's dark background, so a resize never flashes white.
const BACKGROUND: (u8, u8, u8, u8) = (0x15, 0x15, 0x15, 0xff);

const ICON: &[u8] = include_bytes!("../../../public/icons/icon-192.png");

#[derive(Debug)]
enum UserEvent {
    Focus,
    Bridge(Message),
    Navigate(String),
    Clipboard {
        id: u64,
        text: String,
        has_image: bool,
    },
    Title(String),
    ClipboardImage {
        id: u64,
        image: desktop::ClipboardImage,
    },
}

/// The release version from the install's `BUILD`, two levels above
/// `target/release/patterm-shell`.
fn installed_version() -> Option<String> {
    let exe = std::env::current_exe().ok()?.canonicalize().ok()?;
    let build = std::fs::read_to_string(exe.ancestors().nth(3)?.join("BUILD")).ok()?;
    build
        .lines()
        .find_map(|line| line.strip_prefix("version="))
        .map(str::to_owned)
}

fn main() -> Result<()> {
    // Informational flags never open or focus a window, whichever launcher
    // passed them on.
    match std::env::args().nth(1).as_deref() {
        Some("--version" | "-V") => {
            println!(
                "{}",
                installed_version().unwrap_or_else(|| "unknown".to_owned())
            );
            return Ok(());
        }
        Some("--help" | "-h") => {
            println!("Usage: patterm-shell [--version]\n\nOpens the Patterm desktop window.");
            return Ok(());
        }
        _ => {}
    }
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .init();
    gtk::glib::set_application_name("Patterm");

    let event_loop = EventLoopBuilder::<UserEvent>::with_user_event()
        .with_app_id(APP_ID)
        .build();
    let app = event_loop.gtk_app().clone();
    if app.is_remote() {
        // Another shell already has a window: bring that one forward instead.
        app.activate();
        if let Some(connection) = app.dbus_connection() {
            connection.flush_sync(gio::Cancellable::NONE)?;
        }
        tracing::info!("focused the running shell");
        return Ok(());
    }

    let config = config::Config::load()?;
    let server = config.server_url.origin();
    tracing::info!(server = %server.ascii_serialization(), "starting");

    let proxy = event_loop.create_proxy();
    let focus = proxy.clone();
    app.connect_activate(move |_| {
        let _ = focus.send_event(UserEvent::Focus);
    });
    let open = gio::SimpleAction::new("open", Some(gtk::glib::VariantTy::STRING));
    let navigate = proxy.clone();
    open.connect_activate(move |_, target| {
        if let Some(url) = target.and_then(|target| target.str()) {
            let _ = navigate.send_event(UserEvent::Navigate(url.to_owned()));
        }
    });
    app.add_action(&open);

    let window = WindowBuilder::new()
        .with_title("Patterm")
        .with_inner_size(LogicalSize::new(1500.0, 950.0))
        .with_min_inner_size(LogicalSize::new(980.0, 640.0))
        .with_background_color(BACKGROUND)
        .build(&event_loop)
        .context("could not open the window")?;
    match gtk::gdk_pixbuf::Pixbuf::from_read(ICON) {
        Ok(icon) => window.gtk_window().set_icon(Some(&icon)),
        Err(error) => tracing::warn!(%error, "could not load the window icon"),
    }

    // A data directory makes WebKit keep cookies, and so the sign-in, across
    // restarts; without one it holds them in memory.
    let mut context = WebContext::new(Some(config.data_dir));
    // Known only to the bridge in the top frame, so figure frames, which can
    // reach the same message handler, cannot pose as the app.
    let token = format!("{:032x}", rand::random::<u128>());
    let bridge = proxy.clone();
    let title = proxy.clone();
    let links_parent = window.gtk_window().clone();
    let webview = WebViewBuilder::new_with_web_context(&mut context)
        .with_url(config.server_url.as_str())
        .with_background_color(BACKGROUND)
        .with_devtools(cfg!(debug_assertions))
        .with_initialization_script(
            include_str!("bridge.js").replace("PATTERM_BRIDGE_TOKEN", &token),
        )
        // Figure frames hold agent-written pages, so no frame may leave the
        // server. Web links reach the system browser as new-window requests.
        .with_navigation_handler(move |url| {
            let allowed = url.starts_with("about:")
                || url::Url::parse(&url).is_ok_and(|url| url.origin() == server);
            if !allowed {
                tracing::info!("refused a navigation away from the server");
            }
            allowed
        })
        .with_new_window_req_handler(move |url, _features| {
            desktop::open_in_browser(&url, &links_parent);
            NewWindowResponse::Deny
        })
        // Assistant voice needs the microphone. Navigation above keeps every
        // loaded frame on the configured server origin, and agent figures
        // run in a sandbox, so only that trusted origin can ask. Camera,
        // display capture and everything else keep WebKit's default denial.
        .with_permission_handler(|kind| match kind {
            PermissionKind::Microphone => PermissionResponse::Allow,
            _ => PermissionResponse::Default,
        })
        .with_ipc_handler(move |request| {
            match serde_json::from_str::<(String, Message)>(request.body()) {
                Ok((sent, message)) if sent == token => {
                    let _ = bridge.send_event(UserEvent::Bridge(message));
                }
                Ok(_) => tracing::warn!("ignored a bridge message from outside the app"),
                Err(error) => tracing::warn!(%error, "ignored a malformed bridge message"),
            }
        })
        .with_document_title_changed_handler(move |text| {
            let _ = title.send_event(UserEvent::Title(text));
        })
        .build_gtk(
            window
                .default_vbox()
                .context("the window has no content box")?,
        )
        .context("could not create the web view")?;
    frame_rate::follow_rune(&webview);
    let clipboard = proxy.clone();
    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::Wait;
        match event {
            Event::UserEvent(UserEvent::Focus) => {
                window.set_minimized(false);
                window.set_focus();
            }
            Event::UserEvent(UserEvent::Navigate(url)) => {
                window.set_minimized(false);
                window.set_focus();
                dispatch(&webview, "navigate", serde_json::Value::String(url));
            }
            Event::UserEvent(UserEvent::Clipboard {
                id,
                text,
                has_image,
            }) => {
                dispatch(
                    &webview,
                    "clipboard",
                    serde_json::json!({ "id": id, "text": text, "hasImage": has_image }),
                );
            }
            Event::UserEvent(UserEvent::Title(text)) => window.set_title(&text),
            Event::UserEvent(UserEvent::Bridge(Message::ReadClipboardImage { id })) => {
                let reply = clipboard.clone();
                desktop::read_clipboard_image(move |image| {
                    let _ = reply.send_event(UserEvent::ClipboardImage { id, image });
                });
            }
            Event::UserEvent(UserEvent::ClipboardImage { id, image }) => {
                let detail = match image {
                    desktop::ClipboardImage::Image { mime, data } => serde_json::json!({
                        "id": id,
                        "mime": mime,
                        "data": gtk::glib::base64_encode(&data).as_str(),
                    }),
                    desktop::ClipboardImage::TooLarge => {
                        serde_json::json!({ "id": id, "tooLarge": true })
                    }
                    desktop::ClipboardImage::None => serde_json::json!({ "id": id }),
                };
                dispatch(&webview, "clipboard-image", detail);
            }
            Event::UserEvent(UserEvent::Bridge(Message::Notify(notification))) => {
                if notification.urgency == Urgency::High {
                    window.request_user_attention(Some(UserAttentionType::Critical));
                }
                desktop::notify(&app, &notification);
            }
            Event::UserEvent(UserEvent::Bridge(Message::Badge { count })) => {
                desktop::set_badge(&app, count)
            }
            Event::UserEvent(UserEvent::Bridge(Message::WriteClipboard { text })) => {
                desktop::write_clipboard(&text)
            }
            Event::UserEvent(UserEvent::Bridge(Message::ReadClipboard { id })) => {
                let reply = clipboard.clone();
                desktop::read_clipboard(move |text, has_image| {
                    let _ = reply.send_event(UserEvent::Clipboard {
                        id,
                        text,
                        has_image,
                    });
                });
            }
            Event::WindowEvent {
                event: WindowEvent::Focused(true),
                ..
            } => window.request_user_attention(None),
            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            } => *control_flow = ControlFlow::Exit,
            _ => {}
        }
    });
}

/// Answers the bridge with a `patterm-shell:<name>` event on the page.
fn dispatch(webview: &wry::WebView, name: &str, detail: serde_json::Value) {
    let script = format!(
        "window.dispatchEvent(new CustomEvent('patterm-shell:{name}', {{ detail: {detail} }}))"
    );
    if let Err(error) = webview.evaluate_script(&script) {
        tracing::warn!(%error, name, "could not answer the page");
    }
}
