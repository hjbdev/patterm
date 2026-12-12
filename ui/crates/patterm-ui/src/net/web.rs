//! Browser (`wasm32`) same-origin `fetch` + `WebSocket` transport.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use patterm_protocol::session::ServerSession;
use serde_json::{Value, json};
use wasm_bindgen::JsCast;
use wasm_bindgen::closure::Closure;
use wasm_bindgen_futures::{JsFuture, spawn_local};
use web_sys::{
    BinaryType, CloseEvent, ErrorEvent, Headers, MessageEvent, RequestCredentials, RequestInit,
    Response, WebSocket,
};

use crate::state::conversation::{http_error_message, upload_timeout_ms};

use super::{EventSink, NetCommand, NetEvent, build_ws_payload, parse_ws_text};

#[derive(Clone)]
pub struct WebNet {
    state: Rc<RefCell<WebState>>,
}

struct WebState {
    server_url: String,
    sink: EventSink,
    ws: Option<WebSocket>,
    next_ws_id: u64,
    ws_gen: u64,
    pending: Rc<RefCell<HashMap<u64, String>>>,
    _closures: Option<WsClosures>,
}

struct WsClosures {
    _onopen: Closure<dyn FnMut()>,
    _onmessage: Closure<dyn FnMut(MessageEvent)>,
    _onerror: Closure<dyn FnMut(ErrorEvent)>,
    _onclose: Closure<dyn FnMut(CloseEvent)>,
}

impl WebNet {
    pub fn start(server_url: String, sink: EventSink) -> Self {
        let state = Rc::new(RefCell::new(WebState {
            server_url: server_url.trim_end_matches('/').to_owned(),
            sink,
            ws: None,
            next_ws_id: 1,
            ws_gen: 0,
            pending: Rc::new(RefCell::new(HashMap::new())),
            _closures: None,
        }));
        connect_flow(state.clone());
        Self { state }
    }

    pub fn send(&self, cmd: NetCommand) {
        match cmd {
            NetCommand::SignIn { password } => {
                let state = self.state.clone();
                spawn_local(async move {
                    if perform_sign_in(state.clone(), password).await {
                        connect_flow(state);
                    }
                });
            }
            NetCommand::HttpGet { id, path } => {
                let state = self.state.clone();
                spawn_local(async move {
                    http_get(state, id, path).await;
                });
            }
            NetCommand::HttpPost { id, path, body } => {
                let state = self.state.clone();
                spawn_local(async move {
                    http_post(state, "POST", id, path, body).await;
                });
            }
            NetCommand::HttpPut { id, path, body } => {
                let state = self.state.clone();
                spawn_local(async move {
                    http_post(state, "PUT", id, path, body).await;
                });
            }
            NetCommand::HttpDelete { id, path } => {
                let state = self.state.clone();
                spawn_local(async move {
                    http_post(state, "DELETE", id, path, None).await;
                });
            }
            NetCommand::HttpUpload { id, path, file } => {
                let state = self.state.clone();
                spawn_local(async move {
                    http_upload(state, id, path, file).await;
                });
            }
            NetCommand::Reconnect => {
                connect_flow(self.state.clone());
            }
            other => {
                let mut st = self.state.borrow_mut();
                let ws_id = st.next_ws_id;
                st.next_ws_id = st.next_ws_id.wrapping_add(1).max(1);
                let Some((client_id, payload)) = build_ws_payload(ws_id, &other) else {
                    return;
                };
                if let Some(ws) = st
                    .ws
                    .as_ref()
                    .filter(|w| w.ready_state() == WebSocket::OPEN)
                {
                    st.pending.borrow_mut().insert(ws_id, client_id.clone());
                    if let Err(err) = ws.send_with_str(&payload) {
                        st.pending.borrow_mut().remove(&ws_id);
                        (st.sink)(NetEvent::RpcReply {
                            id: client_id,
                            ok: false,
                            result: None,
                            error: Some(format!("{err:?}")),
                        });
                    }
                } else {
                    (st.sink)(NetEvent::RpcReply {
                        id: client_id,
                        ok: false,
                        result: None,
                        error: Some("WebSocket is not connected".to_owned()),
                    });
                }
            }
        }
    }
}

fn api_url(server_url: &str, path: &str) -> String {
    if server_url.is_empty() {
        path.to_owned()
    } else if path.starts_with('/') {
        format!("{server_url}{path}")
    } else {
        format!("{server_url}/{path}")
    }
}

