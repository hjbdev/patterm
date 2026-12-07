//! One Chrome per agent session, launched on first use. On Linux it runs
//! headed on a shared virtual display, which sites find harder to tell from
//! a person than headless Chrome; without Xvfb it runs headless. Agents
//! drive it over CDP; Patterm attaches only to stream what it shows, to pass
//! on the user's input, and to type secrets the user allowed.
//!
//! This module dispatches [`BrowserHelpRequested`], [`BrowserHelpSettled`]
//! and [`BrowserAgentMessage`]; `notifications::listeners` raises the
//! "Needs you in its browser" notification and writes the `[browser] ..`
//! messages into the agent's conversation, as the TypeScript server did.

pub mod cdp;
pub mod chrome;
pub mod preview;
pub mod socket;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use jiff::Timestamp;
use patterm_protocol::browser::{
    BrowserFrame, BrowserHelpRequest, BrowserInput, BrowserState, BrowserTab, ChromeInstallState,
};
use patterm_protocol::changes::ChangeTopic;
use serde_json::{Value, json};
use tokio::io::AsyncBufReadExt as _;
use tokio::sync::{mpsc, watch};

use self::cdp::{Cdp, CdpEvent};
use self::chrome::{ChromeInstaller, InstalledChrome};
use crate::app::App;
use crate::database::Database;
use crate::error::{AppError, AppResult};
use crate::events::{
    self, BrowserAgentMessage, BrowserHelpRequested, BrowserHelpSettled, DataChanged,
};
use crate::secrets::BrowserFill;

pub const VIEWPORT: (u32, u32) = (1366, 900);
const STARTUP_TIMEOUT: Duration = Duration::from_secs(20);
/// The screencast stops this long after the last viewer asked for a frame.
const VIEWER_IDLE: Duration = Duration::from_secs(15);
/// Browsers idle this long stop; their profiles stay, so the next
/// `browser_open` resumes where they were.
const DEFAULT_IDLE_RETIRE: Duration = Duration::from_secs(20 * 60);
const INPUT_WAIT: Duration = Duration::from_secs(3);
const STOP_WAIT: Duration = Duration::from_secs(5);
const TICK: Duration = Duration::from_secs(5);

/// The browser service's state for one session.
#[derive(Debug)]
struct Managed {
    session_id: String,
    process_id: String,
    headed: bool,
    version: String,
    cdp_url: String,
    /// Chrome's process group, which stopping kills if Chrome won't close.
    pid: Option<u32>,
    cdp: Arc<Cdp>,
    view: Mutex<View>,
    /// One screencast change at a time.
    switching: tokio::sync::Mutex<()>,
    /// The newest frame's number, for viewers waiting on one.
    frames: watch::Sender<u64>,
    /// Becomes true when Chrome exits.
    exited: watch::Receiver<bool>,
    display: bool,
    stopping: AtomicBool,
}

#[derive(Debug)]
struct View {
    /// In the order Chrome opened them.
    tabs: Vec<BrowserTab>,
    /// The tab the user watches. It follows the newest tab until the user
    /// picks one.
    active: Option<String>,
    pinned: bool,
    /// The streamed tab and its CDP session.
    screencast: Option<(String, String)>,
    frame: Option<BrowserFrame>,
    watched_at: Instant,
    last_activity: Instant,
    help: Option<BrowserHelpRequest>,
    waiting: usize,
}

impl Managed {
    fn view(&self) -> std::sync::MutexGuard<'_, View> {
        crate::util::lock(&self.view)
    }

    fn touch(&self) {
        self.view().last_activity = Instant::now();
    }
}

#[derive(Debug)]
struct Display {
    name: String,
    child: tokio::process::Child,
    refs: usize,
}

/// What `browser_open` tells the agent.
#[derive(Clone, Debug, serde::Serialize)]
pub struct Opened {
    pub cdp_url: String,
    pub websocket_url: String,
    pub headed: bool,
    pub chrome_version: String,
}

#[derive(Debug)]
pub struct Browsers {
    directory: PathBuf,
    installer: ChromeInstaller,
    browsers: Mutex<HashMap<String, Arc<Managed>>>,
    /// One launch at a time; the first may download Chrome.
    launch: tokio::sync::Mutex<()>,
    launching: Mutex<Vec<String>>,
    display: tokio::sync::Mutex<Option<Display>>,
    /// Frame numbers only ever rise, across browsers and restarts, so a
    /// viewer's cursor from an earlier browser never hides a new one's frames.
    frame_seq: Arc<AtomicU64>,
    disposed: AtomicBool,
    idle_retire: Duration,
    stop: watch::Sender<bool>,
    /// Process groups of Chrome still starting, or drawing a preview,
    /// which shutdown kills.
    children: Mutex<Vec<u32>>,
    /// Previews drawing now, which shutdown waits for.
    previewing: watch::Sender<usize>,
}

/// Kills a Chrome's process group if dropped while armed, such as when
/// shutdown abandons the task that started it. Disarm it once the process
/// is reaped or handed to a managed browser.
struct GroupGuard<'a> {
    browsers: &'a Browsers,
    pid: Option<u32>,
}

impl<'a> GroupGuard<'a> {
    fn new(browsers: &'a Browsers, pid: Option<u32>) -> Self {
        if let (Some(pid), Ok(mut children)) = (pid, browsers.children.lock()) {
            children.push(pid);
        }
        Self { browsers, pid }
    }

    fn disarm(&mut self) {
        if let (Some(pid), Ok(mut children)) = (self.pid.take(), self.browsers.children.lock()) {
            children.retain(|child| *child != pid);
        }
    }
}

impl Drop for GroupGuard<'_> {
    fn drop(&mut self) {
        let pid = self.pid;
        self.disarm();
        crate::util::kill_process_group(pid);
    }
}

impl Browsers {
    /// `directory` holds Chrome and the profiles. `idle_retire` of zero
    /// keeps idle browsers running.
    pub fn new(directory: &Path, idle_retire: Option<Duration>) -> Self {
        Self::with_installer(
            directory,
            ChromeInstaller::new(directory.join("chrome")),
            idle_retire,
        )
    }

