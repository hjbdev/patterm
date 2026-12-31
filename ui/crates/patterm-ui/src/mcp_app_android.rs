//! Android JNI bridge for inline hardened `android.webkit.WebView` MCP Apps.
//!
//! Mirrors `mcp_app_web.rs`'s exact `(visible, viewport, slots)` sync contract:
//! Rune reports each active MCP App card's drawn layout rect (clipped to the
//! transcript scroll viewport) over JNI to `MainActivity.syncMcpApps(json)`,
//! which manages isolated `WebView` overlays inside a clipped `FrameLayout`.
//! Reverse JNI callbacks push `sizeChanged`, `displayMode`, `ui/message`, and
//! `openLink` back into `AppState`.
//!
//! On non-Android targets every function is a no-op.

use std::collections::HashMap;

/// One Android inline MCP App slot snapshot synced over JNI.
#[derive(Clone, Debug)]
pub struct AndroidAppSlot {
    pub key: String,
    pub sha256: String,
    pub url: String,
    pub host_origin: String,
    pub title: String,
    pub rect: [f32; 4],
    pub fullscreen: bool,
    pub answers: HashMap<String, String>,
    pub can_answer: bool,
}

/// Reverse JNI events emitted from `McpAppOverlay.kt` back into `AppState`.
#[derive(Clone, Debug)]
pub enum AndroidAppEvent {
    SizeChanged {
        slot_key: String,
        height: f32,
    },
    DisplayModeChanged {
        slot_key: String,
        fullscreen: bool,
    },
    Message {
        slot_key: String,
        text: String,
        token: u32,
    },
}

#[cfg(target_os = "android")]
mod imp {
    use std::sync::{Mutex, OnceLock};

    use jni::JNIEnv;
    use jni::objects::{JObject, JString, JValue};
    use serde::Serialize;

    use super::{AndroidAppEvent, AndroidAppSlot};

