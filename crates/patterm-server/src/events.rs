//! Domain events. Listeners that tell clients about them arrive with the
//! `/api/events` WebSocket.

use laravel::event::Event;
use patterm_protocol::changes::ChangeTopic;

/// Data that clients show changed.
#[derive(Clone, Debug, Event)]
pub struct DataChanged {
    pub topics: Vec<ChangeTopic>,
}
