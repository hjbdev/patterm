//! M0.6 spike: a tiny tao + wry shell that loads a Patterm server URL.
//!
//! Bridge pieces sketched from M1: external links open in the system browser,
//! desktop notifications with click-to-navigate, single-instance focus, and
//! closing the window stops only the shell (the server owns everything).
//!
//! Spike-only: `PATTERM_SHELL_CONTROL=<socket>` opens a line-JSON control socket
//! that evaluates JavaScript in the page, so checks can be scripted headlessly.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};

use tao::dpi::LogicalSize;
use tao::event::{Event, StartCause, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy};
use tao::platform::unix::WindowExtUnix;
use tao::window::WindowBuilder;
use webkit2gtk::{PermissionRequestExt, SettingsExt, WebViewExt};
use wry::{NewWindowResponse, WebContext, WebViewBuilder, WebViewBuilderExtUnix, WebViewExtUnix};

#[derive(Debug)]
enum UserEvent {
    Focus(Option<String>),
    Eval { id: u64, js: String },
    Navigate(String),
}

type Pending = Arc<Mutex<HashMap<u64, Sender<String>>>>;

const BRIDGE: &str = r#"
(() => {
  const post = (msg) => window.ipc.postMessage(JSON.stringify(msg));
  window.pattermShell = Object.freeze({
    version: 1,
    engine: 'wry-webkitgtk',
    openExternal: (url) => post({ t: 'open', url: String(url) }),
    notify: ({ title, body = '', url = null }) => post({ t: 'notify', title: String(title), body: String(body), url }),
    setBadge: (count) => post({ t: 'badge', count: Number(count) || 0 }),
  });
})();
"#;

fn instance_socket() -> PathBuf {
    if let Ok(p) = std::env::var("PATTERM_SHELL_INSTANCE") {
        return PathBuf::from(p);
    }
    let dir = std::env::var("XDG_RUNTIME_DIR").unwrap_or_else(|_| "/tmp".into());
    PathBuf::from(dir).join("patterm-shell-spike.sock")
}

/// Returns true when another instance took the focus request and we should exit.
fn hand_off_to_running_instance(path: &PathBuf, url: &Option<String>) -> bool {
    match UnixStream::connect(path) {
        Ok(mut s) => {
            let _ = writeln!(s, "{}", serde_json::json!({ "focus": true, "url": url }));
            true
        }
        Err(_) => {
            let _ = std::fs::remove_file(path);
            false
        }
    }
}

fn listen_for_instances(path: PathBuf, proxy: EventLoopProxy<UserEvent>) {
    let listener = UnixListener::bind(&path).expect("bind single-instance socket");
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let mut line = String::new();
            let _ = BufReader::new(stream).read_line(&mut line);
            let url = serde_json::from_str::<serde_json::Value>(&line)
                .ok()
                .and_then(|v| v.get("url").and_then(|u| u.as_str()).map(String::from));
            let _ = proxy.send_event(UserEvent::Focus(url));
        }
    });
}

