//! Browser Web Push controls for the Rune WASM client.
//!
//! In the browser the service worker, PushManager and Notification APIs live in
//! JavaScript, so small `inline_js` functions perform the permission request,
//! subscription and same-origin `/api/push` requests. The Rust side stores only
//! the server's device summaries and the current endpoint: subscription keys
//! never leave JavaScript, and no keys are logged. Native and Android builds
//! compile stubs; the Settings view shows their platform-specific copy instead.

use patterm_protocol::push::PushSubscriptionSummary;

use super::PushPermission;

/// Local browser push capability and permission, read without contacting a server.
#[derive(Clone, Copy, Debug, Default)]
pub struct Capabilities {
    pub supported: bool,
    pub permission: PushPermission,
    pub standalone: bool,
    pub apple_mobile: bool,
}

/// The device list and current browser endpoint returned after a push action.
#[derive(Clone, Debug, Default)]
pub struct PushSnapshot {
    pub devices: Vec<PushSubscriptionSummary>,
    pub current_endpoint: Option<String>,
    pub permission: Option<PushPermission>,
}

/// One finished asynchronous browser push operation.
pub struct PushEvent {
    pub seq: u64,
    pub result: Result<PushSnapshot, String>,
}

#[cfg(not(target_arch = "wasm32"))]
mod imp {
    use super::{Capabilities, PushEvent};

    pub(super) fn capabilities() -> Option<Capabilities> {
        None
    }

    pub(super) fn set_waker(_waker: rune::Waker) {}

    pub(super) fn start_load(_seq: u64) {}

    pub(super) fn start_enable(_seq: u64) {}

    pub(super) fn start_disable(_seq: u64) {}

    pub(super) fn start_remove(_seq: u64, _id: &str) {}

    pub(super) fn drain_events() -> Vec<PushEvent> {
        Vec::new()
    }
}

#[cfg(target_arch = "wasm32")]
mod imp {
    use std::cell::RefCell;
    use std::collections::VecDeque;

    use wasm_bindgen::prelude::*;
    use wasm_bindgen_futures::spawn_local;
    use wasm_bindgen_futures::JsFuture;

    use super::{Capabilities, PushEvent, PushSnapshot, PushPermission};

    thread_local! {
        static RESULTS: RefCell<VecDeque<PushEvent>> = const { RefCell::new(VecDeque::new()) };
        static WAKER: RefCell<Option<rune::Waker>> = const { RefCell::new(None) };
    }

