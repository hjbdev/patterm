//! Agents on paired hosts: addresses such as `workstation:process_7`,
//! reads of another host's agents in a linked project, and durable
//! messages between agents. The TypeScript `CrossHostService`, with peer
//! protocol v3's bounds (`docs/rust-rewrite/PEER-V3.md`, "Messages").
//!
//! The sending host keeps each message `queued` until the other host
//! answers, so a host being offline delays it but never loses it. One
//! worker per peer sends that host's queue in order, one request at a
//! time, retrying the head with the same ID. The receiving host records
//! every message it's sent, so a resend after a lost answer is typed once.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use axum::http::StatusCode;
use futures_util::FutureExt as _;
use futures_util::future::{BoxFuture, Shared};
use laravel::db;
use laravel::event::Event;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use tokio::sync::{Notify, watch};

use crate::database::{APP, APP_READ};
use crate::mcp::{Call, Caller, Tools, refused};
use crate::pairing::hosts::{self, valid_host_name};
use crate::pairing::{PeerCaller, PeerError, Peers, projects};
use crate::time::now_iso;
use crate::timeline::{Actor, ActorKind, TimelineEvent};

/// Reads that run for another host as the owner, within the linked project.
pub const REMOTE_CONTEXT_READ_TOOLS: &[&str] = &[
    "todo_list",
    "todo_get",
    "scratchpad_list",
    "scratchpad_get",
    "reference_list",
    "list_decisions",
];

/// Every tool another host's agents may run here: they change nothing.
/// All but the context reads run as a caller scoped to the linked project.
pub const REMOTE_READ_TOOLS: &[&str] = &[
    "list_processes",
    "get_process_status",
    "get_project_status",
    "get_process_output",
    "get_conversation_output",
    "search_output",
    "get_process_ports",
    "worktree_list",
    "diff_current",
    "diff_file",
    "todo_list",
    "todo_get",
    "scratchpad_list",
    "scratchpad_get",
    "reference_list",
    "list_decisions",
];

/// Routine tools an agent may call on a paired host. The routine is saved,
/// owned and run there; starting a run from another host isn't allowed.
pub const REMOTE_ROUTINE_TOOLS: &[&str] = &[
    "routine_list",
    "routine_get",
    "routine_create",
    "routine_schedule_once",
    "routine_update",
    "routine_delete",
    "routine_runs",
    "routine_log",
    "routine_run",
];

const READ_TIMEOUT: Duration = Duration::from_secs(20);
const MESSAGE_TIMEOUT: Duration = Duration::from_secs(30);
pub const MESSAGE_MAX_BYTES: usize = 64 * 1024;
/// Queued messages one peer may hold: rows, and bytes of bodies.
const QUEUE_ROWS: i64 = 1000;
const QUEUE_BYTES: i64 = 16 * 1024 * 1024;
/// The worker's backoff after a failed head: 5 s, 15 s, then every 60 s.
const RETRY_MS: [u64; 3] = [5_000, 15_000, 60_000];
/// A head the other host keeps failing with a 5xx other than 503 settles
/// `uncertain` after this many failures or this long, so the queue moves.
const GIVE_UP_FAILURES: u32 = 10;
const GIVE_UP_AFTER: Duration = Duration::from_secs(30 * 60);

const NOT_AVAILABLE: &str = "Not available yet";

/// `workstation:process_7`: an agent on a paired host.
#[derive(Clone, Debug)]
pub struct RemoteAddress {
    pub host_id: String,
    pub name: String,
    pub process_id: String,
    pub address: String,
}

/// Reads `value` as another host's agent. `None` for a local process ID,
/// including one written with this host's own name, as a peer's prompt
/// would. A host name nobody is paired with is refused.
pub async fn parse_address(value: &str) -> laravel::Result<Option<RemoteAddress>> {
    let Some((name, process_id)) = value.split_once(':') else {
        return Ok(None);
    };
    if !valid_host_name(name) || process_id.is_empty() || process_id.contains(':') {
        return Ok(None);
    }
    if name == hosts::identity().await?.name {
        return Ok(None);
    }
    let peer = host_named(name).await?;
    Ok(Some(RemoteAddress {
        address: format!("{name}:{process_id}"),
        host_id: peer.host_id,
        name: peer.name,
        process_id: process_id.to_owned(),
    }))
}

/// A process ID as this host stores it, without its own name in front.
pub async fn local_process_id(value: &str) -> laravel::Result<String> {
    let prefix = format!("{}:", hosts::identity().await?.name);
    Ok(value.strip_prefix(&prefix).unwrap_or(value).to_owned())
}

/// The paired host called `name`.
pub async fn host_named(name: &str) -> laravel::Result<hosts::Peer> {
    let peers = hosts::peers().await?;
    if let Some(peer) = peers.iter().find(|peer| peer.name == name) {
        return Ok(peer.clone());
    }
    let names: Vec<&str> = peers.iter().map(|peer| peer.name.as_str()).collect();
    Err(refused(format!(
        "No paired host is called {name}. Paired hosts: {}.",
        if names.is_empty() {
            "none".to_owned()
        } else {
            names.join(", ")
        }
    )))
}

/// The project on the other host that a local project is linked to.
pub async fn remote_project(host_id: &str, project_id: &str) -> laravel::Result<String> {
    remote_project_on(APP_READ, host_id, project_id).await
}

pub async fn remote_project_on(
    connection: &str,
    host_id: &str,
    project_id: &str,
) -> laravel::Result<String> {
    if let Some(remote) = projects::remote_project_on(connection, host_id, project_id).await? {
        return Ok(remote);
    }
    let name = hosts::peer(host_id)
        .await?
        .map_or_else(|| "that host".to_owned(), |peer| peer.name);
    Err(refused(format!(
        "This project is not linked with {name}. Link it in Settings → Hosts."
    )))
}

async fn peer_name(host_id: &str) -> laravel::Result<String> {
    Ok(hosts::peer(host_id)
        .await?
        .map_or_else(|| "another host".to_owned(), |peer| peer.name))
}

/// Runs a read tool on another host, in the project linked with
/// `project_id`.
pub async fn read(
    peers: &Peers,
    project_id: &str,
    host_id: &str,
    tool: &str,
    arguments: Value,
) -> laravel::Result<Value> {
    if !REMOTE_READ_TOOLS.contains(&tool) {
        return Err(refused(format!(
            "{tool} cannot run on another host. Agents on other hosts can only be read and messaged."
        )));
    }
    let remote = remote_project(host_id, project_id).await?;
    let name = peer_name(host_id).await?;
    peers
        .request(
            host_id,
            "agents.read",
            Some(json!({ "project_id": remote, "tool": tool, "arguments": arguments })),
            READ_TIMEOUT,
        )
        .await
        .map_err(|error| error.for_agent(&name))
}