    pub fn with_installer(
        directory: &Path,
        installer: ChromeInstaller,
        idle_retire: Option<Duration>,
    ) -> Self {
        let now = Timestamp::now().as_millisecond();
        Self {
            directory: directory.to_path_buf(),
            installer,
            browsers: Mutex::default(),
            launch: tokio::sync::Mutex::new(()),
            launching: Mutex::default(),
            display: tokio::sync::Mutex::new(None),
            frame_seq: Arc::new(AtomicU64::new(u64::try_from(now).unwrap_or(0))),
            disposed: AtomicBool::new(false),
            idle_retire: idle_retire.unwrap_or(DEFAULT_IDLE_RETIRE),
            stop: watch::channel(false).0,
            children: Mutex::default(),
            previewing: watch::channel(0).0,
        }
    }

    pub fn installer(&self) -> &ChromeInstaller {
        &self.installer
    }

    fn previews(&self) -> PathBuf {
        self.directory.join("previews")
    }

    fn profiles(&self) -> PathBuf {
        self.directory.join("profiles")
    }

    fn get(&self, session_id: &str) -> Option<Arc<Managed>> {
        self.browsers
            .lock()
            .ok()
            .and_then(|browsers| browsers.get(session_id).cloned())
    }

    fn require(&self, session_id: &str) -> AppResult<Arc<Managed>> {
        self.get(session_id)
            .ok_or_else(|| AppError::refused("This agent has no browser open"))
    }

    /// Starts the session's browser if needed and says how to reach it.
    pub async fn open(&self, app: &App, session_id: &str, process_id: &str) -> AppResult<Opened> {
        let browser = self.ensure(app, session_id, process_id).await?;
        browser.touch();
        let websocket_url = app
            .http
            .get(format!("{}/json/version", browser.cdp_url))
            .total_timeout(Duration::from_secs(10))
            .send()
            .await
            .ok()
            .and_then(|response| response.json::<Value>().ok())
            .and_then(|version| version["webSocketDebuggerUrl"].as_str().map(str::to_owned))
            .unwrap_or_default();
        Ok(Opened {
            cdp_url: browser.cdp_url.clone(),
            websocket_url,
            headed: browser.headed,
            chrome_version: browser.version.clone(),
        })
    }

    pub fn state(&self, session_id: &str) -> BrowserState {
        let install = self.installer.state();
        let Some(browser) = self.get(session_id) else {
            return BrowserState {
                running: false,
                headed: false,
                version: match &install {
                    ChromeInstallState::Installed { version } => Some(version.clone()),
                    _ => None,
                },
                install,
                tabs: Vec::new(),
                active_target_id: None,
                help: None,
            };
        };
        let view = browser.view();
        BrowserState {
            running: true,
            headed: browser.headed,
            version: Some(browser.version.clone()),
            install,
            tabs: view.tabs.clone(),
            active_target_id: view.active.clone(),
            help: view.help.clone(),
        }
    }

    /// The newest frame after `after`, waiting up to `wait` for one. Asking
    /// keeps the screencast running; it stops when nobody has asked for a
    /// while.
    pub async fn frame(&self, session_id: &str, after: u64, wait: Duration) -> BrowserFrame {
        let nothing = BrowserFrame {
            seq: after,
            data: None,
            width: None,
            height: None,
            target_id: None,
        };
        let Some(browser) = self.get(session_id) else {
            return nothing;
        };
        let newer = |browser: &Managed| {
            let mut view = browser.view();
            view.watched_at = Instant::now();
            view.last_activity = view.watched_at;
            view.frame.clone().filter(|frame| frame.seq > after)
        };
        self.ensure_screencast(&browser, false).await;
        if let Some(frame) = newer(&browser) {
            return frame;
        }
        let mut frames = browser.frames.subscribe();
        browser.view().waiting += 1;
        let _ = tokio::time::timeout(wait, async {
            while frames.changed().await.is_ok() {
                if *frames.borrow() > after || browser.stopping.load(Ordering::Acquire) {
                    return;
                }
            }
        })
        .await;
        browser.view().waiting -= 1;
        newer(&browser).unwrap_or(nothing)
    }

    /// Input waits briefly for the watched tab to attach, never long enough
    /// to hold up the other requests on the user's connection.
    pub async fn input(&self, session_id: &str, input: BrowserInput) -> AppResult<()> {
        let browser = self.require(session_id)?;
        browser.touch();
        let _ = tokio::time::timeout(INPUT_WAIT, self.ensure_screencast(&browser, false)).await;
        let Some((_, target)) = browser.view().screencast.clone() else {
            return Err(AppError::refused("The browser has no open tab"));
        };
        let (method, params) = match input {
            BrowserInput::Text { text } => ("Input.insertText", json!({ "text": text })),
            key @ BrowserInput::Key { .. } => ("Input.dispatchKeyEvent", without_kind(&key)),
            mouse @ BrowserInput::Mouse { .. } => {
                let mut params = without_kind(&mouse);
                for (field, default) in [
                    ("button", json!("none")),
                    ("deltaX", json!(0)),
                    ("deltaY", json!(0)),
                ] {
                    if params.get(field).is_none() {
                        params[field] = default;
                    }
                }
                ("Input.dispatchMouseEvent", params)
            }
        };
        browser
            .cdp
            .send(method, params, Some(&target))
            .await
            .map(drop)
            .map_err(AppError::refused)
    }

