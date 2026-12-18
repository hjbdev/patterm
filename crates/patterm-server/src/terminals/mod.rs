//! The server's side of the terminal hosts: one connection per live
//! generation, requests routed to the host that holds each terminal, and
//! the frames they send.
//!
//! New terminals start on the current generation. Older generations keep
//! serving the terminals they hold until Quit, because a background job can
//! outlive every PTY in its host; a generation whose unit has stopped is
//! forgotten at the next start. Losing a host connection restarts the server,
//! which reconnects and reconciles; nothing is replayed.

pub mod frames;
pub mod socket;

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::{Notify, mpsc};

use crate::hosts::{Frame, HostConnection, HostError, Role, Supervisor, child_environment};
use crate::util::lock;

/// One terminal a host holds, as `terminal.process.list` reports it.
#[derive(Clone, Debug, Deserialize)]
pub struct HostTerminal {
    pub process_id: String,
    pub status: String,
    pub exit_code: Option<i64>,
    pub activity: String,
}

#[derive(Deserialize)]
struct Inventory {
    processes: Vec<HostTerminal>,
}

#[derive(Deserialize)]
struct Spawned {
    process_id: String,
}

/// What to start in a new terminal.
#[derive(Debug)]
pub struct Launch<'a> {
    pub name: &'a str,
    pub argv: &'a [String],
    pub cwd: Option<&'a str>,
}

struct Connected {
    current: String,
    hosts: HashMap<String, HostConnection>,
    /// Which generation holds each terminal.
    routes: Mutex<HashMap<String, String>>,
}

#[derive(Default)]
pub struct Terminals {
    connected: OnceLock<Connected>,
    stopping: AtomicBool,
    lost: Arc<Lost>,
    /// The last resize sequence sent to each terminal, whichever client
    /// sent it. The renderer drops frames from older sizes.
    resize_seqs: Mutex<HashMap<String, u32>>,
    /// Held for reading from before a terminal starts until its process row
    /// names it. An exit takes it for writing first, so a command that ends
    /// at once still finds its row.
    pub(crate) starting: tokio::sync::RwLock<()>,
}

impl std::fmt::Debug for Terminals {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Terminals")
            .field("available", &self.available())
            .finish_non_exhaustive()
    }
}

impl Terminals {
    /// Starts the current generation if needed, connects to every live one,
    /// and returns what they hold, for reconciliation, with their frames.
    pub async fn start(
        &self,
        supervisor: &Supervisor,
    ) -> Result<(Vec<HostTerminal>, mpsc::Receiver<Frame>), HostError> {
        let current = supervisor.current(Role::Terminal).await?;
        supervisor.start(&current, &child_environment()).await?;
        let (frames, received) = mpsc::channel(1024);
        let mut hosts = HashMap::new();
        let mut routes = HashMap::new();
        let mut inventory = Vec::new();
        for generation in supervisor.registered(Role::Terminal).await? {
            if generation != current && !supervisor.is_active(&generation).await? {
                supervisor.remove(&generation).await?;
                continue;
            }
            let (connection, host_frames) = supervisor.connect(&generation).await?;
            let listed: Inventory = serde_json::from_value(
                connection
                    .request("terminal.process.list", json!({}))
                    .await?,
            )?;
            for terminal in listed.processes {
                routes.insert(terminal.process_id.clone(), generation.id.clone());
                inventory.push(terminal);
            }
            tokio::spawn(forward(host_frames, frames.clone(), Arc::clone(&self.lost)));
            hosts.insert(generation.id.clone(), connection);
        }
        let connected = Connected {
            current: current.id,
            hosts,
            routes: Mutex::new(routes),
        };
        if self.connected.set(connected).is_err() {
            return Err(HostError::Protocol(
                "terminal hosts started twice".to_owned(),
            ));
        }
        tracing::info!(
            terminals = inventory.len(),
            "connected to the terminal hosts"
        );
        Ok((inventory, received))
    }

    pub fn available(&self) -> bool {
        self.connected.get().is_some() && !self.stopping()
    }

    /// Resolves when a host connection ends while the server isn't stopping.
    pub async fn lost(&self) {
        loop {
            let notified = self.lost.notify.notified();
            if !self.stopping() && self.lost.count.load(Ordering::Relaxed) > 0 {
                return;
            }
            notified.await;
        }
    }

