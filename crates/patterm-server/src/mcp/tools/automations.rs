//! MCP tools for Psychoscript & prompt automations (`automation_*`).
//!
//! These are peripheral Patterm tools (`patterm.automation_*`) reached through
//! `help` and `execute`, replacing `timer_set` and legacy `routine_*` tools.

use patterm_protocol::automations::{
    AutomationAction, AutomationCreate, AutomationDeleted, AutomationList, AutomationRecord,
    AutomationRunRecord, AutomationRuns, AutomationStatus, AutomationTarget, AutomationTrigger,
    AutomationUpdate,
};
use patterm_protocol::bots::ASSISTANT_BOT_ID;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::automations::Creator;
use crate::database::Database;
use crate::error::{AppError, AppResult};
use crate::mcp::callers::bot_purview;
use crate::mcp::{Availability, Call, Caller, Registry};

pub fn register(registry: &mut Registry) {
    registry
        .tool(
            "automation_create",
            "cli.automations",
            "Create a scheduled automation (one-shot At, interval Every, or Cron) running a Psychoscript script or a direct prompt.",
        )
        .usage(&[
            "Prefer action { type: 'code', code } (Psychoscript) for checks that run on a schedule: return null when idle (0 LLM tokens), return a prompt string or { prompt, state, done } when the target should wake.",
            "Scripts can use a persistent `state` object across ticks. Only capabilities found by static scan (`shell`, `fetch`, `patterm.<tool>`, `<mcp>.<tool>`) are available at runtime; `shell`, `fetch`, or `ask`-policy tools prompt the owner once at creation time.",
            "Use trigger { type: 'at', at: '+5m' } (or an ISO timestamp) for one-shot reminders (replaces timer_set), { type: 'every', every: '5m' } for fixed intervals (10s–30d), or { type: 'cron', cron: '30 9 * * mon-fri' } for wall-clock cron schedules.",
            "automation_update refuses changing a script automation's code, args, or project scope in place; delete and recreate to modify them.",
        ])
        .unavailable(is_remote)
        .handle(create);

    registry
        .tool(
            "automation_list",
            "cli.automations",
            "List automations visible in the caller's project or workspace scope.",
        )
        .reads()
        .idempotent()
        .unavailable(is_remote)
        .handle(list);

    registry
        .tool(
            "automation_get",
            "cli.automations",
            "Read a single automation's definition, approved capabilities, persisted state, and latest run.",
        )
        .reads()
        .idempotent()
        .unavailable(is_remote)
        .handle(get);

    registry
        .tool(
            "automation_update",
            "cli.automations",
            "Pause, resume, rename, reschedule, or retarget an automation (script code, args, and project scope are immutable).",
        )
        .idempotent()
        .unavailable(is_remote)
        .handle(update);

    registry
        .tool(
            "automation_delete",
            "cli.automations",
            "Delete an automation and its recorded runs.",
        )
        .destructive()
        .unavailable(is_remote)
        .handle(delete);

    registry
        .tool(
            "automation_run_now",
            "cli.automations",
            "Execute an automation immediately and return its run record.",
        )
        .unavailable(is_remote)
        .handle(run_now);

    registry
        .tool(
            "automation_runs",
            "cli.automations",
            "List recent run records for an automation.",
        )
        .reads()
        .idempotent()
        .unavailable(is_remote)
        .handle(runs);
}

