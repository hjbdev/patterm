//! `html_preview`: draws an agent's page in headless Chrome as the reply
//! column would, then screenshots it. Each preview gets its own Chrome and
//! throwaway profile, never an agent's browser. The page loads into the
//! figure frame under the frame's own sandboxed policy, served to Chrome
//! from an address that never reaches the network.

use std::path::Path;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use base64::Engine as _;
use serde::Serialize;
use serde_json::{Value, json};
use tokio::sync::{Semaphore, mpsc};

use super::cdp::{Cdp, CdpEvent};
use super::{Browsers, GroupGuard, STOP_WAIT, wait_for_port};
use crate::app::App;
use crate::http::frontend::{FIGURE_FRAME_CSP, FIGURE_FRAME_HTML};

pub const WIDTH: (u32, u32, u32) = (240, 1600, 728);
const MAX_CAPTURE_HEIGHT: u32 = 4000;
const CAPTURE_TIMEOUT: Duration = Duration::from_secs(20);
const MAX_CONSOLE_MESSAGES: usize = 20;
const MAX_CONSOLE_CHARS: usize = 500;
const FRAME_URL: &str = "https://figure.patterm.invalid/";
/// The reply column's background.
const BACKGROUND: (u8, u8, u8) = (0x15, 0x15, 0x15);

static SLOTS: LazyLock<Semaphore> = LazyLock::new(|| Semaphore::new(2));

#[derive(Clone, Debug, Serialize)]
pub struct ConsoleMessage {
    pub level: &'static str,
    pub text: String,
}

#[derive(Debug)]
pub struct Preview {
    pub width: u32,
    pub content_height: u32,
    pub captured_height: u32,
    pub png: String,
    pub console: Vec<ConsoleMessage>,
}

const STOPPING: &str = "Patterm is shutting down";

/// Draws `html`, already prepared with the theme and bootstrap, `width`
/// pixels wide. A preview waits for a slot as part of its caller, so one
/// whose caller gives up leaves the queue; once admitted, the service owns
/// the capture, so its Chrome and profile never outlive it.
pub async fn capture(app: &App, html: String, width: u32) -> Result<Preview, String> {
    let mut stop = app.browsers.stop.subscribe();
    let slot = tokio::select! {
        _ = stop.wait_for(|stopped| *stopped) => return Err(STOPPING.to_owned()),
        slot = SLOTS.acquire() => slot.map_err(|_| STOPPING.to_owned())?,
    };
    let app = app.clone();
    tokio::spawn(async move {
        let _slot = slot;
        capture_owned(&app, &html, width).await
    })
    .await
    .map_err(|error| error.to_string())?
}

async fn capture_owned(app: &App, html: &str, width: u32) -> Result<Preview, String> {
    let browsers = &app.browsers;
    let mut stop = browsers.stop.subscribe();
    let _previewing = Previewing::new(browsers);
    if browsers.disposed.load(std::sync::atomic::Ordering::Acquire) {
        return Err(STOPPING.to_owned());
    }
    let chrome = tokio::select! {
        _ = stop.wait_for(|stopped| *stopped) => return Err(STOPPING.to_owned()),
        chrome = browsers.installer.ensure(&app.http, &|| {}) => chrome?,
    };
    let profile = browsers
        .previews()
        .join(format!("{:016x}", rand::random::<u64>()));
    tokio::fs::create_dir_all(&profile)
        .await
        .map_err(|error| error.to_string())?;
    let mut command = tokio::process::Command::new(&chrome.executable);
    command
        .args([
            "--headless=new",
            "--remote-debugging-port=0",
            "--remote-debugging-address=127.0.0.1",
            &format!("--user-data-dir={}", profile.display()),
            "--no-first-run",
            "--no-default-browser-check",
            "--disable-extensions",
            "--hide-scrollbars",
            "--mute-audio",
            "--enable-unsafe-swiftshader",
            "--password-store=basic",
            "about:blank",
        ])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true);
    let (mut child, _group) =
        patterm_platform::process::spawn_group(&mut command).map_err(|error| error.to_string())?;
    let pid = child.id();
    let mut guard = GroupGuard::new(browsers, pid);
    let drawn = async {
        let (port, path) = wait_for_port(&profile.join("DevToolsActivePort"), &mut child).await?;
        let (cdp, events) = Cdp::connect(&format!("ws://127.0.0.1:{port}{path}")).await?;
        let drawn = tokio::time::timeout(CAPTURE_TIMEOUT, draw(&cdp, events, html, width)).await;
        cdp.close().await;
        drawn.unwrap_or_else(|_| {
            Err(format!(
                "html_preview: the page did not finish drawing within {} s",
                CAPTURE_TIMEOUT.as_secs()
            ))
        })
    }
    .await;
    crate::util::kill_process_group(pid);
    if tokio::time::timeout(STOP_WAIT, child.wait()).await.is_ok() {
        guard.disarm();
    }
    remove(&profile).await;
    drawn
}

