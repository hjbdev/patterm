//! Domain events. `http::send_data_changes` sends them to clients.

use laravel::event::Event;
use patterm_protocol::changes::ChangeTopic;

/// Data that clients show changed.
#[derive(Clone, Debug, Event)]
pub struct DataChanged {
    pub topics: Vec<ChangeTopic>,
}

/// An Integrated agent's activity changed, such as from working to waiting
/// on a permission. `snapshot` says a snapshot read set it rather than a
/// streamed status. `preserve_attention` says a prompt from someone other
/// than the user or the agent's parent started the turn, so the agent's
/// open notices stay open.
#[derive(Clone, Debug, Event)]
pub struct ActivityChanged {
    pub process_id: String,
    pub previous: String,
    pub activity: String,
    pub snapshot: bool,
    pub preserve_attention: bool,
}

/// What an Integrated agent waits on the user for, read from a snapshot:
/// its pending permissions, questions and forms.
#[derive(Clone, Debug, Event)]
pub struct PendingChanged {
    pub process_id: String,
    pub permissions: Vec<patterm_protocol::conversation::Permission>,
    pub questions: Vec<patterm_protocol::conversation::QuestionRequest>,
    pub forms: Vec<patterm_protocol::conversation::FormRequest>,
}

/// An agent asked for a secret, or asked again while it still waits. M4
/// raises the owner's "Needs a secret" notification from it, as the
/// TypeScript server did: source `mcp`, kind `attention`, urgency `high`,
/// title "Needs a secret", body `<name>: <purpose>`, dedupe key
/// `secret:<id>`.
#[derive(Clone, Debug, Event)]
pub struct SecretRequested {
    pub process_id: String,
    pub secret: patterm_protocol::secrets::SessionSecret,
}

/// A request was answered or declined, or a secret removed. M4 resolves
/// the notification with dedupe key `secret:<secret_id>` for `process_id`.
#[derive(Clone, Debug, Event)]
pub struct SecretSettled {
    pub process_id: String,
    pub secret_id: String,
}

/// Text for an agent, starting `[secrets] `. M4 sends it as the agent's
/// input, submitted, as the TypeScript server's `sendAgentInput` did. It
/// names secrets but never holds a value.
#[derive(Clone, Debug, Event)]
pub struct SecretAgentMessage {
    pub process_id: String,
    pub text: String,
}

/// An agent asked the owner to take over its browser. M4 raises the
/// notification from it, as the TypeScript server did: source `mcp`, kind
/// `attention`, urgency `high`, title "Needs you in its browser", body the
/// reason, dedupe key `browser-help`.
#[derive(Clone, Debug, Event)]
pub struct BrowserHelpRequested {
    pub process_id: String,
    pub reason: String,
}

/// The owner finished or declined, or the browser stopped. M4 resolves the
/// notification with dedupe key `browser-help` for `process_id`.
#[derive(Clone, Debug, Event)]
pub struct BrowserHelpSettled {
    pub process_id: String,
}

/// Text for an agent, starting `[browser] `. M4 sends it as the agent's
/// input, submitted, leaving its other requests open, as the TypeScript
/// server's `sendAgentInput` with `preserve_attention` did.
#[derive(Clone, Debug, Event)]
pub struct BrowserAgentMessage {
    pub process_id: String,
    pub text: String,
}

/// A routine's notice for the owner. M4 raises it as the TypeScript
/// server's `RoutineService` did: source `runtime`, with this kind, title,
/// body and dedupe key, for `process_id` (a run's agent) or else
/// `project_id`.
#[derive(Clone, Debug, Event)]
pub struct RoutineNotice {
    pub process_id: Option<String>,
    pub project_id: Option<String>,
    pub kind: RoutineNoticeKind,
    pub title: String,
    pub body: String,
    pub dedupe_key: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RoutineNoticeKind {
    /// A run reported.
    Message,
    /// A run reported that it was blocked or failed.
    Attention,
    /// A run couldn't start, or ended without reporting.
    Failure,
}
