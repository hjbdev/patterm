//! Timers that call an agent back, and `wait_for_pattern`, which is one.

use patterm_protocol::timers::{Timer, TimerKind};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::error::{AppError, AppResult};
use crate::mcp::{Call, Registry};
use crate::timers::{OutputState, OutputWait, ReportWatch, Timers, WaitOptions};

const IDLE_NOTES_END: [&str; 3] = [
    "Prefer idle detection callbacks over elapsed timer polling for quietness/readiness; max_wait_seconds is a rescue timeout, not a progress check.",
    "Substantive LLM work, including adversarial reviews, can be quiet for 20+ minutes. Do not use tiny 5-30 second fallbacks; omit max_wait_seconds or use a true rescue value such as 1200+ seconds.",
    "After setting the timer, wait for the callback; do not loop get_process_output while waiting.",
];
const REPORT_WAKES: &str = "A watched process that exits or stops without reporting also wakes the timer. For the assistant's timers, a watched agent's send_message to the assistant does too. The callback says which.";
const REPORT_SAME_MESSAGE: &str = "When a report satisfies the timer, the callback arrives in the same message as the report, not separately.";
const REPORT_EARLY: &str = "Reports made since you spawned or last messaged a watched agent count, even before the timer is set. If they already satisfy it, the result has status already_satisfied and the callback text, and nothing fires later.";
const REPORT_QUIET: &str = "LLM-heavy reviews and investigations can be quiet for 20+ minutes. max_wait_seconds is a rescue timeout, not a polling interval; omit it or use a true rescue value such as 1200+ seconds.";

