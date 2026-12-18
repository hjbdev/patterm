//! Bot voice calls (`assistantVoice.ts`): a browser owns the microphone and the
//! peer connection, and Patterm only relays the offer and answer through its
//! signed-in socket. Audio never passes through a provider API in this client,
//! and no provider credential is ever read or stored here.
//!
//! The browser path is WebRTC only: Chromium carries both directions itself, so
//! this module captures nothing and plays nothing through Rust. A shell without
//! `RTCPeerConnection` is told plainly that it cannot carry a call rather than
//! falling back to a prompt or an unverified audio path. Native builds have no
//! browser peer, so voice is unavailable there.
//!
//! JS reports connection changes asynchronously, so it pushes [`Signal`]s into a
//! per-thread queue. `AppState::bots_poll` drains them while the voice pane is
//! open; JS keeps running independently of the Rune frame loop.

use std::cell::RefCell;
use std::collections::VecDeque;

/// One thing the browser peer reported about a call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SignalKind {
    /// The peer is still negotiating, or briefly dropped.
    Connecting,
    /// The peer connected; audio flows both ways.
    Connected,
    /// The local offer, to relay with `patterm:voice:start`.
    Offer(String),
    /// The call failed, with a sentence the pane can show.
    Failed(String),
}

/// A signal tied to the call that produced it, so a late one cannot touch a
/// newer call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Signal {
    pub call_id: String,
    pub kind: SignalKind,
}

thread_local! {
    static SIGNALS: RefCell<VecDeque<Signal>> = const { RefCell::new(VecDeque::new()) };
}

#[cfg(any(test, target_arch = "wasm32"))]
fn push(call_id: String, kind: SignalKind) {
    SIGNALS.with(|queue| queue.borrow_mut().push_back(Signal { call_id, kind }));
}

/// Every signal the browser peer has reported since the last drain, oldest first.
pub fn drain() -> Vec<Signal> {
    SIGNALS.with(|queue| queue.borrow_mut().drain(..).collect())
}

/// Whether this build can carry a browser voice call at all.
pub fn available() -> bool {
    cfg!(target_arch = "wasm32")
}

/// Start a call locally: ask for the microphone, build the offer, and queue it
/// as [`SignalKind::Offer`] for the state layer to relay. Errors are reported
/// as [`SignalKind::Failed`], never as a prompt.
#[cfg(target_arch = "wasm32")]
pub fn start(call_id: String) -> Result<(), String> {
    use wasm_bindgen::JsCast;

    let id = call_id.clone();
    // The JS peer drops its callback in stop(). Retain only the current closure.
    let callback = wasm_bindgen::closure::Closure::<dyn FnMut(String, String)>::new(
        move |kind: String, detail: String| {
            let signal = match kind.as_str() {
                "connected" => SignalKind::Connected,
                "connecting" => SignalKind::Connecting,
                "failed" => SignalKind::Failed(detail),
                _ => return,
            };
            push(id.clone(), signal);
        },
    );
    let promise = platform::begin(&call_id, callback.as_ref().unchecked_ref());
    platform::CALLBACK.with(|slot| slot.replace(Some(callback)));
    wasm_bindgen_futures::spawn_local(async move {
        match wasm_bindgen_futures::JsFuture::from(promise).await {
            Ok(value) => {
                if let Some(sdp) = value.as_string().filter(|sdp| !sdp.trim().is_empty()) {
                    push(call_id, SignalKind::Offer(sdp));
                }
            }
            Err(_) => push(
                call_id,
                SignalKind::Failed("The voice call could not start.".into()),
            ),
        }
    });
    Ok(())
}

/// Native builds have no browser peer or microphone pipeline. Say so instead of
/// opening a call the user cannot hear.
#[cfg(not(target_arch = "wasm32"))]
pub fn start(_call_id: String) -> Result<(), String> {
    Err("Voice calls need a Patterm browser with microphone access.".into())
}

/// Set the answer the server relayed. A rejected answer reports itself as a
/// failure signal.
#[cfg(target_arch = "wasm32")]
pub fn accept(call_id: &str, sdp: String) {
    let promise = platform::accept(call_id, &sdp);
    wasm_bindgen_futures::spawn_local(async move {
        let _ = wasm_bindgen_futures::JsFuture::from(promise).await;
    });
}

#[cfg(not(target_arch = "wasm32"))]
pub fn accept(_call_id: &str, _sdp: String) {}

/// Mute or unmute the microphone and the outgoing track.
pub fn set_muted(muted: bool) {
    #[cfg(target_arch = "wasm32")]
    platform::set_muted(muted);
    #[cfg(not(target_arch = "wasm32"))]
    let _ = muted;
}

/// Release the peer, stop the microphone tracks and drop playback. Safe to call
/// when no call is open.
pub fn end() {
    #[cfg(target_arch = "wasm32")]
    {
        platform::stop();
        platform::CALLBACK.with(|slot| slot.take());
    }
}