    /// Types a secret into a field, so it never passes through the agent.
    /// The page must be on a site the user allowed for the secret, checked
    /// in the page itself, not from the tab list. The value is read only
    /// once the page passes, since its scripts can stall the checks past
    /// the secret's expiry.
    pub async fn fill_secret(
        &self,
        app: &App,
        session_id: &str,
        target_id: Option<&str>,
        selector: &str,
        fill: &BrowserFill,
    ) -> AppResult<(String, String)> {
        let Some(browser) = self.get(session_id) else {
            return Err(AppError::refused(
                "Your browser is not running. Call browser_open and load the sign-in page first.",
            ));
        };
        browser.touch();
        let target_id = {
            let view = browser.view();
            let target = target_id
                .map(str::to_owned)
                .or_else(|| view.active.clone())
                .or_else(|| view.tabs.last().map(|tab| tab.target_id.clone()));
            match target {
                Some(target) if view.tabs.iter().any(|tab| tab.target_id == target) => target,
                _ => return Err(AppError::refused("That tab is not open")),
            }
        };
        let attached = browser
            .cdp
            .send(
                "Target.attachToTarget",
                json!({ "targetId": target_id, "flatten": true }),
                None,
            )
            .await
            .map_err(AppError::refused)?;
        let Some(attached) = attached["sessionId"].as_str().map(str::to_owned) else {
            return Err(AppError::refused("Could not read the page"));
        };
        let filled = type_secret(app, &browser.cdp, &attached, selector, fill).await;
        let _ = browser
            .cdp
            .send(
                "Target.detachFromTarget",
                json!({ "sessionId": attached }),
                None,
            )
            .await;
        filled.map(|host| (target_id, host))
    }

    /// Opens `url` in the session's watched tab. A browser that isn't
    /// running starts in the background, since it may first need Chrome
    /// downloaded; its state shows the progress.
    pub async fn navigate(
        &self,
        app: &App,
        session_id: &str,
        process_id: &str,
        url: &str,
    ) -> AppResult<bool> {
        if let Some(browser) = self.get(session_id) {
            self.show(&browser, url).await?;
            return Ok(false);
        }
        let (app, session_id, process_id, url) = (
            app.clone(),
            session_id.to_owned(),
            process_id.to_owned(),
            url.to_owned(),
        );
        tokio::spawn(async move {
            let shown = match app.browsers.ensure(&app, &session_id, &process_id).await {
                Ok(browser) => app.browsers.show(&browser, &url).await,
                Err(error) => Err(error),
            };
            if let Err(error) = shown {
                tracing::debug!(%error, "browser.navigate_failed");
                changed(&app).await;
            }
        });
        Ok(true)
    }

    async fn show(&self, browser: &Managed, url: &str) -> AppResult<()> {
        browser.touch();
        self.ensure_screencast(browser, false).await;
        let streaming = browser.view().screencast.clone();
        let sent = match streaming {
            None => {
                browser
                    .cdp
                    .send("Target.createTarget", json!({ "url": url }), None)
                    .await
            }
            Some((_, session)) => {
                browser
                    .cdp
                    .send("Page.navigate", json!({ "url": url }), Some(&session))
                    .await
            }
        };
        sent.map(drop).map_err(AppError::refused)
    }

    pub async fn select_tab(&self, app: &App, session_id: &str, target_id: &str) -> AppResult<()> {
        let browser = self.require(session_id)?;
        {
            let mut view = browser.view();
            if !view.tabs.iter().any(|tab| tab.target_id == target_id) {
                return Err(AppError::refused("That tab has closed"));
            }
            view.last_activity = Instant::now();
            view.active = Some(target_id.to_owned());
            view.pinned = true;
        }
        let _ = browser
            .cdp
            .send(
                "Target.activateTarget",
                json!({ "targetId": target_id }),
                None,
            )
            .await;
        self.ensure_screencast(&browser, true).await;
        changed(app).await;
        Ok(())
    }

    pub async fn request_help(
        &self,
        app: &App,
        session_id: &str,
        process_id: &str,
        reason: &str,
    ) -> AppResult<()> {
        let browser = self.ensure(app, session_id, process_id).await?;
        {
            let mut view = browser.view();
            view.last_activity = Instant::now();
            view.help = Some(BrowserHelpRequest {
                reason: reason.to_owned(),
                requested_at: crate::time::now_iso(),
            });
        }
        events::dispatch(
            app,
            BrowserHelpRequested {
                process_id: process_id.to_owned(),
                reason: reason.to_owned(),
            },
        )
        .await;
        changed(app).await;
        Ok(())
    }

    /// The user finished what the agent asked for, or stepped in unasked.
    pub async fn finish_help(
        &self,
        app: &App,
        session_id: &str,
        note: Option<&str>,
    ) -> AppResult<()> {
        let browser = self.require(session_id)?;
        let asked = {
            let mut view = browser.view();
            view.last_activity = Instant::now();
            view.help.take()
        };
        settle(app, &browser.process_id).await;
        changed(app).await;
        let lead = if asked.is_some() {
            "The user finished in your browser."
        } else {
            "The user used your browser."
        };
        message_agent(
            app,
            &browser.process_id,
            format!(
                "[browser] {lead}{} Check its current state before you carry on.",
                note.map(|note| format!(" {note}")).unwrap_or_default()
            ),
        )
        .await;
        Ok(())
    }

    /// The user won't do what the agent asked for in its browser.
    pub async fn decline_help(
        &self,
        app: &App,
        session_id: &str,
        note: Option<&str>,
    ) -> AppResult<()> {
        let browser = self.require(session_id)?;
        let asked = {
            let mut view = browser.view();
            let Some(asked) = view.help.take() else {
                return Err(AppError::refused(
                    "This agent is not asking for help in its browser",
                ));
            };
            view.last_activity = Instant::now();
            asked
        };
        settle(app, &browser.process_id).await;
        changed(app).await;
        message_agent(
            app,
            &browser.process_id,
            format!(
                "[browser] The user declined your request for help (\"{}\").{} Don't ask again for the same thing; carry on another way, or say what you're blocked on.",
                asked.reason,
                note.map(|note| format!(" {note}")).unwrap_or_default()
            ),
        )
        .await;
        Ok(())
    }

    /// Stops the session's browser, and removes its profile if asked.
    pub async fn stop(&self, app: Option<&App>, session_id: &str, remove_profile: bool) {
        if let Some(browser) = self.get(session_id) {
            self.shutdown(app, &browser).await;
        }
        if remove_profile {
            let _ = tokio::fs::remove_dir_all(self.profiles().join(safe_name(session_id))).await;
        }
    }

