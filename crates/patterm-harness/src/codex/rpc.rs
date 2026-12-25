//! The JSON-RPC loop: requests and their replies, requests from app-server,
//! and the app-server process.

use crate::ndjson::Output;

use super::*;

impl State {
    pub(super) fn request(&mut self, method: &str, params: &Value) -> Reply {
        let (sender, receiver) = oneshot::channel();
        self.next_id += 1;
        let id = self.next_id;
        let message = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
        if !self.write(&message) {
            let reason = self
                .sandbox_violation
                .clone()
                .or_else(|| self.own.1.clone())
                .unwrap_or_else(|| "Codex app-server is not running".into());
            let _ = sender.send(Err(RpcFailure::uncertain(reason)));
            return receiver;
        }
        self.requests.insert(id, sender);
        let weak = self.weak.clone();
        let message = format!("Codex app-server timed out: {method}");
        tokio::spawn(async move {
            tokio::time::sleep(REQUEST_TIMEOUT).await;
            if let Some(state) = weak.upgrade()
                && let Some(waiter) = lock(&state).requests.remove(&id)
            {
                let _ = waiter.send(Err(RpcFailure::uncertain(message)));
            }
        });
        receiver
    }

    pub(super) fn respond(&mut self, request: &CodexRequest, result: Value) {
        self.write(&json!({ "jsonrpc": "2.0", "id": request.rpc_id, "result": result }));
        self.emit(CodexEvent::Closed {
            request_id: request.id.clone(),
        });
        self.update_status(false);
    }

    fn write(&mut self, message: &Value) -> bool {
        let line = message.to_string();
        let Some(child) = &self.child else {
            return false;
        };
        if self.exited {
            return false;
        }
        match &self.socket {
            Some(socket) => {
                child.record('>', &line);
                socket.send(line).is_ok()
            }
            None => child.writable() && child.send(line),
        }
    }

    /// One WebSocket message or stdio line, which may hold several frames.
    pub(super) fn receive(&mut self, text: &str) {
        for line in text.lines().filter(|line| !line.trim().is_empty()) {
            let Ok(Value::Object(mut message)) = serde_json::from_str::<Value>(line) else {
                continue;
            };
            let id = message.remove("id");
            let method = message
                .get("method")
                .and_then(Value::as_str)
                .map(str::to_owned);
            let params = message.remove("params").unwrap_or(Value::Null);
            match (id, method) {
                (Some(id), Some(method)) => self.receive_request(id, method, params),
                (Some(id), None) => {
                    let Some(waiter) = id.as_u64().and_then(|id| self.requests.remove(&id)) else {
                        continue;
                    };
                    let outcome = match message.remove("error") {
                        Some(error) => Err(RpcFailure {
                            message: error["message"]
                                .as_str()
                                .unwrap_or("Codex app-server request failed")
                                .to_owned(),
                            code: error["code"].as_i64(),
                            definitive: true,
                        }),
                        None => Ok(message.remove("result").unwrap_or(Value::Null)),
                    };
                    let _ = waiter.send(outcome);
                }
                (None, Some(method)) => self.receive_notification(method, params),
                (None, None) => {}
            }
        }
    }

    fn receive_request(&mut self, rpc_id: Value, method: String, params: Value) {
        let Some(kind) = RequestKind::of(&method) else {
            self.write(&json!({
                "jsonrpc": "2.0",
                "id": rpc_id,
                "error": { "code": -32601, "message": format!("Patterm does not handle {method}") },
            }));
            return;
        };
        let id = rpc_id
            .as_str()
            .map_or_else(|| rpc_id.to_string(), str::to_owned);
        let Value::Object(params) = params else {
            return;
        };
        if let Some(bound) = &self.remote {
            if kind == RequestKind::Approval
                && let Some(env_id) = params.get("environmentId").and_then(Value::as_str)
                && env_id != bound.environment_id
            {
                tracing::warn!(
                    expected = %bound.environment_id,
                    actual = %env_id,
                    method = %method,
                    "auto-declining Codex approval request targeting non-remote environment"
                );
                let result = answers::decline_approval_result(&method);
                self.write(&json!({ "jsonrpc": "2.0", "id": rpc_id, "result": result }));
                return;
            }
            if kind == RequestKind::Form {
                tracing::warn!(
                    method = %method,
                    "auto-declining Codex MCP elicitation in Sprites sandbox"
                );
                self.write(&json!({
                    "jsonrpc": "2.0",
                    "id": rpc_id,
                    "result": { "action": "decline", "content": null, "_meta": null },
                }));
                return;
            }
        }
        let request = CodexRequest {
            id,
            method,
            kind,
            thread_id: params
                .get("threadId")
                .and_then(Value::as_str)
                .map(str::to_owned),
            params,
            rpc_id,
        };
        self.pending.push(request.clone());
        self.emit(CodexEvent::Opened(Box::new(request)));
        self.update_status(false);
    }

    pub(super) fn output(&mut self, output: Output) {
        match output {
            // On a socket, stdout carries only app-server's own logging.
            Output::Line(line) if self.socket.is_none() => self.receive(&line),
            Output::Line(line) | Output::Stderr(line) => {
                tracing::debug!(target: "codex", "{line}");
                self.stderr.push_str(&line);
                self.stderr.push('\n');
                if self.stderr.len() > STDERR_TAIL {
                    let mut start = self.stderr.len() - STDERR_TAIL;
                    while !self.stderr.is_char_boundary(start) {
                        start += 1;
                    }
                    self.stderr.drain(..start);
                }
            }
            Output::Oversized => {
                let reason = "Codex app-server sent a frame over the size limit";
                self.exit(reason, reason);
                self.terminate();
            }
            Output::Exited(code) => {
                let code = code.map_or_else(|| "signal".to_owned(), |code| code.to_string());
                let reason = format!("Codex app-server exited ({code}). Restart the agent");
                let detail = self.stderr.trim();
                let notice = if detail.is_empty() {
                    reason.clone()
                } else {
                    format!("Codex app-server exited ({code}): {detail}")
                };
                self.exit(&reason, &notice);
                for waiter in self.exit_waiters.drain(..) {
                    let _ = waiter.send(());
                }
            }
        }
    }

    /// The app-server or the connection to it is gone; nothing pending can
    /// be answered any more. Pending requests fail with `reason`; the
    /// session's own exit notice may also quote app-server's stderr.
    pub(super) fn exit(&mut self, reason: &str, notice: &str) {
        if self.exited {
            return;
        }
        self.exited = true;
        self.socket = None;
        for (_, waiter) in self.requests.drain() {
            let _ = waiter.send(Err(RpcFailure::uncertain(reason)));
        }
        for request in std::mem::take(&mut self.pending) {
            self.emit(CodexEvent::Closed {
                request_id: request.id,
            });
        }
        self.own = (CodexStatus::Exited, Some(notice.to_owned()));
        self.emit(CodexEvent::Exited {
            message: notice.to_owned(),
        });
        self.update_status(false);
    }
}