/// Counts a preview as drawing until it is dropped, for shutdown to wait on.
struct Previewing<'a>(&'a Browsers);

impl<'a> Previewing<'a> {
    fn new(browsers: &'a Browsers) -> Self {
        browsers.previewing.send_modify(|count| *count += 1);
        Self(browsers)
    }
}

impl Drop for Previewing<'_> {
    fn drop(&mut self) {
        self.0
            .previewing
            .send_modify(|count| *count = count.saturating_sub(1));
    }
}

async fn remove(profile: &Path) {
    // Chrome may still be writing as it dies.
    for _ in 0..3 {
        if tokio::fs::remove_dir_all(profile).await.is_ok() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

/// Removes previews' profiles left by a crash.
pub async fn clear(browsers: &Browsers) {
    let _ = tokio::fs::remove_dir_all(browsers.previews()).await;
}

async fn draw(
    cdp: &Arc<Cdp>,
    events: mpsc::UnboundedReceiver<CdpEvent>,
    html: &str,
    width: u32,
) -> Result<Preview, String> {
    let created = cdp
        .send("Target.createTarget", json!({ "url": "about:blank" }), None)
        .await?;
    let target = created["targetId"].as_str().unwrap_or_default().to_owned();
    let attached = cdp
        .send(
            "Target.attachToTarget",
            json!({ "targetId": target, "flatten": true }),
            None,
        )
        .await?;
    let Some(session) = attached["sessionId"].as_str().map(str::to_owned) else {
        return Err("Could not open a page to draw in".to_owned());
    };
    let console = Arc::new(Mutex::new(Vec::new()));
    let watcher = tokio::spawn(watch(
        Arc::clone(cdp),
        events,
        session.clone(),
        target,
        Arc::clone(&console),
    ));
    let drawn = async {
        let page = Some(session.as_str());
        cdp.send(
            "Fetch.enable",
            json!({ "patterns": [{ "urlPattern": "*", "resourceType": "Document", "requestStage": "Request" }] }),
            page,
        )
        .await?;
        cdp.send("Runtime.enable", json!({}), page).await?;
        cdp.send("Page.enable", json!({}), page).await?;
        resize(cdp, page, width, 800).await?;
        let (r, g, b) = BACKGROUND;
        cdp.send(
            "Emulation.setDefaultBackgroundColorOverride",
            json!({ "color": { "r": r, "g": g, "b": b, "a": 1 } }),
            page,
        )
        .await?;
        let navigated = cdp
            .send("Page.navigate", json!({ "url": FRAME_URL }), page)
            .await?;
        if let Some(error) = navigated["errorText"].as_str() {
            return Err(format!("Could not load the figure frame: {error}"));
        }
        while evaluate(cdp, page, "document.readyState === 'complete' && location.href === '__FRAME__'".replace("__FRAME__", FRAME_URL).as_str()).await? != json!(true) {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let html = serde_json::to_string(html).map_err(|error| error.to_string())?;
        evaluate(
            cdp,
            page,
            &format!("window.postMessage({{ source: 'patterm-host', type: 'render', html: {html} }}, '*'); undefined"),
        )
        .await?;
        while evaluate(
            cdp,
            page,
            "document.readyState === 'complete' && Boolean(document.getElementById('patterm-theme'))",
        )
        .await?
            != json!(true)
        {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        evaluate(cdp, page, "document.fonts.ready.then(() => true)").await?;
        // First animation frames and chart libraries settle.
        tokio::time::sleep(Duration::from_millis(500)).await;
        let measured = evaluate(
            cdp,
            page,
            "Math.ceil(Math.max(document.documentElement.getBoundingClientRect().height, document.body ? document.body.scrollHeight : 0))",
        )
        .await?;
        let content_height = measured
            .as_f64()
            .filter(|height| height.is_finite() && *height >= 0.0)
            .map_or(0, |height| {
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "a page height")]
                let height = height.min(f64::from(u32::MAX)) as u32;
                height
            });
        let captured_height = content_height.clamp(1, MAX_CAPTURE_HEIGHT);
        resize(cdp, page, width, captured_height).await?;
        tokio::time::sleep(Duration::from_millis(200)).await;
        let shot = cdp
            .send(
                "Page.captureScreenshot",
                json!({
                    "format": "png",
                    "clip": { "x": 0, "y": 0, "width": width, "height": captured_height, "scale": 1 },
                }),
                page,
            )
            .await?;
        let png = shot["data"]
            .as_str()
            .filter(|data| base64::engine::general_purpose::STANDARD.decode(data).is_ok())
            .ok_or("The page could not be captured")?
            .to_owned();
        Ok::<_, String>((content_height, captured_height, png))
    }
    .await;
    watcher.abort();
    let (content_height, captured_height, png) = drawn?;
    let console = console
        .lock()
        .map(|console| console.clone())
        .unwrap_or_default();
    Ok(Preview {
        width,
        content_height,
        captured_height,
        png,
        console,
    })
}

async fn resize(cdp: &Cdp, page: Option<&str>, width: u32, height: u32) -> Result<(), String> {
    cdp.send(
        "Emulation.setDeviceMetricsOverride",
        json!({ "width": width, "height": height, "deviceScaleFactor": 1, "mobile": false }),
        page,
    )
    .await
    .map(drop)
}

/// A script's value, waiting for it if it is a promise.
async fn evaluate(cdp: &Cdp, page: Option<&str>, expression: &str) -> Result<Value, String> {
    let reply = cdp
        .send(
            "Runtime.evaluate",
            json!({ "expression": expression, "returnByValue": true, "awaitPromise": true }),
            page,
        )
        .await?;
    if let Some(details) = reply.get("exceptionDetails") {
        return Err(format!(
            "The figure frame failed: {}",
            details["exception"]["description"]
                .as_str()
                .or_else(|| details["text"].as_str())
                .unwrap_or("an error")
        ));
    }
    Ok(reply["result"]["value"].clone())
}

/// Serves the figure frame, keeps the page from navigating away, and
/// collects what it logs.
async fn watch(
    cdp: Arc<Cdp>,
    mut events: mpsc::UnboundedReceiver<CdpEvent>,
    session: String,
    main_frame: String,
    console: Arc<Mutex<Vec<ConsoleMessage>>>,
) {
    let log = |level: &'static str, text: String| {
        if let Ok(mut console) = console.lock()
            && console.len() < MAX_CONSOLE_MESSAGES
        {
            console.push(ConsoleMessage {
                level,
                text: text.chars().take(MAX_CONSOLE_CHARS).collect(),
            });
        }
    };
    while let Some(event) = events.recv().await {
        if event.session_id.as_deref() != Some(session.as_str()) {
            continue;
        }
        match event.method.as_str() {
            "Fetch.requestPaused" => {
                let request = event.params["requestId"].clone();
                let url = event.params["request"]["url"].as_str().unwrap_or_default();
                let (method, params) = if url == FRAME_URL {
                    let headers = [
                        ("Content-Type", "text/html; charset=utf-8"),
                        ("Content-Security-Policy", FIGURE_FRAME_CSP_PREVIEW.as_str()),
                        ("Cache-Control", "no-store"),
                    ]
                    .map(|(name, value)| json!({ "name": name, "value": value }));
                    (
                        "Fetch.fulfillRequest",
                        json!({
                            "requestId": request,
                            "responseCode": 200,
                            "responseHeaders": headers,
                            "body": base64::engine::general_purpose::STANDARD.encode(FIGURE_FRAME_HTML),
                        }),
                    )
                } else if event.params["frameId"].as_str() == Some(main_frame.as_str()) {
                    (
                        "Fetch.failRequest",
                        json!({ "requestId": request, "errorReason": "BlockedByClient" }),
                    )
                } else {
                    ("Fetch.continueRequest", json!({ "requestId": request }))
                };
                let cdp = Arc::clone(&cdp);
                let session = session.clone();
                tokio::spawn(async move {
                    let _ = cdp.send(method, params, Some(&session)).await;
                });
            }
            "Runtime.consoleAPICalled" => {
                let level = match event.params["type"].as_str() {
                    Some("warning") => "warning",
                    Some("error" | "assert") => "error",
                    Some("debug") => "debug",
                    _ => "info",
                };
                let text: Vec<String> = event.params["args"]
                    .as_array()
                    .map(|args| args.iter().map(argument).collect())
                    .unwrap_or_default();
                log(level, text.join(" "));
            }
            "Runtime.exceptionThrown" => {
                let details = &event.params["exceptionDetails"];
                let text = details["text"].as_str().unwrap_or("Uncaught");
                let text = match details["exception"]["description"]
                    .as_str()
                    .and_then(|description| description.lines().next())
                {
                    Some(first) => format!("{text} {first}"),
                    None => text.to_owned(),
                };
                log("error", text);
            }
            _ => {}
        }
    }
}

/// A console argument as Chrome's console shows it in one line.
fn argument(value: &Value) -> String {
    match &value["value"] {
        Value::String(text) => text.clone(),
        Value::Null => value["description"]
            .as_str()
            .or_else(|| value["type"].as_str())
            .unwrap_or_default()
            .to_owned(),
        other => other.to_string(),
    }
}

/// The frame's policy, without `frame-ancestors`, which a top-level page
/// ignores.
static FIGURE_FRAME_CSP_PREVIEW: LazyLock<String> = LazyLock::new(|| {
    FIGURE_FRAME_CSP
        .split("; ")
        .filter(|part| !part.starts_with("frame-ancestors"))
        .collect::<Vec<_>>()
        .join("; ")
});
