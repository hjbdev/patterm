//! WebAssembly (`wasm32`) DOM overlay bridge for sandboxed HTML Figures and
//! MCP Apps.
//!
//! On browsers, Rune draws to a `<canvas>`, while sandboxed HTML Figures and
//! MCP Apps execute inside opaque-origin `<iframe>` elements managed by
//! `/figure-host.js` and `/mcp-app-host.js`. This module syncs each visible
//! card's Rune drawn layout rect (clipped to the transcript scroll viewport) to
//! its DOM iframe overlay and routes resize, fullscreen, and host-confirmed
//! message/answer callbacks back into `AppState`.
//!
//! On native targets (Linux, macOS, Windows, Android) every function is a no-op;
//! desktop uses `mcp_app_desktop.rs` (CEF OSR) and Android uses
//! `mcp_app_android.rs` (`WebView` + `WebMessagePort`).

use std::collections::HashMap;

use patterm_protocol::figures::{RenderedHtmlFigure, StoredMcpAppFigure};

/// Payload mounted inside one WebAssembly DOM overlay slot.
#[derive(Clone, Debug)]
pub enum WebSlotPayload {
    McpApp(StoredMcpAppFigure),
    HtmlFigure {
        doc: RenderedHtmlFigure,
        answers: HashMap<String, String>,
        can_answer: bool,
    },
}

/// One sandboxed HTML slot's layout and visibility snapshot synced from Rune.
#[derive(Clone, Debug)]
pub struct WebAppSlot {
    pub key: String,
    pub sha256: String,
    pub host: Option<String>,
    pub rect: [f32; 4],
    pub fullscreen: bool,
    pub payload: WebSlotPayload,
}

#[cfg(target_arch = "wasm32")]
mod imp {
    use std::collections::HashMap;

    use patterm_protocol::figures::{RenderedHtmlFigure, StoredMcpAppFigure};
    use serde::Serialize;
    use wasm_bindgen::closure::Closure;
    use wasm_bindgen::prelude::wasm_bindgen;

    use super::{WebAppSlot, WebSlotPayload};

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
        kind: &'static str,
        title: &'a str,
        host: Option<&'a str>,
        rect: [f32; 4],
        fullscreen: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        figure: Option<&'a StoredMcpAppFigure>,
        #[serde(skip_serializing_if = "Option::is_none")]
        doc: Option<&'a RenderedHtmlFigure>,
        #[serde(skip_serializing_if = "Option::is_none")]
        answers: Option<&'a HashMap<String, String>>,
        can_answer: bool,
    }

    #[wasm_bindgen(inline_js = r#"
let mcpHostModulePromise = null;
let htmlHostModulePromise = null;
let layer = null;
let fsOverlay = null;
let fsBarTitle = null;
let fsExitBtn = null;
let pendingToolConfirm = null;
let callbacks = null;
const mounted = new Map();
const messageWaiters = new Map();
let nextMessageToken = 1;
let lastPayload = '';
let tearingDown = 0;
let layerShouldShow = false;

function refreshLayerVisibility() {
  if (!layer) return;
  if (layerShouldShow) {
    layer.style.display = 'block';
    layer.style.visibility = 'visible';
  } else if (tearingDown > 0) {
    // Keep the container attached while iframes finish bounded
    // `ui/resource-teardown`, hidden from layout/pointer events.
    layer.style.display = 'block';
    layer.style.visibility = 'hidden';
  } else {
    layer.style.display = 'none';
    layer.style.visibility = 'visible';
  }
}

function loadModule(globalKey, src, cache) {
  if (window[globalKey]) return Promise.resolve(window[globalKey]);
  if (!cache.promise) {
    cache.promise = new Promise((resolve, reject) => {
      const script = document.createElement('script');
      script.type = 'module';
      script.src = src;
      script.onload = () => {
        if (window[globalKey]) resolve(window[globalKey]);
        else {
          cache.promise = null;
          reject(new Error(`Module ${src} did not initialize ${globalKey}`));
        }
      };
      script.onerror = () => {
        cache.promise = null;
        reject(new Error(`Failed to load ${src}`));
      };
      document.head.appendChild(script);
    });
  }
  return cache.promise;
}

const mcpCache = { promise: null };
const htmlCache = { promise: null };

function ensureMcpHostModule() {
  return loadModule('__pattermMcpApp', '/mcp-app-host.js', mcpCache);
}

function ensureHtmlHostModule() {
  return loadModule('__pattermHtmlFigure', '/figure-host.js', htmlCache);
}

