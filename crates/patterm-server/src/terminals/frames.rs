//! Frames from the terminal hosts. Damage frames (v3, encoded by
//! `patterm-terminal`) pass to clients untouched; lifecycle frames are JSON
//! and also drive the process rows.

use std::sync::Arc;

use axum::body::Bytes;
use laravel::container::Inject;
use patterm_protocol::socket::{MouseReporting, ServerEvent, TerminalClipboard, TerminalMouseMode};
use serde::Deserialize;
use tokio::sync::mpsc;

use super::Terminals;
use crate::hosts::Frame;
use crate::processes::{self, ExitHandler};
use crate::socket::Sockets;

pub const DAMAGE: u8 = 0x05;
pub const LIFECYCLE: u8 = 0x06;

/// Where a damage frame names its terminal: after the version, kind and
/// three sequence numbers.
const DAMAGE_PROCESS_ID_OFFSET: usize = 2 + 1 + 4 + 4 + 4;

/// The lifecycle fields the server acts on or passes on. Titles and
/// notifications (M4) reach no client yet.
#[derive(Debug, Deserialize)]
struct Lifecycle {
    process_id: String,
    event: String,
    exit_code: Option<i64>,
    activity: Option<String>,
    mouse: Option<MouseReporting>,
    text: Option<String>,
}

/// Runs until every host connection has closed. Call it inside the
/// application's context: it writes `app.db`.
pub async fn consume(
    terminals: Inject<Terminals>,
    sockets: Sockets,
    mut frames: mpsc::Receiver<Frame>,
) {
    let exits = Arc::new(ExitHandler::default());
    while let Some(frame) = frames.recv().await {
        if frame.kind == DAMAGE {
            match damage_process_id(&frame.payload) {
                Some(process_id) => {
                    let process_id = process_id.to_owned();
                    sockets.send_frame(&process_id, Bytes::from(frame.payload));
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
            ("mouse_mode", _) => sockets.send_to_subscribers(
                &lifecycle.process_id,
                &ServerEvent::TerminalLifecycle(TerminalMouseMode {
                    process_id: lifecycle.process_id.clone(),
                    event: lifecycle.event.clone(),
                    mouse: lifecycle.mouse.unwrap_or_default(),
                }),
            ),
            ("clipboard", _) => {
                if let Some(text) = lifecycle.text {
                    sockets.send_to_controller(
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

fn damage_process_id(payload: &[u8]) -> Option<&str> {
    let length = payload.get(DAMAGE_PROCESS_ID_OFFSET..DAMAGE_PROCESS_ID_OFFSET + 2)?;
    let length = usize::from(u16::from_le_bytes([length[0], length[1]]));
    let start = DAMAGE_PROCESS_ID_OFFSET + 2;
    std::str::from_utf8(payload.get(start..start + length)?).ok()
}
