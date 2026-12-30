//! Android JNI bridge for the chosen server origin and the Keystore-backed session cookie.
//!
//! `MainActivity` calls `SessionStore.init(context, origin)` before it loads this library and
//! `configure(origin)` after, so a later launch in the same process can point at a different
//! server. Every session read and write carries the origin of the connection that performs it,
//! and `SessionStore` refuses any origin but the one from its latest `init`, so a late reply
//! can neither restore a server the chooser left behind nor one the user forgot.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

use jni::objects::{GlobalRef, JObject, JString, JValue, JValueOwned};
use jni::{JNIEnv, JavaVM};
use reqwest::Url;

const STORE_CLASS: &str = "dev/patterm/client/SessionStore";

/// The Android host shares its prewarm slot with normal surface initialisation.
/// Rune starts a single worker even if the chooser is recreated or Connect wins.
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_patterm_client_ConnectActivity_prewarmRenderer(
    _env: JNIEnv,
    _activity: JObject,
) {
    rune::embed::prewarm();
}

static REDUCED_MOTION: AtomicBool = AtomicBool::new(false);

#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_patterm_client_MainActivity_setReducedMotion(
    _env: JNIEnv,
    _activity: JObject,
    reduce: jni::sys::jboolean,
) {
    REDUCED_MOTION.store(reduce != 0, Ordering::Relaxed);
}

pub fn reduced_motion() -> bool {
    REDUCED_MOTION.load(Ordering::Relaxed)
}

static HAS_CAMERA: AtomicBool = AtomicBool::new(false);

#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_patterm_client_MainActivity_setHasCamera(
    _env: JNIEnv,
    _activity: JObject,
    present: jni::sys::jboolean,
) {
    HAS_CAMERA.store(present != 0, Ordering::Relaxed);
}

pub fn has_camera() -> bool {
    HAS_CAMERA.load(Ordering::Relaxed)
}

// Progress is visual only. No navigation or draft mutation until the host commits Back.
static BACK_PROGRESS: AtomicU32 = AtomicU32::new(0);

#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_patterm_client_MainActivity_setBackProgress(
    _env: JNIEnv,
    _activity: JObject,
    value: f32,
) {
    BACK_PROGRESS.store(value.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
}

pub fn back_progress() -> f32 {
    f32::from_bits(BACK_PROGRESS.load(Ordering::Relaxed))
}

struct Bridge {
    vm: JavaVM,
    store: GlobalRef,
}

#[derive(Default)]
struct Configuration {
    launch: i64,
    origin: String,
    bridge: Option<Arc<Bridge>>,
    mcp_overlay: Option<GlobalRef>,
}

fn lock() -> MutexGuard<'static, Configuration> {
    static CONFIG: OnceLock<Mutex<Configuration>> = OnceLock::new();
    CONFIG
        .get_or_init(|| Mutex::new(Configuration::default()))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

pub fn server_url() -> String {
    lock().origin.clone()
}

/// `MainActivity.configure(origin)`, called after `System.loadLibrary("patterm_ui")`.
///
/// Each call replaces the origin and the cached `SessionStore` reference, so the activity may
/// be relaunched against another server in the same process. The cookie calls still pass the
/// origin of the connection that made the request, which is also the record key, so an in-flight
/// reply can only name its own origin; `SessionStore` then drops it when that is no longer the
/// current one.
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_patterm_client_MainActivity_configure(
    mut env: JNIEnv,
    _activity: JObject,
    origin: JString,
    launch: i64,
) {
    let origin = read_string(&mut env, &origin).and_then(|raw| normalise_origin(&raw));
    let Some(origin) = origin else {
        // Never keep serving a previous server after the chooser supplied something invalid.
        *lock() = Configuration::default();
        return;
    };

    // Persistence is optional. A failed JNI lookup must never retain the previous server.
    *lock() = Configuration {
        origin,
        launch,
        bridge: None,
        mcp_overlay: None,
    };
    let Ok(vm) = env.get_java_vm() else {
        return;
    };
    let Ok(class) = env.find_class(STORE_CLASS) else {
        // `find_class` leaves a `NoClassDefFoundError` pending; clear it before returning to Java.
        let _ = env.exception_clear();
        return;
    };
    let Ok(store) = env.new_global_ref(class) else {
        let _ = env.exception_clear();
        return;
    };

    lock().bridge = Some(Arc::new(Bridge { vm, store }));
}

#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_patterm_client_MainActivity_attachMcpAppOverlay(
    env: JNIEnv,
    _activity: JObject,
    overlay: JObject,
) {
    let global = (!overlay.is_null()).then(|| env.new_global_ref(overlay).ok()).flatten();
    lock().mcp_overlay = global;
}