/// The agent a routine made on another host belongs to.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RoutineAgent {
    pub session_id: String,
    pub process_id: Option<String>,
    pub name: String,
}

/// Saves or reads routines on another host, in the project linked with
/// `project_id`. The routine tools' `host` argument reaches this through
/// the registry's router (`mcp::tools::hosts::route`).
pub async fn routine(
    peers: &Peers,
    project_id: &str,
    host_id: &str,
    tool: &str,
    arguments: Value,
    agent: RoutineAgent,
) -> laravel::Result<Value> {
    if !REMOTE_ROUTINE_TOOLS.contains(&tool) {
        return Err(refused(format!("{tool} cannot run on another host.")));
    }
    let remote = remote_project(host_id, project_id).await?;
    let name = peer_name(host_id).await?;
    peers
        .request(
            host_id,
            "agents.routine",
            Some(json!({
                "project_id": remote,
                "tool": tool,
                "arguments": arguments,
                "agent": agent,
            })),
            READ_TIMEOUT,
        )
        .await
        .map_err(|error| error.for_agent(&name))
}

/// Agents on the hosts `project_id` is linked with, addressed as
/// host:process, and the linked hosts that didn't answer.
pub async fn remote_processes(
    peers: &Peers,
    project_id: &str,
    arguments: Value,
) -> laravel::Result<(Vec<Value>, Vec<String>)> {
    let mut listed = Vec::new();
    for link in projects::links(None).await? {
        if link.project_id != project_id {
            continue;
        }
        let Some(host) = hosts::peer(&link.host_id).await? else {
            continue;
        };
        let arguments = arguments.clone();
        listed.push(async move {
            let result = read(
                peers,
                project_id,
                &host.host_id,
                "list_processes",
                arguments,
            )
            .await;
            (host, result)
        });
    }
    let mut processes = Vec::new();
    let mut unavailable = Vec::new();
    for (host, result) in futures_util::future::join_all(listed).await {
        let Ok(result) = result else {
            unavailable.push(host.name);
            continue;
        };
        for row in result["processes"].as_array().into_iter().flatten() {
            let Value::Object(mut row) = row.clone() else {
                continue;
            };
            let process = row.get("process_id").map(display).unwrap_or_default();
            row.insert(
                "process_id".to_owned(),
                json!(format!("{}:{process}", host.name)),
            );
            if let Some(parent) = row.get("parent_process_id").and_then(Value::as_str) {
                let parent = format!("{}:{parent}", host.name);
                row.insert("parent_process_id".to_owned(), json!(parent));
            }
            row.insert("is_current".to_owned(), json!(false));
            row.insert("host".to_owned(), json!(host.name));
            processes.push(Value::Object(row));
        }
    }
    unavailable.sort();
    Ok((processes, unavailable))
}

/// JavaScript's `String(value)`, for IDs.
fn display(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

/// How a local agent took a message typed into it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Delivery {
    Delivered,
    /// An Integrated agent may or may not have received it.
    Uncertain,
}

/// Types a message into a local agent, submitted, as the TypeScript
/// server's `sendAgentInput` did. M4 part 2 provides it with
/// [`Peers::provide_deliver`]; until then `agents.message` answers 503 and
/// the sender keeps the message queued.
pub type Deliver =
    Arc<dyn Fn(String, String) -> BoxFuture<'static, laravel::Result<Delivery>> + Send + Sync>;

/// The Deliver seam as the TypeScript server's `App.ts` provided it: the
/// message is typed into the agent and submitted, and only an uncertain
/// prompt counts as uncertain; one held behind a turn counts as delivered.
pub fn local_deliver() -> Deliver {
    Arc::new(|process_id: String, text: String| {
        Box::pin(async move {
            Ok(
                match crate::agent_messages::type_into(&process_id, &text, false).await? {
                    crate::agent_messages::Typed::Uncertain => Delivery::Uncertain,
                    crate::agent_messages::Typed::Dropped => Delivery::Uncertain,
                    crate::agent_messages::Typed::Sent
                    | crate::agent_messages::Typed::Queued(_) => Delivery::Delivered,
                },
            )
        })
    })
}

/// A routine tool another host's agent called, within a local project.
pub struct RoutineCall {
    pub host: PeerCaller,
    pub project_id: String,
    pub tool: String,
    pub arguments: Value,
    pub agent: RoutineAgent,
}

/// Runs a routine tool for another host's agent, provided with
/// [`Peers::provide_routine`] (`mcp::tools::routines::serve_remote`).
/// Without it `agents.routine` answers 503.
pub type ServeRoutine =
    Arc<dyn Fn(RoutineCall) -> BoxFuture<'static, laravel::Result<Value>> + Send + Sync>;

type Receiving = Shared<Pin<Box<dyn Future<Output = Result<Value, (u16, String)>> + Send>>>;

/// The messaging state a [`Peers`] holds.
#[derive(Default)]
pub struct State {
    deliver: OnceLock<Deliver>,
    routine: OnceLock<ServeRoutine>,
    workers: Mutex<HashMap<String, Arc<Worker>>>,
    /// Deliveries in progress by (host, message ID), each with the token
    /// of the task that owns the entry.
    receiving: Mutex<HashMap<(String, String), (u64, Receiving)>>,
    tokens: std::sync::atomic::AtomicU64,
}

struct Worker {
    /// A new message or a connection; waits for a head to try.
    wake: Notify,
    /// A new link generation, which may cut a retry's backoff short, but
    /// not its floor. New messages never do.
    reconnected: Notify,
    /// Bumped after each attempt, so a sender can wait for its outcome.
    progress: watch::Sender<u64>,
    /// Messages whose sender waits on their first try, by ID: true once a
    /// try has finished, settled or not.
    waiting: Mutex<HashMap<String, bool>>,
    /// The head failed and waits to be sent again, holding up the rest.
    stalled: AtomicBool,
}

impl Peers {
    pub fn provide_deliver(&self, deliver: Deliver) {
        let _ = self.messaging().deliver.set(deliver);
    }

    pub fn provide_routine(&self, routine: ServeRoutine) {
        let _ = self.messaging().routine.set(routine);
    }
}