fn ws_url(server_url: &str) -> Option<String> {
    if !server_url.is_empty() {
        return Some(super::ws_url_of(server_url));
    }
    let window = web_sys::window()?;
    let loc = window.location();
    let proto = loc.protocol().ok()?;
    let host = loc.host().ok()?;
    let ws_proto = if proto == "https:" { "wss:" } else { "ws:" };
    Some(format!("{ws_proto}//{host}/api/events"))
}

fn connect_flow(state: Rc<RefCell<WebState>>) {
    spawn_local(async move {
        let server_url = state.borrow().server_url.clone();
        match fetch_text("GET", &api_url(&server_url, "/api/session"), None).await {
            Ok((status, body)) if (200..300).contains(&status) => {
                if let Ok(session) = serde_json::from_str::<ServerSession>(&body) {
                    if session.password_set && !session.signed_in {
                        let sink = state.borrow().sink.clone();
                        (sink)(NetEvent::AuthRequired {
                            detail: "Sign in to connect to Patterm".to_owned(),
                        });
                        return;
                    }
                }
            }
            Ok((status, _)) => {
                let sink = state.borrow().sink.clone();
                (sink)(NetEvent::Disconnected {
                    reason: format!("Session check HTTP {status}"),
                });
                return;
            }
            Err(err) => {
                let sink = state.borrow().sink.clone();
                (sink)(NetEvent::Disconnected { reason: err });
                return;
            }
        }

        open_ws(state);
    });
}

fn open_ws(state: Rc<RefCell<WebState>>) {
    let (server_url, socket_gen) = {
        let mut st = state.borrow_mut();
        st.ws_gen = st.ws_gen.wrapping_add(1).max(1);
        (st.server_url.clone(), st.ws_gen)
    };
    let Some(url) = ws_url(&server_url) else {
        let sink = state.borrow().sink.clone();
        (sink)(NetEvent::Disconnected {
            reason: "Unable to resolve WebSocket URL".to_owned(),
        });
        return;
    };

    if let Some(prev) = state.borrow_mut().ws.take() {
        prev.set_onopen(None);
        prev.set_onmessage(None);
        prev.set_onerror(None);
        prev.set_onclose(None);
        let _ = prev.close();
    }
    state.borrow_mut()._closures = None;
    super::reject_pending(
        &mut state.borrow().pending.borrow_mut(),
        &state.borrow().sink,
    );

    let ws = match WebSocket::new(&url) {
        Ok(ws) => ws,
        Err(err) => {
            let sink = state.borrow().sink.clone();
            (sink)(NetEvent::Disconnected {
                reason: format!("WebSocket open failed: {err:?}"),
            });
            return;
        }
    };
    ws.set_binary_type(BinaryType::Arraybuffer);

    let state_open = state.clone();
    let sink_open = state.borrow().sink.clone();
    let onopen = Closure::<dyn FnMut()>::new(move || {
        if state_open.borrow().ws_gen != socket_gen {
            return;
        }
        (sink_open)(NetEvent::Connected);
    });

    let state_msg = state.clone();
    let sink_msg = state.borrow().sink.clone();
    let pending_msg = state.borrow().pending.clone();
    let onmessage = Closure::<dyn FnMut(MessageEvent)>::new(move |ev: MessageEvent| {
        if state_msg.borrow().ws_gen != socket_gen {
            return;
        }
        let data = ev.data();
        if let Ok(buf) = data.clone().dyn_into::<js_sys::ArrayBuffer>() {
            let bytes = js_sys::Uint8Array::new(&buf).to_vec();
            (sink_msg)(NetEvent::TerminalFrame(bytes));
        } else if let Some(txt) = data.as_string() {
            let parsed = {
                let mut pending = pending_msg.borrow_mut();
                parse_ws_text(&txt, &mut pending)
            };
            if let Some(net_ev) = parsed {
                (sink_msg)(net_ev);
            }
        }
    });

    let state_err = state.clone();
    let sink_err = state.borrow().sink.clone();
    let onerror = Closure::<dyn FnMut(ErrorEvent)>::new(move |ev: ErrorEvent| {
        if state_err.borrow().ws_gen != socket_gen {
            return;
        }
        (sink_err)(NetEvent::Disconnected {
            reason: ev.message(),
        });
    });

    let state_close = state.clone();
    let sink_close = state.borrow().sink.clone();
    let pending_close = state.borrow().pending.clone();
    let onclose = Closure::<dyn FnMut(CloseEvent)>::new(move |ev: CloseEvent| {
        if state_close.borrow().ws_gen != socket_gen {
            return;
        }
        super::reject_pending(&mut pending_close.borrow_mut(), &sink_close);
        if ev.code() == 1008 {
            (sink_close)(NetEvent::AuthRequired {
                detail: "Session unauthorized".to_owned(),
            });
        } else {
            (sink_close)(NetEvent::Disconnected {
                reason: format!("Closed ({}): {}", ev.code(), ev.reason()),
            });
        }
    });

    ws.set_onopen(Some(onopen.as_ref().unchecked_ref()));
    ws.set_onmessage(Some(onmessage.as_ref().unchecked_ref()));
    ws.set_onerror(Some(onerror.as_ref().unchecked_ref()));
    ws.set_onclose(Some(onclose.as_ref().unchecked_ref()));

    let mut st = state.borrow_mut();
    st.ws = Some(ws);
    st._closures = Some(WsClosures {
        _onopen: onopen,
        _onmessage: onmessage,
        _onerror: onerror,
        _onclose: onclose,
    });
}

