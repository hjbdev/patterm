//! `patterm:terminal:*` on the `/api/events` socket. Writes to a terminal
//! (input, size, focus, selection, scrolling, mouse) are for the client that
//! controls it; reads and Stop, which any of the owner's clients may do over
//! HTTP too, are for any subscriber.

use axum::http::StatusCode;
use patterm_protocol::processes::StoppedProcess;
use patterm_protocol::terminals::{
    TerminalConfigure, TerminalRequest, TerminalResize, TerminalSize, TerminalSubscribe,
    TerminalSubscribed,
};
use serde_json::{Value, json};

use super::Terminals;
use crate::app::App;
use crate::error::{AppError, AppResult};
use crate::processes;
use crate::socket::{Access, Caller, Lane, Operations, Sockets};

/// The largest pane a client may ask for, in cells or pixels.
const MAX_DIMENSION: u16 = 1000;

/// Requests passed to the host's `terminal.process.<method>`.
const PASSED: [(&str, &str, Access); 11] = [
    ("patterm:terminal:input", "input", Access::Controller),
    ("patterm:terminal:select", "select", Access::Controller),
    ("patterm:terminal:scroll", "scroll", Access::Controller),
    ("patterm:terminal:wheel", "wheel", Access::Controller),
    ("patterm:terminal:mouse", "mouse", Access::Controller),
    ("patterm:terminal:refresh", "refresh", Access::Any),
    ("patterm:terminal:output", "output", Access::Any),
    ("patterm:terminal:status", "status", Access::Any),
    ("patterm:terminal:search", "search", Access::Any),
    (
        "patterm:terminal:selection-text",
        "selection_text",
        Access::Any,
    ),
    ("patterm:terminal:focus", "focus", Access::Controller),
];

pub fn register(operations: &mut Operations) {
    operations.add(
        "patterm:terminal:subscribe",
        Lane::Ordered,
        Access::Any,
        subscribe,
    );
    operations.add(
        "patterm:terminal:take-control",
        Lane::Ordered,
        Access::Any,
        async |caller: Caller, request: TerminalRequest| {
            caller
                .sockets
                .take_control(caller.client, &request.process_id)?;
            Ok(json!({ "ok": true }))
        },
    );
    operations.add(
        "patterm:terminal:stop",
        Lane::Ordered,
        Access::Any,
        async |caller: Caller, request: TerminalRequest| -> AppResult<StoppedProcess> {
            processes::stop(&caller.app, &request.process_id).await
        },
    );
    operations.add(
        "patterm:terminal:resize",
        Lane::Ordered,
        Access::Controller,
        async |caller: Caller, request: TerminalResize| {
            resize(&caller.app.terminals, &request.process_id, &request.size).await
        },
    );
    operations.add(
        "patterm:terminal:configure",
        Lane::Ordered,
        Access::Controller,
        async |caller: Caller, request: TerminalConfigure| {
            let interval = request.target_frame_interval_ms;
            if !(interval > 0.0 && interval <= 1000.0) {
                return Err(AppError::http(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "The frame interval must be over 0 and at most 1000 ms",
                ));
            }
            caller
                .app
                .terminals
                .request(
                    "terminal.process.configure",
                    &request.process_id,
                    json!({ "target_frame_interval_ms": interval }),
                )
                .await
                .map_err(super::HostError::into_http)
        },
    );
    for (channel, method, access) in PASSED {
        operations.add(
            channel,
            Lane::Ordered,
            access,
            move |caller: Caller, request: TerminalRequest| pass(caller, method, request),
        );
    }
}

async fn pass(caller: Caller, method: &'static str, request: TerminalRequest) -> AppResult<Value> {
    let params = Value::Object(request.params);
    caller
        .app
        .terminals
        .request(
            &format!("terminal.process.{method}"),
            &request.process_id,
            params,
        )
        .await
        .map_err(super::HostError::into_http)
}