/// A message's state on either host.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MessageStatus {
    Queued,
    Delivered,
    Uncertain,
    Bounced,
}

impl MessageStatus {
    fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Delivered => "delivered",
            Self::Uncertain => "uncertain",
            Self::Bounced => "bounced",
        }
    }

    fn parse(value: &str) -> Self {
        match value {
            "delivered" => Self::Delivered,
            "uncertain" => Self::Uncertain,
            "bounced" => Self::Bounced,
            _ => Self::Queued,
        }
    }
}

/// The local agent sending a message.
#[derive(Clone, Debug)]
pub struct MessageSender {
    pub session_id: String,
    pub project_id: String,
    pub process_id: Option<String>,
}

impl MessageSender {
    pub fn of(caller: &Caller) -> Self {
        Self {
            session_id: caller.session_id.clone(),
            project_id: caller.project_id.clone(),
            process_id: caller.process_id.clone(),
        }
    }
}

/// What `send_message` tells the sender.
#[derive(Clone, Debug, Serialize)]
pub struct SendResult {
    pub status: MessageStatus,
    pub peer_message_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// Queues a message for an agent on another host and waits, within the
/// message deadline, for the worker's first try. `send_message` calls it
/// for a host:process target.
pub async fn send(
    peers: &Peers,
    sender: &MessageSender,
    target: &RemoteAddress,
    body: &str,
) -> laravel::Result<SendResult> {
    let Some(from) = sender.process_id.as_deref() else {
        return Err(refused(
            "send_message: only agents can message agents on other hosts",
        ));
    };
    if body.len() > MESSAGE_MAX_BYTES {
        return Err(refused(
            "send_message: messages to other hosts are limited to 64 KB; put details in a scratchpad and point to it",
        ));
    }
    // Fails early with the usual refusal; the enqueue checks again.
    remote_project(&target.host_id, &sender.project_id).await?;
    let message_id = format!("pmsg_{}", laravel::str::uuid());
    let stamp = now_iso();
    // The waiter is in place before the row can reach the worker, so no
    // try of it finishes unseen.
    let worker = worker(peers, &target.host_id);
    let mut progress = worker.progress.subscribe();
    let waiter = Waiter::new(&worker, &message_id);
    // The link is checked in the same writer transaction as the insert, so
    // an unpair either settles this message or comes first and refuses it.
    let enqueued = db::transaction(async |_| {
        let connection = db::connection(APP)?;
        let linked = connection
            .query("select 1 from project_links where host_id = ? and project_id = ?")
            .bind(&target.host_id)
            .bind(&sender.project_id)
            .scalar::<i64>()
            .await?
            .is_some();
        if !linked {
            return Ok(Enqueued::Unlinked);
        }
        #[derive(db::FromRow)]
        struct Waiting {
            rows: i64,
            bytes: Option<i64>,
        }
        let waiting = connection
            .query(
                "select count(*) as rows, sum(length(cast(body as blob))) as bytes
                 from peer_messages where direction = 'out' and host_id = ? and status = 'queued'",
            )
            .bind(&target.host_id)
            .select_one_as::<Waiting>()
            .await?
            .unwrap_or(Waiting {
                rows: 0,
                bytes: None,
            });
        if waiting.rows >= QUEUE_ROWS
            || waiting.bytes.unwrap_or(0) + body.len() as i64 > QUEUE_BYTES
        {
            return Ok(Enqueued::Full);
        }
        connection
            .query(
                "insert into peer_messages
                   (id, direction, host_id, project_id, from_process_id, to_process_id, body,
                    status, created_at, updated_at)
                 values (?, 'out', ?, ?, ?, ?, ?, 'queued', ?, ?)",
            )
            .bind(&message_id)
            .bind(&target.host_id)
            .bind(&sender.project_id)
            .bind(from)
            .bind(&target.process_id)
            .bind(body)
            .bind(&stamp)
            .bind(&stamp)
            .statement()
            .await?;
        TimelineEvent {
            event_type: "message.sent",
            project_id: Some(&sender.project_id),
            session_id: Some(&sender.session_id),
            process_id: Some(from),
            actor: &Actor {
                kind: ActorKind::Agent,
                id: Some(sender.session_id.clone()),
            },
            metadata: json!({
                "to_host_id": target.host_id,
                "to_process_id": target.process_id,
                "body": body,
                "peer_message_id": message_id,
            }),
        }
        .append()
        .await?;
        Ok(Enqueued::Queued)
    })
    .await?;
    match enqueued {
        Enqueued::Queued => {}
        Enqueued::Full => {
            return Err(refused(format!(
                "send_message: too many messages are waiting for {}; wait until it reconnects.",
                target.name
            )));
        }
        Enqueued::Unlinked => {
            return Err(refused(format!(
                "This project is not linked with {}. Link it in Settings → Hosts.",
                target.name
            )));
        }
    }
    worker.wake.notify_one();
    let deadline = tokio::time::Instant::now() + MESSAGE_TIMEOUT + Duration::from_secs(5);
    // Its first try's outcome, once that try has finished, unless it waits
    // behind a head that failed or the host is offline.
    let (status, error) = loop {
        // The marks first, then the row: a try that finished before the
        // read has committed its outcome by then.
        let tried = waiter.tried();
        let stalled = worker.stalled.load(Ordering::Relaxed);
        let (status, error, _) = out_state(&message_id).await?;
        if status != MessageStatus::Queued || tried || stalled || !peers.connected(&target.host_id)
        {
            break (status, error);
        }
        let changed = tokio::time::timeout_at(deadline, progress.changed()).await;
        if !matches!(changed, Ok(Ok(()))) {
            let (status, error, _) = out_state(&message_id).await?;
            break (status, error);
        }
    };
    drop(waiter);
    let detail = match status {
        MessageStatus::Queued if peers.connected(&target.host_id) => Some(format!(
            "{} has not taken the message yet. It is queued for retry.",
            target.name
        )),
        MessageStatus::Queued => Some(format!(
            "{} is not connected. The message will be delivered when it reconnects.",
            target.name
        )),
        MessageStatus::Uncertain => Some(
            "The agent may or may not have received this message. Do not resend it blindly."
                .to_owned(),
        ),
        MessageStatus::Bounced => {
            Some(error.unwrap_or_else(|| "The message could not be delivered.".to_owned()))
        }
        MessageStatus::Delivered => None,
    };
    Ok(SendResult {
        status,
        peer_message_id: message_id,
        detail,
    })
}

/// A sender's place in its worker's `waiting`, removed on drop.
struct Waiter<'a> {
    worker: &'a Worker,
    id: &'a str,
}