async fn perform_sign_in(state: Rc<RefCell<WebState>>, password: String) -> bool {
    let server_url = state.borrow().server_url.clone();
    let sink = state.borrow().sink.clone();
    let url = api_url(&server_url, "/api/login");
    let body = json!({ "password": password }).to_string();
    match fetch_text("POST", &url, Some(&body)).await {
        Ok((status, _)) if (200..300).contains(&status) => {
            (sink)(NetEvent::RpcReply {
                id: "__sign_in".to_owned(),
                ok: true,
                result: Some(json!({ "signed_in": true })),
                error: None,
            });
            true
        }
        Ok((status, text)) => {
            let msg = http_error_message(&text).unwrap_or_else(|| format!("HTTP {status}"));
            (sink)(NetEvent::RpcReply {
                id: "__sign_in".to_owned(),
                ok: false,
                result: None,
                error: Some(msg),
            });
            false
        }
        Err(err) => {
            (sink)(NetEvent::RpcReply {
                id: "__sign_in".to_owned(),
                ok: false,
                result: None,
                error: Some(err),
            });
            false
        }
    }
}

async fn http_get(state: Rc<RefCell<WebState>>, id: String, path: String) {
    let server_url = state.borrow().server_url.clone();
    let sink = state.borrow().sink.clone();
    let url = api_url(&server_url, &path);
    match fetch_text("GET", &url, None).await {
        Ok((status, text)) if (200..300).contains(&status) => {
            match serde_json::from_str::<Value>(&text) {
                Ok(val) => (sink)(NetEvent::RpcReply {
                    id,
                    ok: true,
                    result: Some(val),
                    error: None,
                }),
                Err(err) => (sink)(NetEvent::RpcReply {
                    id,
                    ok: false,
                    result: None,
                    error: Some(format!("JSON decode error: {err}")),
                }),
            }
        }
        Ok((status, text)) => {
            if status == 401 {
                (sink)(NetEvent::AuthRequired {
                    detail: "Sign in required (401)".to_owned(),
                });
            }
            let msg = http_error_message(&text).unwrap_or_else(|| format!("HTTP {status}"));
            (sink)(NetEvent::RpcReply {
                id,
                ok: false,
                result: None,
                error: Some(msg),
            });
        }
        Err(err) => (sink)(NetEvent::RpcReply {
            id,
            ok: false,
            result: None,
            error: Some(err),
        }),
    }
}

async fn http_post(
    state: Rc<RefCell<WebState>>,
    method: &'static str,
    id: String,
    path: String,
    body: Option<Value>,
) {
    let server_url = state.borrow().server_url.clone();
    let sink = state.borrow().sink.clone();
    let url = api_url(&server_url, &path);
    let body = body.map(|b| {
        (
            "application/json",
            wasm_bindgen::JsValue::from_str(&b.to_string()),
        )
    });
    report_post(&sink, id, fetch_with_body(method, &url, body).await);
}