/// Subscribes or unsubscribes the caller. The first subscriber of a terminal
/// nobody controls takes control and sizes it before the host sends its
/// first snapshot.
async fn subscribe(caller: Caller, request: TerminalSubscribe) -> AppResult<TerminalSubscribed> {
    let terminals = &caller.app.terminals;
    let process_id = request.process_id;
    if !request.subscribed {
        caller.sockets.unsubscribe(caller.client, &process_id);
        sync(terminals, &caller.sockets, &process_id).await?;
        return Ok(TerminalSubscribed {
            ok: true,
            process_id,
            controlling: false,
            resized: false,
            cols: None,
            rows: None,
        });
    }
    // A client can already subscribe to this process as an agent. A refused
    // terminal subscription then leaves that one, and its control, alone.
    let held = caller.sockets.client_subscribed(caller.client, &process_id);
    let controlling = caller.sockets.subscribe(caller.client, &process_id)?;
    let sized = request.size.filter(|_| controlling);
    let subscribed = async {
        let applied = match &sized {
            Some(size) => Some(resize(terminals, &process_id, size).await?),
            None => None,
        };
        // The host refuses an unknown terminal, which also checks the ID.
        sync(terminals, &caller.sockets, &process_id).await?;
        Ok::<_, AppError>(applied)
    }
    .await;
    let applied = match subscribed {
        Ok(applied) => applied,
        Err(error) => {
            if !held {
                caller.sockets.unsubscribe(caller.client, &process_id);
            }
            return Err(error);
        }
    };
    let dimension = |name: &str| {
        applied
            .as_ref()
            .and_then(|applied| applied.get(name)?.as_u64())
            .and_then(|value| u16::try_from(value).ok())
    };
    Ok(TerminalSubscribed {
        ok: true,
        process_id,
        controlling,
        resized: sized.is_some(),
        cols: dimension("cols"),
        rows: dimension("rows"),
    })
}

/// Sizes a terminal, within 1 to 1000 cells and pixels a side. The host
/// shrinks a size past its cell limit, keeping the shape, and replies with
/// the `cols` and `rows` it took.
async fn resize(terminals: &Terminals, process_id: &str, size: &TerminalSize) -> AppResult<Value> {
    if [size.cols, size.rows]
        .into_iter()
        .chain(size.cell_width)
        .chain(size.cell_height)
        .any(|dimension| dimension == 0 || dimension > MAX_DIMENSION)
    {
        return Err(AppError::http(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Terminal dimensions must be between 1 and 1000",
        ));
    }
    let mut params = json!({ "cols": size.cols, "rows": size.rows });
    if let Some(width) = size.cell_width {
        params["cell_width"] = json!(width);
    }
    if let Some(height) = size.cell_height {
        params["cell_height"] = json!(height);
    }
    params["resize_seq"] = json!(terminals.next_resize_seq(process_id, size.resize_seq));
    terminals
        .request_reattaching("terminal.process.resize", process_id, || params.clone())
        .await
        .map_err(super::HostError::into_http)
}

/// The host streams a terminal's damage while any client subscribes to it.
pub async fn sync(terminals: &Terminals, sockets: &Sockets, process_id: &str) -> AppResult<()> {
    terminals
        .request_reattaching(
            "terminal.process.subscribe",
            process_id,
            || json!({ "subscribed": sockets.subscribed(process_id) }),
        )
        .await
        .map_err(super::HostError::into_http)?;
    Ok(())
}

/// Stops the host streaming terminals no client watches any more. A paired
/// host's terminal (a qualified ID) is released there (`relay`).
pub fn release_on_leave(app: &App) {
    let closure_app = app.clone();
    app.sockets.on_released(move |released| {
        let (remote, released): (Vec<String>, Vec<String>) =
            released.into_iter().partition(|id| id.contains(':'));
        crate::relay::released(&closure_app.peers, remote);
        let task_app = closure_app.clone();
        tokio::spawn(async move {
            for process_id in released {
                if let Err(error) = sync(&task_app.terminals, &task_app.sockets, &process_id).await
                {
                    tracing::debug!(process_id, %error, "a terminal's subscription could not be released");
                }
            }
        });
    });
}

/// Asks for a fresh screen when a client that missed frames has caught up.
pub fn refresh_missed(app: &App) {
    let hook_app = app.clone();
    app.sockets.on_refresh(move |process_id| {
        if process_id.contains(':') {
            crate::relay::terminals::refresh(&hook_app.peers, &process_id);
            return;
        }
        let task_app = hook_app.clone();
        tokio::spawn(async move {
            let asked = task_app
                .terminals
                .request("terminal.process.refresh", &process_id, json!({}))
                .await;
            if let Err(error) = asked {
                tracing::debug!(process_id, %error, "a terminal could not be refreshed");
            }
        });
    });
}
