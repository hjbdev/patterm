//! The server's side of the terminal hosts: one connection per live
//! generation, requests routed to the host that holds each terminal, and
//! the frames they send.
//!
//! New terminals start on the current generation. Older generations keep
//! serving the terminals they hold until Quit, because a background job can
//! outlive every PTY in its host; a generation whose unit has stopped is
//! forgotten at the next start. A lost connection is reattached in place and
//! its terminals reconciled; nothing is replayed.

pub mod frames;
pub mod socket;

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::mpsc;

use crate::hosts::{
    Frame, Generation, HostConnection, HostError, Role, Supervisor, child_environment,
};
use crate::util::lock;

/// How long a resize or subscription waits for a lost host to be reattached.
const REATTACH_WAIT: Duration = Duration::from_secs(5);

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

/// What the hosts' connections bring, in order.
#[derive(Debug)]
pub enum Incoming {
    Frame(Frame),
    /// The connection to this generation ended, after its last frame.
    Disconnected(Generation),
}

struct Connected {
    current: String,
    hosts: Mutex<HashMap<String, Arc<HostConnection>>>,
    /// Which generation holds each terminal.
    routes: Mutex<HashMap<String, String>>,
    frames: mpsc::Sender<Incoming>,
}

#[derive(Default)]
pub struct Terminals {
    connected: OnceLock<Connected>,
    stopping: AtomicBool,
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
    ) -> Result<(Vec<HostTerminal>, mpsc::Receiver<Incoming>), HostError> {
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
            for terminal in inventory_of(&connection).await? {
                routes.insert(terminal.process_id.clone(), generation.id.clone());
                inventory.push(terminal);
            }
            hosts.insert(generation.id.clone(), Arc::new(connection));
            tokio::spawn(forward(host_frames, frames.clone(), generation));
        }
        let connected = Connected {
            current: current.id,
            hosts: Mutex::new(hosts),
            routes: Mutex::new(routes),
            frames,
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

    /// Connects to a generation whose connection ended, and returns every
    /// terminal it had: those it still holds, and any it no longer does as
    /// exited. A generation that has stopped has none; the current one is
    /// started again, for new terminals.
    pub async fn reattach(
        &self,
        supervisor: &Supervisor,
        generation: &Generation,
    ) -> Result<Vec<HostTerminal>, HostError> {
        let connected = self.connected()?;
        if connected.current == generation.id {
            supervisor.start(generation, &child_environment()).await?;
        } else if !supervisor.is_active(generation).await? {
            lock(&connected.hosts).remove(&generation.id);
            return Ok(connected.settle(generation, Vec::new()));
        }
        let (connection, host_frames) = supervisor.connect(generation).await?;
        let held = inventory_of(&connection).await?;
        lock(&connected.hosts).insert(generation.id.clone(), Arc::new(connection));
        let frames = connected.frames.clone();
        tokio::spawn(forward(host_frames, frames, generation.clone()));
        Ok(connected.settle(generation, held))
    }

    pub fn stopping(&self) -> bool {
        self.stopping.load(Ordering::Relaxed)
    }

    /// Quit: refuses new terminals and input from now on.
    pub fn begin_stopping(&self) {
        self.stopping.store(true, Ordering::Relaxed);
    }

    /// A failed Quit: terminals work again.
    pub fn end_stopping(&self) {
        self.stopping.store(false, Ordering::Relaxed);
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

    /// Like [`Self::request`], but waits out a lost connection that is being
    /// reattached. Only for requests that describe what a terminal should be
    /// like now, which are safe to send twice; never for input.
    pub async fn request_reattaching(
        &self,
        method: &str,
        process_id: &str,
        params: impl Fn() -> Value,
    ) -> Result<Value, HostError> {
        let give_up = Instant::now() + REATTACH_WAIT;
        loop {
            match self.request(method, process_id, params()).await {
                Err(HostError::ConnectionLost | HostError::Io(_))
                    if Instant::now() < give_up && !self.stopping() =>
                {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
                reply => return reply,
            }
        }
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
    fn host(&self, generation: &str) -> Result<Arc<HostConnection>, HostError> {
        lock(&self.hosts).get(generation).cloned().ok_or_else(|| {
            HostError::Refused("The terminal host is unavailable for this process".to_owned())
        })
    }

    /// Routes to what a generation holds now, and adds the terminals it was
    /// thought to hold but doesn't, as exited.
    fn settle(&self, generation: &Generation, mut held: Vec<HostTerminal>) -> Vec<HostTerminal> {
        let mut routes = lock(&self.routes);
        let mut gone = Vec::new();
        routes.retain(|id, owner| {
            let kept =
                *owner != generation.id || held.iter().any(|terminal| terminal.process_id == *id);
            if !kept {
                gone.push(HostTerminal {
                    process_id: id.clone(),
                    status: "exited".to_owned(),
                    exit_code: None,
                    activity: "idle".to_owned(),
                });
            }
            kept
        });
        for terminal in &held {
            routes.insert(terminal.process_id.clone(), generation.id.clone());
        }
        held.extend(gone);
        held
    }
}

async fn inventory_of(connection: &HostConnection) -> Result<Vec<HostTerminal>, HostError> {
    let listed: Inventory = serde_json::from_value(
        connection
            .request("terminal.process.list", json!({}))
            .await?,
    )?;
    Ok(listed.processes)
}

async fn forward(
    mut from: mpsc::Receiver<Frame>,
    to: mpsc::Sender<Incoming>,
    generation: Generation,
) {
    while let Some(frame) = from.recv().await {
        if to.send(Incoming::Frame(frame)).await.is_err() {
            return;
        }
    }
    let _ = to.send(Incoming::Disconnected(generation)).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settling_a_generation_ends_the_terminals_it_no_longer_holds() {
        let generation = |id: &str| Generation {
            role: Role::Terminal,
            id: id.to_owned(),
            dir: std::path::PathBuf::new(),
        };
        let routes = [("kept", "new"), ("gone", "new"), ("other", "old")];
        let connected = Connected {
            current: "new".to_owned(),
            hosts: Mutex::default(),
            routes: Mutex::new(
                routes
                    .map(|(id, owner)| (id.to_owned(), owner.to_owned()))
                    .into(),
            ),
            frames: mpsc::channel(1).0,
        };
        let held = ["kept", "unrouted"].map(|id| HostTerminal {
            process_id: id.to_owned(),
            status: "running".to_owned(),
            exit_code: None,
            activity: "working".to_owned(),
        });
        let settled = connected.settle(&generation("new"), held.into());
        let seen: Vec<_> = settled
            .iter()
            .map(|terminal| (terminal.process_id.as_str(), terminal.status.as_str()))
            .collect();
        assert_eq!(
            seen,
            [
                ("kept", "running"),
                ("unrouted", "running"),
                ("gone", "exited")
            ]
        );
        assert_eq!(
            *lock(&connected.routes),
            [("kept", "new"), ("unrouted", "new"), ("other", "old")]
                .map(|(id, owner)| (id.to_owned(), owner.to_owned()))
                .into()
        );
    }
}
