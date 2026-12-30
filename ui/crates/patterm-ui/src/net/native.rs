//! Native Linux/desktop HTTP + WebSocket transport running on a background Tokio thread.

use std::collections::HashMap;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicU64, Ordering},
};
use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use patterm_protocol::session::ServerSession;
use reqwest::StatusCode;
use reqwest::header::{COOKIE, ORIGIN, SET_COOKIE};
use serde_json::{Value, json};
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};
use tokio_tungstenite::connect_async_with_config;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;

use crate::state::conversation::{UPLOAD_TIMEOUT_MS, http_error_message};

use super::{
    EventSink, NetCommand, NetEvent, build_ws_payload, origin_of, parse_ws_text, reject_unsent,
    ws_url_of,
};

#[cfg(not(target_os = "android"))]
#[path = "saved_session.rs"]
mod saved_session;
#[path = "schedule.rs"]
mod schedule;

use schedule::GetScheduler;

#[derive(Clone)]
pub struct NativeNet {
    sink: EventSink,
    tx: UnboundedSender<(u64, NetCommand)>,
    socket: Arc<AtomicU64>,
    cookie: Arc<Mutex<Option<String>>>,
}

// Rasterise a bounded local image into the small 64px PNG that leaves the
// device. Project logos keep the whole image; bot avatar pictures centre-crop
// a square and downsize it so they cover the circular avatar like Vue.
fn raster_image(file: &rune::FileHandle, cover: bool) -> Option<String> {
    use base64::Engine;
    use std::io::{Cursor, Read};
    const LIMIT: u64 = 16 * 1024 * 1024;
    const SIZE: u32 = 64;
    let mut bytes = Vec::new();
    file.reader().ok()?.take(LIMIT + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 > LIMIT {
        return None;
    }
    let mut reader = image::ImageReader::new(Cursor::new(bytes)).with_guessed_format().ok()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits.max_alloc = Some(96 * 1024 * 1024);
    reader.limits(limits);
    let image = reader.decode().ok()?.into_rgba8();
    let square = if cover {
        let (width, height) = image.dimensions();
        let side = width.min(height).max(1);
        let crop =
            image::imageops::crop_imm(&image, (width - side) / 2, (height - side) / 2, side, side)
                .to_image();
        image::imageops::resize(&crop, SIZE, SIZE, image::imageops::FilterType::Triangle)
    } else {
        let (width, height) = image.dimensions();
        let scale = f64::from(SIZE) / f64::from(width.max(height).max(1));
        let target_width = ((f64::from(width) * scale).round() as u32).clamp(1, SIZE);
        let target_height = ((f64::from(height) * scale).round() as u32).clamp(1, SIZE);
        let scaled = image::imageops::resize(
            &image,
            target_width,
            target_height,
            image::imageops::FilterType::Triangle,
        );
        let mut square = image::RgbaImage::new(SIZE, SIZE);
        image::imageops::replace(
            &mut square,
            &scaled,
            i64::from((SIZE - scaled.width()) / 2),
            i64::from((SIZE - scaled.height()) / 2),
        );
        square
    };
    let mut png = Cursor::new(Vec::new());
    square.write_to(&mut png, image::ImageFormat::Png).ok()?;
    Some(format!(
        "data:image/png;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(png.into_inner())
    ))
}

impl super::NetClient {
    /// Prepare a picked image off the UI thread. Bot picture ids under
    /// [`super::BOT_PICTURE_ID_PREFIX`] centre-crop square; project logos keep
    /// their whole image with transparent padding.
    pub(crate) fn prepare_logo(&self, id: String, file: rune::FileHandle) {
        let cover = id.starts_with(super::BOT_PICTURE_ID_PREFIX);
        let sink = self.inner.sink.clone();
        let failed_sink = self.inner.sink.clone();
        let reply = id.clone();
        if std::thread::Builder::new()
            .name("picture-raster".into())
            .spawn(move || {
                let result = raster_image(&file, cover).map(Value::String);
                sink(NetEvent::RpcReply {
                    id,
                    ok: result.is_some(),
                    result,
                    error: None,
                });
            })
            .is_err()
        {
            failed_sink(NetEvent::RpcReply {
                id: reply,
                ok: false,
                result: None,
                error: None,
            });
        }
    }
}

impl NativeNet {
    pub fn start(server_url: String, sink: EventSink) -> Self {
        let (tx, rx) = mpsc::unbounded_channel();
        let socket = Arc::new(AtomicU64::new(0));
        let next = socket.clone();
        let events = sink.clone();
        #[cfg(target_os = "android")]
        let launch = crate::android::launch();
        #[cfg(target_os = "android")]
        let restored = crate::android::load_cookie(&origin_of(&server_url));
        #[cfg(not(target_os = "android"))]
        let restored = None;
        let cookie = Arc::new(Mutex::new(restored));
        let shared_cookie = cookie.clone();
        std::thread::Builder::new()
            .name("patterm-ui-net".to_owned())
            .spawn(move || {
                let rt = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .expect("tokio runtime for patterm-ui net");
                rt.block_on(run_loop(
                    server_url,
                    rx,
                    sink,
                    next,
                    shared_cookie,
                    #[cfg(target_os = "android")]
                    launch,
                ));
            })
            .expect("spawn patterm-ui-net thread");
        Self {
            tx,
            socket,
            sink: events,
            cookie,
        }
    }

    pub fn session_cookie(&self) -> Option<String> {
        self.cookie.lock().ok().and_then(|c| c.clone()).filter(|c| !c.trim().is_empty())
    }

    pub fn send(&self, cmd: NetCommand) {
        let _ = self.tx.send((self.socket.load(Ordering::Acquire), cmd));
    }
}

/// Opt-in, debug-only timing records for this transport, written to stderr as
/// `key=value` lines. Enabled only in debug builds with
/// `PATTERM_DEBUG_NET_TIMINGS` set. Records carry a label, elapsed time, and
/// byte count: never URLs, session values, tool payloads or process identifiers.
#[derive(Clone, Copy)]
struct Timings {
    enabled: bool,
}

impl Timings {
    fn from_env() -> Self {
        Self {
            enabled: cfg!(debug_assertions)
                && std::env::var_os("PATTERM_DEBUG_NET_TIMINGS").is_some(),
        }
    }

    #[cfg(test)]
    const fn disabled() -> Self {
        Self { enabled: false }
    }

    fn start(&self) -> Option<Instant> {
        self.enabled.then(Instant::now)
    }

    fn record(&self, kind: &str, started: Option<Instant>, bytes: Option<usize>, ok: bool) {
        #[cfg(debug_assertions)]
        {
            if !self.enabled {
                return;
            }
            let Some(started) = started else {
                return;
            };
            let elapsed_ms = started.elapsed().as_secs_f64() * 1000.0;
            match bytes {
                Some(bytes) => eprintln!(
                    "patterm-ui-net timing kind={kind} elapsed_ms={elapsed_ms:.2} bytes={bytes} ok={ok}"
                ),
                None => eprintln!(
                    "patterm-ui-net timing kind={kind} elapsed_ms={elapsed_ms:.2} ok={ok}"
                ),
            }
        }
        #[cfg(not(debug_assertions))]
        {
            let _ = (self, kind, started, bytes, ok);
        }
    }
}

struct SharedHttp {
    #[cfg(target_os = "android")]
    launch: i64,
    server_url: String,
    origin: String,
    /// Replaced when the connection is lost: its idle connections may be just as dead, and
    /// each would hold a request up until it timed out.
    http: Mutex<reqwest::Client>,
    sink: EventSink,
    timings: Timings,
    /// The session cookie for this server, restored from the Android Keystore or the desktop
    /// keyring. Kept here, not in reqwest's jar, so HTTP and the WebSocket share and forget it
    /// together.
    cookie: Arc<Mutex<Option<String>>>,
    auth: tokio::sync::watch::Sender<()>,
    /// Queued and running `GET`s. Locked only for bookkeeping, never across an await or a sink call.
    gets: Mutex<GetScheduler<tokio::task::AbortHandle>>,
}

impl SharedHttp {
    fn gets(&self) -> std::sync::MutexGuard<'_, GetScheduler<tokio::task::AbortHandle>> {
        self.gets.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Forgets every read issued on the lost connection, so none of their results arrive
    /// after the UI has reset. Call before emitting `Disconnected`.
    fn drop_reads(&self) {
        let aborted = self.gets().disconnect();
        for handle in aborted {
            handle.abort();
        }
    }

    fn http(&self) -> reqwest::Client {
        self.http.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn disconnected(&self, reason: String) {
        self.drop_reads();
        *self.http.lock().unwrap_or_else(|e| e.into_inner()) = http_client(&self.origin);
        (self.sink)(NetEvent::Disconnected { reason });
    }

    fn cookie_header(&self) -> Option<String> {
        self.cookie
            .lock()
            .ok()
            .and_then(|cookie| cookie.clone())
            .filter(|cookie| !cookie.trim().is_empty())
    }

    // A reply may arrive after a password change or a new login. Only the
    // request that used the current session can rotate or expire it.
    fn replace_cookie(&self, sent: Option<&str>, next: Option<String>) -> bool {
        let mut current = self.cookie.lock().unwrap_or_else(|e| e.into_inner());
        if current.as_deref() != sent {
            return false;
        }
        if *current != next {
            #[cfg(target_os = "android")]
            crate::android::replace_cookie(&self.origin, self.launch, sent, next.as_deref(), false);
            *current = next;
            self.auth.send_replace(());
        }
        true
    }

    fn signed_in(&self, cookie: String) {
        // An explicit successful login supersedes every earlier session.
        let mut current = self.cookie.lock().unwrap_or_else(|e| e.into_inner());
        #[cfg(target_os = "android")]
        crate::android::replace_cookie(&self.origin, self.launch, None, Some(&cookie), true);
        *current = Some(cookie);
        self.auth.send_replace(());
    }

    fn note_response(&self, sent: Option<&str>, response: &reqwest::Response) {
        self.note_headers(sent, response.status(), response.headers());
    }
    fn note_headers(
        &self,
        sent: Option<&str>,
        status: StatusCode,
        headers: &reqwest::header::HeaderMap,
    ) {
        if status == StatusCode::UNAUTHORIZED {
            if self.replace_cookie(sent, None) {
                (self.sink)(NetEvent::AuthRequired {
                    detail: "Session expired or unauthorized".to_owned(),
                });
            }
            return;
        }
        for raw in headers.get_all(SET_COOKIE).iter().filter_map(|v| v.to_str().ok()) {
            match parse_session_cookie(raw) {
                Some(SessionCookie::Set(pair)) => self.replace_cookie(sent, Some(pair.to_owned())),
                Some(SessionCookie::Cleared) => self.replace_cookie(sent, None),
                None => continue,
            };
            break;
        }
    }
}

/// Ordinary HTTP requests are bounded. A launch is not a short read: the host
/// may take up to 120s to start the harness and another 120s to reconcile it,
/// so give the launch mutation the same 300s budget as the web client.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);
const LAUNCH_TIMEOUT: Duration = Duration::from_secs(300);

const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);
/// The server pings every 15 seconds, so this long without a word is a missed ping.
const SERVER_SILENCE: Duration = Duration::from_secs(25);
/// A large message can take a slow network longer than that to send.
const SEND_TIMEOUT: Duration = Duration::from_secs(50);
/// The first retry after losing a connection; each failure doubles it, up to five seconds.
const FIRST_RETRY_MS: u64 = 250;

/// A client with no connections yet.
fn http_client(origin: &str) -> reqwest::Client {
    let builder = || {
        let redirect_origin = origin.to_owned();
        reqwest::Client::builder()
            // Never hand the session to another origin, and never follow a redirect that would.
            .redirect(reqwest::redirect::Policy::custom(move |attempt| {
                if attempt.previous().len() >= 10 {
                    return attempt.error(std::io::Error::new(
                        std::io::ErrorKind::InvalidInput,
                        "too many redirects",
                    ));
                }
                if same_origin(&redirect_origin, attempt.url()) {
                    attempt.follow()
                } else {
                    attempt.error(std::io::Error::new(
                        std::io::ErrorKind::PermissionDenied,
                        "refused a redirect off the server origin",
                    ))
                }
            }))
            .timeout(REQUEST_TIMEOUT)
    };
    let http = builder().build();
    // A system store with no readable certificate fails the build; the bundled roots still work.
    #[cfg(not(target_os = "android"))]
    let http = http.or_else(|_| builder().tls_built_in_native_certs(false).build());
    http.expect("reqwest client")
}

/// How long the keyring may take before the sign-in form is shown.
const RESTORE_GRACE: Duration = Duration::from_millis(500);

/// The saved session, once its read finishes. Cancelling leaves the read running.
async fn read_back(
    reading: &mut Option<tokio::task::JoinHandle<Option<String>>>,
) -> Option<String> {
    let found = reading.as_mut()?.await;
    *reading = None;
    found.ok().flatten()
}

async fn run_loop(
    server_url: String,
    mut rx: UnboundedReceiver<(u64, NetCommand)>,
    sink: EventSink,
    socket: Arc<AtomicU64>,
    cookie: Arc<Mutex<Option<String>>>,
    #[cfg(target_os = "android")] launch: i64,
) {
    let origin = origin_of(&server_url);
    let ws_url = ws_url_of(&server_url, &crate::state::uuid::new_v4());
    // The keyring can ask to be unlocked, so it is read only once the server wants a sign-in.
    #[cfg(not(target_os = "android"))]
    let saved = saved_session::SavedSession::new(origin.clone());
    #[cfg(not(target_os = "android"))]
    let mut unread = Some(saved.clone());
    let mut restoring: Option<tokio::task::JoinHandle<Option<String>>> = None;
    let shared = std::sync::Arc::new(SharedHttp {
        #[cfg(target_os = "android")]
        launch,
        server_url: server_url.trim_end_matches('/').to_owned(),
        http: Mutex::new(http_client(&origin)),
        origin,
        sink: sink.clone(),
        timings: Timings::from_env(),
        auth: tokio::sync::watch::channel(()).0,
        cookie,
        gets: Mutex::new(GetScheduler::default()),
    });

    // Keeps the keyring in step with each sign-in, rotation and expiry, in order.
    #[cfg(not(target_os = "android"))]
    {
        let (shared, saved) = (shared.clone(), saved.clone());
        let mut changes = shared.auth.subscribe();
        tokio::spawn(async move {
            while changes.changed().await.is_ok() {
                saved.save(shared.cookie_header()).await;
            }
        });
    }

    // One background writer keeps Keystore and disk work off the UI and socket threads.
    // If workbench updates arrive faster than storage, only the newest summary matters.
    #[cfg(target_os = "android")]
    let (preview_tx, mut preview_rx) = tokio::sync::watch::channel(None::<(String, String)>);
    #[cfg(target_os = "android")]
    {
        let origin = shared.origin.clone();
        tokio::spawn(async move {
            while preview_rx.changed().await.is_ok() {
                let Some((cookie, json)) = preview_rx.borrow_and_update().clone() else {
                    continue;
                };
                let origin = origin.clone();
                let _ = tokio::task::spawn_blocking(move || {
                    crate::android::save_preview(&origin, &cookie, &json);
                })
                .await;
            }
        });
    }

    #[cfg(target_os = "android")]
    let cache_serial = std::sync::Arc::new(tokio::sync::Mutex::new(()));
    let mut backoff_ms = FIRST_RETRY_MS;
    let mut next_ws_id = 1u64;

    // A saved Android session can authenticate directly at the socket. Fall back to the
    // normal probe on any handshake failure, including a proxy rejecting an expired cookie.
    let mut direct = cfg!(target_os = "android") && shared.cookie_header().is_some();
    'outer: loop {
        let mut connection_started = shared.timings.start();
        // Check session status before opening the WebSocket so an unauthenticated
        // server prompts for sign-in cleanly instead of failing the WS handshake.
        let sent = shared.cookie_header();
        let skip_probe = std::mem::take(&mut direct);
        let probe = if skip_probe {
            Ok(None)
        } else {
            check_session(&shared, sent.as_deref()).await
        };
        match probe {
            Ok(Some(session)) if session.password_set && !session.signed_in => {
                // A sign-in made since launch is newer than the saved one.
                if sent.is_some() {
                    restoring = None;
                }
                #[cfg(not(target_os = "android"))]
                if let Some(saved) = unread.take()
                    && sent.is_none()
                {
                    restoring = Some(tokio::spawn(async move { saved.load().await }));
                }
                // A saved cookie the server no longer accepts has expired or been revoked.
                if !shared.replace_cookie(sent.as_deref(), None) {
                    continue;
                }
                // An unlocked keyring answers at once, without flashing the sign-in form. A
                // locked one can wait on its prompt for minutes, so the form is shown meanwhile.
                let mut cookie = tokio::time::timeout(RESTORE_GRACE, read_back(&mut restoring))
                    .await
                    .ok()
                    .flatten();
                if cookie.is_none() {
                    (sink)(NetEvent::AuthRequired {
                        detail: "Sign in to connect to Patterm".to_owned(),
                    });
                }
                while cookie.is_none() {
                    let cmd = tokio::select! {
                        biased;
                        cmd = rx.recv() => cmd,
                        found = read_back(&mut restoring), if restoring.is_some() => {
                            cookie = found;
                            continue;
                        }
                    };
                    let Some((_, cmd)) = cmd else {
                        break;
                    };
                    match cmd {
                        NetCommand::SignIn { password } => {
                            if let Some(new_cookie) = perform_sign_in(&shared, &password).await {
                                shared.signed_in(new_cookie);
                                backoff_ms = FIRST_RETRY_MS;
                                break;
                            }
                        }
                        NetCommand::Reconnect => break,
                        cmd => reject_unsent(cmd, &sink),
                    }
                }
                if cookie.is_some() {
                    *shared.cookie.lock().unwrap_or_else(|e| e.into_inner()) = cookie;
                    continue;
                }
                // Sign-in time is the user's, not the connection's.
                connection_started = shared.timings.start();
            }
            Ok(_) => {}
            Err(err) => {
                shared.disconnected(format!("Server unreachable: {err}"));
                shared.timings.record("connection", connection_started, None, false);
                if !wait_or_command(&mut rx, &shared, backoff_ms).await {
                    break 'outer;
                }
                backoff_ms = (backoff_ms * 2).min(5_000);
                continue;
            }
        }

        let Ok(mut req) = ws_url.as_str().into_client_request() else {
            shared.disconnected(format!("Invalid WebSocket URL: {ws_url}"));
            break;
        };
        if let Ok(origin_hdr) = HeaderValue::from_str(&shared.origin) {
            req.headers_mut().insert(ORIGIN, origin_hdr);
        }
        let sent = shared.cookie_header();
        if let Some(cookie) = sent.as_deref()
            && let Ok(cookie_hdr) = HeaderValue::from_str(cookie)
        {
            req.headers_mut().insert(COOKIE, cookie_hdr);
        }

        // A server that accepts the connection but never answers must not hold up the retry.
        // No delay: keystrokes and pongs go at once.
        let connecting = connect_async_with_config(req, None, true);
        let connected = tokio::time::timeout(CONNECT_TIMEOUT, connecting)
            .await
            .unwrap_or_else(|_| Err(std::io::Error::from(std::io::ErrorKind::TimedOut).into()));
        match connected {
            Ok((ws_stream, _)) => {
                shared.timings.record("connection", connection_started, None, true);
                backoff_ms = FIRST_RETRY_MS;
                let generation = socket.fetch_add(1, Ordering::AcqRel) + 1;
                (sink)(NetEvent::Connected);
                #[cfg(target_os = "android")]
                let cache = {
                    let (tx, mut jobs) =
                        tokio::sync::mpsc::channel::<(String, Option<String>, u64)>(8);
                    if let Some(cookie) = sent.clone() {
                        let shared = shared.clone();
                        let serial = cache_serial.clone();
                        (sink)(NetEvent::CacheReady(generation));
                        tokio::spawn(async move {
                            while let Some((key, write, seq)) = jobs.recv().await {
                                // Let the previous worker finish an outstanding commit,
                                // then discard any backlog from the old socket.
                                let _guard = serial.lock().await;
                                if jobs.is_closed()
                                    || shared.cookie_header().as_ref() != Some(&cookie)
                                {
                                    break;
                                }
                                let origin = shared.origin.clone();
                                let token = cookie.clone();
                                let name = key.clone();
                                if let Some(json) = write {
                                    let saved = tokio::task::spawn_blocking(move || {
                                        crate::android::save_cache(&origin, &token, &name, &json)
                                    })
                                    .await
                                    .unwrap_or(false);
                                    if seq != 0 {
                                        (shared.sink)(NetEvent::CacheSaved { seq, ok: saved });
                                    }
                                    continue;
                                }
                                let result = tokio::task::spawn_blocking(move || {
                                    crate::android::cache(&origin, &token, &name, None)
                                })
                                .await;
                                if let Ok(Some(json)) = result
                                    && shared.cookie_header().as_ref() == Some(&cookie)
                                {
                                    (shared.sink)(NetEvent::Cached {
                                        generation,
                                        key,
                                        json,
                                    });
                                }
                            }
                        });
                    }
                    tx
                };
                let (mut ws_write, mut ws_read) = ws_stream.split();
                let mut pending: HashMap<u64, String> = HashMap::new();
                // Only this socket drives its writes. Dropping the futures cancels even an
                // upload waiting for disk and settles every unanswered command exactly once.
                let mut writes = futures_util::stream::FuturesUnordered::new();
                // Subscribe replies still in flight, for the debug timing record only.
                let mut subscribe_started: HashMap<u64, Instant> = HashMap::new();

                let silence = tokio::time::sleep(SERVER_SILENCE);
                tokio::pin!(silence);

                loop {
                    tokio::select! {
                        biased;
                        _ = writes.next(), if !writes.is_empty() => {}
                        msg = ws_read.next() => {
                            silence.as_mut().reset(tokio::time::Instant::now() + SERVER_SILENCE);
                            match msg {
                                Some(Ok(Message::Text(txt))) => {
                                    if !subscribe_started.is_empty()
                                        && let Some((ws_id, ok)) = subscribe_reply(&txt)
                                        && let Some(started) = subscribe_started.remove(&ws_id)
                                    {
                                        shared.timings.record(
                                            "thread_subscribe",
                                            Some(started),
                                            Some(txt.len()),
                                            ok,
                                        );
                                    }
                                    if let Some(ev) = parse_ws_text(&txt, &mut pending) {
                                        (sink)(ev);
                                    }
                                }
                                Some(Ok(Message::Binary(bytes))) => {
                                    (sink)(NetEvent::TerminalFrame(bytes.to_vec()));
                                }
                                Some(Ok(Message::Ping(p))) => {
                                    if let Err(err) = send(&mut ws_write, Message::Pong(p)).await {
                                        shared.disconnected(err);
                                        break;
                                    }
                                }
                                Some(Ok(Message::Close(frame))) => {
                                    let reason = frame
                                        .map(|f| format!("Closed ({}): {}", f.code, f.reason))
                                        .unwrap_or_else(|| "Socket closed".to_owned());
                                    shared.disconnected(reason);
                                    break;
                                }
                                Some(Err(e)) => {
                                    shared.disconnected(e.to_string());
                                    break;
                                }
                                None => {
                                    shared.disconnected("Connection ended".to_owned());
                                    break;
                                }
                                _ => {}
                            }
                        }
                        _ = &mut silence => {
                            shared.disconnected("The server stopped responding".to_owned());
                            break;
                        }
                        cmd = rx.recv() => {
                            let Some((issued,cmd)) = cmd else {
                                break 'outer;
                            };
                            if issued != generation {
                                reject_unsent(cmd, &sink);
                                continue;
                            }
                            match cmd {
                                NetCommand::SignIn { password } => {
                                    if let Some(new_cookie) = perform_sign_in(&shared, &password).await {
                                        shared.signed_in(new_cookie);
                                    }
                                }
                                NetCommand::HttpGet { id, path } => {
                                    spawn_http_get(shared.clone(), id, path);
                                }
                                cmd @ (NetCommand::HttpPost{..}|NetCommand::HttpUpload{..}|NetCommand::HttpPut{..}|NetCommand::HttpDelete{..}) => {
                                    writes.push(mutation(&shared,cmd));
                                }
                                #[cfg(target_os = "android")]
                                NetCommand::Cache { generation: expected, key, write, seq } => {
                                    // Never wait on disk here. A full queue or an old socket's
                                    // checkpoint is reported, and the state sends it again.
                                    let sent = generation == expected
                                        && cache.try_send((key, write, seq)).is_ok();
                                    if !sent && seq != 0 {
                                        (sink)(NetEvent::CacheSaved { seq, ok: false });
                                    }
                                }
                                #[cfg(target_os = "android")]
                                NetCommand::SavePreview(expected, json) => {
                                    if generation == expected && let Some(cookie) = sent.clone() {
                                        let _ = preview_tx.send(Some((cookie, json)));
                                    }
                                }
                                NetCommand::Reconnect => {
                                    let _ = ws_write.close().await;
                                    break;
                                }
                                other => {
                                    let ws_id = next_ws_id;
                                    next_ws_id = next_ws_id.wrapping_add(1).max(1);
                                    if let Some((client_id, payload)) = build_ws_payload(ws_id, &other) {
                                        if client_id.starts_with("agent_sub:")
                                            && let Some(started) = shared.timings.start()
                                        {
                                            subscribe_started.insert(ws_id, started);
                                        }
                                        pending.insert(ws_id, client_id.clone());
                                        if let Err(err) = send(&mut ws_write, Message::Text(payload.into())).await {
                                            shared.disconnected(err);
                                            break;
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                super::reject_pending(&mut pending, &sink);
            }
            Err(_) if skip_probe => {
                shared.timings.record("connection", connection_started, None, false);
                continue;
            }
            Err(tokio_tungstenite::tungstenite::Error::Http(resp))
                if resp.status() == StatusCode::UNAUTHORIZED =>
            {
                shared.timings.record("connection", connection_started, None, false);
                if !shared.replace_cookie(sent.as_deref(), None) {
                    continue;
                }
                (sink)(NetEvent::AuthRequired {
                    detail: "Authentication required (401)".to_owned(),
                });
            }
            Err(err) => {
                shared.timings.record("connection", connection_started, None, false);
                shared.disconnected(err.to_string());
            }
        }

        if !wait_or_command(&mut rx, &shared, backoff_ms).await {
            break;
        }
        backoff_ms = (backoff_ms * 2).min(5_000);
    }
}

/// Sends one message, unless the server stops taking them.
async fn send(
    socket: &mut (
             impl futures_util::Sink<Message, Error = tokio_tungstenite::tungstenite::Error> + Unpin
         ),
    message: Message,
) -> Result<(), String> {
    match tokio::time::timeout(SEND_TIMEOUT, socket.send(message)).await {
        Ok(sent) => sent.map_err(|err| err.to_string()),
        Err(_) => Err("The server stopped responding".to_owned()),
    }
}

async fn wait_or_command(
    rx: &mut UnboundedReceiver<(u64, NetCommand)>,
    shared: &std::sync::Arc<SharedHttp>,
    delay_ms: u64,
) -> bool {
    let sleep = tokio::time::sleep(Duration::from_millis(delay_ms));
    tokio::pin!(sleep);
    loop {
        tokio::select! {
            _ = &mut sleep => return true,
            cmd = rx.recv() => {
                let Some((_,cmd)) = cmd else {
                    return false;
                };
                match cmd {
                    NetCommand::SignIn { password } => {
                        if let Some(new_cookie) = perform_sign_in(shared, &password).await {
                            shared.signed_in(new_cookie);
                            return true;
                        }
                    }
                    NetCommand::Reconnect => return true,
                    cmd => reject_unsent(cmd, &shared.sink),
                }
            }
        }
    }
}

async fn check_session(
    shared: &SharedHttp,
    sent: Option<&str>,
) -> Result<Option<ServerSession>, String> {
    let url = format!("{}/api/session", shared.server_url);
    let mut request = shared.http().get(&url);
    if let Some(cookie) = sent {
        request = request.header(COOKIE, cookie);
    }
    let resp = request.send().await.map_err(|e| e.to_string())?;
    if !resp.status().is_success() {
        return Ok(None);
    }
    let session = resp.json::<ServerSession>().await.map_err(|e| e.to_string())?;
    Ok(Some(session))
}

async fn perform_sign_in(shared: &SharedHttp, password: &str) -> Option<String> {
    let url = format!("{}/api/login", shared.server_url);
    let resp = shared
        .http()
        .post(&url)
        .header(ORIGIN, &shared.origin)
        .json(&json!({ "password": password }))
        .send()
        .await;

    match resp {
        Ok(r) if r.status().is_success() => match session_cookie_from_headers(r.headers()) {
            Some(cookie) => {
                (shared.sink)(NetEvent::RpcReply {
                    id: "__sign_in".to_owned(),
                    ok: true,
                    result: Some(json!({ "signed_in": true })),
                    error: None,
                });
                Some(cookie)
            }
            None => {
                (shared.sink)(NetEvent::RpcReply {
                    id: "__sign_in".to_owned(),
                    ok: false,
                    result: None,
                    error: Some(
                        "The server accepted the password but set no session cookie".to_owned(),
                    ),
                });
                None
            }
        },
        Ok(r) => {
            let status = r.status();
            let text = r.text().await.unwrap_or_default();
            let msg = http_error_message(&text).unwrap_or_else(|| format!("HTTP {status}"));
            (shared.sink)(NetEvent::RpcReply {
                id: "__sign_in".to_owned(),
                ok: false,
                result: None,
                error: Some(msg),
            });
            None
        }
        Err(err) => {
            (shared.sink)(NetEvent::RpcReply {
                id: "__sign_in".to_owned(),
                ok: false,
                result: None,
                error: Some(err.to_string()),
            });
            None
        }
    }
}

struct Outstanding<'a>(&'a EventSink, Option<String>);
impl Drop for Outstanding<'_> {
    fn drop(&mut self) {
        if let Some(id) = self.1.take() {
            (self.0)(NetEvent::RpcReply {
                id,
                ok: false,
                result: None,
                error: Some(
                    "Connection or session changed. Delivery unknown. The command was not retried."
                        .into(),
                ),
            });
        }
    }
}

fn mutation(shared: &SharedHttp, cmd: NetCommand) -> impl Future<Output = ()> + '_ {
    let (method, id, path, body, file) = match cmd {
        NetCommand::HttpPost { id, path, body } => (reqwest::Method::POST, id, path, body, None),
        NetCommand::HttpPut { id, path, body } => (reqwest::Method::PUT, id, path, body, None),
        NetCommand::HttpDelete { id, path } => (reqwest::Method::DELETE, id, path, None, None),
        NetCommand::HttpUpload { id, path, file } => {
            (reqwest::Method::POST, id, path, None, Some(file))
        }
        _ => unreachable!(),
    };
    let mut pending = Outstanding(&shared.sink, Some(id.clone()));
    let mut auth = shared.auth.subscribe();
    async move {
        tokio::select! {
            biased;
            _ = auth.changed()=>return,
            _ = async {
                if let Some(file)=file {http_upload(shared,id,path,file).await}
                else {http_send(shared,method,id,path,body).await}
            }=>{}
        }
        pending.1.take();
    }
}

/// A launch waits for the harness host to boot the CLI, which can take minutes
/// on a project's first OpenCode start. Palette commands include restarting every
/// agent and stopping them all to quit, and sandbox lifecycle/Git mutations talk
/// to remote Sprites or host Git/PR CLIs. Every other mutation keeps the default.
fn mutation_timeout(method: &reqwest::Method, path: &str) -> Option<Duration> {
    let route = path.split('?').next().unwrap_or_default();
    (method == reqwest::Method::POST
        && (matches!(route, "/api/agents" | "/api/history/resume" | "/api/commands/run")
            || route.starts_with("/api/sandboxes/")))
    .then_some(LAUNCH_TIMEOUT)
}

async fn http_send(
    shared: &SharedHttp,
    method: reqwest::Method,
    id: String,
    path: String,
    body: Option<Value>,
) {
    let timeout = mutation_timeout(&method, &path);
    let url = absolute_url(shared, path);
    let trusted = same_origin_url(shared, &url);
    let mut req = shared.http().request(method, &url).header(ORIGIN, &shared.origin);
    if let Some(timeout) = timeout {
        req = req.timeout(timeout);
    }
    let sent = trusted.then(|| shared.cookie_header()).flatten();
    if let Some(cookie) = sent.as_deref() {
        req = req.header(COOKIE, cookie);
    }
    if let Some(body) = &body {
        req = req.json(body);
    }
    report_post(shared, id, req, trusted, sent.as_deref()).await;
}

fn upload_body(reader: Box<dyn std::io::Read + Send>, size: Option<u64>) -> reqwest::Body {
    use crate::state::conversation::MAX_ATTACHMENT_BYTES;
    use std::io::{Error, Read};
    // reqwest requires a Sync body. The stream owns this reader exclusively.
    let blocks = futures_util::stream::try_unfold(
        (Mutex::new(reader), 0u64),
        move |(mut reader, total)| async move {
            tokio::task::spawn_blocking(move || {
                let mut buf = vec![0; 128 * 1024];
                let n = reader.get_mut().unwrap().read(&mut buf)?;
                if n == 0 {
                    if size.is_some_and(|expected| expected != total) {
                        return Err(Error::other("File size changed during upload"));
                    }
                    return Ok(None);
                }
                let total = total + n as u64;
                if total > MAX_ATTACHMENT_BYTES || size.is_some_and(|expected| total > expected) {
                    return Err(Error::other("File grew during upload"));
                }
                buf.truncate(n);
                let block = http_body::Frame::data(bytes::Bytes::from(buf));
                Ok(Some((block, (reader, total))))
            })
            .await
            .map_err(Error::other)?
        },
    );
    reqwest::Body::wrap(http_body_util::StreamBody::new(blocks))
}

/// Open and read on blocking workers. Only read another block when HTTP is
/// ready for it. Dropping the request also stops the next disk read.
async fn http_upload(shared: &SharedHttp, id: String, path: String, file: super::UploadFile) {
    use crate::state::conversation::{ATTACHMENT_TOO_LARGE, MAX_ATTACHMENT_BYTES};
    use std::io::Error;
    let open = move || {
        let super::UploadFile::Handle(file) = file else {
            return Err(Error::other("not a native file"));
        };
        let size = file.size();
        if size.is_some_and(|n| n > MAX_ATTACHMENT_BYTES) {
            return Err(Error::other(ATTACHMENT_TOO_LARGE));
        }
        Ok((file.reader()?, size))
    };
    let (reader, size) = match tokio::task::spawn_blocking(open).await {
        Ok(Ok(pair)) => pair,
        Ok(Err(err)) => {
            (shared.sink)(NetEvent::RpcReply {
                id,
                ok: false,
                result: None,
                error: Some(format!("Could not read the file: {err}")),
            });
            return;
        }
        Err(err) => {
            (shared.sink)(NetEvent::RpcReply {
                id,
                ok: false,
                result: None,
                error: Some(err.to_string()),
            });
            return;
        }
    };
    let url = absolute_url(shared, path);
    let trusted = same_origin_url(shared, &url);
    let body = upload_body(reader, size);
    let mut req = shared
        .http()
        .post(&url)
        .timeout(Duration::from_millis(UPLOAD_TIMEOUT_MS))
        .header(ORIGIN, &shared.origin)
        .header(reqwest::header::CONTENT_TYPE, "application/octet-stream");
    let sent = trusted.then(|| shared.cookie_header()).flatten();
    if let Some(cookie) = sent.as_deref() {
        req = req.header(COOKIE, cookie);
    }
    report_post(shared, id, req.body(body), trusted, sent.as_deref()).await;
}

fn absolute_url(shared: &SharedHttp, path: String) -> String {
    if path.starts_with("http://") || path.starts_with("https://") {
        path
    } else if path.starts_with('/') {
        format!("{}{}", shared.server_url, path)
    } else {
        format!("{}/{}", shared.server_url, path)
    }
}

async fn report_post(
    shared: &SharedHttp,
    id: String,
    req: reqwest::RequestBuilder,
    trusted: bool,
    sent: Option<&str>,
) {
    match req.send().await {
        Ok(resp) => {
            let status = resp.status();
            let headers = resp.headers().clone();
            let text = resp.text().await.unwrap_or_default();
            if trusted {
                shared.note_headers(sent, status, &headers);
            }
            if status.is_success() {
                match serde_json::from_str::<Value>(&text) {
                    Ok(val) => (shared.sink)(NetEvent::RpcReply {
                        id,
                        ok: true,
                        result: Some(val),
                        error: None,
                    }),
                    Err(_) if text.trim().is_empty() => (shared.sink)(NetEvent::RpcReply {
                        id,
                        ok: true,
                        result: Some(Value::Null),
                        error: None,
                    }),
                    Err(e) => (shared.sink)(NetEvent::RpcReply {
                        id,
                        ok: false,
                        result: None,
                        error: Some(format!("JSON decode error: {e}")),
                    }),
                }
            } else {
                let msg = http_error_message(&text).unwrap_or_else(|| format!("HTTP {status}"));
                (shared.sink)(NetEvent::RpcReply {
                    id,
                    ok: false,
                    result: None,
                    error: Some(msg),
                });
            }
        }
        Err(err) => (shared.sink)(NetEvent::RpcReply {
            id,
            ok: false,
            result: None,
            error: Some(err.to_string()),
        }),
    }
}

/// Queues a `GET` through the scheduler and starts whatever it allows now.
fn spawn_http_get(shared: std::sync::Arc<SharedHttp>, id: String, path: String) {
    let submitted = shared.gets().submit(id, path);
    for handle in submitted.abort {
        handle.abort();
    }
    for id in submitted.superseded {
        (shared.sink)(NetEvent::RpcReply {
            id,
            ok: false,
            result: None,
            error: Some("Superseded by a newer preview".to_owned()),
        });
    }
    launch_gets(&shared, submitted.start);
}

fn launch_gets(shared: &std::sync::Arc<SharedHttp>, starts: Vec<schedule::Start>) {
    for start in starts {
        let task = tokio::spawn(run_http_get(shared.clone(), start.ticket, start.id, start.path));
        // The task cannot run before this returns: the runtime is single-threaded.
        shared.gets().attach(start.ticket, task.abort_handle());
    }
}

async fn run_http_get(shared: std::sync::Arc<SharedHttp>, ticket: u64, id: String, path: String) {
    let reply = fetch_get(&shared, id, path).await;
    let (current, next) = shared.gets().finish(ticket);
    // A read from a lost connection, or a superseded preview, has no one waiting for it.
    if current {
        (shared.sink)(reply);
    }
    launch_gets(&shared, next);
}

async fn fetch_get(shared: &SharedHttp, id: String, path: String) -> NetEvent {
    #[cfg(target_os = "android")]
    if id.starts_with("preview:")
        && tokio::task::spawn_blocking(|| crate::android::prefetch(-2)).await.unwrap_or(2) == 2
    {
        return NetEvent::RpcReply {
            id,
            ok: false,
            result: None,
            error: None,
        };
    }
    let timing = shared.timings.start().and_then(|at| get_kind(&path).map(|kind| (kind, at)));
    let url = absolute_url(shared, path);
    let trusted = same_origin_url(shared, &url);
    let mut request = shared.http().get(&url);
    let sent = trusted.then(|| shared.cookie_header()).flatten();
    if let Some(cookie) = sent.as_deref() {
        request = request.header(COOKIE, cookie);
    }
    match request.send().await {
        Ok(resp) => {
            if trusted {
                shared.note_response(sent.as_deref(), &resp);
            }
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            if let Some((kind, at)) = timing {
                shared.timings.record(kind, Some(at), Some(text.len()), status.is_success());
            }
            if status.is_success() {
                match serde_json::from_str::<Value>(&text) {
                    Ok(val) => NetEvent::RpcReply {
                        id,
                        ok: true,
                        result: Some(val),
                        error: None,
                    },
                    Err(e) => NetEvent::RpcReply {
                        id,
                        ok: false,
                        result: None,
                        error: Some(format!("JSON decode error: {e}")),
                    },
                }
            } else {
                let msg = http_error_message(&text).unwrap_or_else(|| format!("HTTP {status}"));
                NetEvent::RpcReply {
                    id,
                    ok: false,
                    result: None,
                    error: Some(msg),
                }
            }
        }
        Err(err) => {
            if let Some((kind, at)) = timing {
                shared.timings.record(kind, Some(at), None, false);
            }
            NetEvent::RpcReply {
                id,
                ok: false,
                result: None,
                error: Some(err.to_string()),
            }
        }
    }
}

/// The debug timing label for a measured GET, or `None` for unrelated reads.
/// Matches only the path shape; the record never includes the path itself.
fn get_kind(path: &str) -> Option<&'static str> {
    let path = path.split(['?', '#']).next().unwrap_or(path);
    if path == "/api/workbench" {
        Some("workbench")
    } else if path.starts_with("/api/agents/") && path.ends_with("/conversation") {
        Some("conversation_http")
    } else {
        None
    }
}

/// The reply id for a pending RPC and whether it carried an error, without
/// retaining any of its content. `None` for pushes and unparseable frames.
fn subscribe_reply(text: &str) -> Option<(u64, bool)> {
    let val: Value = serde_json::from_str(text).ok()?;
    if val.get("event").is_some() {
        return None;
    }
    let ws_id = val.get("id").and_then(Value::as_u64)?;
    Some((ws_id, val.get("error").is_none()))
}

const SESSION_COOKIE: &str = "patterm_session";

enum SessionCookie<'a> {
    Set(&'a str),
    Cleared,
}

/// The session cookie from one `Set-Cookie` value, or `Cleared` when the server expires it.
fn parse_session_cookie(raw: &str) -> Option<SessionCookie<'_>> {
    let mut attributes = raw.split(';');
    let pair = attributes.next()?.trim();
    let (name, value) = pair.split_once('=')?;
    if name.trim() != SESSION_COOKIE {
        return None;
    }
    let cleared = value.trim().is_empty()
        || attributes.any(|attribute| attribute.trim().eq_ignore_ascii_case("max-age=0"));
    if cleared {
        Some(SessionCookie::Cleared)
    } else {
        Some(SessionCookie::Set(pair))
    }
}

/// Whether a stored value is exactly one session cookie that a request can carry.
#[cfg(not(target_os = "android"))]
fn is_session_cookie(raw: &str) -> bool {
    matches!(parse_session_cookie(raw), Some(SessionCookie::Set(pair)) if pair == raw)
        && HeaderValue::from_str(raw).is_ok()
}

fn session_cookie_from_headers(headers: &reqwest::header::HeaderMap) -> Option<String> {
    headers
        .get_all(SET_COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .find_map(|raw| match parse_session_cookie(raw) {
            Some(SessionCookie::Set(pair)) => Some(pair.to_owned()),
            Some(SessionCookie::Cleared) | None => None,
        })
}

fn same_origin(allowed: &str, url: &reqwest::Url) -> bool {
    let Ok(base) = reqwest::Url::parse(allowed) else {
        return false;
    };
    base.scheme() == url.scheme()
        && base.host_str().map(|host| host.to_ascii_lowercase())
            == url.host_str().map(|host| host.to_ascii_lowercase())
        && base.port_or_known_default() == url.port_or_known_default()
}

fn same_origin_url(shared: &SharedHttp, url: &str) -> bool {
    reqwest::Url::parse(url)
        .map(|parsed| same_origin(&shared.origin, &parsed))
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_logo_preserves_aspect_and_removes_source_data() {
        use base64::Engine;
        let mut bytes = std::io::Cursor::new(Vec::new());
        image::RgbaImage::from_pixel(120, 60, image::Rgba([1, 2, 3, 255]))
            .write_to(&mut bytes, image::ImageFormat::Png)
            .unwrap();
        let file = rune::FileHandle::from_bytes("logo.png", bytes.into_inner());
        let data = raster_image(&file, false).unwrap();
        let png = base64::engine::general_purpose::STANDARD
            .decode(data.strip_prefix("data:image/png;base64,").unwrap())
            .unwrap();
        let image = image::load_from_memory(&png).unwrap().to_rgba8();
        assert_eq!(image.dimensions(), (64, 64));
        assert_eq!(image.get_pixel(32, 0).0[3], 0);
        assert_eq!(image.get_pixel(32, 32).0, [1, 2, 3, 255]);
        assert!(
            raster_image(&rune::FileHandle::from_bytes("invalid.png", vec![42]), false).is_none()
        );
    }

    #[test]
    fn native_picture_worker_crops_webp_avatars_and_keeps_logo_padding() {
        use base64::Engine;
        let decode = |url: &str| {
            let png = base64::engine::general_purpose::STANDARD
                .decode(url.strip_prefix("data:image/png;base64,").unwrap())
                .unwrap();
            image::load_from_memory(&png).unwrap().to_rgba8()
        };

        // Project logos keep the whole landscape image with transparent padding.
        let mut logo_bytes = std::io::Cursor::new(Vec::new());
        image::RgbaImage::from_pixel(120, 60, image::Rgba([1, 2, 3, 255]))
            .write_to(&mut logo_bytes, image::ImageFormat::Png)
            .unwrap();
        let logo = raster_image(
            &rune::FileHandle::from_bytes("logo.png", logo_bytes.into_inner()),
            false,
        )
        .expect("logo");
        let logo = decode(&logo);
        assert_eq!(logo.dimensions(), (64, 64));
        assert_eq!(logo.get_pixel(32, 0).0[3], 0);
        assert_eq!(logo.get_pixel(32, 32).0, [1, 2, 3, 255]);

        // Avatar pictures centre-crop the square before downsizing, filling the circle.
        let mut avatar = image::RgbaImage::from_pixel(120, 60, image::Rgba([240, 20, 10, 255]));
        for y in 0..60 {
            for x in 0..30 {
                avatar.put_pixel(x, y, image::Rgba([10, 240, 20, 255]));
                avatar.put_pixel(119 - x, y, image::Rgba([10, 240, 20, 255]));
            }
        }
        let mut avatar_bytes = std::io::Cursor::new(Vec::new());
        avatar.write_to(&mut avatar_bytes, image::ImageFormat::Png).unwrap();
        let cropped = raster_image(
            &rune::FileHandle::from_bytes("avatar.png", avatar_bytes.into_inner()),
            true,
        )
        .expect("avatar");
        let cropped = decode(&cropped);
        assert_eq!(cropped.dimensions(), (64, 64));
        assert_eq!(cropped.get_pixel(0, 0).0, [240, 20, 10, 255]);
        assert_eq!(cropped.get_pixel(63, 0).0, [240, 20, 10, 255]);
        assert_eq!(cropped.get_pixel(32, 32).0[3], 255);

        // WebP is decoded by the same bounded worker.
        let mut webp_bytes = std::io::Cursor::new(Vec::new());
        image::RgbaImage::from_pixel(40, 20, image::Rgba([12, 34, 56, 255]))
            .write_to(&mut webp_bytes, image::ImageFormat::WebP)
            .unwrap();
        let webp = raster_image(
            &rune::FileHandle::from_bytes("avatar.webp", webp_bytes.into_inner()),
            true,
        )
        .expect("webp avatar");
        let webp = decode(&webp);
        assert_eq!(webp.dimensions(), (64, 64));
        assert_eq!(webp.get_pixel(32, 32).0, [12, 34, 56, 255]);

        // JPEG is accepted by the same path.
        let mut jpeg_bytes = std::io::Cursor::new(Vec::new());
        image::RgbImage::from_pixel(40, 20, image::Rgb([90, 120, 150]))
            .write_to(&mut jpeg_bytes, image::ImageFormat::Jpeg)
            .unwrap();
        let jpeg = raster_image(
            &rune::FileHandle::from_bytes("avatar.jpg", jpeg_bytes.into_inner()),
            true,
        )
        .expect("jpeg avatar");
        let jpeg = decode(&jpeg);
        assert_eq!(jpeg.dimensions(), (64, 64));
        assert_eq!(jpeg.get_pixel(32, 32).0[3], 255);

        assert!(
            raster_image(&rune::FileHandle::from_bytes("invalid.png", vec![42]), true).is_none()
        );
    }

    #[test]
    fn old_replies_cannot_clear_a_rotated_session() {
        let shared = SharedHttp {
            #[cfg(target_os = "android")]
            launch: 0,
            server_url: "https://example.invalid".into(),
            origin: "https://example.invalid".into(),
            http: Mutex::new(reqwest::Client::new()),
            sink: std::sync::Arc::new(|_| {}),
            timings: Timings::disabled(),
            auth: tokio::sync::watch::channel(()).0,
            cookie: Arc::new(Mutex::new(Some("patterm_session=old".into()))),
            gets: Mutex::new(GetScheduler::default()),
        };
        let sent = shared.cookie_header();
        assert!(shared.replace_cookie(sent.as_deref(), Some("patterm_session=new".into())));
        assert!(!shared.replace_cookie(sent.as_deref(), None));
        assert!(!shared.replace_cookie(None, None));
        assert_eq!(shared.cookie_header().as_deref(), Some("patterm_session=new"));
        assert!(shared.replace_cookie(Some("patterm_session=new"), None));
        assert!(shared.cookie_header().is_none());
        shared.signed_in("patterm_session=login".into());
        assert!(!shared.replace_cookie(sent.as_deref(), None));
        assert_eq!(shared.cookie_header().as_deref(), Some("patterm_session=login"));
    }

    #[test]
    fn upload_stream_preserves_large_files_and_rejects_size_changes() {
        use http_body_util::BodyExt;
        use std::io::{Cursor, Read};
        tokio::runtime::Builder::new_current_thread().build().unwrap().block_on(async {
            let size = 11 * 1024 * 1024 + 17;
            let reader = std::io::repeat(0x5a).take(size);
            let mut body = upload_body(Box::new(reader), Some(size));
            let mut total = 0;
            while let Some(frame) = body.frame().await {
                let bytes = frame.unwrap().into_data().unwrap();
                assert!(bytes.len() <= 128 * 1024);
                assert!(bytes.iter().all(|&b| b == 0x5a));
                total += bytes.len() as u64;
            }
            assert_eq!(total, size);
            for expected in [1, 3] {
                let body = upload_body(Box::new(Cursor::new([1, 2])), Some(expected));
                assert!(body.collect().await.is_err());
            }
        });
    }

    #[test]
    fn a_lost_connection_takes_its_idle_http_connections_with_it() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
                let url = format!("http://{}", listener.local_addr().unwrap());
                let shared = SharedHttp {
                    #[cfg(target_os = "android")]
                    launch: 0,
                    server_url: url.clone(),
                    origin: url,
                    http: Mutex::new(reqwest::Client::builder().no_proxy().build().unwrap()),
                    sink: Arc::new(|_| {}),
                    timings: Timings::disabled(),
                    auth: tokio::sync::watch::channel(()).0,
                    cookie: Arc::new(Mutex::new(None)),
                    gets: Mutex::new(GetScheduler::default()),
                };
                // Each connection answers once, then goes quiet, like one whose network has gone.
                tokio::spawn(async move {
                    let mut quiet = Vec::new();
                    loop {
                        let (mut peer, _) = listener.accept().await.unwrap();
                        let mut request = [0; 1024];
                        let _ = peer.read(&mut request).await;
                        let body = r#"{"password_set":false,"signed_in":false,"tailnet":false}"#;
                        let head =
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length:";
                        let reply = format!("{head} {}\r\n\r\n{body}", body.len());
                        peer.write_all(reply.as_bytes()).await.unwrap();
                        quiet.push(peer);
                    }
                });
                let check =
                    || tokio::time::timeout(Duration::from_secs(2), check_session(&shared, None));
                assert!(matches!(check().await, Ok(Ok(Some(_)))));
                assert!(check().await.is_err(), "the idle connection should have been reused");
                assert!(matches!(check().await, Ok(Ok(Some(_)))));
                shared.disconnected("The server stopped responding".into());
                assert!(matches!(check().await, Ok(Ok(Some(_)))));
            });
    }

    #[test]
    fn session_rotation_and_socket_drop_cancel_pending_writes_once() {
        let (tx, rx) = std::sync::mpsc::channel();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let shared = SharedHttp {
            #[cfg(target_os = "android")]
            launch: 0,
            server_url: url.clone(),
            origin: url,
            http: Mutex::new(reqwest::Client::builder().no_proxy().build().unwrap()),
            sink: Arc::new(move |event| tx.send(event).unwrap()),
            timings: Timings::disabled(),
            auth: tokio::sync::watch::channel(()).0,
            cookie: Arc::new(Mutex::new(None)),
            gets: Mutex::new(GetScheduler::default()),
        };
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                let mut writes = futures_util::stream::FuturesUnordered::new();
                writes.push(mutation(
                    &shared,
                    NetCommand::HttpUpload {
                        id: "upload".into(),
                        path: "/upload".into(),
                        file: crate::net::UploadFile::Handle(rune::FileHandle::from_bytes(
                            "tiny",
                            vec![42],
                        )),
                    },
                ));
                assert!(futures_util::poll!(writes.next()).is_pending());
                shared.signed_in("patterm_session=other".into());
                writes.next().await.unwrap();
                writes.push(mutation(
                    &shared,
                    NetCommand::HttpDelete {
                        id: "wake".into(),
                        path: "/wake".into(),
                    },
                ));
                let listener=tokio::net::TcpListener::from_std(listener).unwrap();
                // Accept the DELETE but withhold its acknowledgement until after socket loss.
                // If the cancelled upload had reached the server it would be first. It may have
                // connected before it was cancelled, so skip connections that sent nothing.
                let peer=tokio::select!{
                    _=writes.next()=>panic!("write completed before the response"),
                    _=tokio::time::sleep(Duration::from_secs(3))=>panic!("missing DELETE"),
                    peer=async {
                        let (mut peer,_)=listener.accept().await.unwrap();
                        let mut bytes=[0;512];
                        let mut n=0;
                        while n<12{
                            peer.readable().await.unwrap();
                            match peer.try_read(&mut bytes[n..]){
                                Ok(0) if n==0=>(peer,_)=listener.accept().await.unwrap(),
                                Ok(0)=>panic!("early EOF"),
                                Ok(size)=>n+=size,
                                Err(e) if e.kind()==std::io::ErrorKind::WouldBlock=>continue,
                                Err(e)=>panic!("{e}"),
                            }
                        }
                        assert!(bytes.starts_with(b"DELETE /wake"));
                        peer
                    }=>peer
                };
                drop(writes);
                shared.signed_in("patterm_session=successor".into());
                let _=peer.try_write(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nSet-Cookie: patterm_session=stale\r\n\r\n{}");
                tokio::task::yield_now().await;
                assert_eq!(shared.cookie_header().as_deref(),Some("patterm_session=successor"));
            });
        for expected in ["upload", "wake"] {
            assert!(
                matches!(rx.try_recv(),Ok(NetEvent::RpcReply{id,ok:false,error:Some(msg),..}) if id==expected && msg.contains("Delivery unknown"))
            );
        }
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn timing_labels_cover_only_the_measured_gets() {
        assert_eq!(get_kind("/api/workbench"), Some("workbench"));
        assert_eq!(get_kind("/api/workbench?epoch=4&version=9"), Some("workbench"));
        assert_eq!(
            get_kind("/api/agents/process_1/conversation"),
            Some("conversation_http")
        );
        assert_eq!(get_kind("/api/agents/process_1/older?cursor=x"), None);
        assert_eq!(get_kind("/api/agents/process_1/delivery?message_id=x"), None);
        assert_eq!(get_kind("/api/agents"), None);
        assert_eq!(get_kind("/api/projects"), None);
    }

    fn started(s: &schedule::Submitted<u32>) -> Vec<&str> {
        s.start.iter().map(|s| s.id.as_str()).collect()
    }

    #[test]
    fn reads_are_laned_by_what_the_user_is_looking_at() {
        use schedule::{Lane, lane};
        assert_eq!(lane("workbench:3", "/api/workbench?epoch=a&version=2"), Lane::Active);
        assert_eq!(lane("conv:1:p", "/api/agents/p/conversation"), Lane::Active);
        assert_eq!(lane("older:x", "/api/agents/p/older?cursor=c"), Lane::Active);
        assert_eq!(
            lane("delivery:m", "/api/agents/p/delivery?message_id=m"),
            Lane::Active
        );
        assert_eq!(lane("preview:u", "/api/agents/p/conversation"), Lane::Preview);
        assert_eq!(lane("settings:x", "/api/settings/x"), Lane::Background);
        assert_eq!(lane("bot_conv:p", "/api/agents//conversation"), Lane::Background);
    }

    #[test]
    fn background_reads_wait_their_turn_behind_active_ones() {
        let mut gets = GetScheduler::<u32>::default();
        let wb = gets.submit("workbench:1".into(), "/api/workbench".into());
        assert_eq!(started(&wb), ["workbench:1"]);
        let first = gets.submit("settings:a".into(), "/api/a".into());
        assert_eq!(started(&first), ["settings:a"]);
        for name in ["b", "c", "d", "e"] {
            let s = gets.submit(format!("settings:{name}"), format!("/api/{name}"));
            assert!(s.start.is_empty(), "{name} should queue while the workbench loads");
        }
        // An active read is never held back by the queue.
        let conv = gets.submit("conv:1:p".into(), "/api/agents/p/conversation".into());
        assert_eq!(started(&conv), ["conv:1:p"]);
        let (current, next) = gets.finish(wb.start[0].ticket);
        assert!(current);
        assert!(next.is_empty());
        let (_, next) = gets.finish(conv.start[0].ticket);
        let next: Vec<_> = next.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(next, ["settings:b", "settings:c", "settings:d"]);
    }

    #[test]
    fn identical_reads_collapse_but_never_swallow_a_later_invalidation() {
        let mut gets = GetScheduler::<u32>::default();
        let path = || "/api/workbench".to_owned();
        let first = gets.submit("workbench:1".into(), path());
        assert_eq!(started(&first), ["workbench:1"]);
        // The running read may predate the change, so a repeat runs after it, not with it.
        assert!(gets.submit("workbench:1".into(), path()).start.is_empty());
        // A third, while the repeat still waits, is covered by it.
        assert!(gets.submit("workbench:1".into(), path()).start.is_empty());
        let (current, next) = gets.finish(first.start[0].ticket);
        assert!(current);
        assert_eq!(next.len(), 1);
        let (_, next) = gets.finish(next[0].ticket);
        assert!(next.is_empty());
        // A different id is a different request, even on the same path.
        let a = gets.submit("workbench:2".into(), path());
        let b = gets.submit("workbench:3".into(), path());
        assert_eq!((a.start.len(), b.start.len()), (1, 1));
    }

    #[test]
    fn a_newer_preview_supersedes_the_last_and_disconnect_drops_every_read() {
        let mut gets = GetScheduler::<u32>::default();
        let one = gets.submit("preview:1".into(), "/api/agents/a/conversation".into());
        gets.attach(one.start[0].ticket, 11);
        let two = gets.submit("preview:2".into(), "/api/agents/b/conversation".into());
        assert_eq!(two.abort, [11]);
        assert_eq!(two.superseded, ["preview:1"]);
        assert_eq!(started(&two), ["preview:2"]);
        assert!(!gets.finish(one.start[0].ticket).0);

        gets.attach(two.start[0].ticket, 12);
        let wb = gets.submit("workbench:1".into(), "/api/workbench".into());
        gets.attach(wb.start[0].ticket, 13);
        let mut aborted = gets.disconnect();
        aborted.sort();
        assert_eq!(aborted, [12, 13]);
        assert!(!gets.finish(wb.start[0].ticket).0);
        let after = gets.submit("workbench:1".into(), "/api/workbench".into());
        assert_eq!(started(&after), ["workbench:1"]);
    }

    #[test]
    fn only_launches_and_commands_get_the_longer_timeout() {
        use reqwest::Method;
        for path in [
            "/api/agents?figures=rune&host=peer",
            "/api/history/resume",
            "/api/commands/run",
        ] {
            assert_eq!(mutation_timeout(&Method::POST, path), Some(LAUNCH_TIMEOUT));
            assert_eq!(mutation_timeout(&Method::GET, path), None);
        }
        assert_eq!(mutation_timeout(&Method::POST, "/api/settings"), None);
        assert!(LAUNCH_TIMEOUT > REQUEST_TIMEOUT);
    }

    #[test]
    fn subscribe_replies_are_identified_without_their_content() {
        assert_eq!(
            subscribe_reply(r#"{"id":7,"result":{"subscribed":true}}"#),
            Some((7, true))
        );
        assert_eq!(subscribe_reply(r#"{"id":8,"error":"unavailable"}"#), Some((8, false)));
        assert_eq!(subscribe_reply(r#"{"event":"agent:delta","payload":{}}"#), None);
        assert_eq!(subscribe_reply("not json"), None);
    }
}