impl<'a> Waiter<'a> {
    fn new(worker: &'a Worker, id: &'a str) -> Self {
        lock(&worker.waiting).insert(id.to_owned(), false);
        Self { worker, id }
    }

    /// Whether a try of this message has finished.
    fn tried(&self) -> bool {
        lock(&self.worker.waiting)
            .get(self.id)
            .copied()
            .unwrap_or(false)
    }
}

impl Drop for Waiter<'_> {
    fn drop(&mut self) {
        lock(&self.worker.waiting).remove(self.id);
    }
}

enum Enqueued {
    Queued,
    Full,
    Unlinked,
}

async fn out_state(message_id: &str) -> laravel::Result<(MessageStatus, Option<String>, i64)> {
    #[derive(db::FromRow)]
    struct Row {
        status: String,
        error: Option<String>,
        attempts: i64,
    }
    let row = db::connection(APP)?
        .query(
            "select status, error, attempts from peer_messages where id = ? and direction = 'out'",
        )
        .bind(message_id)
        .select_one_as::<Row>()
        .await?
        .ok_or_else(|| laravel::abort(StatusCode::INTERNAL_SERVER_ERROR))?;
    Ok((MessageStatus::parse(&row.status), row.error, row.attempts))
}

/// Starts the workers of hosts with messages waiting.
pub async fn start(peers: &Peers) -> laravel::Result<()> {
    let hosts: Vec<String> = db::connection(APP_READ)?
        .query("select distinct host_id from peer_messages where direction = 'out' and status = 'queued'")
        .select_as()
        .await?;
    for host_id in hosts {
        wake(peers, &host_id);
    }
    Ok(())
}

/// Wakes the host's worker, on connect or a new message.
pub fn wake(peers: &Peers, host_id: &str) {
    let worker = worker(peers, host_id);
    worker.reconnected.notify_waiters();
    worker.wake.notify_one();
}

/// The host's worker, started on first use.
fn worker(peers: &Peers, host_id: &str) -> Arc<Worker> {
    let mut workers = lock(&peers.messaging().workers);
    if let Some(worker) = workers.get(host_id) {
        return Arc::clone(worker);
    }
    let worker = Arc::new(Worker {
        wake: Notify::new(),
        reconnected: Notify::new(),
        progress: watch::channel(0).0,
        waiting: Mutex::new(HashMap::new()),
        stalled: AtomicBool::new(false),
    });
    workers.insert(host_id.to_owned(), Arc::clone(&worker));
    let peers = peers.clone();
    let host_id = host_id.to_owned();
    let running = Arc::clone(&worker);
    laravel::task::spawn(async move { work(peers, host_id, running).await });
    worker
}

#[derive(Clone, db::FromRow)]
struct OutRow {
    id: String,
    host_id: String,
    project_id: Option<String>,
    from_process_id: String,
    to_process_id: String,
    body: String,
    attempts: i64,
}

/// Sends the host's queue in order, one request at a time. A head that
/// fails on the link stays queued and is retried with the same ID.
async fn work(peers: Peers, host_id: String, worker: Arc<Worker>) {
    let mut failures = 0usize;
    // The head the other host keeps failing: its ID, how often and since.
    let mut failing: Option<(String, u32, tokio::time::Instant)> = None;
    loop {
        if peers.is_stopping() {
            return;
        }
        let head = match head(&host_id).await {
            Ok(head) => head,
            Err(error) => {
                laravel::report(error);
                tokio::time::sleep(Duration::from_millis(RETRY_MS[2])).await;
                continue;
            }
        };
        let Some(row) = head else {
            failures = 0;
            worker.stalled.store(false, Ordering::Relaxed);
            if matches!(hosts::peer(&host_id).await, Ok(None)) {
                lock(&peers.messaging().workers).remove(&host_id);
                return;
            }
            worker.wake.notified().await;
            continue;
        };
        if !peers.connected(&host_id) {
            worker.wake.notified().await;
            continue;
        }
        let outcome = match attempt(&peers, &row).await {
            Ok(outcome) => outcome,
            Err(error) => {
                laravel::report(error);
                Try::Again
            }
        };
        let settled = match outcome {
            Try::Settled => true,
            Try::Again => false,
            Try::Failed { status, message } => {
                let (count, since) = match &mut failing {
                    Some((id, count, since)) if *id == row.id => {
                        *count += 1;
                        (*count, *since)
                    }
                    _ => {
                        let now = tokio::time::Instant::now();
                        failing = Some((row.id.clone(), 1, now));
                        (1, now)
                    }
                };
                if count >= GIVE_UP_FAILURES || since.elapsed() >= GIVE_UP_AFTER {
                    give_up(&peers, &row, status, &message).await
                } else {
                    false
                }
            }
        };
        worker.stalled.store(!settled, Ordering::Relaxed);
        if let Some(tried) = lock(&worker.waiting).get_mut(&row.id) {
            *tried = true;
        }
        worker.progress.send_modify(|count| *count += 1);
        if settled {
            failures = 0;
            continue;
        }
        // Nothing cuts the floor short; a new link may cut the rest.
        let delay = Duration::from_millis(RETRY_MS[failures.min(RETRY_MS.len() - 1)]);
        let floor = Duration::from_millis(RETRY_MS[0]);
        failures += 1;
        tokio::time::sleep(floor).await;
        tokio::select! {
            () = tokio::time::sleep(delay.saturating_sub(floor)) => {}
            () = worker.reconnected.notified() => {}
        }
    }
}

/// What one try of the head came to.
enum Try {
    /// It settled, or changed under the try.
    Settled,
    /// The link failed, or the other host was busy or unavailable: send it
    /// again with the same ID.
    Again,
    /// The other host failed with a 5xx other than 503.
    Failed { status: u16, message: String },
}

/// Settles a head the other host kept failing as `uncertain`, so the
/// queue moves on. True if it settled.
async fn give_up(peers: &Peers, row: &OutRow, status: u16, message: &str) -> bool {
    let settled = async {
        let name = peer_name(&row.host_id).await?;
        let message: String = message.chars().take(500).collect();
        let reason = format!(
            "{name} kept failing to take the message (HTTP {status}: {message}). It may or may not have arrived."
        );
        settle(
            peers,
            row,
            MessageStatus::Uncertain,
            Some(&reason),
            Some(&name),
        )
        .await
    };
    match settled.await {
        Ok(()) => true,
        Err(error) => {
            laravel::report(error);
            false
        }
    }
}

