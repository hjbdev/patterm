//! `patterm:browser:*` on the `/api/events` socket: the user's input,
//! navigation, tab choice and answers to the agent's request for help.
//! Each changes what every viewer sees, so only the client controlling the
//! agent may send them.

use axum::http::StatusCode;
use patterm_protocol::browser::{
    BrowserHelpReply, BrowserInputRequest, BrowserNavigate, BrowserNavigated, BrowserSelectTab,
};
use serde_json::{Value, json};

use crate::error::{AppError, AppResult};
use crate::http::browser::session_for;
use crate::socket::{Access, Caller, Lane, Operations};

fn refused(message: impl Into<String>) -> AppError {
    AppError::http(StatusCode::UNPROCESSABLE_ENTITY, message)
}

pub fn register(operations: &mut Operations) {
    operations.add(
        "patterm:browser:input",
        Lane::Ordered,
        Access::Controller,
        async |caller: Caller, request: BrowserInputRequest| -> AppResult<Value> {
            let session = session_for(&caller.app.db, &request.process_id).await?;
            caller.app.browsers.input(&session, request.input).await?;
            Ok(json!({ "ok": true }))
        },
    );
    operations.add(
        "patterm:browser:navigate",
        Lane::Ordered,
        Access::Controller,
        async |caller: Caller, request: BrowserNavigate| -> AppResult<BrowserNavigated> {
            if url::Url::parse(&request.url).is_err() {
                return Err(refused("Only http and https pages open in the browser"));
            }
            let session = session_for(&caller.app.db, &request.process_id).await?;
            let starting = caller
                .app
                .browsers
                .navigate(&caller.app, &session, &request.process_id, &request.url)
                .await?;
            Ok(BrowserNavigated { ok: true, starting })
        },
    );
    operations.add(
        "patterm:browser:select-tab",
        Lane::Ordered,
        Access::Controller,
        async |caller: Caller, request: BrowserSelectTab| -> AppResult<Value> {
            if !(1..=200).contains(&request.target_id.encode_utf16().count()) {
                return Err(refused("target_id must be 1 to 200 characters"));
            }
            let session = session_for(&caller.app.db, &request.process_id).await?;
            caller
                .app
                .browsers
                .select_tab(&caller.app, &session, &request.target_id)
                .await?;
            Ok(json!({ "ok": true }))
        },
    );
    operations.add(
        "patterm:browser:help-done",
        Lane::Ordered,
        Access::Controller,
        async |caller: Caller, request: BrowserHelpReply| -> AppResult<Value> {
            let session = session_for(&caller.app.db, &request.process_id).await?;
            caller
                .app
                .browsers
                .finish_help(&caller.app, &session, request.note.as_deref())
                .await?;
            Ok(json!({ "ok": true }))
        },
    );
    operations.add(
        "patterm:browser:help-decline",
        Lane::Ordered,
        Access::Controller,
        async |caller: Caller, request: BrowserHelpReply| -> AppResult<Value> {
            let session = session_for(&caller.app.db, &request.process_id).await?;
            caller
                .app
                .browsers
                .decline_help(&caller.app, &session, request.note.as_deref())
                .await?;
            Ok(json!({ "ok": true }))
        },
    );
}