/// Reads a picked file (works without JSPI), then posts its bytes.
async fn http_upload(
    state: Rc<RefCell<WebState>>,
    id: String,
    path: String,
    file: rune::FileHandle,
) {
    let server_url = state.borrow().server_url.clone();
    let sink = state.borrow().sink.clone();
    let bytes = match file.read().await {
        Ok(bytes) => bytes,
        Err(err) => {
            (sink)(NetEvent::RpcReply {
                id,
                ok: false,
                result: None,
                error: Some(format!("Could not read the file: {err}")),
            });
            return;
        }
    };
    let url = api_url(&server_url, &path);
    let timeout = upload_timeout_ms(bytes.len() as u64);
    let body = js_sys::Uint8Array::from(bytes.as_slice());
    report_post(
        &sink,
        id,
        fetch_with_init(
            "POST",
            &url,
            Some(("application/octet-stream", body.into())),
            Some(timeout),
        )
        .await,
    );
}

fn report_post(sink: &EventSink, id: String, response: Result<(u16, String), String>) {
    match response {
        Ok((status, text)) if (200..300).contains(&status) => {
            let parsed = if text.trim().is_empty() {
                Ok(Value::Null)
            } else {
                serde_json::from_str::<Value>(&text)
            };
            match parsed {
                Ok(val) => (sink)(NetEvent::RpcReply {
                    id,
                    ok: true,
                    result: Some(val),
                    error: None,
                }),
                Err(err) => (sink)(NetEvent::RpcReply {
                    id,
                    ok: false,
                    result: None,
                    error: Some(format!("JSON decode error: {err}")),
                }),
            }
        }
        Ok((status, text)) => {
            if status == 401 {
                (sink)(NetEvent::AuthRequired {
                    detail: "Sign in required (401)".to_owned(),
                });
            }
            let msg = http_error_message(&text).unwrap_or_else(|| format!("HTTP {status}"));
            (sink)(NetEvent::RpcReply {
                id,
                ok: false,
                result: None,
                error: Some(msg),
            });
        }
        Err(err) => (sink)(NetEvent::RpcReply {
            id,
            ok: false,
            result: None,
            error: Some(err),
        }),
    }
}

async fn fetch_text(method: &str, url: &str, body: Option<&str>) -> Result<(u16, String), String> {
    let body = body.map(|b| ("application/json", wasm_bindgen::JsValue::from_str(b)));
    fetch_with_body(method, url, body).await
}

async fn fetch_with_body(
    method: &str,
    url: &str,
    body: Option<(&str, wasm_bindgen::JsValue)>,
) -> Result<(u16, String), String> {
    fetch_with_init(method, url, body, None).await
}

/// `AbortSignal.timeout(ms)`, where the browser has it.
fn timeout_signal(ms: u64) -> Option<wasm_bindgen::JsValue> {
    let global = js_sys::global();
    let abort = js_sys::Reflect::get(&global, &"AbortSignal".into()).ok()?;
    let timeout: js_sys::Function = js_sys::Reflect::get(&abort, &"timeout".into())
        .ok()?
        .dyn_into()
        .ok()?;
    timeout.call1(&abort, &(ms as f64).into()).ok()
}

/// A fetch that aborts after `timeout_ms`, when given.
async fn fetch_with_init(
    method: &str,
    url: &str,
    body: Option<(&str, wasm_bindgen::JsValue)>,
    timeout_ms: Option<u64>,
) -> Result<(u16, String), String> {
    let window = web_sys::window().ok_or_else(|| "no global window".to_owned())?;
    let init = RequestInit::new();
    init.set_method(method);
    init.set_credentials(RequestCredentials::Include);
    if let Some((content_type, b)) = body {
        let headers = Headers::new().map_err(|e| format!("{e:?}"))?;
        headers
            .set("Content-Type", content_type)
            .map_err(|e| format!("{e:?}"))?;
        init.set_headers(&headers);
        init.set_body(&b);
    }
    if let Some(signal) = timeout_ms.and_then(timeout_signal) {
        js_sys::Reflect::set(init.as_ref(), &"signal".into(), &signal)
            .map_err(|e| format!("{e:?}"))?;
    }

    let resp_val = JsFuture::from(window.fetch_with_str_and_init(url, &init))
        .await
        .map_err(|e| format!("{e:?}"))?;
    let resp: Response = resp_val.dyn_into().map_err(|e| format!("{e:?}"))?;
    let status = resp.status();
    let text_promise = resp.text().map_err(|e| format!("{e:?}"))?;
    let text_val = JsFuture::from(text_promise)
        .await
        .map_err(|e| format!("{e:?}"))?;
    Ok((status, text_val.as_string().unwrap_or_default()))
}
