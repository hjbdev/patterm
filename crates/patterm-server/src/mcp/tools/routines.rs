//! Routine tools: agents schedule recurring and one-off runs in their own
//! project; the assistant and workspace routines reach every project, or
//! none for a workspace routine.

use patterm_protocol::changes::ChangeTopic;
use patterm_protocol::routines::{
    RoutineChanges, RoutineDelivery, RoutineHarness, RoutineList, RoutineRecord, RoutineRunRecord,
    RoutineRuns,
};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::app::App;
use crate::database::Database;
use crate::error::AppResult;
use crate::mcp::{Call, Registry, refused};
use crate::routines::{Actor, MAX_ONCE_AHEAD_MS, Problem, Routines, Within};

const HOST_NOTE: &str = "Pass host, a paired host's name, to save or read routines on that host in the project linked with yours. They are owned by that host and run there, and routine IDs are that host's. Its worktree IDs come from host_read worktree_list.";
const USAGE_NOTES: [&str; 7] = [
    "A routine starts a fresh agent on the chosen days and time. The run uses the harness's native permissions; nothing in a routine changes them, and a run that stops on a permission prompt waits for the user.",
    "Each run must call report_to_parent when finished. That completes the run; Patterm stops the session after it has been idle for 10 minutes.",
    "Choose either a preset or a model with optional reasoning and service_tier, as spawn_agent accepts.",
    "Agents create and manage routines in their own project. The assistant and workspace routines may pass project_id, or null for a workspace routine.",
    "Create routines only when the user asks for recurring work; tell them what you scheduled and when it next runs.",
    "For a single later run, use routine_schedule_once.",
    HOST_NOTE,
];
const ONCE_NOTES: [&str; 6] = [
    "Starts a fresh agent once, later, instead of keeping this one waiting. Use it to hand off follow-up work, such as checking a deploy in an hour, so a long-idle agent does not have to resume on a cold cache.",
    "The new agent knows only the prompt. Make it stand alone: the goal, what is done so far, the branch, files, PR or URLs involved, and what to report. It can read your conversation with get_conversation_output if something is missing.",
    "Pass worktree_id to start it in your worktree. Its report goes to the user, not to you.",
    "Pass in_minutes, or run_at as an ISO time with an offset. It runs within a year; a project holds at most 20 waiting one-off runs.",
    "Choose either a preset or a model with optional reasoning and service_tier, as spawn_agent accepts. Tell the user what you scheduled and when.",
    HOST_NOTE,
];
const UPDATE_NOTES: [&str; 2] = [
    "Changing harness clears preset, model, reasoning, and service_tier unless you pass new ones.",
    HOST_NOTE,
];
const HOST_NOTES: [&str; 1] = [HOST_NOTE];
const CHANGES_ROUTINES: &[ChangeTopic] = &[ChangeTopic::Routines];