pub(crate) fn with_mcp_overlay<F>(f: F)
where
    F: FnOnce(&mut JNIEnv, &JObject),
{
    let (bridge, overlay) = {
        let config = lock();
        (config.bridge.clone(), config.mcp_overlay.clone())
    };
    let (Some(bridge), Some(overlay)) = (bridge, overlay) else {
        return;
    };
    let Ok(mut env) = bridge.vm.attach_current_thread() else {
        return;
    };
    f(&mut env, overlay.as_obj());
}

/// The session cookie saved for `origin`, if the server still matches the stored record.
pub(crate) fn load_cookie(origin: &str) -> Option<String> {
    with_env(|env, store| read_at(env, store, origin, "loadCookie")).flatten()
}

// Start disk work alongside renderer initialisation. Do not wait for the
// first composed frame or any HTTP request before showing the saved list.
pub(crate) fn start_reader(handle: rune::AppHandle<crate::state::AppState>) {
    use crate::{net::NetEvent, state::SavedThread};
    let (origin, activity) = {
        let config = lock();
        (config.origin.clone(), config.launch)
    };
    let _ = std::thread::Builder::new().name("saved-library".into()).spawn(move || {
        let Some(cookie) = load_cookie(&origin) else {
            return;
        };
        let Some(threads) = load_startup(&origin, &cookie, activity)
            .and_then(|json| SavedThread::parse_index(&json))
            .filter(|threads| !threads.is_empty())
        else {
            if let Some(rows) =
                load_preview(&origin).and_then(|json| serde_json::from_str(&json).ok())
            {
                handle.update(move |st, tx| {
                    if launch() == activity {
                        st.on_net_event(NetEvent::ProjectPreview(rows), tx);
                    }
                });
            }
            return;
        };
        let (reader, rx) = std::sync::mpsc::sync_channel(4);
        handle.update(move |st, tx| {
            if launch() == activity {
                st.on_net_event(NetEvent::SavedLibrary { threads, reader }, tx);
                tx.instant();
            }
        });
        // Authentication failure and live hydration both drop the sender.
        loop {
            let mut thread = match rx.recv_timeout(std::time::Duration::from_secs(30)) {
                Ok(thread) => thread,
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) if launch() == activity => {
                    continue;
                }
                Err(_) => break,
            };
            if launch() != activity {
                break;
            }
            for newer in rx.try_iter() {
                thread = newer;
            }
            let Some(messages) = thread
                .key()
                .and_then(|key| cache(&origin, &cookie, &key, None))
                .zip(thread.identity())
                .and_then(|(json, identity)| patterm_sync::cache::decode(&json, &identity))
            else {
                continue;
            };
            let skip = messages.len().saturating_sub(6);
            let rows = messages
                .into_iter()
                .skip(skip)
                .map(|m| {
                    let mut text: String = m.text.chars().take(1200).collect();
                    if text.len() < m.text.len() {
                        text.push('…');
                    }
                    (m.role == patterm_protocol::conversation::Role::User, text)
                })
                .collect();
            handle.update(move |st, tx| {
                if launch() == activity {
                    st.on_net_event(NetEvent::SavedExcerpt(thread, rows), tx);
                    tx.instant();
                }
            });
        }
    });
}

fn load_startup(origin: &str, cookie: &str, launch: i64) -> Option<String> {
    with_env(|env, store| {
        let origin = env.new_string(origin).ok()?;
        let cookie = env.new_string(cookie).ok()?;
        let value = env
            .call_static_method(
                store,
                "loadStartup",
                "(Ljava/lang/String;Ljava/lang/String;J)Ljava/lang/String;",
                &[
                    JValue::Object(origin.as_ref()),
                    JValue::Object(cookie.as_ref()),
                    JValue::Long(launch),
                ],
            )
            .ok()?
            .l()
            .ok()?;
        if value.is_null() {
            return None;
        }
        read_string(env, &JString::from(value))
    })
    .flatten()
}

pub(crate) fn load_preview(origin: &str) -> Option<String> {
    with_env(|env, store| read_at(env, store, origin, "loadPreview")).flatten()
}

fn read_at(env: &mut JNIEnv, store: &GlobalRef, origin: &str, method: &str) -> Option<String> {
    let origin = env.new_string(origin).ok()?;
    let args = [JValue::Object(origin.as_ref())];
    let result = env
        .call_static_method(store, method, "(Ljava/lang/String;)Ljava/lang/String;", &args)
        .ok()?;
    match result {
        JValueOwned::Object(object) if !object.is_null() => {
            let value = JString::from(object);
            env.get_string(&value).ok().map(String::from)
        }
        _ => None,
    }
}

pub(crate) fn save_preview(origin: &str, cookie: &str, json: &str) {
    let _ = with_env(|env, store| {
        let origin = env.new_string(origin).ok()?;
        let cookie = env.new_string(cookie).ok()?;
        let json = env.new_string(json).ok()?;
        env.call_static_method(
            store,
            "savePreview",
            "(Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;)Z",
            &[
                JValue::Object(origin.as_ref()),
                JValue::Object(cookie.as_ref()),
                JValue::Object(json.as_ref()),
            ],
        )
        .ok()?
        .z()
        .ok()
    });
}