function ensureDom() {
  if (!layer) {
    layer = document.createElement('div');
    layer.id = 'patterm-mcp-apps-layer';
    layer.style.cssText = 'position:fixed;left:0;top:0;width:0;height:0;overflow:hidden;pointer-events:none;z-index:20;display:none;';
    document.body.appendChild(layer);
  }
  if (!fsOverlay) {
    fsOverlay = document.createElement('div');
    fsOverlay.id = 'patterm-mcp-apps-fullscreen';
    fsOverlay.style.cssText = 'position:fixed;inset:0 0 auto 0;height:44px;z-index:42;display:none;align-items:center;gap:10px;padding:0 16px;background:#111113;border-bottom:1px solid #27272a;color:#fafafa;font-family:system-ui,-apple-system,sans-serif;box-sizing:border-box;';
    fsBarTitle = document.createElement('div');
    fsBarTitle.style.cssText = 'font-size:14px;font-weight:560;margin-right:auto;overflow:hidden;text-overflow:ellipsis;white-space:nowrap;';
    fsExitBtn = document.createElement('button');
    fsExitBtn.type = 'button';
    fsExitBtn.textContent = 'Exit fullscreen';
    fsExitBtn.style.cssText = 'background:#18181b;color:#fafafa;border:1px solid #3f3f46;border-radius:6px;padding:4px 10px;font-size:12px;cursor:pointer;';
    fsOverlay.appendChild(fsBarTitle);
    fsOverlay.appendChild(fsExitBtn);
    document.body.appendChild(fsOverlay);
  }
}

function askToolConfirm(slotEl, req) {
  if (pendingToolConfirm) pendingToolConfirm(false);
  const title = `Allow ${req.serverName}.${req.toolName}?`;
  const body = `${req.hint}${req.description ? '\n' + req.description : ''}\n\nArguments:\n${JSON.stringify(req.arguments || {}, null, 2)}`;
  const bar = document.createElement('div');
  bar.style.cssText = 'position:absolute;inset:8px 8px auto 8px;z-index:5;background:#18181b;border:1px solid #3f3f46;border-radius:8px;padding:10px 12px;display:flex;flex-direction:column;gap:6px;box-shadow:0 8px 24px rgba(0,0,0,0.45);font-family:system-ui,-apple-system,sans-serif;';
  const t = document.createElement('div');
  t.style.cssText = 'font-size:12px;font-weight:600;color:#fafafa;';
  t.textContent = title;
  const p = document.createElement('pre');
  p.style.cssText = 'margin:0;font-family:ui-monospace,monospace;font-size:11px;color:#a1a1aa;white-space:pre-wrap;max-height:110px;overflow:auto;';
  p.textContent = body;
  const row = document.createElement('div');
  row.style.cssText = 'display:flex;gap:8px;';
  const cancel = document.createElement('button');
  cancel.type = 'button';
  cancel.textContent = 'Cancel';
  cancel.style.cssText = 'background:#18181b;color:#fafafa;border:1px solid #3f3f46;border-radius:6px;padding:3px 9px;font-size:11px;cursor:pointer;';
  const ok = document.createElement('button');
  ok.type = 'button';
  ok.textContent = 'Allow';
  ok.style.cssText = 'background:#3b82f6;color:#fff;border:1px solid #3b82f6;border-radius:6px;padding:3px 9px;font-size:11px;cursor:pointer;';
  row.appendChild(cancel);
  row.appendChild(ok);
  bar.appendChild(t);
  bar.appendChild(p);
  bar.appendChild(row);
  slotEl.appendChild(bar);
  return new Promise((resolve) => {
    const finish = (allowed) => {
      bar.remove();
      if (pendingToolConfirm === finish) pendingToolConfirm = null;
      resolve(allowed);
    };
    pendingToolConfirm = finish;
    cancel.addEventListener('click', () => finish(false));
    ok.addEventListener('click', () => finish(true));
  });
}

export function pattermMcpAppInstall(onSize, onDisplayMode, onMessage) {
  callbacks = { onSize, onDisplayMode, onMessage };
}

export function pattermMcpAppResolveMessage(token, accepted) {
  const resolve = messageWaiters.get(token);
  if (resolve) {
    messageWaiters.delete(token);
    resolve(Boolean(accepted));
  }
}

export function pattermMcpAppClear() {
  lastPayload = '';
  for (const [, entry] of mounted) {
    entry.destroy();
  }
  mounted.clear();
  for (const [, resolve] of messageWaiters) resolve(false);
  messageWaiters.clear();
  layerShouldShow = false;
  refreshLayerVisibility();
  if (fsOverlay) fsOverlay.style.display = 'none';
}