    #[derive(Serialize)]
    struct SyncPayload<'a> {
        visible: bool,
        viewport: Option<[f32; 4]>,
        slots: Vec<SlotDto<'a>>,
    }

    #[derive(Serialize)]
    #[serde(rename_all = "camelCase")]
    struct SlotDto<'a> {
        key: &'a str,
        sha256: &'a str,
        url: &'a str,
        host_origin: &'a str,
        title: &'a str,
        rect: [f32; 4],
        fullscreen: bool,
        answers: &'a std::collections::HashMap<String, String>,
        can_answer: bool,
    }

    #[derive(Default)]
    struct BridgeState {
        last_json: String,
        events: Vec<AndroidAppEvent>,
        waker: Option<rune::Waker>,
    }

    fn state() -> &'static Mutex<BridgeState> {
        static STATE: OnceLock<Mutex<BridgeState>> = OnceLock::new();
        STATE.get_or_init(|| Mutex::new(BridgeState::default()))
    }

    pub fn set_waker(waker: rune::Waker) {
        state().lock().unwrap_or_else(|e| e.into_inner()).waker = Some(waker);
    }

    fn push_event(event: AndroidAppEvent) {
        let mut guard = state().lock().unwrap_or_else(|e| e.into_inner());
        guard.events.push(event);
        if let Some(waker) = &guard.waker {
            waker();
        }
    }

    pub fn sync(visible: bool, viewport: Option<[f32; 4]>, slots: &[AndroidAppSlot]) {
        let payload = SyncPayload {
            visible,
            viewport,
            slots: slots
                .iter()
                .map(|slot| SlotDto {
                    key: &slot.key,
                    sha256: &slot.sha256,
                    url: &slot.url,
                    host_origin: &slot.host_origin,
                    title: &slot.title,
                    rect: slot.rect,
                    fullscreen: slot.fullscreen,
                    answers: &slot.answers,
                    can_answer: slot.can_answer,
                })
                .collect(),
        };
        let Ok(json) = serde_json::to_string(&payload) else {
            return;
        };
        {
            let mut guard = state().lock().unwrap_or_else(|e| e.into_inner());
            if guard.last_json == json {
                return;
            }
            guard.last_json = json.clone();
        }
        crate::android::with_mcp_overlay(|env, overlay| {
            let Ok(arg) = env.new_string(&json) else {
                return;
            };
            let arg_obj = JObject::from(arg);
            let _ = env.call_method(
                overlay,
                "sync",
                "(Ljava/lang/String;)V",
                &[JValue::Object(&arg_obj)],
            );
            let _ = env.exception_clear();
        });
    }

    pub fn resolve_message(slot_key: &str, token: u32, accepted: bool) {
        crate::android::with_mcp_overlay(|env, overlay| {
            let Ok(key_arg) = env.new_string(slot_key) else {
                return;
            };
            let key_obj = JObject::from(key_arg);
            let _ = env.call_method(
                overlay,
                "resolveMessage",
                "(Ljava/lang/String;IZ)V",
                &[
                    JValue::Object(&key_obj),
                    JValue::Int(token as i32),
                    JValue::Bool(u8::from(accepted)),
                ],
            );
            let _ = env.exception_clear();
        });
    }

    pub fn clear() {
        state().lock().unwrap_or_else(|e| e.into_inner()).last_json.clear();
        crate::android::with_mcp_overlay(|env, overlay| {
            let _ = env.call_method(overlay, "clear", "()V", &[]);
            let _ = env.exception_clear();
        });
    }

    pub fn poll_events() -> Vec<AndroidAppEvent> {
        std::mem::take(&mut state().lock().unwrap_or_else(|e| e.into_inner()).events)
    }

    fn read_str(env: &mut JNIEnv, value: &JString) -> Option<String> {
        env.get_string(value).ok().map(Into::into)
    }

    #[allow(non_snake_case)]
    #[unsafe(no_mangle)]
    pub extern "system" fn Java_dev_patterm_client_MainActivity_onMcpAppSizeChanged(
        mut env: JNIEnv,
        _activity: JObject,
        slot_key: JString,
        height: f32,
    ) {
        if let Some(slot_key) = read_str(&mut env, &slot_key)
            && height.is_finite()
        {
            push_event(AndroidAppEvent::SizeChanged { slot_key, height });
        }
    }

    #[allow(non_snake_case)]
    #[unsafe(no_mangle)]
    pub extern "system" fn Java_dev_patterm_client_MainActivity_onMcpAppDisplayMode(
        mut env: JNIEnv,
        _activity: JObject,
        slot_key: JString,
        fullscreen: jni::sys::jboolean,
    ) {
        if let Some(slot_key) = read_str(&mut env, &slot_key) {
            push_event(AndroidAppEvent::DisplayModeChanged {
                slot_key,
                fullscreen: fullscreen != 0,
            });
        }
    }

    #[allow(non_snake_case)]
    #[unsafe(no_mangle)]
    pub extern "system" fn Java_dev_patterm_client_MainActivity_onMcpAppMessage(
        mut env: JNIEnv,
        _activity: JObject,
        slot_key: JString,
        text: JString,
        token: jni::sys::jint,
    ) {
        if let (Some(slot_key), Some(text)) =
            (read_str(&mut env, &slot_key), read_str(&mut env, &text))
            && token >= 0
        {
            push_event(AndroidAppEvent::Message {
                slot_key,
                text,
                token: token as u32,
            });
        }
    }
}

#[cfg(not(target_os = "android"))]
mod imp {
    use super::{AndroidAppEvent, AndroidAppSlot};

    pub fn set_waker(_waker: rune::Waker) {}
    pub fn sync(_visible: bool, _viewport: Option<[f32; 4]>, _slots: &[AndroidAppSlot]) {}
    pub fn resolve_message(_slot_key: &str, _token: u32, _accepted: bool) {}
    pub fn clear() {}
    pub fn poll_events() -> Vec<AndroidAppEvent> {
        Vec::new()
    }
}

pub use imp::{clear, poll_events, resolve_message, set_waker, sync};
