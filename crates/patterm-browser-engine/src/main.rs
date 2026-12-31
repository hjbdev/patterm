//! Lazy out-of-process CEF Off-Screen Rendering (OSR) sidecar for Patterm's
//! native Rune desktop client (`patterm-ui`).
//!
//! Architecture (mirrors `anomalyco/opencode-rune`'s `apps/browser-engine`):
//! - Zero Chromium at desktop startup: `patterm-ui` spawns this sidecar only
//!   when an MCP App figure opens on desktop, and the sidecar exits when idle.
//! - Each MCP App view runs inside its own ephemeral, in-memory CEF
//!   `RequestContext` (no shared cookies, localStorage, or disk cache).
//! - The Patterm session cookie is injected exclusively on same-origin host
//!   requests (`/mcp-apps/{sha256}`, `/api/mcp-apps/{sha256}*`,
//!   `/mcp-app-frame/{sha256}`, `/mcp-app-host.js`), never to third-party
//!   domains or opaque-origin sandboxed `srcdoc` guests.
//! - Rendered `BGRA8` frames are converted to `RGBA8` and written to a
//!   lock-free double-buffered shared file (`<shm_path>.0` / `<shm_path>.1`
//!   indexed by `seq % 2`), then announced over stdout JSON-RPC so Rune paints
//!   them directly inside its own `wgpu` pass with native z-order and clipping.

use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::{self, BufRead, Write};
use std::path::PathBuf;
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use cef::*;
use patterm_protocol::figures::{
    McpAppEngineCommand, McpAppEngineEvent, McpAppKeyKind, McpAppMouseButton,
};
use rand::RngCore as _;
use serde::Deserialize;
use url::Url;

const BRIDGE_PREFIX: &str = "__PATTERM_BRIDGE__:";
const TEARDOWN_TIMEOUT: Duration = Duration::from_millis(350);
const IDLE_EXIT_TIMEOUT: Duration = Duration::from_secs(60);
const MAX_DIMENSION: u32 = 4096;

#[derive(Clone)]
struct EventSink {
    out: Arc<Mutex<io::Stdout>>,
}

impl EventSink {
    fn new() -> Self {
        Self {
            out: Arc::new(Mutex::new(io::stdout())),
        }
    }

    fn emit(&self, event: &McpAppEngineEvent) {
        if let Ok(line) = serde_json::to_string(event)
            && let Ok(mut out) = self.out.lock()
        {
            let _ = writeln!(out, "{line}");
            let _ = out.flush();
        }
    }
}

struct OpenSpec {
    slot_key: String,
    allowed_url: String,
    host_origin: String,
    cookie: Option<String>,
    shm_base: PathBuf,
    width: u32,
    height: u32,
    scale_factor: f32,
}

struct ViewConfig {
    slot_key: String,
    allowed_url: String,
    host_origin: String,
    cookie: Option<String>,
    shm_base: PathBuf,
    bridge_token: String,
    size: Mutex<(u32, u32, f32)>,
    seq: AtomicU64,
    superseded: AtomicBool,
    browser: Mutex<Option<Browser>>,
    closing_since: Mutex<Option<Instant>>,
    teardown_done: Mutex<bool>,
    figure_state: Mutex<Option<(HashMap<String, String>, bool)>>,
    rgba_scratch: Mutex<Vec<u8>>,
    sink: EventSink,
}

impl ViewConfig {
    fn new(spec: OpenSpec, sink: EventSink) -> Self {
        let mut nonce = [0u8; 16];
        rand::rng().fill_bytes(&mut nonce);
        let mut bridge_token = String::with_capacity(32);
        for b in nonce {
            use std::fmt::Write as _;
            let _ = write!(&mut bridge_token, "{b:02x}");
        }
        Self {
            slot_key: spec.slot_key,
            allowed_url: spec.allowed_url,
            host_origin: spec.host_origin.trim_end_matches('/').to_owned(),
            cookie: spec.cookie,
            shm_base: spec.shm_base,
            bridge_token,
            size: Mutex::new((
                spec.width.clamp(64, MAX_DIMENSION),
                spec.height.clamp(64, MAX_DIMENSION),
                spec.scale_factor.clamp(0.5, 4.0),
            )),
            seq: AtomicU64::new(0),
            superseded: AtomicBool::new(false),
            browser: Mutex::new(None),
            closing_since: Mutex::new(None),
            teardown_done: Mutex::new(false),
            figure_state: Mutex::new(None),
            rgba_scratch: Mutex::new(Vec::new()),
            sink,
        }
    }