#[cfg(target_arch = "wasm32")]
mod platform {
    use wasm_bindgen::prelude::*;
    thread_local! {
        pub(super) static CALLBACK: std::cell::RefCell<Option<Closure<dyn FnMut(String, String)>>> =
            const { std::cell::RefCell::new(None) };
    }

    #[wasm_bindgen(inline_js = r#"
let peer = null, mic = null, audio = null, callId = null, emit = null;
export function begin(id, callback) {
  stop();
  callId = id;
  emit = callback;
  return (async () => {
    try {
      if (callId !== id) return null;
      if (typeof RTCPeerConnection !== 'function') {
        throw new Error('This browser cannot carry voice calls. Try a current browser.');
      }
      if (!navigator.mediaDevices?.getUserMedia) {
        throw new Error('Voice needs microphone access, which browsers only allow over HTTPS or on localhost.');
      }
      const stream = await navigator.mediaDevices.getUserMedia({
        audio: { echoCancellation: true, noiseSuppression: true, autoGainControl: true }
      }).catch((error) => { throw microphoneError(error); });
      if (callId !== id) { for (const track of stream.getTracks()) track.stop(); return null; }
      mic = stream;
      const connection = new RTCPeerConnection();
      peer = connection;
      connection.onconnectionstatechange = () => {
        if (peer !== connection) return;
        if (connection.connectionState === 'connected') emit?.('connected', '');
        else if (connection.connectionState === 'failed') {
          emit?.('failed', 'The voice connection failed. Check that this network allows WebRTC.');
          stop();
        } else if (connection.connectionState === 'disconnected') emit?.('connecting', '');
      };
      connection.ontrack = (event) => {
        if (peer !== connection) return;
        const remote = event.streams[0] ?? new MediaStream([event.track]);
        audio = new Audio();
        audio.autoplay = true;
        audio.srcObject = remote;
        void audio.play().catch(() => undefined);
      };
      for (const track of stream.getAudioTracks()) connection.addTrack(track, stream);
      // OpenAI's WebRTC endpoint expects the client to open its events channel.
      connection.createDataChannel('oai-events');
      await connection.setLocalDescription(await connection.createOffer());
      if (callId !== id || peer !== connection) return null;
      const sdp = connection.localDescription?.sdp;
      if (!sdp) throw new Error('The browser could not create a voice offer.');
      return sdp;
    } catch (error) {
      // A newer call may have replaced this one while it was awaiting the
      // microphone: never report into it or tear it down.
      if (callId !== id) return null;
      emit?.('failed', error?.message || String(error));
      stop();
      return null;
    }
  })();
}
export async function accept(id, sdp) {
  if (!peer || callId !== id) return false;
  const connection = peer;
  try {
    await connection.setRemoteDescription({ type: 'answer', sdp: String(sdp) });
    return callId === id && peer === connection;
  } catch (error) {
    if (callId !== id || peer !== connection) return false;
    emit?.('failed', error?.message || 'The voice call could not be answered.');
    stop();
    return false;
  }
}
export function setMuted(muted) {
  for (const track of mic?.getAudioTracks() ?? []) track.enabled = !muted;
}
export function stop() {
  const connection = peer;
  peer = null;
  callId = null;
  emit = null;
  try { connection?.close(); } catch {}
  for (const track of mic?.getTracks() ?? []) { try { track.stop(); } catch {} }
  mic = null;
  if (audio) {
    audio.srcObject = null;
    try { audio.pause(); } catch {}
    audio = null;
  }
}
// Browsers report a dismissed or blocked prompt as terse DOM errors.
function microphoneError(error) {
  if (error?.name === 'NotAllowedError') return new Error('The microphone was not allowed. Allow it for this site, then try again.');
  if (error?.name === 'NotFoundError') return new Error('No microphone was found. Connect one, then try again.');
  if (error?.name === 'NotReadableError') return new Error('The microphone is in use by another app.');
  return error instanceof Error ? error : new Error(String(error));
}
"#)]
    extern "C" {
        #[wasm_bindgen(js_name = begin)]
        pub(super) fn begin(call_id: &str, callback: &js_sys::Function) -> js_sys::Promise;
        #[wasm_bindgen(js_name = accept)]
        pub(super) fn accept(call_id: &str, sdp: &str) -> js_sys::Promise;
        #[wasm_bindgen(js_name = setMuted)]
        pub(super) fn set_muted(muted: bool);
        #[wasm_bindgen(js_name = stop)]
        pub(super) fn stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signals_drain_in_order() {
        drain();
        push("call-1".into(), SignalKind::Connecting);
        push("call-1".into(), SignalKind::Connected);
        assert_eq!(
            drain(),
            vec![
                Signal {
                    call_id: "call-1".into(),
                    kind: SignalKind::Connecting
                },
                Signal {
                    call_id: "call-1".into(),
                    kind: SignalKind::Connected
                },
            ]
        );
        assert!(drain().is_empty());
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn native_start_says_voice_needs_a_browser() {
        assert!(!available());
        let error = start("call-1".into()).unwrap_err();
        assert!(error.contains("browser"), "{error}");
        assert!(drain().is_empty());
    }
}
