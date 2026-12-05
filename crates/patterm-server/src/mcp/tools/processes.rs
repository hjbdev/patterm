//! Agents' shells and commands: start, list, read, type into, stop, close.
//! Integrated agents' conversations are read and prompted from M4; paired
//! hosts' agents are listed from M7.

use std::collections::HashMap;
use std::time::Duration;

use axum::http::StatusCode;
use patterm_protocol::processes::CreateProcess;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::app::App;
use crate::database::Database;
use crate::error::{AppError, AppResult};
use crate::hosts::HostError;
use crate::mcp::listing::{label_name, label_names};
use crate::mcp::{Call, Registry, refused};
use crate::processes;
use crate::time::now_iso;

pub fn register(registry: &mut Registry) {
    registry
        .tool("spawn_process", "cli.process", "Spawn a terminal or command process.")
        .usage(&[
            "Processes are children of the calling agent: they nest under it and close when it closes.",
            "Pass detached: true to open the process as a regular tab that outlives the calling agent.",
            "Only spawn detached processes when the user has specifically asked for one; never detach on your own initiative.",
        ])
        .handle(spawn);
    registry
        .tool(
            "list_processes",
            "cli.process",
            "List visible processes. Use this before messaging or reading another process.",
        )
        .usage(&[
            "Lists running processes by default. Pass status all to include exited and closed ones, such as agents to resume.",
            "Agents come first, then other processes, each newest first. At most limit rows (default 100) are returned; omitted counts the rest.",
            "Agents on paired hosts whose project is linked with yours follow, addressed as host:process with a host field. Read them with the usual read tools and message them with send_message; you cannot control them. unavailable_hosts lists linked hosts that did not answer.",
        ])
        .reads()
        .handle(list);
    registry
        .tool(
            "get_process_status",
            "cli.process",
            "Return process status.",
        )
        .reads()
        .handle(status);
    registry
        .tool(
            "get_process_output",
            "cli.process",
            "Read a process once: the rendered terminal viewport, or the end of an Integrated agent conversation as text.",
        )
        .usage(&[
            "A point-in-time read of the end of the output, not a durable transcript or final-answer transport. To read what an agent said, use get_conversation_output.",
            "Integrated agents return their recent conversation as [user], [assistant], [tool], and [notice] lines with mode conversation; max_lines and max_bytes keep the end.",
            "Do not loop get_process_output while waiting; use report timers for delegated agents and idle timers only for quietness/readiness checks.",
        ])
        .reads()
        .handle(output);
    registry
        .tool(
            "search_output",
            "cli.process",
            "Search process output: the terminal viewport, or the conversation text of an Integrated agent.",
        )
        .reads()
        .handle(search);
    registry
        .tool("get_process_ports", "cli.process", "Return port sightings.")
        .reads()
        .handle(ports);
    // Input changes no stored state; the activity that follows is reported
    // by the terminal.
    registry
        .tool(
            "send_input",
            "cli.process",
            "Send text, paste, or key input to a process.",
        )
        .destructive()
        .changes(&[])
        .handle(send_input);
    registry
        .tool(
            "restart_process",
            "cli.process",
            "Restart a persistent process.",
        )
        .destructive()
        .handle(async |call: Call, args: ProcessId| {
            let process_id = call.caller.process_for(&call.app.db, &args.process_id).await?;
            processes::restart(&call.app, &process_id).await
        });
    registry
        .tool("stop_process", "cli.process", "Stop a process.")
        .destructive()
        .handle(async |call: Call, args: ProcessId| {
            let process_id = call.caller.process_for(&call.app.db, &args.process_id).await?;
            processes::stop(&call.app, &process_id).await
        });
    registry
        .tool("close_process", "cli.process", "Close a process entry.")
        .usage(&["Keep a reported child such as a reviewer open while its review loop may still need follow-ups; close it once the work is settled."])
        .destructive()
        .handle(async |call: Call, args: ProcessId| {
            let process_id = call.caller.process_for(&call.app.db, &args.process_id).await?;
            processes::close(&call.app, &process_id).await
        });
    registry
        .tool("rename_process", "cli.process", "Rename a process.")
        .handle(rename);
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
enum SpawnKind {
    Terminal,
    #[default]
    Command,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Spawn {
    #[serde(default)]
    kind: SpawnKind,
    #[serde(default)]
    argv: Vec<String>,
    name: Option<String>,
    working_dir: Option<String>,
    #[serde(default)]
    shell: bool,
    #[serde(default)]
    detached: bool,
    project_id: Option<String>,
    #[serde(default)]
    #[schemars(extend("x-nullable" = true, "default" = null))]
    worktree_id: Option<String>,
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
enum ListStatus {
    #[default]
    Running,
    All,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct List {
    kind: Option<String>,
    #[schemars(length(min = 1))]
    project_id: Option<String>,
    #[serde(default)]
    status: ListStatus,
    #[serde(default = "hundred")]
    #[schemars(range(max = 500), extend("exclusiveMinimum" = 0))]
    limit: i64,
}

fn hundred() -> i64 {
    100
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ProcessId {
    #[schemars(length(min = 1))]
    process_id: String,
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
enum OutputMode {
    #[default]
    Grid,
    Stream,
}

impl OutputMode {
    fn as_str(self) -> &'static str {
        match self {
            Self::Grid => "grid",
            Self::Stream => "stream",
        }
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Output {
    #[schemars(length(min = 1))]
    process_id: String,
    #[serde(default)]
    mode: OutputMode,
    #[serde(default)]
    #[allow(dead_code)]
    since_offset: u64,
    #[schemars(extend("exclusiveMinimum" = 0))]
    max_bytes: Option<i64>,
    #[schemars(extend("exclusiveMinimum" = 0))]
    max_lines: Option<i64>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Search {
    #[schemars(length(min = 1))]
    process_id: String,
    #[schemars(length(min = 1))]
    pattern: String,
    #[serde(default = "ten")]
    #[schemars(extend("exclusiveMinimum" = 0))]
    limit: i64,
}

fn ten() -> i64 {
    10
}

#[derive(Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
enum InputKind {
    Text,
    Paste,
    Key,
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
enum TailMode {
    #[default]
    None,
    Stream,
    Grid,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct SendInput {
    #[schemars(length(min = 1))]
    process_id: String,
    kind: InputKind,
    text: Option<String>,
    key: Option<String>,
    submit: Option<bool>,
    #[serde(default)]
    wait_ms: u64,
    #[serde(default)]
    tail_mode: TailMode,
    #[serde(default = "tail_bytes")]
    #[schemars(extend("exclusiveMinimum" = 0))]
    tail_max_bytes: i64,
}

fn tail_bytes() -> i64 {
    8_000
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Rename {
    #[schemars(length(min = 1))]
    process_id: String,
    #[schemars(length(min = 1))]
    name: String,
}

/// A process as the CLI tools list it.
#[derive(Debug, Serialize)]
pub struct CliProcess {
    pub process_id: String,
    pub name: String,
    pub kind: String,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_current: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_process_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub activity: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub waiting_for: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status_label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i64>,
}

/// An agent's session and its process, newest session first.
#[derive(sqlx::FromRow)]
struct SessionRow {
    process_id: String,
    title: Option<String>,
    harness: Option<String>,
    exited_at: Option<String>,
    exit_code: Option<i64>,
    parent_process_id: Option<String>,
    process_status: Option<String>,
    activity: Option<String>,
    updated_at: Option<String>,
    status_label_id: Option<String>,
}

#[derive(sqlx::FromRow)]
struct ProcessRow {
    id: String,
    parent_process_id: Option<String>,
    kind: String,
    name: String,
    status: String,
}

macro_rules! session_rows {
    ($where:literal) => {
        concat!(
            "select sessions.process_id, sessions.title, sessions.harness, sessions.exited_at,
                    sessions.exit_code, processes.parent_process_id,
                    processes.status as process_status, processes.activity, processes.updated_at,
                    processes.status_label_id
             from sessions left join processes on processes.id = sessions.process_id
             where sessions.process_id is not null ",
            $where
        )
    };
}

/// An agent: its process's status while it runs, else whether its session
/// ended. Its activity shows only while it runs.
fn agent_row(
    row: SessionRow,
    current: Option<&str>,
    labels: &HashMap<String, String>,
) -> CliProcess {
    let status = match row.process_status {
        Some(status) if status != "running" => status,
        _ if row.exited_at.is_some() => "exited".to_owned(),
        _ => "running".to_owned(),
    };
    let running = status == "running";
    let activity = row.activity.filter(|_| running);
    // The question itself arrives with M4's `asking`.
    let waiting_for = activity
        .clone()
        .filter(|activity| activity == "permission" || activity == "question");
    CliProcess {
        is_current: (Some(row.process_id.as_str()) == current).then_some(true),
        name: row
            .title
            .or(row.harness)
            .unwrap_or_else(|| "agent".to_owned()),
        process_id: row.process_id,
        kind: "agent".to_owned(),
        status,
        parent_process_id: row.parent_process_id,
        activity,
        waiting_for,
        updated_at: row.updated_at.filter(|_| running),
        status_label: label_name(row.status_label_id.as_deref(), running, labels),
        exit_code: row.exit_code,
    }
}

fn process_row(row: ProcessRow, current: Option<&str>) -> CliProcess {
    CliProcess {
        is_current: (Some(row.id.as_str()) == current).then_some(true),
        process_id: row.id,
        name: row.name,
        kind: row.kind,
        status: row.status,
        parent_process_id: row.parent_process_id,
        activity: None,
        waiting_for: None,
        updated_at: None,
        status_label: None,
        exit_code: None,
    }
}

/// One process, agent or not; `unknown` when neither.
pub async fn find(db: &Database, process_id: &str) -> AppResult<CliProcess> {
    let session = sqlx::query_as::<_, SessionRow>(session_rows!(
        "and sessions.process_id = ? order by sessions.started_at desc limit 1"
    ))
    .bind(process_id)
    .fetch_optional(db.read())
    .await?;
    if let Some(session) = session {
        let labels = label_names(db, session.status_label_id.is_some()).await?;
        return Ok(agent_row(session, None, &labels));
    }
    let process = sqlx::query_as::<_, ProcessRow>(
        "select id, parent_process_id, kind, name, status from processes
         where id = ? and kind != 'agent' limit 1",
    )
    .bind(process_id)
    .fetch_optional(db.read())
    .await?;
    Ok(match process {
        Some(process) => process_row(process, None),
        None => CliProcess {
            process_id: process_id.to_owned(),
            name: process_id.to_owned(),
            kind: "unknown".to_owned(),
            status: "unknown".to_owned(),
            is_current: None,
            parent_process_id: None,
            activity: None,
            waiting_for: None,
            updated_at: None,
            status_label: None,
            exit_code: None,
        },
    })
}

/// A page of a project's agents, then its other processes, each newest
/// first, and how many there are in all. `running` keeps the running ones
/// and the caller.
async fn page(
    db: &Database,
    project_id: &str,
    kind: Option<&str>,
    running: bool,
    current: Option<&str>,
    limit: i64,
) -> AppResult<(Vec<CliProcess>, i64)> {
    let agents = kind.is_none_or(|kind| kind == "agent");
    let others = kind.is_none_or(|kind| kind != "agent");
    let other_kind = kind.filter(|kind| *kind != "agent");
    let running = if running { 1 } else { 0 };
    let mut rows = Vec::new();
    if agents {
        let sessions = sqlx::query_as::<_, SessionRow>(session_rows!(
            "and sessions.project_id = ?
             and (? = 0 or ((processes.status is null or processes.status = 'running')
                            and sessions.exited_at is null)
                  or sessions.process_id = ?)
             order by sessions.started_at desc limit ?"
        ))
        .bind(project_id)
        .bind(running)
        .bind(current)
        .bind(limit)
        .fetch_all(db.read())
        .await?;
        let labels = label_names(
            db,
            sessions.iter().any(|row| row.status_label_id.is_some()),
        )
        .await?;
        rows.extend(
            sessions
                .into_iter()
                .map(|row| agent_row(row, current, &labels)),
        );
    }
    let remaining = limit - rows.len() as i64;
    if others && remaining > 0 {
        let processes = sqlx::query_as::<_, ProcessRow>(
            "select id, parent_process_id, kind, name, status from processes
             where kind != 'agent' and project_id = ? and (? is null or kind = ?)
               and (? = 0 or status = 'running' or id = ?)
             order by created_at desc limit ?",
        )
        .bind(project_id)
        .bind(other_kind)
        .bind(other_kind)
        .bind(running)
        .bind(current)
        .bind(remaining)
        .fetch_all(db.read())
        .await?;
        rows.extend(processes.into_iter().map(|row| process_row(row, current)));
    }
    let mut total = rows.len() as i64;
    if total >= limit {
        let mut counted = 0;
        if agents {
            counted += sqlx::query_scalar::<_, i64>(
                "select count(*) from sessions
                 left join processes on processes.id = sessions.process_id
                 where sessions.process_id is not null and sessions.project_id = ?
                   and (? = 0 or ((processes.status is null or processes.status = 'running')
                                  and sessions.exited_at is null)
                        or sessions.process_id = ?)",
            )
            .bind(project_id)
            .bind(running)
            .bind(current)
            .fetch_one(db.read())
            .await?;
        }
        if others {
            counted += sqlx::query_scalar::<_, i64>(
                "select count(*) from processes
                 where kind != 'agent' and project_id = ? and (? is null or kind = ?)
                   and (? = 0 or status = 'running' or id = ?)",
            )
            .bind(project_id)
            .bind(other_kind)
            .bind(other_kind)
            .bind(running)
            .bind(current)
            .fetch_one(db.read())
            .await?;
        }
        total = counted;
    }
    Ok((rows, total))
}

/// A request to the process's terminal.
async fn request(app: &App, method: &str, process_id: &str, params: Value) -> AppResult<Value> {
    app.terminals
        .request(method, &processes::pty_for(&app.db, process_id).await?, params)
        .await
        .map_err(HostError::into_http)
}

async fn refuse_integrated(db: &Database, process_id: &str) -> AppResult<()> {
    if processes::is_integrated(db, process_id).await? {
        return Err(AppError::http(
            StatusCode::CONFLICT,
            "Integrated conversations are unavailable",
        ));
    }
    Ok(())
}

async fn spawn(call: Call, args: Spawn) -> AppResult<Value> {
    let caller = &call.caller;
    if caller.is_bot()
        && args
            .project_id
            .as_deref()
            .is_none_or(|project_id| project_id == caller.project_id)
    {
        return Err(refused(
            "spawn_process: pass the project_id of one of this bot's projects. A bot's helpers run there; a bot without projects can't start them.",
        ));
    }
    let Some(project_id) = caller
        .project_for(&call.app.db, args.project_id.as_deref())
        .await?
    else {
        return Err(refused("spawn_process: no project is available"));
    };
    let command = match args.kind {
        SpawnKind::Terminal => None,
        SpawnKind::Command => command_from_argv(&args.argv, args.shell),
    };
    let worktree_id = match args.worktree_id.as_deref() {
        Some(worktree_id) => Some(caller.worktree_for(&call.app.db, worktree_id).await?),
        None => None,
    };
    let parent_process_id = if args.detached {
        None
    } else {
        caller.process_id.clone()
    };
    let created = processes::create(
        &call.app,
        CreateProcess {
            project_id,
            parent_process_id: parent_process_id.clone(),
            name: args.name.clone(),
            command: command.clone(),
            cwd: args.working_dir,
            worktree_id,
            auto_restart: None,
        },
    )
    .await?;
    let mut info = json!({
        "process_id": created.process_id,
        "name": args.name.or(command).unwrap_or_else(|| "terminal".to_owned()),
        "kind": args.kind,
        "status": "running",
    });
    if let Some(parent) = parent_process_id {
        info["parent_process_id"] = json!(parent);
    }
    Ok(info)
}

/// The command line for `argv`: joined as is for the shell, else each
/// argument quoted where it needs it.
fn command_from_argv(argv: &[String], shell: bool) -> Option<String> {
    if argv.is_empty() {
        return None;
    }
    if shell {
        return Some(argv.join(" "));
    }
    Some(
        argv.iter()
            .map(|value| shell_quote(value))
            .collect::<Vec<_>>()
            .join(" "),
    )
}

fn shell_quote(value: &str) -> String {
    let plain = !value.is_empty()
        && value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "_./:=+-".contains(c));
    if plain {
        value.to_owned()
    } else {
        format!("'{}'", value.replace('\'', "'\"'\"'"))
    }
}

async fn list(call: Call, args: List) -> AppResult<Value> {
    let caller = &call.caller;
    let project_id = if caller.picks_project() {
        caller
            .project_for(&call.app.db, args.project_id.as_deref())
            .await?
    } else {
        Some(caller.project_id.clone())
    };
    let Some(project_id) = project_id else {
        return Err(refused(
            "list_processes: pass a project_id; assistant_overview lists every project",
        ));
    };
    let (local, total) = page(
        &call.app.db,
        &project_id,
        args.kind.as_deref(),
        args.status == ListStatus::Running,
        caller.process_id.as_deref(),
        args.limit,
    )
    .await?;
    let mut arguments = json!({ "status": args.status, "limit": args.limit });
    if let Some(kind) = &args.kind {
        arguments["kind"] = json!(kind);
    }
    let (remote, unavailable) =
        super::hosts::remote_rows(&call.app, caller, Some(&project_id), arguments).await?;
    let total = total + remote.len() as i64;
    let mut processes = local
        .into_iter()
        .map(serde_json::to_value)
        .collect::<Result<Vec<_>, _>>()?;
    for row in remote {
        processes.push(row);
    }
    processes.truncate(args.limit.max(0) as usize);
    let mut reply = json!({
        "current_process_id": caller.process_id.clone().unwrap_or_default(),
        "processes": processes,
    });
    let shown = reply["processes"].as_array().map_or(0, Vec::len) as i64;
    if total > shown {
        reply["omitted"] = json!(total - shown);
    }
    if !unavailable.is_empty() {
        reply["unavailable_hosts"] = json!(unavailable);
    }
    Ok(reply)
}

async fn status(call: Call, args: ProcessId) -> AppResult<Value> {
    let process_id = call.caller.process_for(&call.app.db, &args.process_id).await?;
    let mut status = serde_json::to_value(find(&call.app.db, &process_id).await?)?;
    if !processes::is_integrated(&call.app.db, &process_id).await?
        && let (Value::Object(fields), Value::Object(terminal)) = (
            &mut status,
            request(&call.app, "terminal.process.status", &process_id, json!({})).await?,
        )
    {
        fields.extend(terminal);
    }
    Ok(status)
}

/// What the terminal shows, in the TS server's shape.
fn normalize(output: &Value, mode: &str) -> Map<String, Value> {
    let content = output["content"]
        .as_str()
        .or_else(|| output["text"].as_str())
        .map(str::to_owned)
        .unwrap_or_else(|| match output["lines"].as_array() {
            Some(lines) => lines
                .iter()
                .map(|line| {
                    line.as_str()
                        .map_or_else(|| line.to_string(), str::to_owned)
                })
                .collect::<Vec<_>>()
                .join("\n"),
            None => output.to_string(),
        });
    let mut fields = Map::new();
    fields.insert("content_bytes".to_owned(), json!(content.len()));
    fields.insert("content".to_owned(), json!(content));
    fields.insert("mode".to_owned(), json!(mode));
    fields.insert(
        "new_offset".to_owned(),
        json!(output["new_offset"].as_f64().unwrap_or(0.0) as i64),
    );
    for (key, keep) in [
        ("active_screen", output["active_screen"].is_string()),
        ("status", output["status"].is_string()),
        ("rows", output["rows"].is_number()),
        ("cols", output["cols"].is_number()),
        ("cursor", !output["cursor"].is_null()),
        ("screen_version", output["screen_version"].is_number()),
        ("display_offset", output["display_offset"].is_number()),
    ] {
        if keep {
            fields.insert(key.to_owned(), output[key].clone());
        }
    }
    fields.insert("truncated".to_owned(), json!(false));
    fields.insert("canonicalized".to_owned(), json!(mode == "stream"));
    fields
}

/// Keeps the last `max_lines` lines, then the last `max_bytes` bytes,
/// never splitting a character.
fn limit(
    mut fields: Map<String, Value>,
    max_bytes: Option<i64>,
    max_lines: Option<i64>,
) -> Map<String, Value> {
    let mut content = fields["content"].as_str().unwrap_or_default().to_owned();
    let mut truncated = false;
    if let Some(max_lines) = max_lines.filter(|lines| *lines > 0) {
        let lines: Vec<&str> = content.split('\n').collect();
        let max_lines = usize::try_from(max_lines).unwrap_or(usize::MAX);
        if lines.len() > max_lines {
            content = lines[lines.len() - max_lines..].join("\n");
            truncated = true;
        }
    }
    if let Some(max_bytes) = max_bytes {
        let max_bytes = usize::try_from(max_bytes).unwrap_or(usize::MAX);
        if content.len() > max_bytes {
            let mut start = content.len() - max_bytes;
            while !content.is_char_boundary(start) {
                start += 1;
            }
            content = content[start..].to_owned();
            truncated = true;
        }
    }
    fields.insert("content_bytes".to_owned(), json!(content.len()));
    fields.insert("content".to_owned(), json!(content));
    fields.insert("truncated".to_owned(), json!(truncated));
    fields
}

const CONVERSATION_OUTPUT_HINT: &str = "Use get_conversation_output for the latest answer, turn state, last report, and older messages.";

/// What a process shows: an Integrated agent's conversation as
/// `[user]`, `[assistant]`, `[tool]` and `[notice]` lines in mode
/// `conversation`, or its terminal's output in `mode`.
async fn read_output(app: &App, process_id: &str, mode: &str) -> AppResult<Map<String, Value>> {
    if processes::is_integrated(&app.db, process_id).await? {
        let (status, activity) =
            sqlx::query_as::<_, (String, Option<String>)>(
                "select status, activity from processes where id = ?",
            )
            .bind(process_id)
            .fetch_optional(app.db.read())
            .await?
            .unwrap_or_else(|| ("unknown".to_owned(), None));
        let content = crate::conversations::conversation_text(app, process_id).await?;
        let mut fields = normalize(
            &json!({ "content": content, "status": status }),
            "conversation",
        );
        fields.insert(
            "activity".to_owned(),
            json!(activity.unwrap_or_else(|| "unknown".to_owned())),
        );
        fields.insert("hint".to_owned(), json!(CONVERSATION_OUTPUT_HINT));
        return Ok(fields);
    }
    let output = request(
        app,
        "terminal.process.output",
        process_id,
        json!({ "mode": mode }),
    )
    .await?;
    Ok(normalize(&output, mode))
}

async fn output(call: Call, args: Output) -> AppResult<Map<String, Value>> {
    let process_id = call.caller.process_for(&call.app.db, &args.process_id).await?;
    let fields = read_output(&call.app, &process_id, args.mode.as_str()).await?;
    Ok(limit(fields, args.max_bytes, args.max_lines))
}

async fn search(call: Call, args: Search) -> AppResult<Value> {
    let process_id = call.caller.process_for(&call.app.db, &args.process_id).await?;
    let limit = usize::try_from(args.limit).unwrap_or(usize::MAX);
    if processes::is_integrated(&call.app.db, &process_id).await? {
        let content = crate::conversations::conversation_text(&call.app, &process_id).await?;
        let pattern = args.pattern.to_lowercase();
        let all: Vec<&str> = content
            .split('\n')
            .filter(|line| line.to_lowercase().contains(&pattern))
            .collect();
        return Ok(json!({
            "matches": all.iter().take(limit).collect::<Vec<_>>(),
            "truncated": all.len() > limit,
            "format": "conversation",
        }));
    }
    let result = request(
        &call.app,
        "terminal.process.search",
        &process_id,
        json!({ "query": args.pattern, "case_sensitive": false }),
    )
    .await?;
    let matches = result["matches"].as_array().cloned().unwrap_or_default();
    Ok(json!({
        "truncated": matches.len() > limit,
        "matches": matches.into_iter().take(limit).collect::<Vec<_>>(),
    }))
}

async fn ports(call: Call, args: ProcessId) -> AppResult<Value> {
    let process_id = call.caller.process_for(&call.app.db, &args.process_id).await?;
    if processes::is_integrated(&call.app.db, &process_id).await? {
        return Ok(json!({
            "ports": [],
            "unsupported": "Integrated conversations do not expose a terminal viewport",
        }));
    }
    let output = request(
        &call.app,
        "terminal.process.output",
        &process_id,
        json!({ "mode": "grid" }),
    )
    .await?;
    let content = normalize(&output, "grid")["content"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    Ok(json!({ "ports": extract_ports(&content) }))
}

/// Ports in the URLs a process printed, first sighting first, as the TS
/// server's `/https?:\/\/[^\s:/]+:(\d{2,5})(?:\/[^\s]*)?/g` finds them.
fn extract_ports(content: &str) -> Vec<Value> {
    let now = now_iso();
    let mut seen = Vec::new();
    let mut ports = Vec::new();
    let mut at = 0;
    while let Some(start) = content[at..].find("http").map(|found| at + found) {
        match url_at(&content[start..]) {
            Some((port, url)) => {
                if (1..=65_535).contains(&port) && !seen.contains(&port) {
                    seen.push(port);
                    ports.push(json!({ "port": port, "url": url, "first_seen_at": now }));
                }
                at = start + url.len();
            }
            None => at = start + 4,
        }
    }
    ports
}

/// The URL with a port at the start of `text`, and its port, which may
/// be out of range.
fn url_at(text: &str) -> Option<(u32, &str)> {
    let after = text
        .strip_prefix("https://")
        .or_else(|| text.strip_prefix("http://"))?;
    let scheme = text.len() - after.len();
    let host = after
        .find(|c: char| c == ':' || c == '/' || c.is_whitespace())
        .unwrap_or(after.len());
    if host == 0 || !after[host..].starts_with(':') {
        return None;
    }
    let digits = after[host + 1..]
        .bytes()
        .take_while(u8::is_ascii_digit)
        .take(5)
        .count();
    if digits < 2 {
        return None;
    }
    let mut end = scheme + host + 1 + digits;
    if text[end..].starts_with('/') {
        end += text[end..]
            .find(char::is_whitespace)
            .unwrap_or(text.len() - end);
    }
    let port: u32 = text[scheme + host + 1..scheme + host + 1 + digits]
        .parse()
        .ok()?;
    Some((port, &text[..end]))
}

/// The bytes a named key sends; any other text is sent as is.
fn key_text(key: &str) -> String {
    match key.to_lowercase().as_str() {
        "enter" => "\r",
        "escape" => "\u{1b}",
        "tab" => "\t",
        "backspace" => "\u{7f}",
        "delete" => "\u{1b}[3~",
        "arrowup" | "up" => "\u{1b}[A",
        "arrowdown" | "down" => "\u{1b}[B",
        "arrowright" | "right" => "\u{1b}[C",
        "arrowleft" | "left" => "\u{1b}[D",
        "ctrl-c" | "ctrl+c" | "control-c" | "control+c" => "\u{3}",
        "ctrl-d" | "ctrl+d" | "control-d" | "control+d" => "\u{4}",
        "ctrl-u" | "ctrl+u" | "control-u" | "control+u" => "\u{15}",
        _ => key,
    }
    .to_owned()
}

async fn send_input(call: Call, args: SendInput) -> AppResult<Value> {
    let process_id = call.caller.process_for(&call.app.db, &args.process_id).await?;
    let submit = args.submit.unwrap_or(false);
    // User input, or a parent answering its child, ends the waiting
    // episode. Other agents typing into a process leave its notices open.
    let parent: Option<Option<String>> =
        sqlx::query_scalar("select parent_process_id from processes where id = ?")
            .bind(&process_id)
            .fetch_optional(call.app.db.read())
            .await?;
    let clears_notice =
        call.caller.process_id.is_none() || parent.flatten() == call.caller.process_id;
    let mut uncertain = false;
    if args.kind == InputKind::Key {
        refuse_integrated(&call.app.db, &process_id)
            .await
            .map_err(|_| refused("Key input is not supported for Integrated conversations"))?;
        let text = key_text(args.key.as_deref().unwrap_or_default());
        request(
            &call.app,
            "terminal.process.input",
            &process_id,
            json!({ "kind": "text", "text": text, "submit": submit }),
        )
        .await?;
    } else {
        // Noted before sending, as send_message does.
        if let Some(sender) = &call.caller.process_id {
            call.app.timers.note_instruction(sender, &process_id);
        }
        let kind = if args.kind == InputKind::Paste {
            "paste"
        } else {
            "text"
        };
        let text = args.text.as_deref().unwrap_or_default();
        if refuse_integrated(&call.app.db, &process_id).await.is_err() {
            // An agent takes it as a prompt; another agent's input leaves
            // the user's open requests alone.
            uncertain =
                crate::agent_messages::type_into(&call.app, &process_id, text, !clears_notice)
                    .await?
                    == crate::agent_messages::Typed::Uncertain;
        } else {
            processes::send_input(&call.app, &process_id, kind, text, submit).await?;
        }
    }
    if !uncertain && clears_notice {
        crate::notifications::user_input(&call.app, &process_id).await?;
    }
    if args.wait_ms > 0 {
        tokio::time::sleep(Duration::from_millis(args.wait_ms)).await;
    }
    let mode = match args.tail_mode {
        TailMode::None => return Ok(json!({ "ok": true })),
        TailMode::Grid => "grid",
        TailMode::Stream => "stream",
    };
    let tail = limit(
        read_output(&call.app, &process_id, mode).await?,
        Some(args.tail_max_bytes),
        None,
    );
    Ok(json!({ "ok": true, "tail": tail }))
}

/// An agent's rename gives way to the user's: once the user has named an
/// agent, it keeps that name.
async fn rename(call: Call, args: Rename) -> AppResult<Value> {
    let trimmed = args.name.trim();
    if trimmed.is_empty() || trimmed.chars().count() > 500 {
        return Err(AppError::http(
            StatusCode::UNPROCESSABLE_ENTITY,
            "A name needs 1 to 500 characters",
        ));
    }
    let process_id = call.caller.process_for(&call.app.db, &args.process_id).await?;
    let mut tx = call.app.db.begin().await?;
    let session: Option<(String, Option<String>)> = sqlx::query_as(
        "select id, display_name from sessions where process_id = ? or id = ?
         order by started_at desc limit 1",
    )
    .bind(&process_id)
    .bind(&process_id)
    .fetch_optional(&mut *tx)
    .await?;
    if let Some((session_id, display_name)) = session {
        if display_name.is_some() {
            return Ok(json!({ "renamed": false, "reason": "user_override" }));
        }
        sqlx::query("update sessions set auto_title = ? where id = ?")
            .bind(trimmed)
            .bind(&session_id)
            .execute(&mut *tx)
            .await?;
    }
    let renamed = sqlx::query("update processes set name = ?, updated_at = ? where id = ?")
        .bind(trimmed)
        .bind(now_iso())
        .bind(&process_id)
        .execute(&mut *tx)
        .await?
        .rows_affected();
    if renamed == 0 {
        return Err(AppError::http(
            StatusCode::NOT_FOUND,
            format!("unknown process: {process_id}"),
        ));
    }
    tx.commit().await?;
    Ok(json!("ok"))
}