    fn matches_host_origin(&self, raw_url: &str) -> bool {
        let Ok(parsed) = Url::parse(raw_url) else {
            return false;
        };
        let Ok(expected) = Url::parse(&self.host_origin) else {
            return false;
        };
        parsed.scheme() == expected.scheme()
            && parsed.host_str() == expected.host_str()
            && parsed.port_or_known_default() == expected.port_or_known_default()
    }

    fn is_allowed_app_url(&self, raw_url: &str) -> bool {
        if !self.matches_host_origin(raw_url) {
            return false;
        }
        let Ok(parsed) = Url::parse(raw_url) else {
            return false;
        };
        parsed
            .path()
            .strip_prefix("/mcp-apps/")
            .or_else(|| parsed.path().strip_prefix("/figures/"))
            .is_some_and(is_sha256_hex)
    }

    fn is_host_frame_proxy_url(&self, raw_url: &str) -> bool {
        if !self.matches_host_origin(raw_url) {
            return false;
        }
        let Ok(parsed) = Url::parse(raw_url) else {
            return false;
        };
        parsed.path() == "/figure-frame"
            || parsed
                .path()
                .strip_prefix("/mcp-app-frame/")
                .is_some_and(is_sha256_hex)
    }

    fn figure_state_script(&self) -> Option<String> {
        let guard = self.figure_state.lock().unwrap_or_else(|e| e.into_inner());
        let (answers, can_answer) = guard.as_ref()?;
        let json = serde_json::to_string(answers).ok()?;
        let can = if *can_answer { "true" } else { "false" };
        Some(format!(
            "window.__pattermNativeSetFigureState && window.__pattermNativeSetFigureState({json}, {can});"
        ))
    }

    fn bridge_script(&self) -> String {
        let prefix = format!("{BRIDGE_PREFIX}{}:", self.bridge_token);
        let prefix_json = serde_json::to_string(&prefix).unwrap_or_else(|_| "\"\"".to_owned());
        format!(
            r#"(function() {{
  if (window.__pattermNativeBridge) return;
  const P = {prefix_json};
  function send(payload) {{
    console.debug(P + JSON.stringify(payload));
  }}
  window.__pattermNativeBridge = Object.freeze({{
    onSizeChanged(height) {{ send({{ kind: 'size_changed', height: Number(height) || 0 }}); }},
    onDisplayModeChanged(mode) {{ send({{ kind: 'display_mode', fullscreen: mode === 'fullscreen' }}); }},
    onMessage(text, token) {{ send({{ kind: 'message', text: String(text || ''), token: Number(token) || 0 }}); }},
    onOpenLink(url) {{ send({{ kind: 'open_link', url: String(url || '') }}); }},
    onTeardownComplete() {{ send({{ kind: 'teardown_complete' }}); }},
  }});
}})();"#
        )
    }

    fn host(&self) -> Option<BrowserHost> {
        self.browser
            .lock()
            .ok()
            .and_then(|guard| guard.as_ref().and_then(ImplBrowser::host))
    }

    fn main_frame(&self) -> Option<Frame> {
        self.browser
            .lock()
            .ok()
            .and_then(|guard| guard.as_ref().and_then(ImplBrowser::main_frame))
    }

    fn write_frame(&self, bgra: &[u8], width: u32, height: u32) {
        let expected = (width as usize)
            .saturating_mul(height as usize)
            .saturating_mul(4);
        if expected == 0 || bgra.len() < expected {
            return;
        }
        let Ok(mut rgba) = self.rgba_scratch.lock() else {
            return;
        };
        rgba.resize(expected, 0);
        let (dst_chunks, _) = rgba.as_chunks_mut::<4>();
        let (src_chunks, _) = bgra[..expected].as_chunks::<4>();
        for (dst, src) in dst_chunks.iter_mut().zip(src_chunks.iter()) {
            dst[0] = src[2];
            dst[1] = src[1];
            dst[2] = src[0];
            dst[3] = src[3];
        }
        let seq = self.seq.fetch_add(1, Ordering::AcqRel) + 1;
        let slot_path = format!("{}.{}", self.shm_base.display(), seq % 2);
        let write_ok = open_private_file(&slot_path)
            .and_then(|mut file| {
                file.set_len(expected as u64)?;
                file.write_all(&rgba)?;
                file.flush()
            })
            .is_ok();
        if write_ok {
            self.sink.emit(&McpAppEngineEvent::Frame {
                slot_key: self.slot_key.clone(),
                width,
                height,
                seq,
                byte_len: expected,
            });
        }
    }

    fn cleanup_shm(&self) {
        for slot in [0u64, 1u64] {
            let _ = std::fs::remove_file(format!("{}.{slot}", self.shm_base.display()));
        }
    }
}