    #[wasm_bindgen(inline_js = r##"
function pattermPushCapability() {
  const hasNavigator = typeof navigator !== 'undefined';
  const hasWindow = typeof window !== 'undefined';
  const supported = hasNavigator && 'serviceWorker' in navigator && hasWindow && 'PushManager' in window && 'Notification' in window;
  const permission = (typeof Notification !== 'undefined' && Notification.permission) ? String(Notification.permission) : 'default';
  const standalone = Boolean(hasWindow && typeof window.matchMedia === 'function' && window.matchMedia('(display-mode: standalone)').matches);
  const appleMobile = hasNavigator && /iPhone|iPad/.test(String(navigator.userAgent || ''));
  return { supported, permission, standalone, appleMobile };
}

function pattermPushBase64UrlBytes(value) {
  const binary = atob(String(value).replace(/-/g, '+').replace(/_/g, '/').padEnd(Math.ceil(String(value).length / 4) * 4, '='));
  const bytes = new Uint8Array(new ArrayBuffer(binary.length));
  for (let index = 0; index < binary.length; index++) bytes[index] = binary.charCodeAt(index);
  return bytes;
}

function pattermPushDeviceLabel() {
  const agent = String(navigator.userAgent || '');
  const platform = /Android/.test(agent) ? 'Android' : /iPhone|iPad/.test(agent) ? 'iOS' : /Mac OS X/.test(agent) ? 'macOS' : /Windows/.test(agent) ? 'Windows' : /Linux/.test(agent) ? 'Linux' : 'Device';
  const browser = /Edg\//.test(agent) ? 'Edge' : /Firefox\//.test(agent) ? 'Firefox' : /Chrome\//.test(agent) ? 'Chrome' : /Safari\//.test(agent) ? 'Safari' : 'Browser';
  return `${platform} · ${browser}`;
}

async function pattermPushResponseError(response) {
  let message = '';
  try {
    const text = await response.text();
    if (text) {
      try {
        const data = JSON.parse(text);
        message = (data && typeof data === 'object' && (data.message || data.error)) || '';
      } catch {
        message = text;
      }
    }
  } catch {}
  if (typeof message !== 'string') message = '';
  message = message.trim();
  return message && message.length <= 240 ? message : `HTTP ${response.status}`;
}

async function pattermLoadPushState() {
  const response = await fetch('/api/push/subscriptions', {
    credentials: 'same-origin',
    headers: { Accept: 'application/json' }
  });
  if (!response.ok) throw new Error(await pattermPushResponseError(response));
  const devices = await response.json();
  if (!Array.isArray(devices)) throw new Error('Could not read push devices.');
  let currentEndpoint = null;
  try {
    const registration = await navigator.serviceWorker.getRegistration();
    const subscription = registration ? await registration.pushManager.getSubscription() : null;
    currentEndpoint = subscription && subscription.endpoint ? subscription.endpoint : null;
  } catch {}
  return JSON.stringify({
    devices,
    currentEndpoint,
    permission: pattermPushCapability().permission
  });
}

async function pattermEnablePush() {
  const capability = pattermPushCapability();
  if (!capability.supported) throw new Error('This browser does not support push notifications.');
  const permission = await Notification.requestPermission();
  if (permission !== 'granted') throw new Error('Notifications were not allowed for this site.');
  let registration = await navigator.serviceWorker.getRegistration();
  if (!registration) {
    try {
      registration = await navigator.serviceWorker.register('/sw.js', { updateViaCache: 'none' });
    } catch {
      throw new Error('The service worker is not running. Reload the installed app and try again.');
    }
  }
  registration = await navigator.serviceWorker.ready;
  const keyResponse = await fetch('/api/push/key', {
    credentials: 'same-origin',
    headers: { Accept: 'application/json' }
  });
  if (!keyResponse.ok) throw new Error(await pattermPushResponseError(keyResponse));
  const { publicKey } = await keyResponse.json();
  if (typeof publicKey !== 'string' || !publicKey) throw new Error('The server did not provide a push key.');
  const existing = await registration.pushManager.getSubscription();
  const subscription = existing || await registration.pushManager.subscribe({
    userVisibleOnly: true,
    applicationServerKey: pattermPushBase64UrlBytes(publicKey)
  });
  const json = subscription.toJSON();
  const response = await fetch('/api/push/subscriptions', {
    method: 'POST',
    credentials: 'same-origin',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ ...json, label: pattermPushDeviceLabel() })
  });
  if (!response.ok) throw new Error(await pattermPushResponseError(response));
  return await pattermLoadPushState();
}

async function pattermDisablePush() {
  let subscription = null;
  try {
    const registration = await navigator.serviceWorker.getRegistration();
    subscription = registration ? await registration.pushManager.getSubscription() : null;
  } catch {}
  if (subscription) {
    const response = await fetch('/api/push/subscriptions', {
      method: 'DELETE',
      credentials: 'same-origin',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ endpoint: subscription.endpoint })
    });
    if (!response.ok) throw new Error(await pattermPushResponseError(response));
    await subscription.unsubscribe();
  }
  return await pattermLoadPushState();
}

async function pattermRemovePush(id) {
  const response = await fetch('/api/push/subscriptions', {
    method: 'DELETE',
    credentials: 'same-origin',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ endpoint: id })
  });
  if (!response.ok) throw new Error(await pattermPushResponseError(response));
  return await pattermLoadPushState();
}