    /// Stops the browsers of sessions that have ended and removes their
    /// profiles, including ones left from before a restart. A browser still
    /// starting checks for itself once it is up.
    pub async fn reap(&self, app: &App) -> AppResult<()> {
        let running: Vec<String> = self
            .browsers
            .lock()
            .map(|browsers| browsers.keys().cloned().collect())
            .unwrap_or_default();
        for session_id in running {
            if !is_live(&app.db, &session_id).await? {
                self.stop(Some(app), &session_id, true).await;
            }
        }
        let Ok(mut entries) = tokio::fs::read_dir(self.profiles()).await else {
            return Ok(());
        };
        while let Ok(Some(entry)) = entries.next_entry().await {
            let name = entry.file_name().to_string_lossy().into_owned();
            let launching = self
                .launching
                .lock()
                .is_ok_and(|launching| launching.contains(&name));
            if self.get(&name).is_none() && !launching && !is_live(&app.db, &name).await? {
                let _ = tokio::fs::remove_dir_all(entry.path()).await;
            }
        }
        Ok(())
    }

    /// Stops every browser and the virtual display, for shutdown.
    pub async fn stop_all(&self) {
        self.disposed.store(true, Ordering::Release);
        self.stop.send_replace(true);
        // Chrome still starting, or drawing a preview, stops now, so the
        // launch and the previews waiting on it give up at once.
        let starting: Vec<u32> = self
            .children
            .lock()
            .map(|children| children.clone())
            .unwrap_or_default();
        for pid in starting {
            crate::util::kill_process_group(Some(pid));
        }
        let mut previewing = self.previewing.subscribe();
        let _ = tokio::time::timeout(
            Duration::from_secs(2),
            previewing.wait_for(|count| *count == 0),
        )
        .await;
        let _launch = self.launch.lock().await;
        let running: Vec<Arc<Managed>> = self
            .browsers
            .lock()
            .map(|browsers| browsers.values().cloned().collect())
            .unwrap_or_default();
        futures_util::future::join_all(running.iter().map(|browser| self.shutdown(None, browser)))
            .await;
        if let Some(mut display) = self.display.lock().await.take() {
            terminate(&mut display.child).await;
        }
    }

    /// Stops screencasts nobody watches, and browsers idle past the
    /// retirement window.
    pub async fn run(&self, app: &App) {
        let mut stop = self.stop.subscribe();
        loop {
            tokio::select! {
                _ = stop.wait_for(|stopped| *stopped) => return,
                () = tokio::time::sleep(TICK) => {}
            }
            let running: Vec<Arc<Managed>> = self
                .browsers
                .lock()
                .map(|browsers| browsers.values().cloned().collect())
                .unwrap_or_default();
            for browser in running {
                let (unwatched, idle) = {
                    let view = browser.view();
                    let quiet = view.last_activity.max(view.watched_at).elapsed();
                    (
                        view.screencast.is_some() && view.watched_at.elapsed() >= VIEWER_IDLE,
                        !self.idle_retire.is_zero()
                            && view.screencast.is_none()
                            && view.help.is_none()
                            && view.waiting == 0
                            && quiet >= self.idle_retire,
                    )
                };
                if unwatched && let Ok(_switching) = browser.switching.try_lock() {
                    stop_screencast(&browser).await;
                } else if idle && browser.switching.try_lock().is_ok() {
                    self.shutdown(Some(app), &browser).await;
                }
            }
        }
    }

    async fn ensure(
        &self,
        app: &App,
        session_id: &str,
        process_id: &str,
    ) -> AppResult<Arc<Managed>> {
        if self.disposed.load(Ordering::Acquire) {
            return Err(AppError::refused("Patterm is shutting down"));
        }
        if let Some(browser) = self.get(session_id) {
            return Ok(browser);
        }
        // The service owns the launch, so a caller that gives up, such as
        // a cancelled MCP call, never leaves Chrome, the display or the
        // profile behind: the launch finishes and registers the browser,
        // or cleans up after itself.
        let (app, session_id, process_id) =
            (app.clone(), session_id.to_owned(), process_id.to_owned());
        tokio::spawn(async move {
            app.browsers
                .ensure_owned(&app, &session_id, &process_id)
                .await
        })
        .await
        .map_err(|error| AppError::msg(error.to_string()))?
    }

    async fn ensure_owned(
        &self,
        app: &App,
        session_id: &str,
        process_id: &str,
    ) -> AppResult<Arc<Managed>> {
        let _launch = self.launch.lock().await;
        if self.disposed.load(Ordering::Acquire) {
            return Err(AppError::refused("Patterm is shutting down"));
        }
        if let Some(browser) = self.get(session_id) {
            return Ok(browser);
        }
        if let Ok(mut launching) = self.launching.lock() {
            launching.push(session_id.to_owned());
        }
        let launched = async {
            let mut stop = self.stop.subscribe();
            let notify_app = app.clone();
            let on_change = move || {
                let app = notify_app.clone();
                tokio::spawn(async move { changed(&app).await; });
            };
            let chrome = tokio::select! {
                _ = stop.wait_for(|stopped| *stopped) => {
                    return Err(AppError::refused("Patterm is shutting down"));
                }
                chrome = self.installer.ensure(&app.http, &on_change) => chrome.map_err(AppError::refused)?,
            };
            self.launch(app, session_id, process_id, &chrome).await
        }
        .await;
        if let Ok(mut launching) = self.launching.lock() {
            launching.retain(|id| id != session_id);
        }
        launched
    }