export function pattermMcpAppSync(json) {
  if (json === lastPayload) return;
  lastPayload = json;
  const payload = JSON.parse(json);
  ensureDom();

  const activeKeys = new Set(payload.slots.map((s) => s.key));
  for (const [key, entry] of [...mounted.entries()]) {
    if (!activeKeys.has(key)) {
      entry.destroy();
      mounted.delete(key);
    }
  }

  if (!payload.visible || payload.slots.length === 0) {
    layerShouldShow = false;
    refreshLayerVisibility();
    fsOverlay.style.display = 'none';
    return;
  }

  const vp = payload.viewport;
  const fsSlot = payload.slots.find((s) => s.fullscreen) || null;
  if (fsSlot) {
    fsOverlay.style.display = 'flex';
    fsBarTitle.textContent = fsSlot.title || 'Figure';
    fsExitBtn.onclick = () => callbacks && callbacks.onDisplayMode(fsSlot.key, false);
    layerShouldShow = true;
    layer.style.left = '0px';
    layer.style.top = '44px';
    layer.style.width = '100vw';
    layer.style.height = 'calc(100vh - 44px)';
    layer.style.zIndex = '41';
    layer.style.background = '#09090b';
    refreshLayerVisibility();
  } else {
    fsOverlay.style.display = 'none';
    layer.style.zIndex = '20';
    layer.style.background = 'transparent';
    if (vp && vp[2] > 1 && vp[3] > 1) {
      layerShouldShow = true;
      layer.style.left = `${vp[0]}px`;
      layer.style.top = `${vp[1]}px`;
      layer.style.width = `${vp[2]}px`;
      layer.style.height = `${vp[3]}px`;
    } else {
      layerShouldShow = false;
    }
    refreshLayerVisibility();
  }

  for (const slot of payload.slots) {
    let entry = mounted.get(slot.key);
    if (entry && (entry.sha256 !== slot.sha256 || entry.kind !== slot.kind)) {
      entry.destroy();
      mounted.delete(slot.key);
      entry = null;
    }
    if (!entry) {
      const box = document.createElement('div');
      box.style.cssText = 'position:absolute;pointer-events:auto;border-radius:8px;overflow:hidden;background:#111113;';
      const inner = document.createElement('div');
      inner.style.cssText = 'width:100%;height:100%;position:relative;';
      box.appendChild(inner);
      entry = {
        sha256: slot.sha256,
        kind: slot.kind,
        box,
        inner,
        handle: null,
        destroyed: false,
        destroy() {
          if (this.destroyed) return;
          this.destroyed = true;
          this.box.style.visibility = 'hidden';
          this.box.style.pointerEvents = 'none';
          const b = this.box;
          const h = this.handle;
          if (h) {
            tearingDown += 1;
            refreshLayerVisibility();
            Promise.resolve(h.destroy()).finally(() => {
              b.remove();
              tearingDown = Math.max(0, tearingDown - 1);
              refreshLayerVisibility();
            });
          } else {
            b.remove();
          }
        },
      };
      mounted.set(slot.key, entry);
      layer.appendChild(box);
      const onMessage = (text) => {
        if (!callbacks) return Promise.resolve(false);
        const token = nextMessageToken++;
        return new Promise((resolve) => {
          messageWaiters.set(token, resolve);
          callbacks.onMessage(slot.key, text, token);
        });
      };
      if (slot.kind === 'html_figure' && slot.doc) {
        ensureHtmlHostModule().then((mod) => {
          if (entry.destroyed) return;
          entry.handle = mod.mountHtmlFigure(inner, slot.doc, {
            host: slot.host || null,
            answers: slot.answers || {},
            canAnswer: Boolean(slot.canAnswer),
            onSizeChanged(height) {
              if (callbacks) callbacks.onSize(slot.key, height);
            },
            onOpenLink(url) {
              window.open(url, '_blank', 'noopener,noreferrer');
            },
            onMessage,
          });
        }).catch((err) => {
          console.warn('Could not mount HTML Figure', err);
        });
      } else if (slot.figure) {
        ensureMcpHostModule().then((mod) => {
          if (entry.destroyed) return;
          entry.handle = mod.mountMcpApp(inner, slot.figure, {
            host: slot.host || null,
            displayMode: slot.fullscreen ? 'fullscreen' : 'inline',
            onSizeChanged(height) {
              if (callbacks) callbacks.onSize(slot.key, height);
            },
            onDisplayModeChanged(mode) {
              if (callbacks) callbacks.onDisplayMode(slot.key, mode === 'fullscreen');
            },
            onConfirmToolCall(req) {
              return askToolConfirm(box, req);
            },
            onMessage,
          });
        }).catch((err) => {
          console.warn('Could not mount MCP App', err);
        });
      }
    } else if (entry.kind === 'html_figure' && entry.handle && entry.handle.updateState) {
      entry.handle.updateState(slot.answers || {}, Boolean(slot.canAnswer));
    }

    if (slot.fullscreen) {
      entry.box.style.display = 'block';
      entry.box.style.left = '0px';
      entry.box.style.top = '0px';
      entry.box.style.width = '100%';
      entry.box.style.height = '100%';
      entry.box.style.borderRadius = '0px';
      if (entry.handle && entry.handle.setDisplayMode) entry.handle.setDisplayMode('fullscreen');
    } else if (fsSlot) {
      entry.box.style.display = 'none';
    } else if (vp) {
      entry.box.style.display = 'block';
      entry.box.style.left = `${slot.rect[0] - vp[0]}px`;
      entry.box.style.top = `${slot.rect[1] - vp[1]}px`;
      entry.box.style.width = `${Math.max(1, slot.rect[2])}px`;
      entry.box.style.height = `${Math.max(1, slot.rect[3])}px`;
      entry.box.style.borderRadius = '8px';
      if (entry.handle && entry.handle.setDisplayMode) entry.handle.setDisplayMode('inline');
    }
  }
}
"#)]
    extern "C" {
        #[wasm_bindgen(js_name = pattermMcpAppInstall)]
        fn js_install(
            on_size: &Closure<dyn FnMut(String, f32)>,
            on_display_mode: &Closure<dyn FnMut(String, bool)>,
            on_message: &Closure<dyn FnMut(String, String, u32)>,
        );
        #[wasm_bindgen(js_name = pattermMcpAppSync)]
        fn js_sync(json: &str);
        #[wasm_bindgen(js_name = pattermMcpAppResolveMessage)]
        fn js_resolve_message(token: u32, accepted: bool);
        #[wasm_bindgen(js_name = pattermMcpAppClear)]
        fn js_clear();
    }

    pub fn install(
        on_size: impl FnMut(String, f32) + 'static,
        on_display_mode: impl FnMut(String, bool) + 'static,
        on_message: impl FnMut(String, String, u32) + 'static,
    ) {
        let on_size = Closure::new(on_size);
        let on_display_mode = Closure::new(on_display_mode);
        let on_message = Closure::new(on_message);
        js_install(&on_size, &on_display_mode, &on_message);
        on_size.forget();
        on_display_mode.forget();
        on_message.forget();
    }

    pub fn sync(visible: bool, viewport: Option<[f32; 4]>, slots: &[WebAppSlot]) {
        let payload = SyncPayload {
            visible,
            viewport,
            slots: slots
                .iter()
                .map(|slot| match &slot.payload {
                    WebSlotPayload::McpApp(figure) => SlotDto {
                        key: &slot.key,
                        sha256: &slot.sha256,
                        kind: "mcp_app",
                        title: &figure.title,
                        host: slot.host.as_deref(),
                        rect: slot.rect,
                        fullscreen: slot.fullscreen,
                        figure: Some(figure),
                        doc: None,
                        answers: None,
                        can_answer: false,
                    },
                    WebSlotPayload::HtmlFigure {
                        doc,
                        answers,
                        can_answer,
                    } => SlotDto {
                        key: &slot.key,
                        sha256: &slot.sha256,
                        kind: "html_figure",
                        title: &doc.title,
                        host: slot.host.as_deref(),
                        rect: slot.rect,
                        fullscreen: slot.fullscreen,
                        figure: None,
                        doc: Some(doc),
                        answers: Some(answers),
                        can_answer: *can_answer,
                    },
                })
                .collect(),
        };
        if let Ok(json) = serde_json::to_string(&payload) {
            js_sync(&json);
        }
    }

    pub fn resolve_message(token: u32, accepted: bool) {
        js_resolve_message(token, accepted);
    }

    pub fn clear() {
        js_clear();
    }
}

#[cfg(not(target_arch = "wasm32"))]
mod imp {
    use super::WebAppSlot;

    pub fn sync(_visible: bool, _viewport: Option<[f32; 4]>, _slots: &[WebAppSlot]) {}
    pub fn resolve_message(_token: u32, _accepted: bool) {}
    pub fn clear() {}
}

#[cfg(target_arch = "wasm32")]
pub use imp::install;
pub use imp::{clear, resolve_message, sync};