fn listen_for_control(path: PathBuf, proxy: EventLoopProxy<UserEvent>, pending: Pending) {
    let _ = std::fs::remove_file(&path);
    let listener = UnixListener::bind(&path).expect("bind control socket");
    std::thread::spawn(move || {
        let mut next = 1u64;
        for stream in listener.incoming().flatten() {
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut out = stream;
            let mut line = String::new();
            while reader.read_line(&mut line).map(|n| n > 0).unwrap_or(false) {
                let id = next;
                next += 1;
                let (tx, rx) = mpsc::channel();
                pending.lock().unwrap().insert(id, tx);
                let _ = proxy.send_event(UserEvent::Eval { id, js: line.trim().to_string() });
                let reply = rx
                    .recv_timeout(std::time::Duration::from_secs(120))
                    .unwrap_or_else(|_| r#"{"error":"timeout"}"#.into());
                let _ = writeln!(out, "{reply}");
                line.clear();
            }
        }
    });
}

fn origin_of(url: &str) -> String {
    let mut parts = url.splitn(4, '/');
    let scheme = parts.next().unwrap_or("");
    let _ = parts.next();
    let host = parts.next().unwrap_or("");
    format!("{scheme}//{host}")
}

fn open_external(url: &str) {
    eprintln!("[shell] open external {url}");
    if let Err(e) = open::that_detached(url) {
        eprintln!("[shell] open failed: {e}");
    }
}

fn notify(title: String, body: String, url: Option<String>, proxy: EventLoopProxy<UserEvent>) {
    std::thread::spawn(move || {
        let mut n = notify_rust::Notification::new();
        n.appname("Patterm").summary(&title).body(&body);
        if url.is_some() {
            n.action("default", "Open");
        }
        match n.show() {
            Ok(handle) => {
                eprintln!("[shell] notification shown id={}", handle.id());
                handle.wait_for_action(|action| {
                    eprintln!("[shell] notification action {action}");
                    if action == "default" {
                        if let Some(u) = url {
                            let _ = proxy.send_event(UserEvent::Navigate(u));
                        }
                    }
                });
            }
            Err(e) => eprintln!("[shell] notification failed: {e}"),
        }
    });
}

fn main() -> wry::Result<()> {
    let url = std::env::args().nth(1).or_else(|| std::env::var("PATTERM_SHELL_URL").ok());
    let instance = instance_socket();
    if hand_off_to_running_instance(&instance, &url) {
        eprintln!("[shell] focused the running instance");
        return Ok(());
    }
    let url = url.unwrap_or_else(|| "http://127.0.0.1:8787/".into());
    let origin = origin_of(&url);

    let event_loop = EventLoopBuilder::<UserEvent>::with_user_event().build();
    let proxy = event_loop.create_proxy();
    listen_for_instances(instance.clone(), proxy.clone());
    let pending: Pending = Arc::new(Mutex::new(HashMap::new()));
    if let Ok(ctl) = std::env::var("PATTERM_SHELL_CONTROL") {
        listen_for_control(PathBuf::from(ctl), proxy.clone(), pending.clone());
    }

    let window = WindowBuilder::new()
        .with_title("Patterm")
        .with_inner_size(LogicalSize::new(1280.0, 800.0))
        // Paint uncovered area dark while resizing (matches the app background).
        .with_background_color((10, 10, 10, 255))
        .build(&event_loop)
        .unwrap();

    let nav_origin = origin.clone();
    let ipc_proxy = proxy.clone();
    let ipc_pending = pending.clone();
    // A data directory makes WebKit persist cookies (the sign-in cookie) as
    // well as localStorage; wry's default context keeps cookies in memory.
    let data_dir = std::env::var("PATTERM_SHELL_DATA").map(PathBuf::from).unwrap_or_else(|_| {
        let base = std::env::var("XDG_DATA_HOME").map(PathBuf::from)
            .unwrap_or_else(|_| PathBuf::from(std::env::var("HOME").unwrap_or_default()).join(".local/share"));
        base.join("patterm-shell-spike")
    });
    let mut web_context = WebContext::new(Some(data_dir));
    let builder = WebViewBuilder::new_with_web_context(&mut web_context)
        .with_url(&url)
        .with_devtools(true)
        .with_background_color((10, 10, 10, 255))
        .with_initialization_script(BRIDGE)
        .with_navigation_handler(move |target| {
            let internal = target.starts_with(&nav_origin)
                || ["about:", "blob:", "data:", "webkit:"].iter().any(|p| target.starts_with(p));
            if !internal {
                open_external(&target);
            }
            internal
        })
        .with_new_window_req_handler(|target, _features| {
            open_external(&target);
            NewWindowResponse::Deny
        })
        .with_ipc_handler(move |req| {
            let body = req.body();
            let Ok(msg) = serde_json::from_str::<serde_json::Value>(body) else { return };
            if let Some(id) = msg.get("__ctl").and_then(|v| v.as_u64()) {
                if let Some(tx) = ipc_pending.lock().unwrap().remove(&id) {
                    let _ = tx.send(msg.get("r").cloned().unwrap_or_default().to_string());
                }
                return;
            }
            match msg.get("t").and_then(|v| v.as_str()) {
                Some("open") => open_external(msg["url"].as_str().unwrap_or("")),
                Some("notify") => notify(
                    msg["title"].as_str().unwrap_or("").into(),
                    msg["body"].as_str().unwrap_or("").into(),
                    msg["url"].as_str().map(String::from),
                    ipc_proxy.clone(),
                ),
                Some("badge") => eprintln!("[shell] badge {}", msg["count"]),
                _ => {}
            }
        });

    let vbox = window.default_vbox().unwrap();
    let webview = builder.build_gtk(vbox)?;

    let wk = webview.webview();
    if let Some(s) = WebViewExt::settings(&wk) {
        s.set_enable_webgl(true);
        s.set_enable_media_stream(true);
        s.set_enable_webrtc(true);
        s.set_enable_mediasource(true);
        s.set_enable_encrypted_media(false);
        s.set_media_playback_requires_user_gesture(false);
        s.set_javascript_can_access_clipboard(true);
        s.set_enable_developer_extras(true);
        if let Ok(policy) = std::env::var("PATTERM_SHELL_HW") {
            s.set_hardware_acceleration_policy(match policy.as_str() {
                "never" => webkit2gtk::HardwareAccelerationPolicy::Never,
                "always" => webkit2gtk::HardwareAccelerationPolicy::Always,
                _ => webkit2gtk::HardwareAccelerationPolicy::OnDemand,
            });
        }
        enable_features(&s);
    }
    // Media, notification and clipboard permission prompts: allow our own
    // origin, deny everything else. WebKitGTK denies by default when no handler
    // claims the request.
    let perm_origin = origin.clone();
    wk.connect_permission_request(move |view, req| {
        let page = view.uri().map(|u| u.to_string()).unwrap_or_default();
        let ours = page.starts_with(&perm_origin);
        let kind = gtk::glib::prelude::ObjectExt::type_(req).name();
        eprintln!("[shell] permission request {kind} from {page} -> {}", if ours { "allow" } else { "deny" });
        if ours { req.allow() } else { req.deny() }
        true
    });

    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::Wait;
        match event {
            Event::NewEvents(StartCause::Init) => eprintln!("[shell] started, loading {url}"),
            Event::UserEvent(UserEvent::Focus(u)) => {
                eprintln!("[shell] focus request (url={u:?})");
                window.set_minimized(false);
                window.set_visible(true);
                window.set_focus();
                if let Some(u) = u {
                    let _ = webview.load_url(&u);
                }
            }
            Event::UserEvent(UserEvent::Navigate(u)) => {
                window.set_focus();
                let _ = webview.evaluate_script(&format!("window.location.assign({})", serde_json::json!(u)));
            }
            Event::UserEvent(UserEvent::Eval { id, js }) => {
                let script = format!(
                    "(async () => {{ {js} }})().then(r => window.ipc.postMessage(JSON.stringify({{__ctl:{id}, r:{{ok:r}}}})), e => window.ipc.postMessage(JSON.stringify({{__ctl:{id}, r:{{error:String(e && e.stack || e)}}}})));"
                );
                if let Err(e) = webview.evaluate_script(&script) {
                    if let Some(tx) = pending.lock().unwrap().remove(&id) {
                        let _ = tx.send(serde_json::json!({ "error": e.to_string() }).to_string());
                    }
                }
            }
            Event::WindowEvent { event: WindowEvent::CloseRequested, .. } => {
                // Closing the window ends only the shell; the server keeps every
                // agent, process and timer running.
                eprintln!("[shell] window closed; shell exiting, server untouched");
                let _ = std::fs::remove_file(&instance);
                *control_flow = ControlFlow::Exit;
            }
            _ => {}
        }
    });
}