    async fn launch(
        &self,
        app: &App,
        session_id: &str,
        process_id: &str,
        chrome: &InstalledChrome,
    ) -> AppResult<Arc<Managed>> {
        let valid = !session_id.is_empty()
            && session_id.bytes().all(|byte| {
                byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.' | b':' | b'-')
            });
        if !valid {
            return Err(AppError::refused("Invalid session id"));
        }
        // A first download can outlast the session that asked for it.
        if !is_live(&app.db, session_id).await? {
            return Err(AppError::refused("The session has ended"));
        }
        let profile = self.profiles().join(safe_name(session_id));
        tokio::fs::create_dir_all(&profile).await?;
        let port_file = profile.join("DevToolsActivePort");
        let _ = tokio::fs::remove_file(&port_file).await;
        let display = match find_executable("Xvfb") {
            Some(xvfb) if cfg!(target_os = "linux") => self.acquire_display(&xvfb).await.ok(),
            _ => None,
        };
        let launched = self
            .start_chrome(
                app,
                session_id,
                process_id,
                chrome,
                &profile,
                display.clone(),
            )
            .await;
        match launched {
            Ok(browser) => Ok(browser),
            Err(error) => {
                if display.is_some() {
                    self.release_display().await;
                }
                if !is_live(&app.db, session_id).await.unwrap_or(false) {
                    let _ = tokio::fs::remove_dir_all(&profile).await;
                }
                Err(AppError::refused(error))
            }
        }
    }

    async fn start_chrome(
        &self,
        app: &App,
        session_id: &str,
        process_id: &str,
        chrome: &InstalledChrome,
        profile: &Path,
        display: Option<String>,
    ) -> Result<Arc<Managed>, String> {
        let mut args = vec![
            "--remote-debugging-port=0".to_owned(),
            "--remote-debugging-address=127.0.0.1".to_owned(),
            format!("--user-data-dir={}", profile.display()),
            "--no-first-run".to_owned(),
            "--no-default-browser-check".to_owned(),
            "--disable-blink-features=AutomationControlled".to_owned(),
            // Without a usable GPU, as on a virtual display, Chrome turns
            // WebGL off, and some sites treat a browser without WebGL as a
            // bot. This lets it fall back to software rendering instead.
            "--enable-unsafe-swiftshader".to_owned(),
            format!("--window-size={},{}", VIEWPORT.0, VIEWPORT.1),
            "--window-position=0,0".to_owned(),
            "--password-store=basic".to_owned(),
        ];
        if display.is_none() {
            args.push("--headless=new".to_owned());
        }
        args.push("about:blank".to_owned());
        let mut command = tokio::process::Command::new(&chrome.executable);
        command
            .args(&args)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .process_group(0)
            .kill_on_drop(true);
        if let Some(display) = &display {
            command.env("DISPLAY", display);
        }
        let mut child = command.spawn().map_err(|error| error.to_string())?;
        let pid = child.id();
        let mut guard = GroupGuard::new(self, pid);
        let (exited_tx, exited) = watch::channel(false);
        let connected = async {
            let (port, path) =
                wait_for_port(&profile.join("DevToolsActivePort"), &mut child).await?;
            let (cdp, events) = Cdp::connect(&format!("ws://127.0.0.1:{port}{path}")).await?;
            cdp.send(
                "Target.setDiscoverTargets",
                json!({ "discover": true }),
                None,
            )
            .await?;
            Ok::<_, String>((port, cdp, events))
        }
        .await;
        let (port, cdp, events) = match connected {
            Ok(connected) => connected,
            Err(error) => {
                crate::util::kill_process_group(pid);
                if tokio::time::timeout(STOP_WAIT, child.wait()).await.is_ok() {
                    guard.disarm();
                }
                return Err(error);
            }
        };
        if self.disposed.load(Ordering::Acquire)
            || !is_live(&app.db, session_id).await.unwrap_or(false)
        {
            cdp.close().await;
            crate::util::kill_process_group(pid);
            if tokio::time::timeout(STOP_WAIT, child.wait()).await.is_ok() {
                guard.disarm();
            }
            return Err("The session has ended".to_owned());
        }
        let now = Instant::now();
        let browser = Arc::new(Managed {
            session_id: session_id.to_owned(),
            process_id: process_id.to_owned(),
            headed: display.is_some(),
            version: chrome.version.clone(),
            cdp_url: format!("http://127.0.0.1:{port}"),
            pid,
            cdp,
            view: Mutex::new(View {
                tabs: Vec::new(),
                active: None,
                pinned: false,
                screencast: None,
                frame: None,
                watched_at: now,
                last_activity: now,
                help: None,
                waiting: 0,
            }),
            switching: tokio::sync::Mutex::new(()),
            frames: watch::channel(0).0,
            exited,
            display: display.is_some(),
            stopping: AtomicBool::new(false),
        });
        if let Ok(mut browsers) = self.browsers.lock() {
            browsers.insert(session_id.to_owned(), Arc::clone(&browser));
        }
        // Stopping the browser now kills its process group.
        guard.disarm();
        let watched = Arc::clone(&browser);
        let watch_app = app.clone();
        tokio::spawn(async move {
            let _ = child.wait().await;
            exited_tx.send_replace(true);
            watch_app
                .browsers
                .shutdown(Some(&watch_app), &watched)
                .await;
        });
        tokio::spawn(follow(
            app.clone(),
            Arc::clone(&browser),
            events,
            Arc::clone(&self.frame_seq),
        ));
        changed(app).await;
        Ok(browser)
    }

    /// Streams the watched tab, moving off whichever tab streamed before.
    /// Without `force`, a stream of the watched tab is left alone.
    async fn ensure_screencast(&self, browser: &Managed, force: bool) {
        let _switching = browser.switching.lock().await;
        switch_screencast(browser, force).await;
    }

    async fn acquire_display(&self, xvfb: &Path) -> Result<String, String> {
        let mut display = self.display.lock().await;
        if self.disposed.load(Ordering::Acquire) {
            return Err("Patterm is shutting down".to_owned());
        }
        if let Some(running) = display.as_mut()
            && matches!(running.child.try_wait(), Ok(None))
        {
            running.refs += 1;
            return Ok(running.name.clone());
        }
        let (name, child) = start_display(xvfb).await?;
        *display = Some(Display {
            name: name.clone(),
            child,
            refs: 1,
        });
        Ok(name)
    }

    async fn release_display(&self) {
        let mut display = self.display.lock().await;
        let Some(running) = display.as_mut() else {
            return;
        };
        running.refs = running.refs.saturating_sub(1);
        if running.refs == 0
            && let Some(mut stopped) = display.take()
        {
            terminate(&mut stopped.child).await;
        }
    }

