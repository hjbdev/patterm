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
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use futures_util::future::{BoxFuture, Shared};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::{Notify, watch};

use crate::app::App;
use crate::error::AppResult;
use crate::mcp::Caller;
use crate::pairing::{PeerCaller, Peers};

mod inbound;
mod outbound;
mod remote;

pub use inbound::{receive, remote_caller, serve_read, serve_routine};
pub(crate) use outbound::settle_unpaired_in;
pub use outbound::{Unpaired, send, start, tell_unpaired, wake};
pub(crate) use remote::remote_project_in;
pub use remote::{
    RemoteAddress, RoutineAgent, host_named, local_process_id, parse_address, read,
    remote_processes, remote_project, routine,
};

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

pub(super) const READ_TIMEOUT: Duration = Duration::from_secs(20);
pub(super) const MESSAGE_TIMEOUT: Duration = Duration::from_secs(30);
pub const MESSAGE_MAX_BYTES: usize = 64 * 1024;
/// Queued messages one peer may hold: rows, and bytes of bodies.
pub(super) const QUEUE_ROWS: i64 = 1000;
pub(super) const QUEUE_BYTES: i64 = 16 * 1024 * 1024;
/// The worker's backoff after a failed head: 5 s, 15 s, then every 60 s.
pub(super) const RETRY_MS: [u64; 3] = [5_000, 15_000, 60_000];
/// A head the other host keeps failing with a 5xx other than 503 settles
/// `uncertain` after this many failures or this long, so the queue moves.
pub(super) const GIVE_UP_FAILURES: u32 = 10;
pub(super) const GIVE_UP_AFTER: Duration = Duration::from_secs(30 * 60);

pub(super) const NOT_AVAILABLE: &str = "Not available yet";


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
    Arc<dyn Fn(String, String) -> BoxFuture<'static, AppResult<Delivery>> + Send + Sync>;

/// The Deliver seam as the TypeScript server's `App.ts` provided it: the
/// message is typed into the agent and submitted, and only an uncertain
/// prompt counts as uncertain; one held behind a turn counts as delivered.
pub async fn local_deliver(app: &App, process_id: String, text: String) -> AppResult<Delivery> {
    Ok(
        match crate::agent_messages::type_into(app, &process_id, &text, false).await? {
            crate::agent_messages::Typed::Uncertain => Delivery::Uncertain,
            crate::agent_messages::Typed::Dropped => Delivery::Uncertain,
            crate::agent_messages::Typed::Sent | crate::agent_messages::Typed::Queued(_) => {
                Delivery::Delivered
            }
        },
    )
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
    Arc<dyn Fn(RoutineCall) -> BoxFuture<'static, AppResult<Value>> + Send + Sync>;

pub(super) type Receiving = Shared<Pin<Box<dyn Future<Output = Result<Value, (u16, String)>> + Send>>>;

/// The messaging state a [`Peers`] holds.
#[derive(Default)]
pub struct State {
    pub(super) deliver: OnceLock<Deliver>,
    pub(super) routine: OnceLock<ServeRoutine>,
    pub(super) workers: Mutex<HashMap<String, Arc<Worker>>>,
    /// Deliveries in progress by (host, message ID), each with the token
    /// of the task that owns the entry.
    pub(super) receiving: Mutex<HashMap<(String, String), (u64, Receiving)>>,
    pub(super) tokens: std::sync::atomic::AtomicU64,
}

pub(super) struct Worker {
    /// A new message or a connection; waits for a head to try.
    pub(super) wake: Notify,
    /// A new link generation, which may cut a retry's backoff short, but
    /// not its floor. New messages never do.
    pub(super) reconnected: Notify,
    /// Bumped after each attempt, so a sender can wait for its outcome.
    pub(super) progress: watch::Sender<u64>,
    /// Messages whose sender waits on their first try, by ID: true once a
    /// try has finished, settled or not.
    pub(super) waiting: Mutex<HashMap<String, bool>>,
    /// The head failed and waits to be sent again, holding up the rest.
    pub(super) stalled: AtomicBool,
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
    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Delivered => "delivered",
            Self::Uncertain => "uncertain",
            Self::Bounced => "bounced",
        }
    }

    pub(super) fn parse(value: &str) -> Self {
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


/// A message from a local agent bounced. `notifications::peer_message_bounced`
/// raises the owner's notification from it, as the TypeScript server's
/// `deliveryFailed` did: for `process_id`, with `title` and `body`.
#[derive(Clone, Debug)]
pub struct PeerMessageBounced {
    pub process_id: String,
    pub title: String,
    pub body: String,
}

