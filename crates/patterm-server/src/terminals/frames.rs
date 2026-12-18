//! Frames from the terminal hosts. Damage frames (v3, encoded by
//! `patterm-terminal`) pass to clients untouched; lifecycle frames are JSON
//! and also drive the process rows.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Bytes;
use patterm_protocol::socket::{
    MouseReporting, ServerEvent, TerminalClipboard, TerminalMouseMode, TerminalStreamFailed,
};
use serde::Deserialize;
use tokio::sync::{Notify, mpsc};

use super::{Incoming, socket};
use crate::app::App;
use crate::hosts::Generation;
use crate::processes::{self, ExitHandler};

pub const DAMAGE: u8 = 0x05;
pub const LIFECYCLE: u8 = 0x06;

/// Where a damage frame names its terminal: after the version, kind and
/// three sequence numbers.
const DAMAGE_PROCESS_ID_OFFSET: usize = 2 + 1 + 4 + 4 + 4;
/// Where a damage frame keeps its kind, and the kind holding a whole screen.
pub const DAMAGE_KIND_OFFSET: usize = 2;
pub const SNAPSHOT: u8 = 0;

/// The lifecycle fields the server acts on or passes on; terminal-frame titles
/// and notifications are not forwarded here.
#[derive(Debug, Deserialize)]
struct Lifecycle {
    process_id: String,
    event: String,
    exit_code: Option<i64>,
    activity: Option<String>,
    mouse: Option<MouseReporting>,
    text: Option<String>,
    bytes: Option<u64>,
    limit: Option<u64>,
    #[serde(default)]
    too_many_links: bool,
}

/// Runs for as long as the server does.
pub async fn consume(app: App, mut frames: mpsc::Receiver<Incoming>) {
    let exits = Arc::new(ExitHandler::default());
    let activity = Arc::new(Activity::default());
    tokio::spawn(Arc::clone(&activity).record(app.clone()));
    while let Some(incoming) = frames.recv().await {
        let frame = match incoming {
            Incoming::Frame(frame) => frame,
            Incoming::Disconnected(generation) => {
                tokio::spawn(recover(app.clone(), Arc::clone(&exits), generation));
                continue;
            }
        };
        if frame.kind == DAMAGE {
            match damage_process_id(&frame.payload) {
                Some(process_id) => {
                    let process_id = process_id.to_owned();
                    let snapshot = frame.payload.get(DAMAGE_KIND_OFFSET) == Some(&SNAPSHOT);
                    app.sockets
                        .send_frame(&process_id, Bytes::from(frame.payload), snapshot);
                }
                None => tracing::warn!("a terminal host sent an unreadable damage frame"),
            }
            continue;
        }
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
            ("mouse_mode", _) => app.sockets.send_to_subscribers(
                &lifecycle.process_id,
                &ServerEvent::TerminalLifecycle(TerminalMouseMode {
                    process_id: lifecycle.process_id.clone(),
                    event: lifecycle.event.clone(),
                    mouse: lifecycle.mouse.unwrap_or_default(),
                }),
            ),
            // Only this terminal stopped; its subscribers hear why.
            ("stream_failed", _) => {
                tracing::warn!(
                    process_id = lifecycle.process_id,
                    // At least this many: counting stops past the limit.
                    bytes = lifecycle.bytes,
                    too_many_links = lifecycle.too_many_links,
                    "a terminal's screen was too large to send"
                );
                // The host stops counting once a frame passes its limit.
                let reason = if lifecycle.too_many_links {
                    "has too many links to send".to_owned()
                } else {
                    let limit = lifecycle.limit.unwrap_or_default() as f64 / 1_000_000.0;
                    format!("is over {limit:.0} MB, too large to send")
                };
                app.sockets.send_to_subscribers(
                    &lifecycle.process_id,
                    &ServerEvent::TerminalStreamFailed(TerminalStreamFailed {
                        process_id: lifecycle.process_id.clone(),
                        event: lifecycle.event.clone(),
                        message: format!(
                            "This terminal's screen {reason}, so it stopped updating here. Reopen the terminal to try again"
                        ),
                    }),
                );
            }
            ("clipboard", _) => {
                if let Some(text) = lifecycle.text {
                    app.sockets.send_to_controller(
                        &lifecycle.process_id,
                        &ServerEvent::TerminalClientRequest(TerminalClipboard {
                            process_id: lifecycle.process_id.clone(),
                            kind: "clipboard".to_owned(),
                            text,
                        }),
                    );
                }
            }
            // An auto-restart spawns a terminal, which waits on the host;
            // frames for other terminals keep flowing meanwhile.
            ("exit", _) => {
                let app = app.clone();
                let exits = Arc::clone(&exits);
                tokio::spawn(async move {
                    let pty = lifecycle.process_id;
                    if let Err(error) = exits.exited(&app, &pty, lifecycle.exit_code).await {
                        tracing::warn!(process_id = pty, %error, "recording a terminal's exit failed");
                    }
                });
            }
            ("activity", Some(latest)) => activity.set(lifecycle.process_id, latest),
            _ => {}
        }
    }
}