    async fn shutdown(&self, app: Option<&App>, browser: &Arc<Managed>) {
        if browser.stopping.swap(true, Ordering::AcqRel) {
            return;
        }
        if let Ok(mut browsers) = self.browsers.lock()
            && browsers
                .get(&browser.session_id)
                .is_some_and(|running| Arc::ptr_eq(running, browser))
        {
            browsers.remove(&browser.session_id);
        }
        browser.frames.send_modify(|_| {});
        if browser.view().help.take().is_some()
            && let Some(app) = app
        {
            settle(app, &browser.process_id).await;
        }
        let _ = browser
            .cdp
            .send_within("Browser.close", json!({}), None, Duration::from_secs(2))
            .await;
        browser.cdp.close().await;
        let mut exited = browser.exited.clone();
        if tokio::time::timeout(STOP_WAIT, exited.wait_for(|exited| *exited))
            .await
            .is_err()
        {
            crate::util::kill_process_group(browser.pid);
        }
        if browser.display {
            self.release_display().await;
        }
        if !self.disposed.load(Ordering::Acquire)
            && let Some(app) = app
        {
            changed(app).await;
        }
    }
}

/// The page checks and typing behind [`Browsers::fill_secret`], on an
/// attached CDP session. The page's site comes from Chrome, not from the
/// page, whose scripts can redefine what they report. The field is found,
/// checked and typed into from an isolated world, where those scripts
/// can't reach the DOM's methods, and held by a reference that doesn't
/// survive the page navigating away.
async fn type_secret(
    app: &App,
    cdp: &Cdp,
    session: &str,
    selector: &str,
    fill: &BrowserFill,
) -> AppResult<String> {
    // Text input goes only to a focused page, and Patterm's Chrome has no
    // focused window. Detaching ends the emulation.
    cdp.send(
        "Emulation.setFocusEmulationEnabled",
        json!({ "enabled": true }),
        Some(session),
    )
    .await
    .map_err(AppError::refused)?;
    let shown = top_frame(cdp, session).await?;
    let Some((host, secure)) = page_origin(&shown.url) else {
        return Err(AppError::refused("Secrets are filled only on https pages"));
    };
    if !fill.allowed(&host) {
        return Err(AppError::refused(format!(
            "The user allowed this secret only on other sites, not {host}"
        )));
    }
    if !secure {
        return Err(AppError::refused("Secrets are filled only on https pages"));
    }
    let world = cdp
        .send(
            "Page.createIsolatedWorld",
            json!({ "frameId": shown.frame_id, "worldName": "patterm-fill", "grantUniveralAccess": false }),
            Some(session),
        )
        .await
        .map_err(AppError::refused)?;
    let Some(context) = world["executionContextId"].as_i64() else {
        return Err(AppError::refused("Could not read the page"));
    };
    let selector_json = serde_json::to_string(selector)?;
    let found = cdp
        .send(
            "Runtime.evaluate",
            json!({
                "contextId": context,
                "expression": format!("(() => {{
          const element = document.querySelector({selector_json});
          const editable = element instanceof HTMLInputElement || element instanceof HTMLTextAreaElement || element?.isContentEditable;
          if (!editable) return null;
          element.focus();
          element.select?.();
          return element;
        }})()"),
                "returnByValue": false
            }),
            Some(session),
        )
        .await
        .map_err(AppError::refused)?;
    if found.get("exceptionDetails").is_some() {
        return Err(AppError::refused("Could not read the page"));
    }
    let Some(field) = found["result"]["objectId"].as_str() else {
        return Err(AppError::refused(format!(
            "No text field matches {selector}"
        )));
    };
    // The world belongs to the document checked above only if Chrome
    // still shows that document.
    let now = top_frame(cdp, session).await?;
    if now.frame_id != shown.frame_id
        || now.loader_id != shown.loader_id
        || page_origin(&now.url).map(|(now, _)| now) != Some(host.clone())
    {
        return Err(AppError::refused(
            "The page changed while the secret was being filled",
        ));
    }
    let value = fill.value(&app.db, &app.secrets, &host).await?;
    // Checked and typed in one step, so focus can't move between them.
    let typed = call_on(
        cdp,
        session,
        field,
        "function (value) {
          const doc = this.ownerDocument;
          if (!this.isConnected || doc.activeElement !== this) return 'moved';
          return doc.execCommand('insertText', false, value) ? 'typed' : 'refused';
        }",
        &[json!(value)],
    )
    .await?;
    if typed == json!("moved") {
        return Err(AppError::refused(
            "The field lost focus before the secret was typed. Try again, or ask the user with browser_request_help.",
        ));
    }
    // Compares lengths, so the value never comes back out of the page.
    let length = call_on(
        cdp,
        session,
        field,
        "function () { return 'value' in this ? String(this.value).length : (this.textContent ?? '').length; }",
        &[],
    )
    .await?;
    let expected = value.encode_utf16().count() as u64;
    if typed != json!("typed") || length.as_u64() != Some(expected) {
        return Err(AppError::refused(
            "The field did not take the secret. Click it in the page first, or ask the user with browser_request_help.",
        ));
    }
    Ok(host)
}

/// The document a tab shows, as Chrome knows it.
struct Shown {
    frame_id: String,
    loader_id: String,
    url: String,
}

async fn top_frame(cdp: &Cdp, session: &str) -> AppResult<Shown> {
    let tree = cdp
        .send("Page.getFrameTree", json!({}), Some(session))
        .await
        .map_err(AppError::refused)?;
    let frame = &tree["frameTree"]["frame"];
    let text = |key: &str| frame[key].as_str().map(str::to_owned);
    match (text("id"), text("loaderId"), text("url")) {
        (Some(frame_id), Some(loader_id), Some(url)) => Ok(Shown {
            frame_id,
            loader_id,
            url,
        }),
        _ => Err(AppError::refused("Could not read the page")),
    }
}