pub fn register(registry: &mut Registry) {
    registry
        .tool(
            "routine_list",
            "routine",
            "List scheduled routines with their next run and latest run.",
        )
        .usage(&USAGE_NOTES)
        .reads()
        .handle(list);
    registry
        .tool(
            "routine_get",
            "routine",
            "Read one routine, including its prompt and launch settings.",
        )
        .usage(&HOST_NOTES)
        .reads()
        .handle(get);
    registry
        .tool(
            "routine_create",
            "routine",
            "Schedule a routine: an agent that starts on chosen weekdays at a local time with a prompt.",
        )
        .usage(&USAGE_NOTES)
        .changes(CHANGES_ROUTINES)
        .handle(create);
    registry
        .tool(
            "routine_schedule_once",
            "routine",
            "Schedule a fresh agent to run once, later, with a prompt. It reports to the user and appears under Scheduled.",
        )
        .usage(&ONCE_NOTES)
        .changes(CHANGES_ROUTINES)
        .handle(schedule_once);
    registry
        .tool(
            "routine_update",
            "routine",
            "Change a routine. Pass only the fields to change; set enabled false to pause it.",
        )
        .usage(&UPDATE_NOTES)
        .changes(CHANGES_ROUTINES)
        .handle(update);
    registry
        .tool(
            "routine_delete",
            "routine",
            "Delete a routine and its run history. Running agents keep running.",
        )
        .usage(&HOST_NOTES)
        .destructive()
        .changes(CHANGES_ROUTINES)
        .handle(delete);
    // Runs start only on the host that owns the routine.
    registry
        .tool(
            "routine_run_now",
            "routine",
            "Start a run of a routine immediately, outside its schedule.",
        )
        .changes(&[ChangeTopic::Routines, ChangeTopic::Workbench])
        .precheck(|args| {
            args.get("host").is_some().then_some(
                "routine_run_now cannot start a run on another host. Routines there run on their schedule; ask the user to run one now.",
            )
        })
        .handle(run_now);
    registry
        .tool(
            "routine_runs",
            "routine",
            "List a routine's runs, newest first, with each report excerpt and session.",
        )
        .usage(&HOST_NOTES)
        .reads()
        .handle(runs);
    registry
        .tool(
            "routine_log",
            "routine",
            "Page through recent routine reports, newest first, across routines or for one routine. Skipped runs are left out.",
        )
        .usage(&HOST_NOTES)
        .reads()
        .handle(log);
    registry
        .tool(
            "routine_run",
            "routine",
            "Read one routine run, including its full report.",
        )
        .usage(&HOST_NOTES)
        .changes(&[])
        .handle(run);
}

#[derive(Clone, Copy, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
enum Harness {
    Claude,
    Codex,
    Opencode,
    Agy,
}

impl From<Harness> for RoutineHarness {
    fn from(harness: Harness) -> Self {
        match harness {
            Harness::Claude => Self::Claude,
            Harness::Codex => Self::Codex,
            Harness::Opencode => Self::Opencode,
            Harness::Agy => Self::Agy,
        }
    }
}

#[derive(Clone, Copy, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
enum Delivery {
    Notification,
    Assistant,
    Bot,
    None,
}

impl From<Delivery> for RoutineDelivery {
    fn from(delivery: Delivery) -> Self {
        match delivery {
            Delivery::Notification => Self::Notification,
            Delivery::Assistant => Self::Assistant,
            Delivery::Bot => Self::Bot,
            Delivery::None => Self::None,
        }
    }
}

/// A field that is present, even as null.
fn present<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Option<String>>, D::Error> {
    Option::<String>::deserialize(deserializer).map(Some)
}

/// The launch and delivery fields every routine tool that saves one takes.
#[derive(Deserialize, JsonSchema)]
struct Launch {
    /// Agent CLI to start (harness_list).
    harness: Option<Harness>,
    /// Preset name (harness_presets); null for a model or the harness default.
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(extend("x-nullable" = true))]
    preset: Option<Option<String>>,
    /// Model ID (harness_models), instead of a preset.
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(extend("x-nullable" = true))]
    model: Option<Option<String>>,
    /// Effort level for the model.
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(extend("x-nullable" = true))]
    reasoning: Option<Option<String>>,
    /// Codex only: priority (Fast) or default.
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(extend("x-nullable" = true))]
    service_tier: Option<Option<String>>,
    /// On report: notify the user, let the assistant or a specific bot filter it (problems still notify; no_findings stays quiet), or nothing.
    delivery: Option<Delivery>,
    /// Target bot ID when delivery is bot. Must cover the routine's project (or all projects for a workspace routine).
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(extend("x-nullable" = true))]
    delivery_bot_id: Option<Option<String>>,
    /// Worktree to start each run in (worktree_list).
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(extend("x-nullable" = true))]
    worktree_id: Option<Option<String>>,
}

impl Launch {
    fn into_changes(self, changes: &mut RoutineChanges) {
        changes.harness = self.harness.map(Into::into);
        changes.preset = self.preset;
        changes.model = self.model;
        changes.reasoning = self.reasoning;
        changes.service_tier = self.service_tier;
        changes.delivery = self.delivery.map(Into::into);
        changes.delivery_bot_id = self.delivery_bot_id;
        changes.worktree_id = self.worktree_id;
    }
}

