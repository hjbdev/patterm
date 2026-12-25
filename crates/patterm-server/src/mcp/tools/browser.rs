//! An agent's own Chrome: `browser_open`, `browser_request_help` and
//! `browser_fill_secret`.
//!
//! `browser_open` no longer returns a `patchright` path (PLAN: an
//! intentional MCP contract change); agents get the CDP URL. The TypeScript
//! server also refused calls from a paired host's agents ("Browsers belong
//! to agents on their own host"); paired-host agents keep that refusal.

use patterm_protocol::changes::ChangeTopic;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::error::{AppError, AppResult};
use crate::mcp::{Call, Registry};
use crate::secrets;

/// What agents read about their browser, in `help` and inline.
pub const BROWSER_INSTRUCTIONS: &[&str] = &[
    "browser_open starts your own Chrome, which Patterm runs for this session, and returns its CDP URL. Drive it with code over CDP.",
    "The browser keeps its tabs, cookies and sign-ins between your scripts, so each script can connect, act, and exit. Leave the browser running; Patterm stops it when your session ends.",
    "Call browser_request_help when a page needs a person, such as a CAPTCHA, a sign-in, or two-factor approval. The user sees your browser beside your conversation and takes over; you get a message when they finish or decline. Don't try to solve CAPTCHAs yourself.",
];

pub fn register(registry: &mut Registry) {
    registry
        .tool(
            "browser_open",
            "browser",
            "Start your own Chrome, or find it if it is running, and return its CDP URL to drive it with code.",
        )
        .usage(BROWSER_INSTRUCTIONS)
        .changes(&[ChangeTopic::Browser])
        .handle(open);
    registry
        .tool(
            "browser_request_help",
            "browser",
            "Ask the user to take over your browser, such as for a CAPTCHA or a sign-in. Returns at once; a message arrives when they finish or decline.",
        )
        .changes(&[ChangeTopic::Browser])
        .handle(request_help);
    registry
        .tool(
            "browser_fill_secret",
            "browser",
            "Type a secret into a field of a page in your browser, on a site the user allowed for it. Load the page and find the field first.",
        )
        .changes(&[])
        .handle(fill_secret);
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct NoArgs {}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct HelpArgs {
    /// What the user should do, such as "Solve the CAPTCHA on the sign-in page".
    #[schemars(length(min = 1, max = 500))]
    reason: String,
}

#[derive(Clone, Copy, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
enum Field {
    Value,
    Username,
    Password,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct FillArgs {
    /// The secret's name.
    secret: String,
    /// For a login, "username" or "password" (the default).
    field: Option<Field>,
    /// A CSS selector for the input, such as "#password".
    selector: String,
    /// The tab, if not the newest.
    target_id: Option<String>,
}

/// The calling agent's session and process: only a running local agent has a
/// host browser.
async fn agent(call: &Call) -> AppResult<(&str, &str)> {
    if call.caller.is_sandboxed(&call.app.db).await? {
        return Err(AppError::refused(
            "Sandboxed agents cannot open or control the host browser",
        ));
    }
    match call.caller.process_id.as_deref() {
        Some(process_id) => Ok((&call.caller.session_id, process_id)),
        None => Err(AppError::refused("Only a running agent has a browser")),
    }
}

async fn open(call: Call, _args: NoArgs) -> AppResult<Value> {
    let (session_id, process_id) = agent(&call).await?;
    Ok(serde_json::to_value(
        call.app
            .browsers
            .open(&call.app, session_id, process_id)
            .await?,
    )?)
}

async fn request_help(call: Call, args: HelpArgs) -> AppResult<Value> {
    let reason = crate::util::js_trim(&args.reason);
    if reason.is_empty() {
        return Err(AppError::refused(
            "invalid arguments for browser_request_help: reason must be at least 1 character",
        ));
    }
    let (session_id, process_id) = agent(&call).await?;
    call.app
        .browsers
        .request_help(&call.app, session_id, process_id, reason)
        .await?;
    Ok(json!({
        "ok": true,
        "message": "The user has been asked to help in your browser. You will get a message when they finish or decline; carry on with other work meanwhile, or stop and wait."
    }))
}

async fn fill_secret(call: Call, args: FillArgs) -> AppResult<Value> {
    let _ = agent(&call).await?;
    let session = call
        .app
        .secrets
        .live_session(&call.app.db, &call.caller.session_id)
        .await?;
    let field = args.field.map(|field| match field {
        Field::Value => "value",
        Field::Username => "username",
        Field::Password => "password",
    });
    // Checked now so a bad call fails fast, and again as the value is typed.
    let fill = secrets::browser_fill(
        &call.app.db,
        &call.app.secrets,
        &session,
        &args.secret,
        field,
    )
    .await?;
    let (target_id, host) = call
        .app
        .browsers
        .fill_secret(
            &call.app,
            &session.id,
            args.target_id.as_deref(),
            &args.selector,
            &fill,
        )
        .await?;
    Ok(json!({
        "ok": true,
        "target_id": target_id,
        "host": host,
        "message": fill.filled(&args.selector),
    }))
}