/// A page's `host` (with any port) and whether it is secure, as
/// `location` gives them: https, or plain http on this machine.
fn page_origin(url: &str) -> Option<(String, bool)> {
    let url = url::Url::parse(url).ok()?;
    let hostname = url.host_str()?;
    let host = match url.port() {
        Some(port) => format!("{hostname}:{port}"),
        None => hostname.to_owned(),
    };
    let secure = url.scheme() == "https"
        || (url.scheme() == "http" && matches!(hostname, "localhost" | "127.0.0.1"));
    Some((host, secure))
}

/// Calls `function` on the page object `object`, returning its value. A
/// page that has navigated away no longer has the object, and fails.
async fn call_on(
    cdp: &Cdp,
    session: &str,
    object: &str,
    function: &str,
    arguments: &[Value],
) -> AppResult<Value> {
    let arguments: Vec<Value> = arguments
        .iter()
        .map(|value| json!({ "value": value }))
        .collect();
    let reply = cdp
        .send(
            "Runtime.callFunctionOn",
            json!({
                "objectId": object,
                "functionDeclaration": function,
                "arguments": arguments,
                "returnByValue": true
            }),
            Some(session),
        )
        .await
        .map_err(|_| AppError::refused("The page changed while the secret was being filled"))?;
    if reply.get("exceptionDetails").is_some() {
        return Err(AppError::refused(
            "The page changed while the secret was being filled",
        ));
    }
    Ok(reply["result"]["value"].clone())
}

/// The browser's events: its tabs and the streamed tab's frames.
async fn follow(
    app: App,
    browser: Arc<Managed>,
    mut events: mpsc::UnboundedReceiver<CdpEvent>,
    frame_seq: Arc<AtomicU64>,
) {
    while let Some(event) = events.recv().await {
        browser.touch();
        match event.method.as_str() {
            "Target.targetCreated" | "Target.targetInfoChanged" => {
                let info = &event.params["targetInfo"];
                if info["type"] != json!("page") {
                    continue;
                }
                let tab = BrowserTab {
                    target_id: info["targetId"].as_str().unwrap_or_default().to_owned(),
                    url: info["url"].as_str().unwrap_or_default().to_owned(),
                    title: info["title"].as_str().unwrap_or_default().to_owned(),
                };
                let follow = {
                    let mut view = browser.view();
                    let added = match view
                        .tabs
                        .iter_mut()
                        .find(|known| known.target_id == tab.target_id)
                    {
                        Some(known) => {
                            *known = tab.clone();
                            false
                        }
                        None => {
                            view.tabs.push(tab.clone());
                            true
                        }
                    };
                    if added && !view.pinned {
                        view.active = Some(tab.target_id);
                        view.screencast.is_some()
                    } else {
                        false
                    }
                };
                if follow {
                    restream(&browser);
                }
                changed(&app).await;
            }
            "Target.targetDestroyed" => {
                let target = event.params["targetId"].as_str().unwrap_or_default();
                let follow = {
                    let mut view = browser.view();
                    let before = view.tabs.len();
                    view.tabs.retain(|tab| tab.target_id != target);
                    if view.tabs.len() == before {
                        continue;
                    }
                    if view.active.as_deref() == Some(target) {
                        view.active = view.tabs.last().map(|tab| tab.target_id.clone());
                        view.pinned = false;
                        if view
                            .screencast
                            .as_ref()
                            .is_some_and(|(streamed, _)| streamed == target)
                        {
                            view.screencast = None;
                        }
                        true
                    } else {
                        false
                    }
                };
                if follow {
                    restream(&browser);
                }
                changed(&app).await;
            }
            "Page.screencastFrame" => {
                let streamed = browser.view().screencast.clone();
                let Some((target, session)) = streamed
                    .filter(|(_, session)| event.session_id.as_deref() == Some(session.as_str()))
                else {
                    continue;
                };
                let ack = json!({ "sessionId": event.params["sessionId"] });
                let cdp = Arc::clone(&browser.cdp);
                let acked = session.clone();
                tokio::spawn(async move {
                    let _ = cdp.send("Page.screencastFrameAck", ack, Some(&acked)).await;
                });
                let metadata = &event.params["metadata"];
                let seq = frame_seq.fetch_add(1, Ordering::AcqRel) + 1;
                let dimension = |key: &str, default: u32| {
                    metadata[key]
                        .as_f64()
                        .filter(|value| value.is_finite() && *value >= 0.0)
                        .map_or(default, |value| {
                            #[allow(
                                clippy::cast_possible_truncation,
                                clippy::cast_sign_loss,
                                reason = "a page size"
                            )]
                            let pixels = value.round() as u32;
                            pixels
                        })
                };
                browser.view().frame = Some(BrowserFrame {
                    seq,
                    data: event.params["data"].as_str().map(str::to_owned),
                    width: Some(dimension("deviceWidth", VIEWPORT.0)),
                    height: Some(dimension("deviceHeight", VIEWPORT.1)),
                    target_id: Some(target),
                });
                browser.frames.send_replace(seq);
            }
            "Target.detachedFromTarget" => {
                let mut view = browser.view();
                if view
                    .screencast
                    .as_ref()
                    .is_some_and(|(_, session)| event.params["sessionId"].as_str() == Some(session))
                {
                    view.screencast = None;
                }
            }
            _ => {}
        }
    }
}

/// Moves the screencast to the watched tab, in the background.
fn restream(browser: &Arc<Managed>) {
    let browser = Arc::clone(browser);
    tokio::spawn(async move {
        let _switching = browser.switching.lock().await;
        switch_screencast(&browser, true).await;
    });
}