/// Reattaches a generation whose connection ended, then catches up on what
/// its terminals did meanwhile. Requests that were in flight have failed and
/// aren't sent again.
async fn recover(app: App, exits: Arc<ExitHandler>, generation: Generation) {
    let mut delay = Duration::from_millis(500);
    let terminals = loop {
        tokio::time::sleep(delay).await;
        delay = (delay * 2).min(Duration::from_secs(10));
        if app.terminals.stopping() {
            continue;
        }
        match app.terminals.reattach(&app.supervisor, &generation).await {
            Ok(terminals) => break terminals,
            Err(error) => {
                tracing::warn!(%error, generation = %generation.id, "could not reattach a terminal host");
            }
        }
    };
    tracing::info!(generation = %generation.id, "reattached a terminal host");
    for terminal in terminals {
        let pty = terminal.process_id;
        let caught_up = async {
            if terminal.status != "running" {
                return exits.exited(&app, &pty, terminal.exit_code).await;
            }
            processes::activity_changed(&app, &pty, &terminal.activity).await?;
            if app.sockets.subscribed(&pty) {
                // The host streams again, starting with the whole screen.
                socket::sync(&app.terminals, &app.sockets, &pty).await?;
            }
            Ok(())
        };
        if let Err(error) = caught_up.await {
            tracing::warn!(process_id = pty, %error, "catching up with a terminal failed");
        }
    }
}

/// Activity changes waiting to be written, latest per terminal, so a slow
/// database never holds up frames and a burst writes once.
#[derive(Debug, Default)]
struct Activity {
    pending: Mutex<HashMap<String, String>>,
    notify: Notify,
}

impl Activity {
    fn set(&self, pty: String, activity: String) {
        crate::util::lock(&self.pending).insert(pty, activity);
        self.notify.notify_one();
    }

    async fn record(self: Arc<Self>, app: App) {
        loop {
            self.notify.notified().await;
            let pending = std::mem::take(&mut *crate::util::lock(&self.pending));
            for (pty, activity) in pending {
                if let Err(error) = processes::activity_changed(&app, &pty, &activity).await {
                    tracing::warn!(process_id = pty, %error, "recording a terminal's activity failed");
                }
            }
        }
    }
}

pub fn damage_process_id(payload: &[u8]) -> Option<&str> {
    let length = payload.get(DAMAGE_PROCESS_ID_OFFSET..DAMAGE_PROCESS_ID_OFFSET + 2)?;
    let length = usize::from(u16::from_le_bytes([length[0], length[1]]));
    let start = DAMAGE_PROCESS_ID_OFFSET + 2;
    std::str::from_utf8(payload.get(start..start + length)?).ok()
}