/// WebKitGTK 2.42+ exposes experimental features (WebGPU among them) through
/// `webkit_settings_get_all_features`. Enable the ones named in
/// `PATTERM_SHELL_FEATURES` (comma-separated identifiers), and list them all
/// when `PATTERM_SHELL_LIST_FEATURES=1`.
fn enable_features(settings: &webkit2gtk::Settings) {
    use gtk::glib::translate::ToGlibPtr;
    use std::ffi::CStr;
    let wanted: Vec<String> = std::env::var("PATTERM_SHELL_FEATURES")
        .unwrap_or_default()
        .split(',')
        .filter(|s| !s.is_empty())
        .map(String::from)
        .collect();
    let list_all = std::env::var("PATTERM_SHELL_LIST_FEATURES").is_ok();
    unsafe {
        let ptr: *mut webkit2gtk::ffi::WebKitSettings = settings.to_glib_none().0;
        let raw = ptr as *mut webkit2gtk_sys_ffi::WebKitSettings;
        let list = webkit2gtk_sys_ffi::webkit_settings_get_all_features();
        let n = webkit2gtk_sys_ffi::webkit_feature_list_get_length(list);
        for i in 0..n {
            let f = webkit2gtk_sys_ffi::webkit_feature_list_get(list, i);
            let id = CStr::from_ptr(webkit2gtk_sys_ffi::webkit_feature_get_identifier(f)).to_string_lossy().into_owned();
            let on = webkit2gtk_sys_ffi::webkit_settings_get_feature_enabled(raw, f) != 0;
            if wanted.iter().any(|w| w == &id) {
                webkit2gtk_sys_ffi::webkit_settings_set_feature_enabled(raw, f, 1);
                eprintln!("[shell] feature {id}: enabled (was {on})");
            } else if list_all {
                eprintln!("[shell] feature {id}={on}");
            }
        }
        webkit2gtk_sys_ffi::webkit_feature_list_unref(list);
    }
}

/// Minimal FFI for the feature API (added in WebKitGTK 2.42), declared here so
/// the spike does not depend on which `webkit2gtk-sys` feature flags expose it.
mod webkit2gtk_sys_ffi {
    #[repr(C)]
    pub struct WebKitSettings(u8);
    #[repr(C)]
    pub struct WebKitFeatureList(u8);
    #[repr(C)]
    pub struct WebKitFeature(u8);
    #[link(name = "webkit2gtk-4.1")]
    extern "C" {
        pub fn webkit_settings_get_all_features() -> *mut WebKitFeatureList;
        pub fn webkit_feature_list_get_length(l: *mut WebKitFeatureList) -> usize;
        pub fn webkit_feature_list_get(l: *mut WebKitFeatureList, i: usize) -> *mut WebKitFeature;
        pub fn webkit_feature_list_unref(l: *mut WebKitFeatureList);
        pub fn webkit_feature_get_identifier(f: *mut WebKitFeature) -> *const std::os::raw::c_char;
        pub fn webkit_settings_get_feature_enabled(s: *mut WebKitSettings, f: *mut WebKitFeature) -> i32;
        pub fn webkit_settings_set_feature_enabled(s: *mut WebKitSettings, f: *mut WebKitFeature, on: i32);
    }
}