/// Callers hold `browser.switching`.
async fn switch_screencast(browser: &Managed, force: bool) {
    {
        let view = browser.view();
        if !force
            && view.screencast.is_some()
            && view.screencast.as_ref().map(|(target, _)| target) == view.active.as_ref()
        {
            return;
        }
    }
    stop_screencast(browser).await;
    if browser.stopping.load(Ordering::Acquire) {
        return;
    }
    let target = {
        let mut view = browser.view();
        let target = view
            .active
            .clone()
            .or_else(|| view.tabs.last().map(|tab| tab.target_id.clone()));
        view.active.clone_from(&target);
        target
    };
    let Some(target) = target else {
        return;
    };
    let Ok(attached) = browser
        .cdp
        .send(
            "Target.attachToTarget",
            json!({ "targetId": target, "flatten": true }),
            None,
        )
        .await
    else {
        return;
    };
    let Some(session) = attached["sessionId"].as_str().map(str::to_owned) else {
        return;
    };
    browser.view().screencast = Some((target, session.clone()));
    let _ = browser
        .cdp
        .send("Page.enable", json!({}), Some(&session))
        .await;
    let _ = browser
        .cdp
        .send(
            "Page.startScreencast",
            json!({ "format": "jpeg", "quality": 70, "maxWidth": VIEWPORT.0, "maxHeight": VIEWPORT.1, "everyNthFrame": 1 }),
            Some(&session),
        )
        .await;
}

async fn stop_screencast(browser: &Managed) {
    let Some((_, session)) = browser.view().screencast.take() else {
        return;
    };
    let _ = browser
        .cdp
        .send("Page.stopScreencast", json!({}), Some(&session))
        .await;
    let _ = browser
        .cdp
        .send(
            "Target.detachFromTarget",
            json!({ "sessionId": session }),
            None,
        )
        .await;
}

/// A CDP input event's parameters: the input without its `kind`.
fn without_kind(input: &BrowserInput) -> Value {
    let mut params = serde_json::to_value(input).unwrap_or_else(|_| json!({}));
    if let Some(fields) = params.as_object_mut() {
        fields.remove("kind");
    }
    params
}

pub async fn is_live(db: &Database, session_id: &str) -> AppResult<bool> {
    Ok(
        sqlx::query_scalar::<_, i64>("select 1 from sessions where id = ? and exited_at is null")
            .bind(session_id)
            .fetch_optional(db.read())
            .await?
            .is_some(),
    )
}

async fn changed(app: &App) {
    events::data_changed(app, &[ChangeTopic::Browser]).await;
}

async fn settle(app: &App, process_id: &str) {
    events::dispatch(
        app,
        BrowserHelpSettled {
            process_id: process_id.to_owned(),
        },
    )
    .await;
}

/// Sends `[browser] ..` text to an agent, through `notifications::listeners`.
async fn message_agent(app: &App, process_id: &str, text: String) {
    events::dispatch(
        app,
        BrowserAgentMessage {
            process_id: process_id.to_owned(),
            text,
        },
    )
    .await;
}

/// Stops ended sessions' browsers a second after the workbench changes.
pub async fn reap_on_change(app: &App, event: &DataChanged) {
    static REAPING: AtomicBool = AtomicBool::new(false);
    let any = app
        .browsers
        .browsers
        .lock()
        .is_ok_and(|running| !running.is_empty());
    if !event.topics.contains(&ChangeTopic::Workbench)
        || !any
        || REAPING.swap(true, Ordering::AcqRel)
    {
        return;
    }
    let app = app.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(1)).await;
        REAPING.store(false, Ordering::Release);
        if let Err(error) = app.browsers.reap(&app).await {
            tracing::warn!(%error, "stopping ended agents' browsers failed");
        }
    });
}

fn safe_name(session_id: &str) -> String {
    session_id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-') {
                c
            } else {
                '_'
            }
        })
        .collect()
}

pub fn find_executable(name: &str) -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt as _;
    std::env::var_os("PATH").and_then(|path| {
        std::env::split_paths(&path)
            .map(|dir| dir.join(name))
            .find(|candidate| {
                std::fs::metadata(candidate).is_ok_and(|metadata| {
                    metadata.is_file() && metadata.permissions().mode() & 0o111 != 0
                })
            })
    })
}

/// Chrome writes its chosen port and browser path to `DevToolsActivePort`.
async fn wait_for_port(
    file: &Path,
    child: &mut tokio::process::Child,
) -> Result<(u16, String), String> {
    let deadline = Instant::now() + STARTUP_TIMEOUT;
    while Instant::now() < deadline {
        if !matches!(child.try_wait(), Ok(None)) {
            return Err("Chrome exited while starting".to_owned());
        }
        if let Ok(text) = tokio::fs::read_to_string(file).await {
            let mut lines = text.lines();
            if let (Some(Ok(port)), Some(path)) =
                (lines.next().map(str::parse::<u16>), lines.next())
                && port > 0
                && path.starts_with("/devtools/browser/")
            {
                return Ok((port, path.trim().to_owned()));
            }
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    Err("Chrome did not start in time".to_owned())
}

/// Starts Xvfb on a free display and returns its name, such as `:5`.
async fn start_display(xvfb: &Path) -> Result<(String, tokio::process::Child), String> {
    let screen = format!("{}x{}x24", VIEWPORT.0 + 74, VIEWPORT.1 + 160);
    let mut child = tokio::process::Command::new(xvfb)
        .args([
            "-displayfd",
            "1",
            "-screen",
            "0",
            &screen,
            "-nolisten",
            "tcp",
        ])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|error| error.to_string())?;
    let stdout = child.stdout.take().ok_or("Xvfb did not start")?;
    let mut line = String::new();
    let read = tokio::time::timeout(
        Duration::from_secs(10),
        tokio::io::BufReader::new(stdout).read_line(&mut line),
    )
    .await;
    match (read, line.trim().parse::<u32>()) {
        (Ok(Ok(_)), Ok(number)) => Ok((format!(":{number}"), child)),
        _ => {
            terminate(&mut child).await;
            Err("Xvfb did not start".to_owned())
        }
    }
}

async fn terminate(child: &mut tokio::process::Child) {
    if let Some(pid) = child.id().and_then(|pid| i32::try_from(pid).ok()) {
        let _ = nix::sys::signal::kill(
            nix::unistd::Pid::from_raw(pid),
            nix::sys::signal::Signal::SIGTERM,
        );
    }
    if tokio::time::timeout(STOP_WAIT, child.wait()).await.is_err() {
        let _ = child.kill().await;
    }
}