    pub fn stopping(&self) -> bool {
        self.stopping.load(Ordering::Relaxed)
    }

    /// Quit: refuses new terminals and input from now on.
    pub fn begin_stopping(&self) {
        self.stopping.store(true, Ordering::Relaxed);
    }

    /// A failed Quit: terminals work again, and a host lost meanwhile ends
    /// the server as it would have.
    pub fn end_stopping(&self) {
        self.stopping.store(false, Ordering::Relaxed);
        self.lost.notify.notify_one();
    }

    /// Starts a terminal on the current generation and returns its ID.
    pub async fn spawn(&self, launch: Launch<'_>) -> Result<String, HostError> {
        if self.stopping() {
            return Err(HostError::Refused("Patterm is shutting down".to_owned()));
        }
        let connected = self.connected()?;
        let (command, args) = launch
            .argv
            .split_first()
            .ok_or_else(|| HostError::Refused("a terminal needs a command".to_owned()))?;
        let mut params = json!({
            "name": launch.name,
            "kind": "command",
            "command": command,
            "args": args,
            "env": {},
        });
        if let Some(cwd) = launch.cwd {
            params["cwd"] = json!(cwd);
        }
        let host = connected.host(&connected.current)?;
        let spawned: Spawned =
            serde_json::from_value(host.request("terminal.process.spawn", params).await?)?;
        lock(&connected.routes).insert(spawned.process_id.clone(), connected.current.clone());
        Ok(spawned.process_id)
    }

    /// A request about one terminal, sent to the host that holds it.
    pub async fn request(
        &self,
        method: &str,
        process_id: &str,
        mut params: Value,
    ) -> Result<Value, HostError> {
        if self.stopping() && method == "terminal.process.input" {
            return Err(HostError::Refused("Patterm is shutting down".to_owned()));
        }
        let connected = self.connected()?;
        let generation = lock(&connected.routes)
            .get(process_id)
            .cloned()
            .ok_or_else(|| HostError::Refused(format!("process not found: {process_id}")))?;
        params["process_id"] = json!(process_id);
        let result = connected.host(&generation)?.request(method, params).await;
        if method == "terminal.process.close" && result.is_ok() {
            lock(&connected.routes).remove(process_id);
            lock(&self.resize_seqs).remove(process_id);
        }
        result
    }

    /// Stops a terminal. `true` when it had already exited by itself.
    pub async fn stop(&self, process_id: &str) -> Result<bool, HostError> {
        let result = self
            .request("terminal.process.stop", process_id, json!({}))
            .await?;
        Ok(result.get("status").and_then(Value::as_str) == Some("exited"))
    }

    /// Stops a terminal and forgets it, scrollback and all. A failure is
    /// logged, not returned: callers close terminals they have replaced.
    pub async fn close(&self, process_id: &str) {
        if let Err(error) = self
            .request("terminal.process.close", process_id, json!({}))
            .await
        {
            tracing::warn!(process_id, %error, "a terminal could not be closed");
        }
    }

    /// The next resize sequence for a terminal: past every earlier one, and
    /// at least what the client asked for.
    pub fn next_resize_seq(&self, process_id: &str, requested: Option<u32>) -> u32 {
        let mut sequences = lock(&self.resize_seqs);
        let sequence = sequences.entry(process_id.to_owned()).or_default();
        *sequence = sequence.saturating_add(1).max(requested.unwrap_or(0));
        *sequence
    }

    fn connected(&self) -> Result<&Connected, HostError> {
        self.connected
            .get()
            .ok_or_else(|| HostError::Refused("The terminal host is unavailable".to_owned()))
    }
}

impl Connected {
    fn host(&self, generation: &str) -> Result<&HostConnection, HostError> {
        self.hosts.get(generation).ok_or_else(|| {
            HostError::Refused("The terminal host is unavailable for this process".to_owned())
        })
    }
}

/// Host connections that ended.
#[derive(Debug, Default)]
struct Lost {
    count: AtomicUsize,
    notify: Notify,
}

async fn forward(mut from: mpsc::Receiver<Frame>, to: mpsc::Sender<Frame>, lost: Arc<Lost>) {
    while let Some(frame) = from.recv().await {
        if to.send(frame).await.is_err() {
            return;
        }
    }
    lost.count.fetch_add(1, Ordering::Relaxed);
    lost.notify.notify_one();
}