pub fn register(registry: &mut Registry) {
    registry
        .tool("timer_set", "cli.timer", "Schedule a one-shot timer.")
        .usage(&[
            "If you set body, include what to inspect next when the timer fires.",
            "Use only when elapsed time is the condition; for delegated-agent completion use timer_fire_when_reported_any/all, and for quietness/readiness checks use timer_fire_when_idle_any/all.",
        ])
        .handle(set);
    registry
        .tool(
            "timer_fire_when_idle_any",
            "cli.timer",
            "Fire when any watched process becomes terminal-idle; use for readiness, quietness, or first-result-wins checks.",
        )
        .usage(&[
            "Use when work can continue as soon as one watched process becomes terminal-quiet or stops running, such as readiness checks or first-result-wins tasks.",
            "For delegated sub-agent completion, prefer timer_fire_when_reported_any/all.",
            IDLE_NOTES_END[0],
            IDLE_NOTES_END[1],
            IDLE_NOTES_END[2],
        ])
        .handle(async |call: Call, args: Watch| idle(call, args, TimerKind::IdleAny).await);
    registry
        .tool(
            "timer_fire_when_idle_all",
            "cli.timer",
            "Fire when all watched processes become terminal-idle; use for quietness checks, not delegated-agent completion.",
        )
        .usage(&[
            "Use when work should resume after every watched process becomes terminal-quiet or stops running.",
            "For delegated sub-agent completion, prefer timer_fire_when_reported_all.",
            IDLE_NOTES_END[0],
            IDLE_NOTES_END[1],
            IDLE_NOTES_END[2],
        ])
        .handle(async |call: Call, args: Watch| idle(call, args, TimerKind::IdleAll).await);
    registry
        .tool(
            "timer_fire_when_reported_any",
            "cli.timer",
            "Fire when any watched agent reports or stops running; for the assistant, also when one messages it.",
        )
        .usage(&[
            "Use after spawning delegated agents when work can continue after the first child calls report_to_parent.",
            REPORT_WAKES,
            REPORT_SAME_MESSAGE,
            REPORT_EARLY,
            REPORT_QUIET,
            "After setting the timer, wait for its callback. Do not nudge watched children for status or ask them to wrap up.",
        ])
        .handle(async |call: Call, args: Watch| reported(call, args, TimerKind::ReportAny).await);
    registry
        .tool(
            "timer_fire_when_reported_all",
            "cli.timer",
            "Fire when every watched agent has reported or stopped running; for the assistant, also when one has messaged it.",
        )
        .usage(&[
            "Use after delegating work to sub-agents when work should resume only after every child calls report_to_parent.",
            REPORT_WAKES,
            REPORT_SAME_MESSAGE,
            REPORT_EARLY,
            REPORT_QUIET,
            "After setting the timer, wait for its callback. An early report does not justify nudging the remaining children or asking them to wrap up.",
        ])
        .handle(async |call: Call, args: Watch| reported(call, args, TimerKind::ReportAll).await);
    registry
        .tool("timer_cancel", "cli.timer", "Cancel a timer.")
        .destructive()
        .handle(async |call: Call, args: TimerId| {
            let timers = owned(&call, &args.timer_id).await?;
            timers
                .cancel(&call.app, &args.timer_id)
                .await
                .map(|()| "ok")
        });
    registry
        .tool("timer_pause", "cli.timer", "Pause a timer.")
        .handle(async |call: Call, args: TimerId| {
            let timers = owned(&call, &args.timer_id).await?;
            timers.pause(&call.app, &args.timer_id).await.map(|()| "ok")
        });
    registry
        .tool("timer_resume", "cli.timer", "Resume a timer.")
        .handle(async |call: Call, args: TimerId| {
            let timers = owned(&call, &args.timer_id).await?;
            timers
                .resume(&call.app, &args.timer_id)
                .await
                .map(|()| "ok")
        });
    registry
        .tool("timer_list", "cli.timer", "List timers.")
        .reads()
        .handle(list);
    registry
        .tool(
            "wait_for_pattern",
            "cli.process",
            "Watch a process for literal text without blocking. Returns at once: matched or exited when that is already true, otherwise watching with a timer_id. Patterm then messages you once, when the text appears, the process ends without it, or timeout_seconds passes.",
        )
        .usage(&[
            "This tool never waits. When it returns watching, end your turn; the callback arrives as a new message. Do not poll get_process_output meanwhile.",
            "Output the process printed before the call counts, scrollback included, so a pattern already printed returns matched straight away.",
            "Use it for readiness (\"ready on port\") and for completion of long commands. Cancel a watch with timer_cancel; timer_list shows pending watches.",
        ])
        .reads()
        .handle(wait_for_pattern);
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Set {
    #[schemars(range(min = 0))]
    seconds: f64,
    body: Option<String>,
    label: Option<String>,
    owner_process_id: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Watch {
    #[schemars(length(min = 1))]
    watched: Vec<String>,
    // Required, as the TypeScript schema says, though it defaulted.
    #[schemars(extend("default" = ""))]
    body: String,
    label: Option<String>,
    #[schemars(range(min = 0))]
    max_wait_seconds: Option<f64>,
    owner_process_id: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct TimerId {
    #[schemars(length(min = 1))]
    timer_id: String,
}

/// Open, as the TypeScript schema was.
#[derive(Deserialize, JsonSchema)]
struct List {}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct WaitForPattern {
    /// Process whose output to watch.
    #[schemars(length(min = 1))]
    process_id: String,
    /// Literal, case-sensitive text, matched within one output line. Not a regex: "a|b" matches only that exact text.
    #[schemars(length(min = 1))]
    pattern: String,
    /// Optional rescue timeout. Omit it to wait until the text appears or the process ends.
    #[schemars(extend("exclusiveMinimum" = 0))]
    timeout_seconds: Option<f64>,
    #[schemars(extend("exclusiveMinimum" = 0))]
    timeout_ms: Option<f64>,
    /// Optional text added to the callback, such as what to do next.
    #[serde(default)]
    body: String,
    /// Optional timer label.
    label: Option<String>,
}

/// A timer as `timer_list` shows it.
#[derive(Serialize)]
struct Listed {
    timer_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    label: Option<String>,
    kind: TimerKind,
    status: patterm_protocol::timers::TimerStatus,
    owner_process_id: String,
    watched: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pattern: Option<String>,
    body: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    fires_at_unix_ms: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    paused_remaining_ms: Option<i64>,
}

impl From<Timer> for Listed {
    fn from(timer: Timer) -> Self {
        Self {
            timer_id: timer.id,
            label: timer.label,
            kind: timer.kind,
            status: timer.status,
            owner_process_id: timer.owner_process_id.unwrap_or_default(),
            watched: timer.watched,
            pattern: timer.pattern,
            body: timer.body,
            fires_at_unix_ms: timer.fires_at_unix_ms,
            paused_remaining_ms: timer.paused_remaining_ms,
        }
    }
}

/// The process a callback goes to: one the caller names, else itself.
async fn owner(call: &Call, owner_process_id: Option<&str>) -> AppResult<Option<String>> {
    match owner_process_id {
        Some(process_id) => call
            .caller
            .process_for(&call.app.db, process_id)
            .await
            .map(Some),
        None => Ok(call.caller.process_id.clone()),
    }
}

/// The watched processes, in the caller's scope. Report timers may watch
/// agents on paired hosts, which answer by message; each is stored by its
/// host's ID, so renaming the host keeps the watch.
async fn watched(call: &Call, watched: &[String], report: bool) -> AppResult<Vec<String>> {
    let mut scoped = Vec::with_capacity(watched.len());
    for process_id in watched {
        let Some(remote) = crate::cross_host::parse_address(&call.app.db, process_id).await? else {
            scoped.push(call.caller.process_for(&call.app.db, process_id).await?);
            continue;
        };
        if !report {
            return Err(AppError::refused(format!(
                "Idle timers cannot watch {} on another host. Use timer_fire_when_reported_any, which fires when it messages you.",
                remote.address
            )));
        }
        if call.caller.has_workspace_scope() || call.caller.session_role == "remote" {
            return Err(AppError::refused(
                "Only agents in a linked project can watch agents on other hosts.",
            ));
        }
        crate::cross_host::remote_project(&call.app.db, &remote.host_id, &call.caller.project_id)
            .await?;
        scoped.push(format!("{}:{}", remote.host_id, remote.process_id));
    }
    Ok(scoped)
}

async fn set(call: Call, args: Set) -> AppResult<Value> {
    let owner = owner(&call, args.owner_process_id.as_deref()).await?;
    let timer = call
        .app
        .timers
        .set_delay(
            &call.app,
            args.seconds,
            owner,
            args.body.unwrap_or_default(),
            args.label,
        )
        .await?;
    Ok(json!({ "timer_id": timer.id }))
}

async fn idle(call: Call, args: Watch, kind: TimerKind) -> AppResult<Value> {
    let owner = owner(&call, args.owner_process_id.as_deref()).await?;
    let watched = watched(&call, &args.watched, false).await?;
    let timer = call
        .app
        .timers
        .set_idle(
            &call.app,
            kind,
            watched.clone(),
            WaitOptions {
                owner_process_id: owner,
                body: args.body,
                max_wait_seconds: args.max_wait_seconds,
                label: args.label,
            },
        )
        .await?;
    Ok(json!({ "timer_id": timer.id, "status": "pending", "waiting_on": watched }))
}

async fn reported(call: Call, args: Watch, kind: TimerKind) -> AppResult<Value> {
    let owner = owner(&call, args.owner_process_id.as_deref()).await?;
    let watched = watched(&call, &args.watched, true).await?;
    let (timer, callback) = call
        .app
        .timers
        .set_report(
            &call.app,
            kind,
            ReportWatch {
                project_id: &call.caller.project_id,
                processes: watched.clone(),
            },
            WaitOptions {
                owner_process_id: owner,
                body: args.body,
                max_wait_seconds: args.max_wait_seconds,
                label: args.label,
            },
        )
        .await?;
    // Answered before it was set: the result comes back now, with no callback.
    Ok(match callback {
        Some(callback) => json!({
            "timer_id": timer.id,
            "status": "already_satisfied",
            "waiting_on": watched,
            "callback": callback,
        }),
        None => json!({ "timer_id": timer.id, "status": "pending", "waiting_on": watched }),
    })
}

/// Timers are the caller's to change when they call back one of its
/// projects' processes; the assistant's reach every timer.
async fn owned<'a>(call: &'a Call, timer_id: &str) -> AppResult<&'a Timers> {
    let timers = &call.app.timers;
    if let Some(timer) = timers.find(timer_id)
        && !visible(call, &timer).await?
    {
        return Err(AppError::refused(
            "timer is outside the current caller scope",
        ));
    }
    Ok(timers)
}

async fn visible(call: &Call, timer: &Timer) -> AppResult<bool> {
    if call.caller.has_workspace_scope() {
        return Ok(true);
    }
    match &timer.owner_process_id {
        Some(owner) => Ok(call.caller.process_for(&call.app.db, owner).await.is_ok()),
        None => Ok(false),
    }
}

async fn list(call: Call, _args: List) -> AppResult<Vec<Listed>> {
    let mut listed = Vec::new();
    for timer in call.app.timers.list() {
        if visible(&call, &timer).await? {
            listed.push(timer.into());
        }
    }
    Ok(listed)
}

async fn wait_for_pattern(call: Call, args: WaitForPattern) -> AppResult<Value> {
    let process_id = call
        .caller
        .process_for(&call.app.db, &args.process_id)
        .await?;
    let Some(owner) = call.caller.process_id.clone() else {
        return Err(AppError::refused(
            "wait_for_pattern sends its result to the calling agent, so only agents can call it.",
        ));
    };
    let timers = &call.app.timers;
    match timers
        .output_state(&call.app, &process_id, &args.pattern)
        .await?
    {
        OutputState::Matched { process_id, line } => {
            return Ok(json!({ "status": "matched", "process_id": process_id, "line": line }));
        }
        OutputState::Exited {
            process_id,
            status,
            exit_code,
        } => {
            return Ok(json!({
                "status": "exited",
                "process_id": process_id,
                "process_status": status,
                "exit_code": exit_code,
            }));
        }
        OutputState::Missing => {
            return Err(AppError::refused(format!(
                "unknown process: {}",
                args.process_id
            )));
        }
        OutputState::Waiting { .. } => {}
    }
    // Output printed between this check and the watch's first search is
    // still found: the watch searches everything the terminal keeps.
    let timeout_seconds = args
        .timeout_ms
        .map(|ms| ms / 1000.0)
        .or(args.timeout_seconds);
    let timer = timers
        .set_output(
            &call.app,
            OutputWait {
                process_id: process_id.clone(),
                pattern: args.pattern.clone(),
                owner_process_id: owner,
                body: args.body,
                max_wait_seconds: timeout_seconds,
                label: args.label,
            },
        )
        .await?;
    Ok(json!({
        "status": "watching",
        "timer_id": timer.id,
        "process_id": process_id,
        "pattern": args.pattern,
        "next": "End your turn. Patterm will message you when the text appears, the process ends, or the timeout passes.",
    }))
}