fn is_remote(caller: Option<&Caller>, _availability: &Availability) -> Option<String> {
    caller
        .is_some_and(|caller| caller.session_role == "remote")
        .then(|| "Automation tools only run on the local host".to_owned())
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct CreateArgs {
    name: String,
    project_id: Option<String>,
    trigger: AutomationTrigger,
    timezone: Option<String>,
    expires: Option<String>,
    action: AutomationAction,
    target: Option<AutomationTarget>,
    enabled: Option<bool>,
}

#[derive(Deserialize, JsonSchema, Default)]
#[serde(deny_unknown_fields)]
struct ListArgs {
    project_id: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct IdArgs {
    automation_id: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct RunsArgs {
    automation_id: String,
    limit: Option<i64>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct UpdateArgs {
    automation_id: String,
    name: Option<String>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(extend("x-nullable" = true))]
    project_id: Option<Option<String>>,
    status: Option<AutomationStatus>,
    trigger: Option<AutomationTrigger>,
    timezone: Option<String>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(extend("x-nullable" = true))]
    expires: Option<Option<String>>,
    action: Option<AutomationAction>,
    target: Option<AutomationTarget>,
}

fn present<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Option<String>>, D::Error> {
    Option::<String>::deserialize(deserializer).map(Some)
}

async fn create(call: Call, args: CreateArgs) -> AppResult<Value> {
    let caller = &call.caller;
    // Non-assistant bots must name a user project in their purview rather than
    // attaching automations to their hidden internal project or workspace scope.
    let project_id = if caller.is_bot() {
        let Some(pid) = args.project_id.as_deref() else {
            return Err(AppError::refused(
                "Bots must pass a project_id within their purview",
            ));
        };
        caller.project_for(&call.app.db, Some(pid)).await?
    } else {
        caller
            .project_for(&call.app.db, args.project_id.as_deref())
            .await?
    };
    let creator = if caller.is_assistant() {
        Creator::Bot {
            bot_id: ASSISTANT_BOT_ID.to_owned(),
            process_id: caller.process_id.clone(),
        }
    } else if caller.is_bot() {
        Creator::Bot {
            bot_id: caller
                .bot_id
                .clone()
                .unwrap_or_else(|| ASSISTANT_BOT_ID.to_owned()),
            process_id: caller.process_id.clone(),
        }
    } else {
        Creator::Agent {
            session_id: caller.session_id.clone(),
            process_id: caller.process_id.clone(),
        }
    };
    let created = call
        .app
        .automations
        .create(
            &call.app,
            AutomationCreate {
                name: args.name,
                project_id,
                trigger: args.trigger,
                timezone: args.timezone,
                expires: args.expires,
                action: args.action,
                target: args.target,
                enabled: args.enabled,
            },
            creator,
            Some(caller),
        )
        .await?;
    Ok(serde_json::to_value(created)?)
}

async fn list(call: Call, args: ListArgs) -> AppResult<Value> {
    let caller = &call.caller;
    let project_filter = if caller.has_workspace_scope() {
        match args.project_id.as_deref() {
            Some(pid) => Some(
                caller
                    .project_for(&call.app.db, Some(pid))
                    .await?
                    .unwrap_or_default(),
            ),
            None => None,
        }
    } else if caller.is_bot() {
        match args.project_id.as_deref() {
            Some(pid) => caller.project_for(&call.app.db, Some(pid)).await?,
            None => None,
        }
    } else {
        caller
            .project_for(&call.app.db, args.project_id.as_deref())
            .await?
    };

    let all = call
        .app
        .automations
        .list(&call.app.db, project_filter.as_deref())
        .await?;
    let mut visible = Vec::with_capacity(all.len());
    for record in all {
        if record_visible(&call.app.db, caller, &record).await? {
            visible.push(record);
        }
    }
    Ok(serde_json::to_value(AutomationList {
        automations: visible,
    })?)
}

async fn get(call: Call, args: IdArgs) -> AppResult<Value> {
    let record = scoped_automation(&call, &args.automation_id).await?;
    Ok(serde_json::to_value(record)?)
}

async fn update(call: Call, args: UpdateArgs) -> AppResult<Value> {
    let existing = scoped_automation(&call, &args.automation_id).await?;
    let project_id = match args.project_id {
        Some(Some(pid)) => Some(call.caller.project_for(&call.app.db, Some(&pid)).await?),
        Some(None) => {
            if !call.caller.has_workspace_scope() {
                return Err(AppError::refused(
                    "project agents cannot move an automation to workspace scope",
                ));
            }
            Some(None)
        }
        None => None,
    };
    let _ = existing;
    let updated = call
        .app
        .automations
        .update(
            &call.app,
            &args.automation_id,
            AutomationUpdate {
                name: args.name,
                project_id,
                status: args.status,
                trigger: args.trigger,
                timezone: args.timezone,
                expires: args.expires,
                action: args.action,
                target: args.target,
            },
        )
        .await?;
    Ok(serde_json::to_value(updated)?)
}

async fn delete(call: Call, args: IdArgs) -> AppResult<Value> {
    let _ = scoped_automation(&call, &args.automation_id).await?;
    call.app
        .automations
        .delete(&call.app, &args.automation_id)
        .await?;
    Ok(serde_json::to_value(AutomationDeleted { ok: true })?)
}

async fn run_now(call: Call, args: IdArgs) -> AppResult<Value> {
    let _ = scoped_automation(&call, &args.automation_id).await?;
    let run: AutomationRunRecord = call
        .app
        .automations
        .run_now(&call.app, &args.automation_id)
        .await?;
    Ok(serde_json::to_value(run)?)
}

async fn runs(call: Call, args: RunsArgs) -> AppResult<Value> {
    let _ = scoped_automation(&call, &args.automation_id).await?;
    let list = call
        .app
        .automations
        .runs(&call.app.db, &args.automation_id, args.limit.unwrap_or(50))
        .await?;
    Ok(serde_json::to_value(AutomationRuns { runs: list })?)
}

async fn scoped_automation(call: &Call, automation_id: &str) -> AppResult<AutomationRecord> {
    let record = call
        .app
        .automations
        .get(&call.app.db, automation_id)
        .await
        .map_err(|err| {
            if err.status_code() == axum::http::StatusCode::NOT_FOUND {
                AppError::refused(format!("unknown automation: {automation_id}"))
            } else {
                err
            }
        })?;
    if !record_visible(&call.app.db, &call.caller, &record).await? {
        return Err(AppError::refused(
            "automation is outside the current caller scope",
        ));
    }
    Ok(record)
}

async fn record_visible(
    db: &Database,
    caller: &Caller,
    record: &AutomationRecord,
) -> AppResult<bool> {
    if caller.has_workspace_scope() {
        return Ok(true);
    }
    if caller.is_bot() {
        let bot_id = caller.bot_id.as_deref().unwrap_or(ASSISTANT_BOT_ID);
        if let Some(pid) = record.project_id.as_deref() {
            return Ok(bot_purview(db, bot_id).await?.allows(pid));
        }
        return Ok(record.created_by.id.as_deref() == Some(bot_id));
    }
    Ok(record.project_id.as_deref() == Some(caller.project_id.as_str()))
}

#[allow(dead_code)]
fn _unused_json_marker() -> Value {
    json!({})
}