export function pattermPushCapabilities() { return JSON.stringify(pattermPushCapability()); }
export function pattermPushLoadState() { return pattermLoadPushState(); }
export function pattermPushEnable() { return pattermEnablePush(); }
export function pattermPushDisable() { return pattermDisablePush(); }
export function pattermPushRemove(id) { return pattermRemovePush(id); }
"##)]
    extern "C" {
        #[wasm_bindgen(js_name = pattermPushCapabilities)]
        fn js_capabilities() -> JsValue;
        #[wasm_bindgen(js_name = pattermPushLoadState, catch)]
        fn js_load_state() -> Result<js_sys::Promise, JsValue>;
        #[wasm_bindgen(js_name = pattermPushEnable, catch)]
        fn js_enable() -> Result<js_sys::Promise, JsValue>;
        #[wasm_bindgen(js_name = pattermPushDisable, catch)]
        fn js_disable() -> Result<js_sys::Promise, JsValue>;
        #[wasm_bindgen(js_name = pattermPushRemove, catch)]
        fn js_remove(id: &str) -> Result<js_sys::Promise, JsValue>;
    }

    pub(super) fn capabilities() -> Option<Capabilities> {
        let raw = js_capabilities().as_string()?;
        let value: serde_json::Value = serde_json::from_str(&raw).ok()?;
        Some(Capabilities {
            supported: value
                .get("supported")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false),
            permission: parse_permission(value.get("permission")).unwrap_or(PushPermission::Default),
            standalone: value
                .get("standalone")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false),
            apple_mobile: value
                .get("appleMobile")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false),
        })
    }

    pub(super) fn set_waker(waker: rune::Waker) {
        WAKER.with(|slot| slot.replace(Some(waker)));
    }

    fn queue(seq: u64, result: Result<PushSnapshot, String>) {
        RESULTS.with(|queue| queue.borrow_mut().push_back(PushEvent { seq, result }));
        if let Some(waker) = WAKER.with(|slot| slot.borrow().clone()) {
            waker();
        }
    }

    fn error_message(error: JsValue, fallback: &str) -> String {
        if let Some(text) = error.as_string() {
            return text;
        }
        if let Some(text) = js_sys::Reflect::get(&error, &"message".into())
            .ok()
            .and_then(|value| value.as_string())
        {
            return text;
        }
        fallback.to_owned()
    }

    fn parse_permission(value: Option<&serde_json::Value>) -> Option<PushPermission> {
        value
            .and_then(serde_json::Value::as_str)
            .and_then(PushPermission::from_wire)
    }

    fn parse_snapshot(raw: &str, fallback: &str) -> Result<PushSnapshot, String> {
        let value: serde_json::Value =
            serde_json::from_str(raw).map_err(|_| fallback.to_owned())?;
        let devices = match value.get("devices").cloned() {
            Some(devices) => serde_json::from_value(devices).map_err(|_| fallback.to_owned())?,
            None => Vec::new(),
        };
        let current_endpoint = value
            .get("currentEndpoint")
            .and_then(serde_json::Value::as_str)
            .filter(|endpoint| !endpoint.is_empty())
            .map(str::to_owned);
        Ok(PushSnapshot {
            devices,
            current_endpoint,
            permission: parse_permission(value.get("permission")),
        })
    }

    fn await_snapshot(seq: u64, promise: js_sys::Promise, fallback: &'static str) {
        spawn_local(async move {
            let result = match JsFuture::from(promise).await {
                Ok(value) => {
                    let raw = value.as_string().unwrap_or_default();
                    parse_snapshot(&raw, fallback)
                }
                Err(error) => Err(error_message(error, fallback)),
            };
            queue(seq, result);
        });
    }

    fn start_promise(
        seq: u64,
        promise: Result<js_sys::Promise, JsValue>,
        fallback: &'static str,
    ) {
        match promise {
            Ok(promise) => await_snapshot(seq, promise, fallback),
            Err(error) => queue(seq, Err(error_message(error, fallback))),
        }
    }

    pub(super) fn start_load(seq: u64) {
        start_promise(seq, js_load_state(), "Could not load push devices.");
    }

    pub(super) fn start_enable(seq: u64) {
        start_promise(seq, js_enable(), "Notifications could not be enabled.");
    }

    pub(super) fn start_disable(seq: u64) {
        start_promise(seq, js_disable(), "Notifications could not be turned off.");
    }

    pub(super) fn start_remove(seq: u64, id: &str) {
        start_promise(seq, js_remove(id), "The device was not removed.");
    }

    pub(super) fn drain_events() -> Vec<PushEvent> {
        RESULTS.with(|queue| queue.borrow_mut().drain(..).collect())
    }
}

pub(in crate::state::settings) fn capabilities() -> Option<Capabilities> {
    imp::capabilities()
}

pub(in crate::state::settings) fn set_waker(waker: rune::Waker) {
    imp::set_waker(waker);
}

pub(in crate::state::settings) fn start_load(seq: u64) {
    imp::start_load(seq);
}

pub(in crate::state::settings) fn start_enable(seq: u64) {
    imp::start_enable(seq);
}

pub(in crate::state::settings) fn start_disable(seq: u64) {
    imp::start_disable(seq);
}

pub(in crate::state::settings) fn start_remove(seq: u64, id: &str) {
    imp::start_remove(seq, id);
}

pub(in crate::state::settings) fn drain_events() -> Vec<PushEvent> {
    imp::drain_events()
}