pub(crate) fn launch() -> i64 {
    lock().launch
}

pub(crate) fn replace_cookie(
    origin: &str,
    launch: i64,
    expected: Option<&str>,
    next: Option<&str>,
    login: bool,
) {
    let _ = with_env(|env, store| {
        let origin = env.new_string(origin).ok()?;
        let expected = env.new_string(expected.unwrap_or_default()).ok()?;
        let next = env.new_string(next.unwrap_or_default()).ok()?;
        env.call_static_method(
            store,
            "replaceCookie",
            "(Ljava/lang/String;JLjava/lang/String;Ljava/lang/String;Z)Z",
            &[
                JValue::Object(origin.as_ref()),
                JValue::Long(launch),
                JValue::Object(expected.as_ref()),
                JValue::Object(next.as_ref()),
                JValue::Bool(login.into()),
            ],
        )
        .ok()?
        .z()
        .ok()
    });
}

fn with_env<R>(call: impl FnOnce(&mut JNIEnv, &GlobalRef) -> R) -> Option<R> {
    // Never hold the configuration lock across Keystore or SQLite calls.
    let bridge = lock().bridge.clone()?;
    let mut env = bridge.vm.attach_current_thread().ok()?;
    // The net thread never returns to Java, so bound the local references it creates.
    let result = env
        .with_local_frame(16, |env| Ok::<_, jni::errors::Error>(call(env, &bridge.store)))
        .ok();
    // Any failed JNI call may leave a Java exception pending; never carry it onto the next call.
    if env.exception_check().unwrap_or(false) {
        let _ = env.exception_clear();
    }
    result
}

fn read_string(env: &mut JNIEnv, value: &JString) -> Option<String> {
    let value = env.get_string(value).ok().map(String::from);
    if env.exception_check().unwrap_or(false) {
        let _ = env.exception_clear();
    }
    value
}

/// Accept only the bare HTTPS authority from the private launcher activity.
/// In particular, never accept paths the URL parser would normalise to "/".
fn normalise_origin(raw: &str) -> Option<String> {
    let authority = raw.strip_prefix("https://")?;
    if authority.contains(['/', '?', '#', '@', '\\']) {
        return None;
    }
    let url = Url::parse(raw).ok()?;
    url.host_str()?;
    Some(url.origin().ascii_serialization())
}

/// Seals `json` under `key`; true only once the store committed it.
pub(crate) fn save_cache(origin: &str, cookie: &str, key: &str, json: &str) -> bool {
    with_env(|env, store| {
        let origin = env.new_string(origin).ok()?;
        let cookie = env.new_string(cookie).ok()?;
        let key = env.new_string(key).ok()?;
        let json = env.new_string(json).ok()?;
        env.call_static_method(
            store,
            "saveCache",
            "(Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;)Z",
            &[
                JValue::Object(origin.as_ref()),
                JValue::Object(cookie.as_ref()),
                JValue::Object(key.as_ref()),
                JValue::Object(json.as_ref()),
            ],
        )
        .ok()?
        .z()
        .ok()
    })
    .flatten()
    .unwrap_or(false)
}

/// Only the authenticated transport owns the cookie. Cache misses and Keystore
/// errors both leave the concurrent network read in charge.
pub(crate) fn cache(origin: &str, cookie: &str, key: &str, write: Option<&str>) -> Option<String> {
    with_env(|env, store| {
        let origin = env.new_string(origin).ok()?;
        let cookie = env.new_string(cookie).ok()?;
        let key = env.new_string(key).ok()?;
        let args = [
            JValue::Object(origin.as_ref()),
            JValue::Object(cookie.as_ref()),
            JValue::Object(key.as_ref()),
        ];
        if let Some(json) = write {
            let json = env.new_string(json).ok()?;
            let _ = env.call_static_method(
                store,
                "saveCache",
                "(Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;)Z",
                &[args[0], args[1], args[2], JValue::Object(json.as_ref())],
            );
            return None;
        }
        let value = env
            .call_static_method(
                store,
                "loadCache",
                "(Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;)Ljava/lang/String;",
                &args,
            )
            .ok()?
            .l()
            .ok()?;
        if value.is_null() {
            return None;
        }
        read_string(env, &JString::from(value))
    })
    .flatten()
}

pub(crate) fn prefetch(action: i32) -> usize {
    with_env(|env, store| {
        env.call_static_method(store, "prefetch", "(I)I", &[JValue::Int(action)])
            .ok()?
            .i()
            .ok()
    })
    .flatten()
    .unwrap_or(2) as usize
}
