//! Domain events. `http::send_data_changes` sends them to clients.

use laravel::event::Event;
use patterm_protocol::changes::ChangeTopic;

/// Data that clients show changed.
#[derive(Clone, Debug, Event)]
pub struct DataChanged {
    pub topics: Vec<ChangeTopic>,
}
