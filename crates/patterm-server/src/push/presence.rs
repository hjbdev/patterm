//! Which clients the owner is looking at, ported from `PresenceService`. The
//! owner counts as present while any client is visible and focused; a
//! client that closed or stopped reporting counts as away, so notifications
//! are sent rather than lost. Advisory, and kept in memory only.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use patterm_protocol::push::{PresenceUpdate, PresenceUpdated};

use crate::mcp::refused;
use crate::socket::{Access, Caller, ClientId, Lane, Operations, Sockets};

/// Clients report again at least this often while visible and focused.
const STALE: Duration = Duration::from_secs(90);
const ROUTE_LIMIT: usize = 500;

#[derive(Default)]
pub struct Presence {
    clients: Mutex<HashMap<ClientId, Seen>>,
}

struct Seen {
    in_view: bool,
    at: Instant,
}

impl Presence {
    pub fn update(&self, client: ClientId, update: &PresenceUpdate) {
        let seen = Seen {
            in_view: update.visible && update.focused,
            at: Instant::now(),
        };
        self.lock().insert(client, seen);
    }

    /// Whether a connected client reported being in view within the last
    /// 90 seconds. Forgets clients that left or went quiet.
    pub fn present(&self, sockets: &Sockets) -> bool {
        let mut clients = self.lock();
        clients.retain(|client, seen| seen.at.elapsed() < STALE && sockets.connected(*client));
        clients.values().any(|seen| seen.in_view)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<ClientId, Seen>> {
        self.clients
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }
}

/// `patterm:presence:update`. It belongs to the socket, so it ends when the
/// socket does, and never holds up the client's ordered requests.
pub fn register(operations: &mut Operations) {
    operations.add(
        "patterm:presence:update",
        Lane::Unordered,
        Access::Any,
        async |caller: Caller, update: PresenceUpdate| {
            if update
                .route
                .as_deref()
                .is_some_and(|route| route.chars().count() > ROUTE_LIMIT)
            {
                return Err(refused(format!(
                    "route is at most {ROUTE_LIMIT} characters"
                )));
            }
            laravel::resolve::<Presence>()
                .await?
                .update(caller.client, &update);
            Ok(PresenceUpdated { ok: true })
        },
    );
}