async fn head(host_id: &str) -> laravel::Result<Option<OutRow>> {
    db::connection(APP)?
        .query(
            "select id, host_id, project_id, from_process_id, to_process_id, body, attempts
             from peer_messages where direction = 'out' and host_id = ? and status = 'queued'
             order by created_at, rowid limit 1",
        )
        .bind(host_id)
        .select_one_as::<OutRow>()
        .await
}

#[derive(Deserialize)]
struct MessageReply {
    status: MessageStatus,
    #[serde(default)]
    error: Option<String>,
}

/// One try of the head.
async fn attempt(peers: &Peers, row: &OutRow) -> laravel::Result<Try> {
    let earlier = row.attempts;
    // The try goes out on this generation or not at all, so a message an
    // unpair settled never reaches the pairing that replaced it.
    let Some(generation) = peers.generation(&row.host_id) else {
        return Ok(Try::Again);
    };
    // Counted only while it is still queued and linked, and the project it
    // goes to is read by that same statement: an unpair settles queued
    // messages and deletes the links in one transaction.
    let remote: Option<String> = db::connection(APP)?
        .query(
            "update peer_messages set attempts = attempts + 1, updated_at = ?1
             where id = ?2 and direction = 'out' and status = 'queued'
               and exists (select 1 from project_links where host_id = ?3 and project_id = ?4)
             returning (select remote_project_id from project_links
                        where host_id = ?3 and project_id = ?4)",
        )
        .bind(now_iso())
        .bind(&row.id)
        .bind(&row.host_id)
        .bind(row.project_id.as_deref())
        .scalar()
        .await?;
    let Some(remote) = remote else {
        // Settled meanwhile, or no longer linked: bounced then, unless an
        // earlier try may have delivered it. The settle is guarded on the
        // link still being gone, so one made meanwhile is left alone; the
        // next look at the head sees what changed.
        let reason = "The project is no longer linked with that host.";
        let status = if earlier == 0 {
            MessageStatus::Bounced
        } else {
            MessageStatus::Uncertain
        };
        settle_unlinked(peers, row, status, reason).await?;
        return Ok(Try::Settled);
    };
    let reply = peers
        .request_via(
            &row.host_id,
            generation,
            "agents.message",
            Some(json!({
                "peer_message_id": row.id,
                "project_id": remote,
                "from_process_id": row.from_process_id,
                "to_process_id": row.to_process_id,
                "body": row.body,
            })),
            MESSAGE_TIMEOUT,
        )
        .await;
    match reply {
        Ok(value) => match serde_json::from_value::<MessageReply>(value) {
            Ok(reply) if reply.status != MessageStatus::Queued => {
                let error = reply
                    .error
                    .map(|error| error.chars().take(1000).collect::<String>());
                settle(peers, row, reply.status, error.as_deref(), None).await?;
            }
            _ => {
                settle(
                    peers,
                    row,
                    MessageStatus::Uncertain,
                    Some("The other host's answer could not be read."),
                    None,
                )
                .await?;
            }
        },
        // The link failed, or the other host was busy or never started the
        // request: the message may be sent again, with the same ID.
        Err(PeerError::Closed | PeerError::Timeout | PeerError::NotConnected | PeerError::Busy) => {
            return Ok(Try::Again);
        }
        // Unavailable, timed out or rate-limited there: it may be sent
        // again, with the same ID, for as long as that lasts.
        Err(PeerError::Remote {
            status: 503 | 408 | 429,
            ..
        }) => return Ok(Try::Again),
        Err(PeerError::Remote { status, message }) if status >= 500 => {
            return Ok(Try::Failed { status, message });
        }
        // Any other refusal (validation, permission, a missing target or
        // an ID conflict) is final: bounced when no earlier try could have
        // delivered it, uncertain when one might have.
        Err(PeerError::Remote { message, .. }) => {
            let status = if earlier == 0 {
                MessageStatus::Bounced
            } else {
                MessageStatus::Uncertain
            };
            settle(peers, row, status, Some(&message), None).await?;
        }
    }
    Ok(Try::Settled)
}

/// Records an outcome, guarded on the message still being queued so a
/// reply and an unpair settle it once, whichever lands first. A bounce is
/// recorded on the timeline in the same transaction, then the sender and
/// the owner are told.
async fn settle(
    peers: &Peers,
    row: &OutRow,
    status: MessageStatus,
    error: Option<&str>,
    host_name: Option<&str>,
) -> laravel::Result<()> {
    let name = match host_name {
        Some(name) => name.to_owned(),
        None => peer_name(&row.host_id).await?,
    };
    settle_guarded(peers, row, status, error, &name, false).await
}

/// [`settle`], only while the message's project is still not linked with
/// its host.
async fn settle_unlinked(
    peers: &Peers,
    row: &OutRow,
    status: MessageStatus,
    reason: &str,
) -> laravel::Result<()> {
    let name = peer_name(&row.host_id).await?;
    settle_guarded(peers, row, status, Some(reason), &name, true).await
}

async fn settle_guarded(
    peers: &Peers,
    row: &OutRow,
    status: MessageStatus,
    error: Option<&str>,
    name: &str,
    unlinked: bool,
) -> laravel::Result<()> {
    let reason = error.unwrap_or("The message could not be delivered.");
    let settled = db::transaction(async |_| {
        let connection = db::connection(APP)?;
        let changed = connection
            .query(
                "update peer_messages set status = ?1, error = ?2, updated_at = ?3
                 where id = ?4 and direction = 'out' and status = 'queued'
                   and (not ?5 or not exists (select 1 from project_links
                                              where host_id = ?6 and project_id = ?7))",
            )
            .bind(status.as_str())
            .bind(error)
            .bind(now_iso())
            .bind(&row.id)
            .bind(i64::from(unlinked))
            .bind(&row.host_id)
            .bind(row.project_id.as_deref())
            .statement()
            .await?
            .rows_affected();
        if changed == 1 {
            record_outcome(row, status, reason).await?;
        }
        Ok(changed == 1)
    })
    .await?;
    if settled && status == MessageStatus::Bounced {
        tell_bounced(peers, row, name, reason).await;
    }
    Ok(())
}