/// A routine's fields, as `routine_create` and `routine_update` take them.
#[derive(Deserialize, JsonSchema)]
struct Fields {
    /// Runs on schedule when true; routine_run_now works while paused.
    enabled: Option<bool>,
    /// Project of its runs. Null is a workspace routine reading every project; only the user, the assistant and workspace routines choose this.
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(extend("x-nullable" = true))]
    project_id: Option<Option<String>>,
    /// Weekdays: 0 Sunday to 6 Saturday.
    #[schemars(inner(range(min = 0, max = 6)))]
    days: Option<Vec<i64>>,
    /// Local time, HH:MM, 24-hour.
    time: Option<String>,
    /// IANA zone, such as Europe/London; defaults to the server's.
    timezone: Option<String>,
    /// Task for each run. Fills in {{date}}, {{weekday}}, {{since}} (last successful run) and {{last_run_at}}.
    #[schemars(length(max = 20000))]
    prompt: Option<String>,
    #[serde(flatten)]
    launch: Launch,
    /// ISO time with offset: run once then instead of on days. Null repeats again.
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(extend("x-nullable" = true))]
    run_at: Option<Option<String>>,
    /// A paired host to run this on, instead of this host.
    host: Option<String>,
}

impl Fields {
    fn into_changes(self, name: Option<String>) -> RoutineChanges {
        let mut changes = RoutineChanges {
            name,
            enabled: self.enabled,
            project_id: self.project_id,
            days: self.days,
            time: self.time,
            timezone: self.timezone,
            prompt: self.prompt,
            run_at: self.run_at,
            ..RoutineChanges::default()
        };
        self.launch.into_changes(&mut changes);
        changes
    }
}

// Flattened fields can't deny unknown ones in serde; the schema does.
#[derive(Deserialize, JsonSchema)]
#[schemars(extend("additionalProperties" = false))]
struct Create {
    #[schemars(length(max = 120))]
    name: String,
    #[serde(flatten)]
    fields: Fields,
}

// Flattened fields can't deny unknown ones in serde; the schema does.
#[derive(Deserialize, JsonSchema)]
#[schemars(extend("additionalProperties" = false))]
struct Update {
    routine_id: String,
    #[schemars(length(max = 120))]
    name: Option<String>,
    #[serde(flatten)]
    fields: Fields,
}

