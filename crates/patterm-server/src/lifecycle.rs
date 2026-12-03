use std::sync::atomic::{AtomicBool, Ordering};

use tokio::sync::Notify;

/// The server's run state: whether it has begun stopping, which `/health`
/// reports, and whether something asked it to restart.
#[derive(Debug, Default)]
pub struct Lifecycle {
    stopping: AtomicBool,
    restart: Notify,
}

impl Lifecycle {
    pub fn stopping(&self) -> bool {
        self.stopping.load(Ordering::Relaxed)
    }

    pub fn begin_stopping(&self) {
        self.stopping.store(true, Ordering::Relaxed);
    }

    /// Stops the server with exit code 75, which systemd's
    /// `Restart=on-failure` starts again; agents and terminals keep running.
    /// Saving a new Remote access setting asks for this (M7).
    pub fn request_restart(&self) {
        self.restart.notify_one();
    }

    pub async fn restart_requested(&self) {
        self.restart.notified().await;
    }
}
