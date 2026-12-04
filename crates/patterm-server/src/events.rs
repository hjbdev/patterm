//! Domain events. `http::send_data_changes` sends them to clients.

use laravel::event::Event;
use patterm_protocol::changes::ChangeTopic;

/// Data that clients show changed.
#[derive(Clone, Debug, Event)]
pub struct DataChanged {
    pub topics: Vec<ChangeTopic>,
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