// Flattened fields can't deny unknown ones in serde; the schema does.
#[derive(Deserialize, JsonSchema)]
#[schemars(extend("additionalProperties" = false))]
struct ScheduleOnce {
    #[schemars(length(max = 120))]
    name: String,
    /// Project of its runs. Null is a workspace routine reading every project; only the user, the assistant and workspace routines choose this.
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(extend("x-nullable" = true))]
    project_id: Option<Option<String>>,
    /// IANA zone, such as Europe/London; defaults to the server's.
    timezone: Option<String>,
    /// Task for each run. Fills in {{date}}, {{weekday}}, {{since}} (last successful run) and {{last_run_at}}.
    #[schemars(length(max = 20000))]
    prompt: String,
    #[serde(flatten)]
    launch: Launch,
    /// Minutes from now. Use this or run_at.
    #[schemars(range(min = 1))]
    in_minutes: Option<i64>,
    /// ISO time with an offset, such as 2026-10-07T09:00:00+01:00. Use this or in_minutes.
    run_at: Option<String>,
    /// A paired host to run this on, instead of this host.
    host: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct List {
    /// Only for the user, the assistant, and workspace routines.
    project_id: Option<String>,
    /// A paired host to run this on, instead of this host.
    host: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct RoutineId {
    routine_id: String,
    /// A paired host to run this on, instead of this host.
    host: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct RunNow {
    routine_id: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Runs {
    routine_id: String,
    #[serde(default = "twenty")]
    #[schemars(range(min = 1, max = 100), extend("default" = 20))]
    limit: i64,
    /// A paired host to run this on, instead of this host.
    host: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Log {
    routine_id: Option<String>,
    #[serde(default = "twenty")]
    #[schemars(range(min = 1, max = 100), extend("default" = 20))]
    limit: i64,
    #[serde(default)]
    #[schemars(range(min = 0), extend("default" = 0))]
    offset: i64,
    /// A paired host to run this on, instead of this host.
    host: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct RunId {
    run_id: String,
    /// A paired host to run this on, instead of this host.
    host: Option<String>,
}

fn twenty() -> i64 {
    20
}

/// Who calls, and which projects its routines may be in.
struct Scope {
    session_id: String,
    project_id: String,
    /// The assistant and workspace routines reach every project.
    workspace: bool,
}

impl Scope {
    fn within(&self) -> Within<'_> {
        if self.workspace {
            Within::Workspace
        } else {
            Within::Project(&self.project_id)
        }
    }
}

fn scope(call: &Call) -> AppResult<Scope> {
    // Routines would run where nobody sees them, in a bot's private project.
    if call.caller.is_bot() {
        return Err(refused("Bots can't manage routines yet"));
    }
    Ok(Scope {
        session_id: call.caller.session_id.clone(),
        project_id: call.caller.project_id.clone(),
        workspace: call.caller.has_workspace_scope(),
    })
}

/// A call with `host` is forwarded to that host by the registry's router
/// (`tools::hosts::route`) before it gets here. One that does get here came
/// from another host, and goes no further.
fn on_host(tool: &str, host: Option<&str>) -> AppResult<()> {
    match host {
        None => Ok(()),
        Some(_) => Err(refused(format!(
            "{tool}: only agents in a linked project can use routines on other hosts"
        ))),
    }
}

tokio::task_local! {
    /// The agent on a paired host a routine tool is running for.
    static REMOTE_ACTOR: Actor;
}

/// Who a routine is created by: the calling agent, or the paired host's
/// agent it runs for.
fn actor(scope: &Scope) -> Actor {
    REMOTE_ACTOR
        .try_with(Clone::clone)
        .unwrap_or_else(|_| Actor::Agent {
            session_id: scope.session_id.clone(),
        })
}

/// Runs a routine tool for an agent on a paired host (`agents.routine`), as
/// the TypeScript server's `mcp.call(tool, args, {remote})` did: as a remote
/// caller scoped to the linked project, recording that agent as the
/// creator. The routine is saved and owned on this host.
pub async fn serve_remote(app: &App, call: crate::cross_host::RoutineCall) -> AppResult<Value> {
    let host = &call.host.name;
    let actor = Actor::Remote {
        id: format!("{host}:{}", call.agent.session_id),
        name: format!("{} on {host}", call.agent.name),
        process_id: call
            .agent
            .process_id
            .as_ref()
            .map(|process_id| format!("{host}:{process_id}")),
    };
    let caller = std::sync::Arc::new(
        crate::cross_host::remote_caller(&app.db, &call.host, &call.project_id).await?,
    );
    let tools = app.mcp_tools.clone();
    let run = Call {
        app: app.clone(),
        caller,
        tools: crate::mcp::Tools::clone(&tools),
    };
    let result = REMOTE_ACTOR
        .scope(actor, tools.call_public(&call.tool, call.arguments, run))
        .await?;
    Ok(serde_json::from_str(result.get())?)
}

/// The routine, when the caller may reach it.
async fn scoped(
    db: &Database,
    tool: &str,
    scope: &Scope,
    routines: &Routines,
    routine_id: &str,
) -> AppResult<RoutineRecord> {
    let routine = routines
        .get(db, routine_id)
        .await
        .map_err(|problem| problem.for_tool(tool))?;
    if !scope.workspace && routine.project_id.as_deref() != Some(scope.project_id.as_str()) {
        return Err(refused("routine is outside the current caller scope"));
    }
    Ok(routine)
}

/// A routine can move between projects, but its runs stay with the project
/// they ran in, so a project agent sees only its own project's runs.
fn run_visible(scope: &Scope, run: &RoutineRunRecord) -> bool {
    scope.workspace || run.project_id.as_deref() == Some(scope.project_id.as_str())
}

fn with_visible_runs(scope: &Scope, mut routine: RoutineRecord) -> RoutineRecord {
    routine.last_run = routine.last_run.filter(|run| run_visible(scope, run));
    routine.waiting_run = routine.waiting_run.filter(|run| run_visible(scope, run));
    routine
}

/// Project agents may only place routines in their own project.
fn project_for(
    scope: &Scope,
    requested: Option<Option<String>>,
) -> AppResult<Option<Option<String>>> {
    if scope.workspace {
        return Ok(requested);
    }
    if let Some(requested) = &requested
        && requested.as_deref() != Some(scope.project_id.as_str())
    {
        return Err(refused(
            "Agents can only create routines in their own project",
        ));
    }
    Ok(Some(Some(scope.project_id.clone())))
}

async fn list(call: Call, args: List) -> AppResult<RoutineList> {
    on_host("routine_list", args.host.as_deref())?;
    let scope = scope(&call)?;
    let routines = &call.app.routines;
    let failed = |problem: Problem| problem.for_tool("routine_list");
    if !scope.workspace {
        let listed = routines
            .list(&call.app.db, Some(&scope.project_id))
            .await
            .map_err(failed)?;
        return Ok(RoutineList {
            routines: listed
                .into_iter()
                .map(|routine| with_visible_runs(&scope, routine))
                .collect(),
        });
    }
    let project_id = args.project_id.filter(|id| !id.is_empty());
    Ok(RoutineList {
        routines: routines
            .list(&call.app.db, project_id.as_deref())
            .await
            .map_err(failed)?,
    })
}

async fn get(call: Call, args: RoutineId) -> AppResult<RoutineRecord> {
    on_host("routine_get", args.host.as_deref())?;
    let scope = scope(&call)?;
    let routine = scoped(
        &call.app.db,
        "routine_get",
        &scope,
        &call.app.routines,
        &args.routine_id,
    )
    .await?;
    Ok(with_visible_runs(&scope, routine))
}

async fn create(call: Call, args: Create) -> AppResult<RoutineRecord> {
    on_host("routine_create", args.fields.host.as_deref())?;
    let scope = scope(&call)?;
    let mut changes = args.fields.into_changes(Some(args.name));
    changes.project_id = project_for(&scope, changes.project_id)?;
    let actor = actor(&scope);
    call.app
        .routines
        .create(&call.app, changes, &actor)
        .await
        .map_err(|problem| problem.for_tool("routine_create"))
}

async fn schedule_once(call: Call, args: ScheduleOnce) -> AppResult<RoutineRecord> {
    const TOOL: &str = "routine_schedule_once";
    on_host(TOOL, args.host.as_deref())?;
    let scope = scope(&call)?;
    let run_at = match (args.in_minutes, args.run_at) {
        (Some(minutes), None) => {
            if minutes > MAX_ONCE_AHEAD_MS / 60_000 {
                return Err(Problem::Invalid {
                    field: "in_minutes",
                    problem: format!("must be at most {}", MAX_ONCE_AHEAD_MS / 60_000),
                }
                .for_tool(TOOL));
            }
            let at = jiff::Timestamp::now().as_millisecond() + minutes * 60_000;
            crate::routines::schedule::iso(at)
        }
        (None, Some(run_at)) => Some(run_at),
        _ => return Err(refused("Pass either run_at or in_minutes")),
    };
    let mut changes = RoutineChanges {
        name: Some(args.name),
        enabled: Some(true),
        project_id: args.project_id,
        days: Some(Vec::new()),
        timezone: args.timezone,
        prompt: Some(args.prompt),
        run_at: Some(run_at),
        ..RoutineChanges::default()
    };
    args.launch.into_changes(&mut changes);
    changes.project_id = project_for(&scope, changes.project_id)?;
    let actor = actor(&scope);
    call.app
        .routines
        .create(&call.app, changes, &actor)
        .await
        .map_err(|problem| problem.for_tool(TOOL))
}

async fn update(call: Call, args: Update) -> AppResult<RoutineRecord> {
    const TOOL: &str = "routine_update";
    on_host(TOOL, args.fields.host.as_deref())?;
    let scope = scope(&call)?;
    let routines = &call.app.routines;
    scoped(&call.app.db, TOOL, &scope, routines, &args.routine_id).await?;
    let mut changes = args.fields.into_changes(args.name);
    if changes.project_id.is_some() {
        changes.project_id = project_for(&scope, changes.project_id)?;
    }
    let updated = routines
        .update(&call.app, &args.routine_id, changes, scope.within())
        .await
        .map_err(|problem| problem.for_tool(TOOL))?;
    Ok(with_visible_runs(&scope, updated))
}

async fn delete(call: Call, args: RoutineId) -> AppResult<Value> {
    const TOOL: &str = "routine_delete";
    on_host(TOOL, args.host.as_deref())?;
    let scope = scope(&call)?;
    let routines = &call.app.routines;
    let routine = scoped(&call.app.db, TOOL, &scope, routines, &args.routine_id).await?;
    routines
        .delete(&call.app, &routine.routine_id, scope.within())
        .await
        .map_err(|problem| problem.for_tool(TOOL))?;
    Ok(json!({ "ok": true }))
}

async fn run_now(call: Call, args: RunNow) -> AppResult<RoutineRunRecord> {
    const TOOL: &str = "routine_run_now";
    let scope = scope(&call)?;
    let routines = &call.app.routines;
    let routine = scoped(&call.app.db, TOOL, &scope, routines, &args.routine_id).await?;
    routines
        .run_now(&call.app, &routine.routine_id, scope.within())
        .await
        .map_err(|problem| problem.for_tool(TOOL))
}

async fn runs(call: Call, args: Runs) -> AppResult<RoutineRuns> {
    const TOOL: &str = "routine_runs";
    on_host(TOOL, args.host.as_deref())?;
    let scope = scope(&call)?;
    let routines = &call.app.routines;
    scoped(&call.app.db, TOOL, &scope, routines, &args.routine_id).await?;
    let runs = routines
        .runs(&call.app.db, &args.routine_id, args.limit)
        .await
        .map_err(|problem| problem.for_tool(TOOL))?;
    Ok(RoutineRuns {
        runs: runs
            .into_iter()
            .filter(|run| run_visible(&scope, run))
            .collect(),
    })
}

async fn log(call: Call, args: Log) -> AppResult<RoutineRuns> {
    const TOOL: &str = "routine_log";
    on_host(TOOL, args.host.as_deref())?;
    let scope = scope(&call)?;
    let routines = &call.app.routines;
    let routine_id = args.routine_id.filter(|id| !id.is_empty());
    if let Some(routine_id) = &routine_id {
        scoped(&call.app.db, TOOL, &scope, routines, routine_id).await?;
    }
    let project_id = (!scope.workspace).then_some(scope.project_id.as_str());
    Ok(RoutineRuns {
        runs: routines
            .reports(
                &call.app.db,
                args.limit,
                args.offset,
                routine_id.as_deref(),
                project_id,
            )
            .await
            .map_err(|problem| problem.for_tool(TOOL))?,
    })
}

async fn run(call: Call, args: RunId) -> AppResult<RoutineRunRecord> {
    const TOOL: &str = "routine_run";
    on_host(TOOL, args.host.as_deref())?;
    let scope = scope(&call)?;
    let routines = &call.app.routines;
    let run = routines
        .get_run(&call.app.db, &args.run_id)
        .await
        .map_err(|problem| problem.for_tool(TOOL))?;
    scoped(&call.app.db, TOOL, &scope, routines, &run.routine_id).await?;
    if !run_visible(&scope, &run) {
        return Err(refused("routine run is outside the current caller scope"));
    }
    Ok(run)
}