fn open_private_file(path: &str) -> io::Result<File> {
    let mut opts = OpenOptions::new();
    opts.create(true).write(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        opts.mode(0o600);
    }
    opts.open(path)
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum BridgePayload {
    SizeChanged { height: f32 },
    DisplayMode { fullscreen: bool },
    Message { text: String, token: u32 },
    OpenLink { url: String },
    TeardownComplete,
}

fn is_sha256_hex(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn safe_external_url(raw: &str) -> Option<String> {
    let parsed = Url::parse(raw).ok()?;
    matches!(parsed.scheme(), "http" | "https").then(|| parsed.into())
}

wrap_app! {
    struct EngineApp;

    impl App {
        fn on_before_command_line_processing(
            &self,
            _process_type: Option<&CefString>,
            command_line: Option<&mut CommandLine>,
        ) {
            if let Some(cmd) = command_line {
                // Keep OSR rendering deterministic and GPU-independent on Linux Wayland/headless.
                let switches = [
                    "disable-gpu",
                    "disable-gpu-compositing",
                    "disable-background-networking",
                    "disable-sync",
                    "no-first-run",
                ];
                for name in switches {
                    let s = CefString::from(name);
                    cmd.append_switch(Some(&s));
                }
                #[cfg(target_os = "linux")]
                {
                    // Pure Off-Screen Rendering needs no X11/Wayland display socket.
                    let k = CefString::from("ozone-platform");
                    let v = CefString::from("headless");
                    cmd.append_switch_with_value(Some(&k), Some(&v));
                }
            }
        }
    }
}

wrap_render_handler! {
    struct OsrRenderHandler {
        view: Arc<ViewConfig>,
    }

    impl RenderHandler {
        fn view_rect(&self, _browser: Option<&mut Browser>, rect: Option<&mut Rect>) {
            let (w, h, _) = *self.view.size.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(r) = rect {
                r.x = 0;
                r.y = 0;
                r.width = w as i32;
                r.height = h as i32;
            }
        }

        fn screen_info(
            &self,
            _browser: Option<&mut Browser>,
            screen_info: Option<&mut ScreenInfo>,
        ) -> i32 {
            let (w, h, scale) = *self.view.size.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(info) = screen_info {
                info.device_scale_factor = scale;
                info.depth = 24;
                info.depth_per_component = 8;
                info.rect = Rect {
                    x: 0,
                    y: 0,
                    width: w as i32,
                    height: h as i32,
                };
                info.available_rect = info.rect.clone();
                return 1;
            }
            0
        }

        fn on_paint(
            &self,
            _browser: Option<&mut Browser>,
            type_: PaintElementType,
            _dirty_rects: Option<&[Rect]>,
            buffer: *const u8,
            width: i32,
            height: i32,
        ) {
            if type_ != PaintElementType::VIEW || buffer.is_null() || width <= 0 || height <= 0 {
                return;
            }
            let len = (width as usize)
                .saturating_mul(height as usize)
                .saturating_mul(4);
            // SAFETY: CEF guarantees `buffer` points to `width * height * 4` readable BGRA bytes
            // for the duration of `on_paint`.
            let slice = unsafe { std::slice::from_raw_parts(buffer, len) };
            self.view.write_frame(slice, width as u32, height as u32);
        }
    }
}

wrap_life_span_handler! {
    struct OsrLifeSpanHandler {
        view: Arc<ViewConfig>,
    }

    impl LifeSpanHandler {
        fn on_after_created(&self, browser: Option<&mut Browser>) {
            if let Some(browser) = browser {
                *self.view.browser.lock().unwrap_or_else(|e| e.into_inner()) =
                    Some(browser.clone());
            }
        }

        fn on_before_popup(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            _popup_id: i32,
            target_url: Option<&CefString>,
            _target_frame_name: Option<&CefString>,
            _target_disposition: WindowOpenDisposition,
            _user_gesture: i32,
            _popup_features: Option<&PopupFeatures>,
            _window_info: Option<&mut WindowInfo>,
            _client: Option<&mut Option<Client>>,
            _settings: Option<&mut BrowserSettings>,
            _extra_info: Option<&mut Option<cef::DictionaryValue>>,
            _no_javascript_access: Option<&mut i32>,
        ) -> i32 {
            // Never open CEF popups; forward validated http/https URLs to the host.
            if let Some(url) = target_url.and_then(|u| safe_external_url(&u.to_string())) {
                self.view.sink.emit(&McpAppEngineEvent::OpenLink {
                    slot_key: self.view.slot_key.clone(),
                    url,
                });
            }
            1
        }

        fn on_before_close(&self, _browser: Option<&mut Browser>) {
            *self.view.browser.lock().unwrap_or_else(|e| e.into_inner()) = None;
            self.view.cleanup_shm();
            if !self.view.superseded.load(Ordering::Acquire) {
                self.view.sink.emit(&McpAppEngineEvent::Closed {
                    slot_key: self.view.slot_key.clone(),
                });
            }
        }
    }
}

wrap_resource_request_handler! {
    struct OsrResourceRequestHandler {
        view: Arc<ViewConfig>,
    }

    impl ResourceRequestHandler {
        fn on_before_resource_load(
            &self,
            _browser: Option<&mut Browser>,
            frame: Option<&mut Frame>,
            request: Option<&mut Request>,
            _callback: Option<&mut Callback>,
        ) -> ReturnValue {
            if let (Some(frame), Some(request)) = (frame, request) {
                let url = CefString::from(&request.url()).to_string();
                let is_main = frame.is_main() != 0;
                // Only attach the Patterm session cookie on requests to Patterm's own
                // host origin initiated by the host document, or on the sandbox proxy
                // sub-frame navigation itself (`/mcp-app-frame/<64-hex>`), never to
                // external domains or opaque srcdoc subresource fetches.
                let allow_cookie = (is_main && self.view.matches_host_origin(&url))
                    || (request.resource_type() == ResourceType::SUB_FRAME
                        && self.view.is_host_frame_proxy_url(&url));
                if let Some(cookie) = &self.view.cookie
                    && allow_cookie
                {
                    let name = CefString::from("Cookie");
                    let value = CefString::from(cookie.as_str());
                    request.set_header_by_name(Some(&name), Some(&value), 1);
                }
            }
            ReturnValue::CONTINUE
        }
    }
}

wrap_request_handler! {
    struct OsrRequestHandler {
        view: Arc<ViewConfig>,
    }

    impl RequestHandler {
        fn on_before_browse(
            &self,
            _browser: Option<&mut Browser>,
            frame: Option<&mut Frame>,
            request: Option<&mut Request>,
            _user_gesture: i32,
            _is_redirect: i32,
        ) -> i32 {
            let Some(frame) = frame else { return 0 };
            if frame.is_main() == 0 {
                // Subframe navigation is controlled by the HTTP CSP sandbox proxy.
                return 0;
            }
            let Some(request) = request else { return 1 };
            let url = CefString::from(&request.url()).to_string();
            if url == self.view.allowed_url {
                return 0;
            }
            if let Some(external) = safe_external_url(&url) {
                self.view.sink.emit(&McpAppEngineEvent::OpenLink {
                    slot_key: self.view.slot_key.clone(),
                    url: external,
                });
            }
            1
        }

        fn resource_request_handler(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            _request: Option<&mut Request>,
            _is_navigation: i32,
            _is_download: i32,
            _request_initiator: Option<&CefString>,
            _disable_default_handling: Option<&mut i32>,
        ) -> Option<ResourceRequestHandler> {
            Some(OsrResourceRequestHandler::new(self.view.clone()))
        }
    }
}

wrap_load_handler! {
    struct OsrLoadHandler {
        view: Arc<ViewConfig>,
    }

    impl LoadHandler {
        fn on_load_start(
            &self,
            _browser: Option<&mut Browser>,
            frame: Option<&mut Frame>,
            _transition_type: cef::TransitionType,
        ) {
            if let Some(frame) = frame
                && frame.is_main() != 0
            {
                let url = CefString::from(&frame.url()).to_string();
                if self.view.matches_host_origin(&url) {
                    let code = CefString::from(self.view.bridge_script().as_str());
                    let script_url = CefString::from(url.as_str());
                    frame.execute_java_script(Some(&code), Some(&script_url), 1);
                    if let Some(state_js) = self.view.figure_state_script() {
                        let state_code = CefString::from(state_js.as_str());
                        frame.execute_java_script(Some(&state_code), Some(&script_url), 1);
                    }
                }
            }
        }

        fn on_load_end(
            &self,
            _browser: Option<&mut Browser>,
            frame: Option<&mut Frame>,
            _http_status_code: i32,
        ) {
            if let Some(frame) = frame
                && frame.is_main() != 0
            {
                let url = CefString::from(&frame.url()).to_string();
                if self.view.matches_host_origin(&url) {
                    let code = CefString::from(self.view.bridge_script().as_str());
                    let script_url = CefString::from(url.as_str());
                    frame.execute_java_script(Some(&code), Some(&script_url), 1);
                    if let Some(state_js) = self.view.figure_state_script() {
                        let state_code = CefString::from(state_js.as_str());
                        frame.execute_java_script(Some(&state_code), Some(&script_url), 1);
                    }
                }
            }
        }
    }
}

wrap_display_handler! {
    struct OsrDisplayHandler {
        view: Arc<ViewConfig>,
    }

    impl DisplayHandler {
        fn on_console_message(
            &self,
            _browser: Option<&mut Browser>,
            _level: LogSeverity,
            message: Option<&CefString>,
            source: Option<&CefString>,
            _line: i32,
        ) -> i32 {
            let Some(msg) = message.map(|s| s.to_string()) else {
                return 0;
            };
            let prefix = format!("{BRIDGE_PREFIX}{}:", self.view.bridge_token);
            let Some(rest) = msg.strip_prefix(&prefix) else {
                return 0;
            };
            // Double check: bridge messages are accepted ONLY when the source
            // belongs to Patterm's own host origin (never `about:srcdoc`).
            let source_str = source.map(|s| s.to_string()).unwrap_or_default();
            if !self.view.matches_host_origin(&source_str) {
                return 1;
            }
            if let Ok(payload) = serde_json::from_str::<BridgePayload>(rest) {
                match payload {
                    BridgePayload::SizeChanged { height } => {
                        if height.is_finite() {
                            self.view.sink.emit(&McpAppEngineEvent::SizeChanged {
                                slot_key: self.view.slot_key.clone(),
                                height,
                            });
                        }
                    }
                    BridgePayload::DisplayMode { fullscreen } => {
                        self.view.sink.emit(&McpAppEngineEvent::DisplayModeChanged {
                            slot_key: self.view.slot_key.clone(),
                            fullscreen,
                        });
                    }
                    BridgePayload::Message { text, token } => {
                        if !text.trim().is_empty() {
                            self.view.sink.emit(&McpAppEngineEvent::Message {
                                slot_key: self.view.slot_key.clone(),
                                text,
                                token,
                            });
                        }
                    }
                    BridgePayload::OpenLink { url } => {
                        if let Some(safe) = safe_external_url(&url) {
                            self.view.sink.emit(&McpAppEngineEvent::OpenLink {
                                slot_key: self.view.slot_key.clone(),
                                url: safe,
                            });
                        }
                    }
                    BridgePayload::TeardownComplete => {
                        *self
                            .view
                            .teardown_done
                            .lock()
                            .unwrap_or_else(|e| e.into_inner()) = true;
                    }
                }
            }
            1
        }
    }
}

wrap_client! {
    struct OsrClient {
        render: RenderHandler,
        life_span: LifeSpanHandler,
        request: RequestHandler,
        load: LoadHandler,
        display: DisplayHandler,
    }

    impl Client {
        fn render_handler(&self) -> Option<RenderHandler> {
            Some(self.render.clone())
        }

        fn life_span_handler(&self) -> Option<LifeSpanHandler> {
            Some(self.life_span.clone())
        }

        fn request_handler(&self) -> Option<RequestHandler> {
            Some(self.request.clone())
        }

        fn load_handler(&self) -> Option<LoadHandler> {
            Some(self.load.clone())
        }

        fn display_handler(&self) -> Option<DisplayHandler> {
            Some(self.display.clone())
        }
    }
}

fn create_view(view: Arc<ViewConfig>) -> Result<(), String> {
    let mut request_ctx_settings = RequestContextSettings {
        size: std::mem::size_of::<RequestContextSettings>(),
        // Empty cache_path creates an ephemeral in-memory RequestContext
        // isolated from every other MCP App view.
        cache_path: CefString::default(),
        persist_session_cookies: 0,
        ..Default::default()
    };
    let mut request_ctx = cef::request_context_create_context(Some(&request_ctx_settings), None)
        .ok_or_else(|| "could not create isolated CEF RequestContext".to_owned())?;

    let mut client = OsrClient::new(
        OsrRenderHandler::new(view.clone()),
        OsrLifeSpanHandler::new(view.clone()),
        OsrRequestHandler::new(view.clone()),
        OsrLoadHandler::new(view.clone()),
        OsrDisplayHandler::new(view.clone()),
    );
    let window_info = WindowInfo {
        size: std::mem::size_of::<WindowInfo>(),
        windowless_rendering_enabled: 1,
        ..Default::default()
    };
    let browser_settings = BrowserSettings {
        size: std::mem::size_of::<BrowserSettings>(),
        windowless_frame_rate: 60,
        javascript: State::ENABLED,
        local_storage: State::DISABLED,
        ..Default::default()
    };
    let url = CefString::from(view.allowed_url.as_str());
    let ok = cef::browser_host_create_browser(
        Some(&window_info),
        Some(&mut client),
        Some(&url),
        Some(&browser_settings),
        None,
        Some(&mut request_ctx),
    );
    let _ = &mut request_ctx_settings;
    if ok == 0 {
        return Err("cef::browser_host_create_browser returned 0".to_owned());
    }
    Ok(())
}

fn main() {
    // Keep the CEF framework loader alive through `cef::shutdown()`.
    #[cfg(target_os = "macos")]
    let _cef_loader = {
        let exe = std::env::current_exe().unwrap_or_else(|err| {
            eprintln!("patterm-browser-engine: could not resolve current_exe: {err}");
            std::process::exit(1);
        });
        // Main executable lives in `Contents/MacOS/` (`../Frameworks/...`),
        // whereas helper subprocesses live in
        // `Contents/Frameworks/patterm-browser-engine Helper.app/Contents/MacOS/`
        // (`../../../...`).
        let is_helper = exe.parent().is_some_and(|dir| {
            !dir.join("../Frameworks/Chromium Embedded Framework.framework")
                .exists()
        });
        let loader = cef::library_loader::LibraryLoader::new(&exe, is_helper);
        if !loader.load() {
            eprintln!("patterm-browser-engine: failed to load Chromium Embedded Framework");
            std::process::exit(1);
        }
        loader
    };

    let _ = cef::api_hash(cef::sys::CEF_API_VERSION_LAST, 0);
    let args = cef::args::Args::new();
    let mut app = EngineApp::new();
    let exit_code =
        cef::execute_process(Some(args.as_main_args()), Some(&mut app), ptr::null_mut());
    if exit_code >= 0 {
        std::process::exit(exit_code);
    }

    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(PathBuf::from));
    let root_cache_base = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .filter(|p| p.is_dir())
        .unwrap_or_else(std::env::temp_dir);
    let root_cache_dir = root_cache_base.join(format!("patterm-cef-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&root_cache_dir);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let _ = std::fs::set_permissions(&root_cache_dir, std::fs::Permissions::from_mode(0o700));
    }

    let no_sandbox = i32::from(std::env::var("PATTERM_CEF_NO_SANDBOX").as_deref() == Ok("1"));
    #[cfg(target_os = "macos")]
    let (
        browser_subprocess_path,
        framework_dir_path,
        main_bundle_path,
        resources_dir_path,
        locales_dir_path,
    ) = {
        let contents_dir = exe_dir.as_ref().and_then(|d| d.parent());
        let helper = contents_dir
            .map(|c| {
                c.join("Frameworks/patterm-browser-engine Helper.app/Contents/MacOS/patterm-browser-engine Helper")
            })
            .filter(|p| p.is_file())
            .and_then(|p| p.canonicalize().ok().or(Some(p)))
            .map(|p| CefString::from(p.to_string_lossy().as_ref()))
            .unwrap_or_default();
        let framework = contents_dir
            .map(|c| c.join("Frameworks/Chromium Embedded Framework.framework"))
            .filter(|p| p.is_dir())
            .and_then(|p| p.canonicalize().ok().or(Some(p)))
            .map(|p| CefString::from(p.to_string_lossy().as_ref()))
            .unwrap_or_default();
        let bundle_root = contents_dir
            .and_then(|c| c.parent())
            .filter(|p| p.is_dir())
            .and_then(|p| p.canonicalize().ok().or(Some(p.to_path_buf())))
            .map(|p| CefString::from(p.to_string_lossy().as_ref()))
            .unwrap_or_default();
        (
            helper,
            framework,
            bundle_root,
            CefString::default(),
            CefString::default(),
        )
    };
    #[cfg(not(target_os = "macos"))]
    let (
        browser_subprocess_path,
        framework_dir_path,
        main_bundle_path,
        resources_dir_path,
        locales_dir_path,
    ) = (
        CefString::default(),
        CefString::default(),
        CefString::default(),
        exe_dir
            .as_ref()
            .map(|d| CefString::from(d.to_string_lossy().as_ref()))
            .unwrap_or_default(),
        exe_dir
            .as_ref()
            .map(|d| CefString::from(d.join("locales").to_string_lossy().as_ref()))
            .unwrap_or_default(),
    );
    let settings = Settings {
        size: std::mem::size_of::<Settings>(),
        no_sandbox,
        windowless_rendering_enabled: 1,
        multi_threaded_message_loop: 0,
        external_message_pump: 0,
        browser_subprocess_path,
        root_cache_path: CefString::from(root_cache_dir.to_string_lossy().as_ref()),
        framework_dir_path,
        main_bundle_path,
        resources_dir_path,
        locales_dir_path,
        log_severity: LogSeverity::ERROR,
        ..Default::default()
    };
    if cef::initialize(
        Some(args.as_main_args()),
        Some(&settings),
        Some(&mut app),
        ptr::null_mut(),
    ) == 0
    {
        eprintln!("patterm-browser-engine: cef::initialize failed");
        std::process::exit(1);
    }

    let sink = EventSink::new();
    let (tx, rx) = mpsc::channel::<McpAppEngineCommand>();
    std::thread::spawn(move || {
        let stdin = io::stdin();
        for line in stdin.lock().lines() {
            let Ok(line) = line else { break };
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Ok(cmd) = serde_json::from_str::<McpAppEngineCommand>(trimmed) {
                let stop = matches!(cmd, McpAppEngineCommand::Shutdown);
                if tx.send(cmd).is_err() || stop {
                    break;
                }
            }
        }
        let _ = tx.send(McpAppEngineCommand::Shutdown);
    });

    sink.emit(&McpAppEngineEvent::Ready {
        version: env!("CARGO_PKG_VERSION").to_owned(),
    });

    let mut views: HashMap<String, Arc<ViewConfig>> = HashMap::new();
    let mut closing: Vec<Arc<ViewConfig>> = Vec::new();
    let mut shutting_down = false;
    let mut idle_since: Option<Instant> = Some(Instant::now());

    loop {
        while let Ok(cmd) = rx.try_recv() {
            match cmd {
                McpAppEngineCommand::Open {
                    slot_key,
                    url,
                    host_origin,
                    cookie,
                    shm_path,
                    width,
                    height,
                    scale_factor,
                } => {
                    idle_since = None;
                    let view = Arc::new(ViewConfig::new(
                        OpenSpec {
                            slot_key: slot_key.clone(),
                            allowed_url: url.clone(),
                            host_origin,
                            cookie,
                            shm_base: PathBuf::from(shm_path),
                            width,
                            height,
                            scale_factor,
                        },
                        sink.clone(),
                    ));
                    if !view.is_allowed_app_url(&url) {
                        sink.emit(&McpAppEngineEvent::Error {
                            slot_key: Some(slot_key),
                            message: "Refused off-origin or invalid MCP App URL".to_owned(),
                        });
                        continue;
                    }
                    if let Some(old) = views.remove(&slot_key) {
                        old.superseded.store(true, Ordering::Release);
                        begin_close(&old);
                        closing.push(old);
                    }
                    if let Err(message) = create_view(view.clone()) {
                        sink.emit(&McpAppEngineEvent::Error {
                            slot_key: Some(slot_key),
                            message,
                        });
                    } else {
                        views.insert(slot_key, view);
                    }
                }
                McpAppEngineCommand::Resize {
                    slot_key,
                    width,
                    height,
                    scale_factor,
                } => {
                    if let Some(view) = views.get(&slot_key) {
                        *view.size.lock().unwrap_or_else(|e| e.into_inner()) = (
                            width.clamp(64, MAX_DIMENSION),
                            height.clamp(64, MAX_DIMENSION),
                            scale_factor.clamp(0.5, 4.0),
                        );
                        if let Some(host) = view.host() {
                            host.notify_screen_info_changed();
                            host.was_resized();
                        }
                    }
                }
                McpAppEngineCommand::MouseMove {
                    slot_key,
                    x,
                    y,
                    leave,
                    modifiers,
                } => {
                    if let Some(host) = views.get(&slot_key).and_then(|v| v.host()) {
                        let ev = MouseEvent { x, y, modifiers };
                        host.send_mouse_move_event(Some(&ev), i32::from(leave));
                    }
                }
                McpAppEngineCommand::MouseButton {
                    slot_key,
                    x,
                    y,
                    button,
                    up,
                    click_count,
                    modifiers,
                } => {
                    if let Some(host) = views.get(&slot_key).and_then(|v| v.host()) {
                        let ev = MouseEvent { x, y, modifiers };
                        let btn = match button {
                            McpAppMouseButton::Left => MouseButtonType::LEFT,
                            McpAppMouseButton::Middle => MouseButtonType::MIDDLE,
                            McpAppMouseButton::Right => MouseButtonType::RIGHT,
                        };
                        host.send_mouse_click_event(Some(&ev), btn, i32::from(up), click_count);
                    }
                }
                McpAppEngineCommand::Wheel {
                    slot_key,
                    x,
                    y,
                    delta_x,
                    delta_y,
                    modifiers,
                } => {
                    if let Some(host) = views.get(&slot_key).and_then(|v| v.host()) {
                        let ev = MouseEvent { x, y, modifiers };
                        host.send_mouse_wheel_event(Some(&ev), delta_x, delta_y);
                    }
                }
                McpAppEngineCommand::Key {
                    slot_key,
                    kind,
                    windows_key_code,
                    character,
                    modifiers,
                } => {
                    if let Some(host) = views.get(&slot_key).and_then(|v| v.host()) {
                        let ch = character.map(|c| c as u16).unwrap_or(0);
                        let ev = KeyEvent {
                            size: std::mem::size_of::<KeyEvent>(),
                            type_: match kind {
                                McpAppKeyKind::KeyDown => KeyEventType::RAWKEYDOWN,
                                McpAppKeyKind::KeyUp => KeyEventType::KEYUP,
                                McpAppKeyKind::Char => KeyEventType::CHAR,
                            },
                            modifiers,
                            windows_key_code,
                            character: ch,
                            unmodified_character: ch,
                            ..Default::default()
                        };
                        host.send_key_event(Some(&ev));
                    }
                }
                McpAppEngineCommand::Text { slot_key, text } => {
                    if let Some(host) = views.get(&slot_key).and_then(|v| v.host()) {
                        for unit in text.encode_utf16() {
                            let ev = KeyEvent {
                                size: std::mem::size_of::<KeyEvent>(),
                                type_: KeyEventType::CHAR,
                                windows_key_code: i32::from(unit),
                                character: unit,
                                unmodified_character: unit,
                                ..Default::default()
                            };
                            host.send_key_event(Some(&ev));
                        }
                    }
                }
                McpAppEngineCommand::Focus { slot_key, focused } => {
                    if let Some(host) = views.get(&slot_key).and_then(|v| v.host()) {
                        host.set_focus(i32::from(focused));
                    }
                }
                McpAppEngineCommand::SetDisplayMode {
                    slot_key,
                    fullscreen,
                } => {
                    if let Some(frame) = views.get(&slot_key).and_then(|v| v.main_frame()) {
                        let mode = if fullscreen { "fullscreen" } else { "inline" };
                        let js = format!(
                            "window.__pattermNativeSetDisplayMode && window.__pattermNativeSetDisplayMode('{mode}');"
                        );
                        let code = CefString::from(js.as_str());
                        frame.execute_java_script(Some(&code), None, 1);
                    }
                }
                McpAppEngineCommand::SetFigureState {
                    slot_key,
                    answers,
                    can_answer,
                } => {
                    if let Some(view) = views.get(&slot_key) {
                        *view.figure_state.lock().unwrap_or_else(|e| e.into_inner()) =
                            Some((answers, can_answer));
                        if let (Some(frame), Some(js)) =
                            (view.main_frame(), view.figure_state_script())
                        {
                            let code = CefString::from(js.as_str());
                            frame.execute_java_script(Some(&code), None, 1);
                        }
                    }
                }
                McpAppEngineCommand::ResolveMessage {
                    slot_key,
                    token,
                    accepted,
                } => {
                    if let Some(frame) = views.get(&slot_key).and_then(|v| v.main_frame()) {
                        let js = format!(
                            "window.__pattermNativeResolveMessage && window.__pattermNativeResolveMessage({token}, {accepted});"
                        );
                        let code = CefString::from(js.as_str());
                        frame.execute_java_script(Some(&code), None, 1);
                    }
                }
                McpAppEngineCommand::Close { slot_key } => {
                    if let Some(view) = views.remove(&slot_key) {
                        begin_close(&view);
                        closing.push(view);
                    }
                    if views.is_empty() && idle_since.is_none() {
                        idle_since = Some(Instant::now());
                    }
                }
                McpAppEngineCommand::Shutdown => {
                    shutting_down = true;
                    for (_, view) in views.drain() {
                        begin_close(&view);
                        closing.push(view);
                    }
                }
            }
        }

        // Complete bounded teardowns and reap closed browsers.
        closing.retain(|view| {
            let has_browser = view.browser.lock().map(|g| g.is_some()).unwrap_or(false);
            if !has_browser {
                return false;
            }
            let done = *view.teardown_done.lock().unwrap_or_else(|e| e.into_inner());
            let timed_out = view
                .closing_since
                .lock()
                .ok()
                .and_then(|g| *g)
                .is_some_and(|t| t.elapsed() >= TEARDOWN_TIMEOUT);
            if (done || timed_out)
                && let Some(host) = view.host()
            {
                host.close_browser(1);
            }
            true
        });

        cef::do_message_loop_work();

        if shutting_down && closing.is_empty() {
            break;
        }
        if views.is_empty()
            && closing.is_empty()
            && idle_since.is_some_and(|t| t.elapsed() >= IDLE_EXIT_TIMEOUT)
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(8));
    }

    cef::shutdown();
    let _ = std::fs::remove_dir_all(&root_cache_dir);
}

fn begin_close(view: &ViewConfig) {
    *view.closing_since.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
    if let Some(frame) = view.main_frame() {
        let code =
            CefString::from("window.__pattermNativeTeardown && window.__pattermNativeTeardown();");
        frame.execute_java_script(Some(&code), None, 1);
    }
}
