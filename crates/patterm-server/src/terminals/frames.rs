//! Frames from the terminal hosts. Damage frames (v3, encoded by
//! `patterm-terminal`) pass to clients untouched; lifecycle frames are JSON
//! and also drive the process rows.

use std::sync::Arc;

use laravel::container::Inject;
use serde::Deserialize;
use tokio::sync::mpsc;

use super::Terminals;
use crate::hosts::Frame;
use crate::processes::{self, ExitHandler};

pub const DAMAGE: u8 = 0x05;
pub const LIFECYCLE: u8 = 0x06;

/// The fields of a lifecycle frame the server acts on. Titles, mouse modes,
/// clipboard writes and notifications only interest clients.
#[derive(Debug, Deserialize)]
struct Lifecycle {
    process_id: String,
    event: String,
    exit_code: Option<i64>,
    activity: Option<String>,
}

/// Runs until every host connection has closed. Call it inside the
/// application's context: it writes `app.db`.
pub async fn consume(terminals: Inject<Terminals>, mut frames: mpsc::Receiver<Frame>) {
    let exits = Arc::new(ExitHandler::default());
    while let Some(frame) = frames.recv().await {
        if frame.kind != LIFECYCLE {
            continue;
        }
        let lifecycle = match serde_json::from_slice::<Lifecycle>(&frame.payload) {
            Ok(lifecycle) => lifecycle,
            Err(error) => {
                tracing::warn!(%error, "a terminal host sent an unreadable lifecycle frame");
                continue;
            }
        };
        match (lifecycle.event.as_str(), lifecycle.activity) {
            // An auto-restart spawns a terminal, which waits on the host;
            // frames for other terminals keep flowing meanwhile.
            ("exit", _) => {
                let terminals = terminals.clone();
                let exits = Arc::clone(&exits);
                laravel::task::spawn(async move {
                    let pty = lifecycle.process_id;
                    if let Err(error) = exits.exited(&terminals, &pty, lifecycle.exit_code).await {
                        tracing::warn!(process_id = pty, %error, "recording a terminal's exit failed");
                    }
                });
            }
            ("activity", Some(activity)) => {
                if let Err(error) =
                    processes::activity_changed(&lifecycle.process_id, &activity).await
                {
                    tracing::warn!(process_id = lifecycle.process_id, %error, "recording a terminal's activity failed");
                }
            }
            _ => {}
        }
    }
}
