//! The JSON-RPC loop: requests and their replies, and lines from agy.

use super::*;

impl State {
    pub(super) fn write(&mut self, message: &Message<'_>) -> bool {
        let Ok(line) = serde_json::to_string(message) else {
            return false;
        };
        self.child
            .as_ref()
            .is_some_and(|child| child.writable() && child.send(line))
    }

    pub(super) fn request(
        &mut self,
        method: &str,
        params: Value,
        timeout: Option<Duration>,
    ) -> oneshot::Receiver<Result<Value, RpcFailure>> {
        let (sender, receiver) = oneshot::channel();
        self.send_request(method, &params, timeout, Waiter::Channel(sender));
        receiver
    }

    pub(super) fn send_request(
        &mut self,
        method: &str,
        params: &Value,
        timeout: Option<Duration>,
        waiter: Waiter,
    ) {
        self.next_id += 1;
        let id = Value::from(self.next_id);
        let key = id_string(&id);
        if !self.write(&Message::request(&id, method, params)) {
            settle(
                self,
                waiter,
                Err(RpcFailure::transport("ACP agent is not running")),
            );
            return;
        }
        self.requests.insert(key.clone(), waiter);
        if let Some(timeout) = timeout {
            let message = format!("ACP request timed out: {method}");
            self.after(timeout, move |state| {
                if let Some(waiter) = state.requests.remove(&key) {
                    settle(state, waiter, Err(RpcFailure::agent(message)));
                }
            });
        }
    }

    pub(super) fn after(&self, delay: Duration, then: impl FnOnce(&mut Self) + Send + 'static) {
        let weak = self.weak.clone();
        tokio::spawn(async move {
            tokio::time::sleep(delay).await;
            if let Some(state) = weak.upgrade() {
                then(&mut lock(&state));
            }
        });
    }

    pub(super) fn next_timer(&mut self) -> u64 {
        self.timer_seq += 1;
        self.timer_seq
    }

    pub(super) fn output(&mut self, output: Output) {
        match output {
            Output::Line(line) => self.receive_line(&line),
            Output::Oversized => {
                self.transport_failed("ACP frame exceeds limit");
                if let Some(child) = &self.child {
                    child.terminate();
                }
            }
            Output::Stderr(text) => {
                self.stderr.push_str(&text);
                self.stderr.push('\n');
                if self.stderr.len() > STDERR_TAIL {
                    let mut start = self.stderr.len() - STDERR_TAIL;
                    while !self.stderr.is_char_boundary(start) {
                        start += 1;
                    }
                    self.stderr.drain(..start);
                }
            }
            Output::Exited(code) => {
                let code = code.map_or_else(|| "signal".to_owned(), |code| code.to_string());
                let stderr = self.stderr.trim();
                let message = if stderr.is_empty() {
                    format!("ACP agent exited ({code})")
                } else {
                    format!("ACP agent exited ({code}): {stderr}")
                };
                let error = RpcFailure::transport(message);
                let waiters = std::mem::take(&mut self.requests);
                for (_, pending) in std::mem::take(&mut self.pending) {
                    self.emit(AcpEvent::Closed {
                        request_id: pending.request_id().to_owned(),
                    });
                }
                self.active = false;
                if !self.stopping {
                    self.fail(&error, true);
                }
                // Waiters see the failure already in effect, as the
                // TypeScript host's rejected promises did.
                for (_, waiter) in waiters {
                    settle(self, waiter, Err(error.clone()));
                }
                self.emit(AcpEvent::Exited);
            }
        }
    }

    pub(super) fn transport_failed(&mut self, message: &str) {
        if !self.stopping {
            self.fail(&RpcFailure::transport(message), true);
        }
    }

    pub(super) fn receive_line(&mut self, line: &str) {
        let frame = match Frame::parse(line) {
            Ok(frame) => frame,
            Err(error) => return self.transport_failed(&error.to_string()),
        };
        match frame {
            Frame::Response { id, outcome } => {
                if let Some(waiter) = self.requests.remove(&id_string(&id)) {
                    settle(self, waiter, outcome.map_err(RpcFailure::agent));
                }
            }
            Frame::Request { id, method, params } if method == "session/request_permission" => {
                self.receive_permission(id, &params)
            }
            Frame::Request { id, method, params } if method == "elicitation/create" => {
                self.receive_elicitation(id, &params)
            }
            Frame::Request { id, .. } => {
                self.write(&Message::unsupported(&id));
            }
            Frame::Notification { method, params } if method == "session/update" => {
                self.deferred = Some(Vec::new());
                let forward = self.receive_update(&params);
                let derived = self.deferred.take().unwrap_or_default();
                if let Some(update) = forward {
                    self.emit(AcpEvent::Native(update));
                }
                for event in derived {
                    self.emit(event);
                }
            }
            Frame::Notification { .. } => {}
        }
    }

    pub(super) fn refuse(&mut self, id: &Value, result: Value) {
        self.write(&Message::result(id, &result));
    }
}

pub(super) fn id_string(id: &Value) -> String {
    id.as_str().map_or_else(|| id.to_string(), str::to_owned)
}

pub(super) fn settle(state: &mut State, waiter: Waiter, outcome: Result<Value, RpcFailure>) {
    match waiter {
        Waiter::Channel(sender) => {
            let _ = sender.send(outcome);
        }
        Waiter::Apply(apply) => apply(state, outcome),
    }
}