/// The timeline row for a message that settled without being delivered:
/// `message.bounced`, or `message.uncertain` saying why it may not have
/// arrived. Run in the transaction that settled it.
async fn record_outcome(row: &OutRow, status: MessageStatus, reason: &str) -> laravel::Result<()> {
    let event_type = match status {
        MessageStatus::Bounced => "message.bounced",
        MessageStatus::Uncertain => "message.uncertain",
        MessageStatus::Queued | MessageStatus::Delivered => return Ok(()),
    };
    let Some(project_id) = row.project_id.as_deref() else {
        return Ok(());
    };
    TimelineEvent {
        event_type,
        project_id: Some(project_id),
        session_id: None,
        process_id: Some(&row.from_process_id),
        actor: &Actor {
            kind: ActorKind::System,
            id: None,
        },
        metadata: json!({
            "to_host_id": row.host_id,
            "to_process_id": row.to_process_id,
            "peer_message_id": row.id,
            "reason": reason,
        }),
    }
    .append()
    .await
    .map(drop)
}

/// Tells the sender and the owner a message bounced, after the bounce
/// committed.
async fn tell_bounced(peers: &Peers, row: &OutRow, name: &str, reason: &str) {
    {
        let address = format!("{name}:{}", row.to_process_id);
        if let Some(deliver) = peers.messaging().deliver.get() {
            let text = format!("[delivery failed: your message to {address} bounced]\n{reason}");
            let _ = deliver(row.from_process_id.clone(), text).await;
        }
        if let Err(error) = (PeerMessageBounced {
            process_id: row.from_process_id.clone(),
            title: format!("Message to {address} bounced"),
            body: reason.to_owned(),
        })
        .dispatch()
        .await
        {
            laravel::report(error);
        }
    }
}

/// Messages an unpair settled, to tell their senders once it commits.
pub struct Unpaired {
    name: String,
    reason: String,
    bounced: Vec<OutRow>,
}

/// A host is being unpaired: its queued messages settle by their current
/// attempt counts, `bounced` if never tried and `uncertain` if a try may
/// have arrived. Run in the transaction that deletes the pairing, then
/// call [`tell_unpaired`] after it commits.
pub async fn settle_unpaired(host_id: &str, name: &str) -> laravel::Result<Unpaired> {
    let reason = format!("{name} was unpaired before the message was delivered.");
    #[derive(db::FromRow)]
    struct Settled {
        id: String,
        host_id: String,
        project_id: Option<String>,
        from_process_id: String,
        to_process_id: String,
        body: String,
        attempts: i64,
        status: String,
    }
    let settled = db::connection(APP)?
        .query(
            "update peer_messages
               set status = case when attempts = 0 then 'bounced' else 'uncertain' end,
                   error = ?, updated_at = ?
             where direction = 'out' and host_id = ? and status = 'queued'
             returning id, host_id, project_id, from_process_id, to_process_id, body, attempts,
                       status",
        )
        .bind(&reason)
        .bind(now_iso())
        .bind(host_id)
        .select_as::<Settled>()
        .await?;
    let mut bounced = Vec::new();
    for settled in settled {
        let status = MessageStatus::parse(&settled.status);
        let row = OutRow {
            id: settled.id,
            host_id: settled.host_id,
            project_id: settled.project_id,
            from_process_id: settled.from_process_id,
            to_process_id: settled.to_process_id,
            body: settled.body,
            attempts: settled.attempts,
        };
        record_outcome(&row, status, &reason).await?;
        if status == MessageStatus::Bounced {
            bounced.push(row);
        }
    }
    Ok(Unpaired {
        name: name.to_owned(),
        reason,
        bounced,
    })
}

/// Tells the senders of the messages an unpair bounced.
pub async fn tell_unpaired(peers: &Peers, unpaired: Unpaired) {
    for row in &unpaired.bounced {
        tell_bounced(peers, row, &unpaired.name, &unpaired.reason).await;
    }
}

