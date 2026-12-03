//! `patterm:terminal:*` on the `/api/events` socket. Writes to a terminal
//! (input, size, selection, scrolling, mouse) are for the client that
//! controls it; reads are for any subscriber.

use laravel::container::Inject;
use patterm_protocol::processes::StoppedProcess;
use patterm_protocol::terminals::{TerminalRequest, TerminalSubscribe, TerminalSubscribed};
use serde_json::{Value, json};

use super::Terminals;
use crate::processes;
use crate::socket::{Access, Caller, Lane, Operations, Sockets};

/// The largest pane a client may ask for, in cells or pixels.
const MAX_DIMENSION: u16 = 1000;

/// Requests passed to the host's `terminal.process.<method>`.
const PASSED: [(&str, &str, Access); 13] = [
    ("patterm:terminal:input", "input", Access::Controller),
    (
        "patterm:terminal:configure",
        "configure",
        Access::Controller,
    ),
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
    ("patterm:terminal:focus", "focus", Access::Any),
    ("patterm:terminal:resize", "resize", Access::Controller),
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
        async |_caller: Caller, request: TerminalRequest| -> laravel::Result<StoppedProcess> {
            let terminals = laravel::resolve::<Terminals>().await?;
            processes::stop(&terminals, &request.process_id).await
        },
    );
    for (channel, method, access) in PASSED {
        operations.add(
            channel,
            Lane::Ordered,
            access,
            move |_caller: Caller, request: TerminalRequest| pass(method, request),
        );
    }
}

async fn pass(method: &'static str, request: TerminalRequest) -> laravel::Result<Value> {
    let terminals = laravel::resolve::<Terminals>().await?;
    let mut params = Value::Object(request.params);
    if method == "resize" {
        let requested = params["resize_seq"]
            .as_u64()
            .and_then(|seq| u32::try_from(seq).ok());
        params["resize_seq"] = json!(terminals.next_resize_seq(&request.process_id, requested));
    }
    terminals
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
async fn subscribe(
    caller: Caller,
    request: TerminalSubscribe,
) -> laravel::Result<TerminalSubscribed> {
    let terminals = laravel::resolve::<Terminals>().await?;
    let process_id = request.process_id;
    if !request.subscribed {
        caller.sockets.unsubscribe(caller.client, &process_id);
        sync(&terminals, &caller.sockets, &process_id).await?;
        return Ok(TerminalSubscribed {
            ok: true,
            process_id,
            controlling: false,
            resized: false,
        });
    }
    let controlling = caller.sockets.subscribe(caller.client, &process_id)?;
    let sized = request.size.filter(|_| controlling);
    let subscribed = async {
        if let Some(size) = &sized {
            if [size.cols, size.rows]
                .into_iter()
                .chain(size.cell_width)
                .chain(size.cell_height)
                .any(|dimension| dimension == 0 || dimension > MAX_DIMENSION)
            {
                return Err(laravel::abort_with(
                    laravel::http::StatusCode::UNPROCESSABLE_ENTITY,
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
            params["resize_seq"] = json!(terminals.next_resize_seq(&process_id, size.resize_seq));
            terminals
                .request("terminal.process.resize", &process_id, params)
                .await
                .map_err(super::HostError::into_http)?;
        }
        // The host refuses an unknown terminal, which also checks the ID.
        sync(&terminals, &caller.sockets, &process_id).await
    }
    .await;
    if let Err(error) = subscribed {
        caller.sockets.unsubscribe(caller.client, &process_id);
        return Err(error);
    }
    Ok(TerminalSubscribed {
        ok: true,
        process_id,
        controlling,
        resized: sized.is_some(),
    })
}

/// The host streams a terminal's damage while any client subscribes to it.
pub async fn sync(
    terminals: &Terminals,
    sockets: &Sockets,
    process_id: &str,
) -> laravel::Result<()> {
    let subscribed = sockets.subscribed(process_id);
    terminals
        .request(
            "terminal.process.subscribe",
            process_id,
            json!({ "subscribed": subscribed }),
        )
        .await
        .map_err(super::HostError::into_http)?;
    Ok(())
}

/// Stops the host streaming terminals no client watches any more.
pub fn release_on_leave(terminals: Inject<Terminals>, sockets: &Sockets) {
    let watcher = sockets.clone();
    sockets.on_released(move |released| {
        let terminals = terminals.clone();
        let sockets = watcher.clone();
        tokio::spawn(async move {
            for process_id in released {
                if let Err(error) = sync(&terminals, &sockets, &process_id).await {
                    tracing::debug!(process_id, %error, "a terminal's subscription could not be released");
                }
            }
        });
    });
}
