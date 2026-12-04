//! `patterm:browser:*` on the `/api/events` socket: the user's input,
//! navigation, tab choice and answers to the agent's request for help.
//! Each changes what every viewer sees, so only the client controlling the
//! agent may send them.

use std::sync::Arc;

use patterm_protocol::browser::{
    BrowserHelpReply, BrowserInputRequest, BrowserNavigate, BrowserNavigated, BrowserSelectTab,
};
use serde_json::{Value, json};

use super::Browsers;
use crate::http::browser::session_for;
use crate::mcp::refused;
use crate::socket::{Access, Caller, Lane, Operations};

pub fn register(operations: &mut Operations) {
    operations.add(
        "patterm:browser:input",
        Lane::Ordered,
        Access::Controller,
        async |_caller: Caller, request: BrowserInputRequest| -> laravel::Result<Value> {
            let session = session_for(&request.process_id).await?;
            let browsers = laravel::resolve::<Browsers>().await?;
            browsers.input(&session, request.input).await?;
            Ok(json!({ "ok": true }))
        },
    );
    operations.add(
        "patterm:browser:navigate",
        Lane::Ordered,
        Access::Controller,
        async |_caller: Caller, request: BrowserNavigate| -> laravel::Result<BrowserNavigated> {
            if url::Url::parse(&request.url).is_err() {
                return Err(refused("Only http and https pages open in the browser"));
            }
            let session = session_for(&request.process_id).await?;
            let browsers: Arc<Browsers> = laravel::resolve::<Browsers>().await?.into();
            let starting = browsers
                .navigate(&session, &request.process_id, &request.url)
                .await?;
            Ok(BrowserNavigated { ok: true, starting })
        },
    );
    operations.add(
        "patterm:browser:select-tab",
        Lane::Ordered,
        Access::Controller,
        async |_caller: Caller, request: BrowserSelectTab| -> laravel::Result<Value> {
            if !(1..=200).contains(&request.target_id.encode_utf16().count()) {
                return Err(refused("target_id must be 1 to 200 characters"));
            }
            let session = session_for(&request.process_id).await?;
            let browsers = laravel::resolve::<Browsers>().await?;
            browsers.select_tab(&session, &request.target_id).await?;
            Ok(json!({ "ok": true }))
        },
    );
    operations.add(
        "patterm:browser:help-done",
        Lane::Ordered,
        Access::Controller,
        async |_caller: Caller, request: BrowserHelpReply| -> laravel::Result<Value> {
            let session = session_for(&request.process_id).await?;
            let browsers = laravel::resolve::<Browsers>().await?;
            browsers
                .finish_help(&session, request.note.as_deref())
                .await?;
            Ok(json!({ "ok": true }))
        },
    );
    operations.add(
        "patterm:browser:help-decline",
        Lane::Ordered,
        Access::Controller,
        async |_caller: Caller, request: BrowserHelpReply| -> laravel::Result<Value> {
            let session = session_for(&request.process_id).await?;
            let browsers = laravel::resolve::<Browsers>().await?;
            browsers
                .decline_help(&session, request.note.as_deref())
                .await?;
            Ok(json!({ "ok": true }))
        },
    );
}