/// A message from a local agent bounced. `notifications::peer_message_bounced`
/// raises the owner's notification from it, as the TypeScript server's
/// `deliveryFailed` did: for `process_id`, with `title` and `body`.
#[derive(Clone, Debug, Event)]
pub struct PeerMessageBounced {
    pub process_id: String,
    pub title: String,
    pub body: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Incoming {
    peer_message_id: String,
    project_id: String,
    from_process_id: String,
    to_process_id: String,
    body: String,
}

fn bad_request(message: impl Into<String>) -> laravel::Error {
    laravel::abort_with(StatusCode::UNPROCESSABLE_ENTITY, message.into())
}

fn valid_id(id: &str) -> bool {
    (1..=200).contains(&id.encode_utf16().count())
}

/// `agents.message`: delivers a message from an agent on `caller` to a
/// local agent. A repeat of one being delivered joins that delivery, so a
/// retry after a reconnect never types it twice.
pub async fn receive(caller: &PeerCaller, params: Value) -> laravel::Result<Value> {
    let input: Incoming =
        serde_json::from_value(params).map_err(|error| bad_request(error.to_string()))?;
    if ![
        &input.peer_message_id,
        &input.project_id,
        &input.from_process_id,
        &input.to_process_id,
    ]
    .iter()
    .all(|id| valid_id(id))
        || input.body.is_empty()
        || input.body.len() > MESSAGE_MAX_BYTES
    {
        return Err(bad_request("Invalid message."));
    }
    let peers = laravel::resolve::<Peers>().await?;
    let key = (caller.host_id.clone(), input.peer_message_id.clone());
    let task = {
        let mut receiving = lock(&peers.messaging().receiving);
        match receiving.get(&key) {
            Some((_, task)) => task.clone(),
            None => {
                let caller = caller.clone();
                let running = peers.clone();
                let token = peers.messaging().tokens.fetch_add(1, Ordering::Relaxed);
                let owned = key.clone();
                // The delivery owns its entry: it runs to the end even if
                // every waiter goes, and only it removes the entry, so a
                // queued row with no entry was interrupted.
                let handle = laravel::task::spawn(async move {
                    let _entry = Entry {
                        peers: Peers::clone(&running),
                        key: owned,
                        token,
                    };
                    receive_once(&running, &caller, input).await.map_err(shown)
                });
                let task: Pin<Box<dyn Future<Output = _> + Send>> = Box::pin(async move {
                    handle
                        .await
                        .unwrap_or_else(|_| Err((500, "Server Error".to_owned())))
                });
                let task = task.shared();
                receiving.insert(key.clone(), (token, task.clone()));
                task
            }
        }
    };
    task.await
        .map_err(|(status, message)| laravel::abort_with(status, message))
}

/// A delivery's entry in [`State::receiving`], removed when the delivery
/// ends, even by a panic, unless a later one replaced it.
struct Entry {
    peers: Peers,
    key: (String, String),
    token: u64,
}

impl Drop for Entry {
    fn drop(&mut self) {
        let mut receiving = lock(&self.peers.messaging().receiving);
        if receiving
            .get(&self.key)
            .is_some_and(|(current, _)| *current == self.token)
        {
            receiving.remove(&self.key);
        }
    }
}

/// The status a peer sees for a failure, as the link's replies show it.
fn shown(error: laravel::Error) -> (u16, String) {
    let status = error.status();
    if status.is_client_error() || status == StatusCode::SERVICE_UNAVAILABLE {
        (status.as_u16(), error.to_string())
    } else {
        laravel::report(error);
        (500, "Server Error".to_owned())
    }
}

fn reply(status: MessageStatus, error: Option<String>) -> Value {
    json!({ "status": status, "error": error })
}

async fn receive_once(
    peers: &Peers,
    caller: &PeerCaller,
    input: Incoming,
) -> laravel::Result<Value> {
    #[derive(db::FromRow)]
    struct Known {
        host_id: String,
        status: String,
        error: Option<String>,
    }
    enum Admission {
        Reply(Value),
        Deliver(String, Deliver),
    }
    let connection = db::connection(APP)?;
    let me = hosts::identity().await?.name;
    // A stored row replays its outcome; one still queued was interrupted
    // mid-delivery, so it may or may not have arrived.
    let known = async || -> laravel::Result<Option<Value>> {
        let Some(row) = connection
            .query("select host_id, status, error from peer_messages where id = ? and direction = 'in'")
            .bind(&input.peer_message_id)
            .select_one_as::<Known>()
            .await?
        else {
            return Ok(None);
        };
        if row.host_id != caller.host_id {
            return Err(laravel::abort_with(
                StatusCode::CONFLICT,
                "That message ID belongs to another host.",
            ));
        }
        let status = MessageStatus::parse(&row.status);
        if status != MessageStatus::Queued {
            return Ok(Some(reply(status, row.error)));
        }
        let error = "An earlier delivery of this message was interrupted.";
        connection
            .query(
                "update peer_messages set status = 'uncertain', error = ?, updated_at = ?
                 where id = ? and direction = 'in' and status = 'queued'",
            )
            .bind(error)
            .bind(now_iso())
            .bind(&input.peer_message_id)
            .statement()
            .await?;
        Ok(Some(reply(
            MessageStatus::Uncertain,
            Some(error.to_owned()),
        )))
    };
    let claim = async |status: MessageStatus,
                       error: Option<&str>,
                       project_id: Option<&str>|
           -> laravel::Result<()> {
        let stamp = now_iso();
        connection
            .query(
                "insert into peer_messages
                   (id, direction, host_id, project_id, from_process_id, to_process_id, body,
                    status, error, created_at, updated_at)
                 values (?, 'in', ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            )
            .bind(&input.peer_message_id)
            .bind(&caller.host_id)
            .bind(project_id)
            .bind(&input.from_process_id)
            .bind(&input.to_process_id)
            .bind(&input.body)
            .bind(status.as_str())
            .bind(error)
            .bind(&stamp)
            .bind(&stamp)
            .statement()
            .await?;
        Ok(())
    };
    let bounce = async |error: String, project_id: Option<&str>| -> laravel::Result<Admission> {
        claim(MessageStatus::Bounced, Some(&error), project_id).await?;
        Ok(Admission::Reply(reply(MessageStatus::Bounced, Some(error))))
    };
    // Authorise and claim on the writer before handing off to terminal input.
    let admission = db::transaction(async |_| {
        if let Some(answer) = known().await? {
            return Ok(Admission::Reply(answer));
        }
        if !projects::linked_on(APP, &caller.host_id, &input.project_id).await? {
            return bounce(format!("That project is no longer linked with {me}."), None).await;
        }
        // Only agents receive messages. Typing one into a shell or command
        // would run it, which would let another host control this one.
        #[derive(db::FromRow)]
        struct Target {
            status: String,
            kind: String,
            exited_at: Option<String>,
            session_id: Option<String>,
        }
        let target = connection
            .query(
                "select processes.status, processes.kind, sessions.exited_at, sessions.id as session_id
                 from processes left join sessions on sessions.process_id = processes.id
                 where processes.id = ? and processes.project_id = ?
                 order by sessions.started_at desc limit 1",
            )
            .bind(&input.to_process_id)
            .bind(&input.project_id)
            .select_one_as::<Target>()
            .await?;
        let to = &input.to_process_id;
        let project = Some(input.project_id.as_str());
        let Some(target) = target else {
            return bounce(
                format!("{me} has no process {to} in this project."),
                project,
            )
            .await;
        };
        let Some(session_id) = target.session_id.filter(|_| target.kind == "agent") else {
            return bounce(
                format!("{me}:{to} is not an agent. Messages only reach agents."),
                project,
            )
            .await;
        };
        if target.status != "running" || target.exited_at.is_some() {
            return bounce(format!("{me}:{to} has exited."), project).await;
        }
        let Some(deliver) = peers.messaging().deliver.get().cloned() else {
            // The sender keeps it queued and tries again.
            return Err(laravel::abort_with(
                StatusCode::SERVICE_UNAVAILABLE,
                NOT_AVAILABLE,
            ));
        };
        claim(MessageStatus::Queued, None, project).await?;
        Ok(Admission::Deliver(session_id, deliver))
    })
    .await?;
    let (session_id, deliver) = match admission {
        Admission::Reply(answer) => return Ok(answer),
        Admission::Deliver(session_id, deliver) => (session_id, deliver),
    };
    let to = &input.to_process_id;
    let from = format!("{}:{}", caller.name, input.from_process_id);
    let text = format!(
        "[message from {from}]\n{}\n\n(Reply with send_message target_process_id \"{from}\".)",
        input.body
    );
    let delivery = match deliver(to.clone(), text).await {
        Ok(delivery) => delivery,
        Err(error) => {
            let error = format!("Delivery to {me}:{to} failed: {}", error);
            if !settle_in(&input.peer_message_id, MessageStatus::Bounced, Some(&error)).await? {
                return Ok(known()
                    .await?
                    .unwrap_or_else(|| reply(MessageStatus::Uncertain, None)));
            }
            return Ok(reply(MessageStatus::Bounced, Some(error)));
        }
    };
    let (status, error) = match delivery {
        Delivery::Delivered => (MessageStatus::Delivered, None),
        Delivery::Uncertain => (
            MessageStatus::Uncertain,
            Some("The agent may or may not have received this message.".to_owned()),
        ),
    };
    let mut metadata = json!({
        "from_host_id": caller.host_id,
        "from_process_id": input.from_process_id,
        "to_process_id": to,
        "body": input.body,
        "peer_message_id": input.peer_message_id,
    });
    if delivery == Delivery::Uncertain {
        metadata["delivery"] = json!("uncertain");
    }
    // Only the claim that is still queued records the outcome; anything
    // else settled it first and its answer stands.
    let settled = db::transaction(async |_| {
        if !settle_in(&input.peer_message_id, status, error.as_deref()).await? {
            return Ok(false);
        }
        TimelineEvent {
            event_type: "message.received",
            project_id: Some(&input.project_id),
            session_id: Some(&session_id),
            process_id: None,
            actor: &Actor {
                kind: ActorKind::RemoteAgent,
                id: Some(from.clone()),
            },
            metadata,
        }
        .append()
        .await?;
        Ok(true)
    })
    .await?;
    if !settled {
        return Ok(known()
            .await?
            .unwrap_or_else(|| reply(MessageStatus::Uncertain, None)));
    }
    Ok(reply(status, error))
}

/// Settles a claimed incoming message; false if it was no longer queued.
async fn settle_in(id: &str, status: MessageStatus, error: Option<&str>) -> laravel::Result<bool> {
    Ok(db::connection(APP)?
        .query(
            "update peer_messages set status = ?, error = ?, updated_at = ?
             where id = ? and direction = 'in' and status = 'queued'",
        )
        .bind(status.as_str())
        .bind(error)
        .bind(now_iso())
        .bind(id)
        .statement()
        .await?
        .rows_affected()
        == 1)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReadRequest {
    project_id: String,
    tool: String,
    #[serde(default)]
    arguments: Option<Map<String, Value>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RoutineRequest {
    project_id: String,
    tool: String,
    #[serde(default)]
    arguments: Option<Map<String, Value>>,
    agent: RoutineAgent,
}

async fn require_link(caller: &PeerCaller, project_id: &str) -> laravel::Result<()> {
    if projects::linked(&caller.host_id, project_id).await? {
        Ok(())
    } else {
        Err(laravel::abort_with(
            StatusCode::FORBIDDEN,
            format!("That project is not linked with {}.", caller.name),
        ))
    }
}

/// `agents.read`: one of [`REMOTE_READ_TOOLS`], within a linked project.
pub async fn serve_read(caller: &PeerCaller, params: Value) -> laravel::Result<Value> {
    let input: ReadRequest =
        serde_json::from_value(params).map_err(|error| bad_request(error.to_string()))?;
    if !valid_id(&input.project_id) || input.tool.len() > 100 {
        return Err(bad_request("Invalid request."));
    }
    if !REMOTE_READ_TOOLS.contains(&input.tool.as_str()) {
        return Err(laravel::abort_with(
            StatusCode::FORBIDDEN,
            format!("{} cannot run for another host.", input.tool),
        ));
    }
    require_link(caller, &input.project_id).await?;
    let arguments = Value::Object(input.arguments.unwrap_or_default());
    if REMOTE_CONTEXT_READ_TOOLS.contains(&input.tool.as_str()) {
        return context_read(&input.tool, &input.project_id, arguments).await;
    }
    let tools = laravel::resolve::<Tools>().await?;
    let remote = Arc::new(remote_caller(caller, &input.project_id).await?);
    let tool = tools.public(&input.tool, &remote)?;
    let result = tool
        .run(
            Call {
                caller: remote,
                tools: Tools::clone(&tools),
            },
            arguments,
        )
        .await?;
    Ok(serde_json::from_str(result.get())?)
}

/// A context read run as the owner, within the project.
async fn context_read(
    tool: &str,
    project_id: &str,
    mut arguments: Value,
) -> laravel::Result<Value> {
    use crate::context::{ContextActor, operations};
    let schema = operations::schema(tool).ok_or_else(|| {
        laravel::abort_with(
            StatusCode::FORBIDDEN,
            format!("{tool} cannot run for another host."),
        )
    })?;
    if let Value::Object(fields) = &mut arguments {
        fields.insert("project_id".to_owned(), json!(project_id));
    }
    crate::mcp::schema::validate(&schema, &arguments)
        .map_err(|problem| refused(format!("invalid arguments for {tool}: {problem}")))?;
    let actor = ContextActor::user(project_id).await?;
    operations::run_as_user(tool, &actor, arguments).await
}

/// The caller another host's agents read as: scoped to one project, with
/// no session or process here.
pub async fn remote_caller(caller: &PeerCaller, project_id: &str) -> laravel::Result<Caller> {
    let project_path: Option<String> = db::connection(APP_READ)?
        .query("select path from projects where id = ?")
        .bind(project_id)
        .scalar()
        .await?;
    Ok(Caller {
        session_id: format!("remote:{}", caller.host_id),
        project_id: project_id.to_owned(),
        process_id: None,
        session_role: "remote".to_owned(),
        bot_id: None,
        harness: None,
        cwd: None,
        worktree_id: None,
        title: Some(caller.name.clone()),
        parent_process_id: None,
        project_path,
    })
}

/// `agents.routine`: a routine tool for another host's agent, within a
/// linked project.
pub async fn serve_routine(caller: &PeerCaller, params: Value) -> laravel::Result<Value> {
    let input: RoutineRequest =
        serde_json::from_value(params).map_err(|error| bad_request(error.to_string()))?;
    if !valid_id(&input.project_id) || input.tool.len() > 100 {
        return Err(bad_request("Invalid request."));
    }
    if !REMOTE_ROUTINE_TOOLS.contains(&input.tool.as_str()) {
        return Err(laravel::abort_with(
            StatusCode::FORBIDDEN,
            format!("{} cannot run for another host.", input.tool),
        ));
    }
    require_link(caller, &input.project_id).await?;
    let peers = laravel::resolve::<Peers>().await?;
    let Some(serve) = peers.messaging().routine.get().cloned() else {
        return Err(laravel::abort_with(
            StatusCode::SERVICE_UNAVAILABLE,
            NOT_AVAILABLE,
        ));
    };
    serve(RoutineCall {
        host: caller.clone(),
        project_id: input.project_id,
        tool: input.tool,
        arguments: Value::Object(input.arguments.unwrap_or_default()),
        agent: input.agent,
    })
    .await
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}
