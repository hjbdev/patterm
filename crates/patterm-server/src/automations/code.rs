//! Sandboxed Psychoscript execution engine for automation runs.
//!
//! Only explicitly approved capabilities (`shell`, `fetch`, `patterm.<tool>`,
//! `<mcp>.<tool>`) are bound into the VM. Never prompts interactively on ticks:
//! explicit `Deny` policies fail the run immediately, and disconnected external
//! MCP servers produce `TickOutcome::Skipped`.

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::http::Method;
use futures_util::StreamExt as _;
use patterm_mcp_client::Error as McpClientError;
use patterm_protocol::mcp_servers::McpToolPolicy;
use psychoscript::{
    Data, Failure, HostFunction, HostString, HostValue, Limits, Namespace, ProgramOptions,
    Resolved, Runtime, Translate, TranslateFunctions, TranslatePromises,
};
use serde_json::{Map, Value, json};
use tokio::process::Command;

use crate::app::App;
use crate::error::AppResult;
use crate::harnesses::run::drain;
use crate::mcp::code_mode::{
    Deadline, ExternalServer, MAX_HEAP_BYTES, arguments, external_policy, external_servers, shown,
    suggestions,
};
use crate::mcp::permissions::{PATTERM_SERVER, Policies};
use crate::mcp::{Call, Caller};
use crate::util::GroupGuard;

const DEFAULT_EXEC_TIMEOUT: Duration = Duration::from_secs(60);
const DEFAULT_SHELL_TIMEOUT_MS: u64 = 30_000;
const MAX_SHELL_TIMEOUT_MS: u64 = 60_000;
const SHELL_CAP_BYTES: usize = 64 * 1024;
const SHELL_KILL_WAIT: Duration = Duration::from_secs(1);
const DEFAULT_FETCH_TIMEOUT_MS: u64 = 15_000;
const MAX_FETCH_TIMEOUT_MS: u64 = 30_000;
const FETCH_CAP_BYTES: usize = 256 * 1024;
const MAX_VM_OUTPUT_BYTES: usize = 256 * 1024;

pub struct ExecutionInput<'a> {
    pub automation_id: &'a str,
    pub name: &'a str,
    pub code: &'a str,
    pub args: Option<&'a Value>,
    pub state: Option<&'a Value>,
    pub approved_capabilities: &'a [String],
    pub run_count: i64,
    pub last_run_at: Option<&'a str>,
    pub workdir: &'a Path,
    pub caller: Caller,
    pub timeout: Option<Duration>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum TickOutcome {
    Quiet {
        next_state: Value,
        state_changed: bool,
        done: bool,
        logs: Option<String>,
    },
    Fired {
        prompt: String,
        next_state: Value,
        state_changed: bool,
        done: bool,
        logs: Option<String>,
    },
    Skipped {
        reason: String,
        logs: Option<String>,
    },
    Failed {
        error: String,
        policy_or_config: bool,
        logs: Option<String>,
    },
}

#[derive(Default)]
struct RunMeta {
    skip_reason: Option<String>,
    policy_denied: Option<String>,
}

pub async fn run_script(app: &App, input: ExecutionInput<'_>) -> AppResult<TickOutcome> {
    let initial_state = input
        .state
        .cloned()
        .unwrap_or_else(|| Value::Object(Map::new()));
    let args_value = input
        .args
        .cloned()
        .unwrap_or_else(|| Value::Object(Map::new()));
    let meta_value = json!({
        "id": input.automation_id,
        "name": input.name,
        "runCount": input.run_count,
        "lastRunAt": input.last_run_at,
    });

    let approved: HashSet<String> = input.approved_capabilities.iter().cloned().collect();
    let allow_shell = approved.contains("shell");
    let allow_fetch = approved.contains("fetch");
    let approved_patterm: Vec<String> = approved
        .iter()
        .filter_map(|cap| cap.strip_prefix("patterm.").map(str::to_owned))
        .collect();
    let mut approved_external: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for cap in &approved {
        if let Some((ns, tool)) = cap.split_once('.')
            && ns != PATTERM_SERVER
        {
            approved_external
                .entry(ns.to_owned())
                .or_default()
                .push(tool.to_owned());
        }
    }

    let run_meta = Arc::new(Mutex::new(RunMeta::default()));
    let timeout = input.timeout.unwrap_or(DEFAULT_EXEC_TIMEOUT);
    let deadline = Arc::new(Deadline::new(timeout));
    let mut globals: Vec<(String, Namespace)> = Vec::new();

    if allow_shell || allow_fetch {
        globals.push((
            "__patterm_auto_host".to_owned(),
            host_namespace(
                app.clone(),
                input.workdir.to_path_buf(),
                allow_shell,
                allow_fetch,
            ),
        ));
    }

    if !approved_patterm.is_empty() {
        let call = Call {
            app: app.clone(),
            caller: Arc::new(input.caller.clone()),
            tools: app.mcp_tools.clone(),
        };
        globals.push((
            PATTERM_SERVER.to_owned(),
            approved_patterm_namespace(call, approved_patterm, Arc::clone(&run_meta)),
        ));
    }

    if !approved_external.is_empty() {
        let externals = external_servers(app).await?;
        let hub = app.external.get()?.hub.clone();
        for (ns, allowed_tools) in approved_external {
            if let Some(entry) = externals.iter().find(|s| s.namespace == ns).cloned() {
                globals.push((
                    ns,
                    approved_external_namespace(
                        app.clone(),
                        entry,
                        hub.clone(),
                        allowed_tools,
                        Arc::clone(&run_meta),
                    ),
                ));
            } else {
                return Ok(TickOutcome::Skipped {
                    reason: format!("MCP server namespace '{ns}' is not configured"),
                    logs: None,
                });
            }
        }
    }

    let wrapped = build_wrapped_program(
        input.code,
        &initial_state,
        &args_value,
        &meta_value,
        allow_shell,
        allow_fetch,
    )?;

    let runtime = Runtime::make()
        .limits(Limits {
            max_output_bytes: Some(MAX_VM_OUTPUT_BYTES),
            max_heap_bytes: Some(MAX_HEAP_BYTES),
            ..Limits::default()
        })
        .translate(Translate {
            functions: TranslateFunctions::Drop,
            promises: TranslatePromises::Await,
        })
        .globals(move |_| globals.clone());
    let options = ProgramOptions::new();

    let finished = tokio::select! {
        biased;
        () = deadline.expired() => None,
        run = runtime.execute_async(&wrapped, &options) => Some(run),
    };

    let meta = std::mem::take(&mut *crate::util::lock(&run_meta));
    let Some(run_result) = finished else {
        return Ok(TickOutcome::Failed {
            error: format!("Automation timed out after {} seconds", timeout.as_secs()),
            policy_or_config: false,
            logs: None,
        });
    };

    let run = match run_result {
        Ok(run) => run,
        Err(interrupted) => {
            if let Some(reason) = meta.skip_reason {
                return Ok(TickOutcome::Skipped { reason, logs: None });
            }
            if let Some(reason) = meta.policy_denied {
                return Ok(TickOutcome::Failed {
                    error: reason,
                    policy_or_config: true,
                    logs: None,
                });
            }
            return Ok(TickOutcome::Failed {
                error: interrupted.to_string(),
                policy_or_config: false,
                logs: None,
            });
        }
    };

    let logs = format_logs(&run.logs);

    if let Some(reason) = meta.skip_reason {
        return Ok(TickOutcome::Skipped { reason, logs });
    }
    if let Some(reason) = meta.policy_denied {
        return Ok(TickOutcome::Failed {
            error: reason,
            policy_or_config: true,
            logs,
        });
    }

    let data = match run.result {
        Ok(value) => value,
        Err(error) => {
            return Ok(TickOutcome::Failed {
                error: error.message.to_string_lossy().into_owned(),
                policy_or_config: false,
                logs,
            });
        }
    };

    interpret_output(data, &initial_state, logs)
}

fn build_wrapped_program(
    user_code: &str,
    state: &Value,
    args: &Value,
    automation: &Value,
    allow_shell: bool,
    allow_fetch: bool,
) -> AppResult<String> {
    let state_lit = serde_json::to_string(&state.to_string())?;
    let args_lit = serde_json::to_string(&args.to_string())?;
    let meta_lit = serde_json::to_string(&automation.to_string())?;
    let shell_bind = if allow_shell {
        "const shell = __patterm_auto_host.shell;\n"
    } else {
        ""
    };
    let fetch_bind = if allow_fetch {
        "const fetch = __patterm_auto_host.fetch;\n"
    } else {
        ""
    };
    Ok(format!(
        "let state = JSON.parse({state_lit});\n\
         const args = JSON.parse({args_lit});\n\
         const automation = JSON.parse({meta_lit});\n\
         {shell_bind}{fetch_bind}\
         const __patterm_auto_result = await (async () => {{\n\
         {user_code}\n\
         }})();\n\
         return {{ __patterm_auto_result, __patterm_auto_state: state }};\n"
    ))
}

fn interpret_output(
    data: Data,
    initial_state: &Value,
    logs: Option<String>,
) -> AppResult<TickOutcome> {
    let json_val: Value = serde_json::from_str(&data.to_json_string())?;
    let envelope = json_val.as_object();
    let result = envelope
        .and_then(|obj| obj.get("__patterm_auto_result"))
        .cloned()
        .unwrap_or(Value::Null);
    let mutated_state = envelope
        .and_then(|obj| obj.get("__patterm_auto_state"))
        .cloned()
        .unwrap_or_else(|| initial_state.clone());

    match result {
        Value::Null | Value::Bool(false) => Ok(TickOutcome::Quiet {
            state_changed: mutated_state != *initial_state,
            next_state: mutated_state,
            done: false,
            logs,
        }),
        Value::String(text) => {
            let trimmed = text.trim();
            if trimmed.is_empty() {
                Ok(TickOutcome::Quiet {
                    state_changed: mutated_state != *initial_state,
                    next_state: mutated_state,
                    done: false,
                    logs,
                })
            } else {
                Ok(TickOutcome::Fired {
                    prompt: trimmed.to_owned(),
                    state_changed: mutated_state != *initial_state,
                    next_state: mutated_state,
                    done: false,
                    logs,
                })
            }
        }
        Value::Object(map) => {
            let next_state = map.get("state").cloned().unwrap_or(mutated_state);
            let done = map.get("done").and_then(Value::as_bool).unwrap_or(false);
            if let Some(skip) = map.get("skip") {
                let reason = match skip {
                    Value::String(s) if !s.trim().is_empty() => s.trim().to_owned(),
                    Value::Bool(true) => "Script requested skip".to_owned(),
                    _ => String::new(),
                };
                if !reason.is_empty() {
                    return Ok(TickOutcome::Skipped { reason, logs });
                }
            }
            let prompt = map
                .get("prompt")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|p| !p.is_empty())
                .map(str::to_owned);
            let state_changed = next_state != *initial_state;
            match prompt {
                Some(prompt) => Ok(TickOutcome::Fired {
                    prompt,
                    next_state,
                    state_changed,
                    done,
                    logs,
                }),
                None => Ok(TickOutcome::Quiet {
                    next_state,
                    state_changed,
                    done,
                    logs,
                }),
            }
        }
        _ => Ok(TickOutcome::Quiet {
            state_changed: mutated_state != *initial_state,
            next_state: mutated_state,
            done: false,
            logs,
        }),
    }
}

fn format_logs(logs: &[HostString]) -> Option<String> {
    if logs.is_empty() {
        return None;
    }
    let lines: Vec<String> = logs
        .iter()
        .map(|entry| entry.to_string_lossy().into_owned())
        .collect();
    let mut joined = lines.join("\n");
    if joined.len() > 8192 {
        let mut end = 8192;
        while !joined.is_char_boundary(end) {
            end -= 1;
        }
        joined.truncate(end);
        joined.push_str("\n…[truncated]");
    }
    Some(joined)
}

fn host_namespace(app: App, workdir: PathBuf, allow_shell: bool, allow_fetch: bool) -> Namespace {
    let mut keys = Vec::new();
    if allow_shell {
        keys.push("shell");
    }
    if allow_fetch {
        keys.push("fetch");
    }
    Namespace::new(
        move |path| {
            Ok(if path.is_empty() {
                keys.iter().map(|key| HostString::from(*key)).collect()
            } else {
                Vec::new()
            })
        },
        move |path| {
            let segments: Vec<String> = path
                .iter()
                .map(|segment| segment.to_string_lossy().into_owned())
                .collect();
            match segments.as_slice() {
                [name] if name == "shell" && allow_shell => {
                    let workdir = workdir.clone();
                    HostFunction::new_async(move |args, _| {
                        let workdir = workdir.clone();
                        async move { run_shell(&workdir, args).await }
                    })
                    .into()
                }
                [name] if name == "fetch" && allow_fetch => {
                    let app = app.clone();
                    HostFunction::new_async(move |args, _| {
                        let app = app.clone();
                        async move { run_fetch(&app, args).await }
                    })
                    .into()
                }
                _ => Resolved::from(Failure::missing("Unavailable host capability")),
            }
        },
    )
}

async fn run_shell(workdir: &Path, args: Vec<HostValue>) -> psychoscript::HostResult {
    let (cmd, timeout_ms) = match args.as_slice() {
        [HostValue::String(s), rest @ ..] => {
            let timeout = rest
                .first()
                .and_then(HostValue::to_json)
                .and_then(|v| {
                    v.get("timeoutMs").and_then(Value::as_u64).or_else(|| {
                        v.get("timeoutSeconds")
                            .and_then(Value::as_u64)
                            .map(|s| s * 1000)
                    })
                })
                .unwrap_or(DEFAULT_SHELL_TIMEOUT_MS)
                .clamp(1_000, MAX_SHELL_TIMEOUT_MS);
            (s.to_string_lossy().into_owned(), timeout)
        }
        [obj @ HostValue::Object(_), ..] => {
            let Some(Value::Object(map)) = obj.to_json() else {
                return Err(
                    Failure::new("InvalidArguments", "shell expects command string").into(),
                );
            };
            let cmd = map
                .get("command")
                .or_else(|| map.get("cmd"))
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    Failure::new("InvalidArguments", "shell object requires 'command' string")
                })?
                .to_owned();
            let timeout = map
                .get("timeoutMs")
                .and_then(Value::as_u64)
                .or_else(|| {
                    map.get("timeoutSeconds")
                        .and_then(Value::as_u64)
                        .map(|s| s * 1000)
                })
                .unwrap_or(DEFAULT_SHELL_TIMEOUT_MS)
                .clamp(1_000, MAX_SHELL_TIMEOUT_MS);
            (cmd, timeout)
        }
        _ => {
            return Err(Failure::new(
                "InvalidArguments",
                "shell expects a command string, e.g. shell('git status --short')",
            )
            .into());
        }
    };

    let mut command = Command::new("sh");
    command
        .arg("-c")
        .arg(&cmd)
        .current_dir(workdir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        // Its own process group, so what the shell started ends with it, unless
        // that moved to another group, as GNU `timeout` does.
        .process_group(0);

    let mut child = command
        .spawn()
        .map_err(|err| Failure::new("ShellError", format!("Failed to spawn shell: {err}")))?;
    let mut group = GroupGuard(child.id().and_then(|pid| i32::try_from(pid).ok()));
    let (Some(stdout), Some(stderr)) = (child.stdout.take(), child.stderr.take()) else {
        return Err(Failure::new("ShellError", "The shell has no output").into());
    };

    // Waits for the shell last: until then its PID still names its group.
    let mut finished = std::pin::pin!(async {
        let (stdout, stderr) = tokio::join!(
            drain(stdout, SHELL_CAP_BYTES),
            drain(stderr, SHELL_CAP_BYTES)
        );
        (shell_text(stdout), shell_text(stderr), child.wait().await)
    });
    let limit = Duration::from_millis(timeout_ms);
    let (exit_code, timed_out, stdout, stderr) = match tokio::time::timeout(limit, &mut finished)
        .await
    {
        Ok((stdout, stderr, status)) => {
            // A command it left in the background on purpose carries on.
            group.0 = None;
            let status = status
                .map_err(|err| Failure::new("ShellError", format!("Shell wait failed: {err}")))?;
            (status.code(), false, stdout, stderr)
        }
        Err(_) => {
            drop(group);
            // What it had printed. A process that left the group may hold
            // the pipes open, and isn't waited for.
            let (stdout, stderr) = tokio::time::timeout(SHELL_KILL_WAIT, finished)
                .await
                .map(|(stdout, stderr, _)| (stdout, stderr))
                .unwrap_or_default();
            (None, true, stdout, stderr)
        }
    };
    let ok = exit_code == Some(0) && !timed_out;

    Ok(HostValue::from_json(&json!({
        "ok": ok,
        "exitCode": exit_code,
        "stdout": stdout,
        "stderr": stderr,
        "timedOut": timed_out,
    })))
}

/// What `drain` kept of a pipe, as text.
fn shell_text((kept, truncated): (Vec<u8>, bool)) -> String {
    let mut text = String::from_utf8_lossy(&kept).into_owned();
    if truncated {
        text.push_str("\n...[truncated]");
    }
    text
}

async fn run_fetch(app: &App, args: Vec<HostValue>) -> psychoscript::HostResult {
    let Some(HostValue::String(raw_url)) = args.first() else {
        return Err(Failure::new("InvalidArguments", "fetch expects a URL string").into());
    };
    let url = raw_url.to_string_lossy().into_owned();
    let parsed = url::Url::parse(&url)
        .map_err(|err| Failure::new("InvalidArguments", format!("Invalid URL: {err}")))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(Failure::new(
            "InvalidArguments",
            "fetch only supports http and https URLs",
        )
        .into());
    }

    let opts = args
        .get(1)
        .and_then(HostValue::to_json)
        .and_then(|val| val.as_object().cloned())
        .unwrap_or_default();

    let method_str = opts
        .get("method")
        .and_then(Value::as_str)
        .unwrap_or("GET")
        .to_ascii_uppercase();
    let method = Method::from_bytes(method_str.as_bytes()).map_err(|_| {
        Failure::new(
            "InvalidArguments",
            format!("Invalid HTTP method: {method_str}"),
        )
    })?;
    let timeout_ms = opts
        .get("timeoutMs")
        .and_then(Value::as_u64)
        .unwrap_or(DEFAULT_FETCH_TIMEOUT_MS)
        .clamp(1_000, MAX_FETCH_TIMEOUT_MS);

    let mut req = app
        .http
        .request(method, url)
        .timeout(Duration::from_millis(timeout_ms));

    let mut has_content_type = false;
    if let Some(Value::Object(headers)) = opts.get("headers") {
        for (name, val) in headers {
            if let Some(text) = val.as_str() {
                if name.eq_ignore_ascii_case("content-type") {
                    has_content_type = true;
                }
                req = req.header(name, text);
            }
        }
    }

    if let Some(body) = opts.get("body") {
        match body {
            Value::Null => {}
            Value::String(text) => {
                req = req.body(text.clone().into_bytes());
            }
            other => {
                if !has_content_type {
                    req = req.json(other);
                } else {
                    let bytes = serde_json::to_vec(other)
                        .map_err(|err| Failure::new("InvalidArguments", err.to_string()))?;
                    req = req.body(bytes);
                }
            }
        }
    }

    let failed = |err| Failure::new("FetchError", format!("HTTP request failed: {err}"));
    let response = req.stream().await.map_err(failed)?;

    let status = response.status().as_u16();
    let ok = response.successful();
    let mut headers_map = Map::new();
    for (name, val) in response.headers() {
        if let Ok(text) = val.to_str() {
            headers_map.insert(name.as_str().to_owned(), Value::String(text.to_owned()));
        }
    }
    let mut body = Vec::new();
    let mut chunks = response.chunks();
    while body.len() <= FETCH_CAP_BYTES
        && let Some(chunk) = chunks.next().await
    {
        body.extend_from_slice(&chunk.map_err(failed)?);
    }
    let json = if body.len() <= FETCH_CAP_BYTES {
        serde_json::from_slice::<Value>(&body).ok()
    } else {
        body.truncate(FETCH_CAP_BYTES);
        None
    };
    let text = String::from_utf8_lossy(&body).into_owned();

    Ok(HostValue::from_json(&json!({
        "status": status,
        "ok": ok,
        "headers": headers_map,
        "text": text,
        "json": json,
    })))
}

fn approved_patterm_namespace(
    call: Call,
    allowed_tools: Vec<String>,
    meta: Arc<Mutex<RunMeta>>,
) -> Namespace {
    let listed = allowed_tools.clone();
    Namespace::new(
        move |path| {
            Ok(if path.is_empty() {
                listed.iter().map(HostString::from).collect()
            } else {
                Vec::new()
            })
        },
        move |path| {
            let segments: Vec<String> = path
                .iter()
                .map(|segment| segment.to_string_lossy().into_owned())
                .collect();
            let first = segments.first().map_or("", String::as_str);
            if segments.len() != 1 {
                return Resolved::from(
                    Failure::missing(format!(
                        "{PATTERM_SERVER}.{} is not a tool",
                        segments.join(".")
                    ))
                    .suggestions(suggestions(first, &allowed_tools)),
                );
            }
            if !allowed_tools.iter().any(|name| name == first) {
                return Resolved::from(
                    Failure::missing(format!(
                        "Tool {PATTERM_SERVER}.{first} was not approved for this automation"
                    ))
                    .suggestions(suggestions(first, &allowed_tools)),
                );
            }
            let tool_name = first.to_owned();
            let (call, meta) = (call.clone(), Arc::clone(&meta));
            HostFunction::new_async(move |args, _| {
                let (call, tool_name, meta) = (call.clone(), tool_name.clone(), Arc::clone(&meta));
                async move { run_approved_patterm_tool(call, &tool_name, args, meta).await }
            })
            .into()
        },
    )
}

async fn run_approved_patterm_tool(
    call: Call,
    tool_name: &str,
    args: Vec<HostValue>,
    meta: Arc<Mutex<RunMeta>>,
) -> psychoscript::HostResult {
    let label = format!("{PATTERM_SERVER}.{tool_name}");
    let args = Value::Object(arguments(&args, &label)?);
    let tool = call
        .tools
        .public(tool_name, &call.caller)
        .map_err(|err| Failure::new("ToolError", shown(err)))?;
    let policies = Policies::load(&call.app.db)
        .await
        .map_err(|err| Failure::new("ToolError", shown(err)))?;
    if policies.effective(tool) == McpToolPolicy::Deny {
        let msg = format!("Tool {label} is blocked by your MCP tool permission settings.");
        crate::util::lock(&meta).policy_denied = Some(msg.clone());
        return Err(Failure::new("PermissionDenied", msg).into());
    }
    let result = call
        .tools
        .call_public(tool.name, args, call.clone())
        .await
        .map_err(|err| Failure::new("ToolError", shown(err)))?;
    let parsed: Value = serde_json::from_str(result.get())
        .map_err(|err| Failure::new("ToolError", err.to_string()))?;
    Ok(HostValue::from_json(&parsed))
}

fn approved_external_namespace(
    app: App,
    entry: ExternalServer,
    hub: patterm_mcp_client::Hub,
    allowed_tools: Vec<String>,
    meta: Arc<Mutex<RunMeta>>,
) -> Namespace {
    let listed = allowed_tools.clone();
    Namespace::new(
        move |path| {
            Ok(if path.is_empty() {
                listed.iter().map(HostString::from).collect()
            } else {
                Vec::new()
            })
        },
        move |path| {
            let segments: Vec<String> = path
                .iter()
                .map(|segment| segment.to_string_lossy().into_owned())
                .collect();
            let first = segments.first().map_or("", String::as_str);
            if segments.len() != 1 {
                return Resolved::from(
                    Failure::missing(format!(
                        "{}.{} is not a tool",
                        entry.namespace,
                        segments.join(".")
                    ))
                    .suggestions(suggestions(first, &allowed_tools)),
                );
            }
            if !allowed_tools.iter().any(|name| name == first) {
                return Resolved::from(
                    Failure::missing(format!(
                        "Tool {}.{} was not approved for this automation",
                        entry.namespace, first
                    ))
                    .suggestions(suggestions(first, &allowed_tools)),
                );
            }
            let tool = first.to_owned();
            let (app, entry, hub, meta) =
                (app.clone(), entry.clone(), hub.clone(), Arc::clone(&meta));
            HostFunction::new_async(move |args, _| {
                let (app, entry, hub, tool, meta) =
                    (app.clone(), entry.clone(), hub.clone(), tool.clone(), Arc::clone(&meta));
                async move { run_approved_external_tool(&app, &entry, &hub, &tool, args, meta).await }
            })
            .into()
        },
    )
}

async fn run_approved_external_tool(
    app: &App,
    entry: &ExternalServer,
    hub: &patterm_mcp_client::Hub,
    tool: &str,
    args: Vec<HostValue>,
    meta: Arc<Mutex<RunMeta>>,
) -> psychoscript::HostResult {
    let label = format!("{}.{tool}", entry.namespace);
    let args = arguments(&args, &label)?;
    let prepared = match hub.prepare_call(&entry.id, tool).await {
        Ok(prepared) => prepared,
        Err(
            err @ (McpClientError::Connect(_)
            | McpClientError::Disabled(_)
            | McpClientError::UnknownServer(_)),
        ) => {
            let reason = format!("MCP server {} is unavailable: {err}", entry.name);
            crate::util::lock(&meta).skip_reason = Some(reason.clone());
            return Err(Failure::new("McpUnavailable", reason).into());
        }
        Err(err) => {
            return Err(Failure::new("ToolError", err.to_string()).into());
        }
    };
    let Some(descriptor) = prepared.tool else {
        return Err(Failure::new("UnknownTool", format!("Unknown tool {label}"))
            .suggestions(suggestions(tool, &prepared.available))
            .into());
    };
    let policy = external_policy(&app.db, &entry.id, &descriptor)
        .await
        .map_err(|err| Failure::new("ToolError", shown(err)))?;
    if policy == McpToolPolicy::Deny {
        let msg = format!(
            "Tool {}.{tool} is blocked by your MCP tool permission settings.",
            entry.name
        );
        crate::util::lock(&meta).policy_denied = Some(msg.clone());
        return Err(Failure::new("PermissionDenied", msg).into());
    }
    let result = hub
        .dispatch_call(&prepared.connection, tool, args)
        .await
        .map_err(|err| Failure::new("ToolError", err.to_string()))?;
    Ok(HostValue::from_json(&result.value))
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "test fixtures must succeed")]
mod tests {
    use super::*;
    use crate::outbound_http::FakeResponse;

    fn owner_caller(project_id: &str) -> Caller {
        Caller {
            session_id: String::new(),
            project_id: project_id.to_owned(),
            process_id: None,
            session_role: "routine".to_owned(),
            bot_id: None,
            harness: None,
            cwd: None,
            worktree_id: None,
            title: None,
            parent_process_id: None,
            project_path: None,
        }
    }

    async fn open_test_app(dir: &Path) -> App {
        let config = crate::config::ServerConfig {
            data_dir: dir.to_path_buf(),
            port: 0,
            public_origin: "http://127.0.0.1:0".to_owned(),
            owner_login: None,
            renderer_dir: dir.join("renderer"),
            app_root: dir.join("app"),
            browser_idle_retire: None,
            service_data_dir: false,
            listen: vec![[127, 0, 0, 1].into()],
            host_binary: dir.join("patterm-host"),
            mcp_binary: dir.join("patterm-mcp"),
            history_home: crate::history::HistoryHome::Isolated(dir.join("home")),
            origin_from_env: false,
            supervised: false,
        };
        let access = crate::access::ServerAccess::load(dir).expect("access");
        let app = crate::app::AppState::build(config, access, crate::app::AppOverrides::default())
            .await
            .expect("build app");
        app.db.migrate().await.expect("migrate");
        app
    }

    #[tokio::test]
    async fn quiet_and_firing_scripts_persist_state_and_honor_capabilities() {
        let dir = tempfile::tempdir().unwrap();
        let app = open_test_app(dir.path()).await;

        // 1. Quiet return with in-place state mutation.
        let outcome = run_script(
            &app,
            ExecutionInput {
                automation_id: "auto_1",
                name: "Counter",
                code: "state.count = (state.count || 0) + 1; return null;",
                args: None,
                state: Some(&json!({ "count": 2 })),
                approved_capabilities: &[],
                run_count: 1,
                last_run_at: None,
                workdir: dir.path(),
                caller: owner_caller("project_1"),
                timeout: None,
            },
        )
        .await
        .unwrap();
        assert_eq!(
            outcome,
            TickOutcome::Quiet {
                next_state: json!({ "count": 3 }),
                state_changed: true,
                done: false,
                logs: None,
            }
        );

        // 2. Unapproved shell call fails instead of running.
        let unapproved = run_script(
            &app,
            ExecutionInput {
                automation_id: "auto_1",
                name: "NoShell",
                code: "return await shell('echo nope');",
                args: None,
                state: None,
                approved_capabilities: &[],
                run_count: 0,
                last_run_at: None,
                workdir: dir.path(),
                caller: owner_caller("project_1"),
                timeout: None,
            },
        )
        .await
        .unwrap();
        assert!(matches!(unapproved, TickOutcome::Failed { .. }));

        // 3. Approved shell + fetch works cleanly and can return { prompt, state, done }.
        let _http = app.http.fake(|req| {
            assert_eq!(req.url(), "https://example.test/status");
            FakeResponse::new()
                .status(200)
                .body(r#"{"status":"degraded"}"#)
        });
        let fired = run_script(
            &app,
            ExecutionInput {
                automation_id: "auto_1",
                name: "Health",
                code: r#"
                    const sh = await shell("printf ok");
                    const res = await fetch("https://example.test/status");
                    return {
                        prompt: `sh=${sh.stdout} api=${res.json.status}`,
                        state: { last: res.json.status },
                        done: true,
                    };
                "#,
                args: None,
                state: None,
                approved_capabilities: &["shell".to_owned(), "fetch".to_owned()],
                run_count: 0,
                last_run_at: None,
                workdir: dir.path(),
                caller: owner_caller("project_1"),
                timeout: None,
            },
        )
        .await
        .unwrap();
        assert_eq!(
            fired,
            TickOutcome::Fired {
                prompt: "sh=ok api=degraded".to_owned(),
                next_state: json!({ "last": "degraded" }),
                state_changed: true,
                done: true,
                logs: None,
            }
        );
    }

    #[tokio::test]
    async fn scripts_stay_within_their_limits() {
        let dir = tempfile::tempdir().unwrap();
        let app = open_test_app(dir.path()).await;
        let shell = async |command: &str| {
            let args = json!({ "command": command, "timeoutMs": 1_500 });
            run_shell(dir.path(), vec![HostValue::from_json(&args)])
                .await
                .unwrap()
                .to_json()
                .unwrap()
        };

        // Output past the cap is dropped, and the command still finishes.
        let long = shell("head -c 300000 /dev/zero; exit 3").await;
        assert_eq!(long["exitCode"], 3);
        assert!(long["stdout"].as_str().unwrap().ends_with("[truncated]"));

        // A timeout ends what the shell started too, and keeps what it printed.
        let slow = shell("(sleep 3; touch survived) & echo started; wait").await;
        assert_eq!(slow["timedOut"], true);
        assert_eq!(slow["stdout"], "started\n");
        // A command left in the background with its output closed isn't waited for.
        let left = shell("(sleep 2; touch left) >/dev/null 2>&1 &").await;
        assert_eq!(left["ok"], true);
        tokio::time::sleep(Duration::from_secs(3)).await;
        assert!(!dir.path().join("survived").exists());
        assert!(dir.path().join("left").exists());

        let _http = app
            .http
            .fake(|_| FakeResponse::new().body("a".repeat(FETCH_CAP_BYTES + 10)));
        let url = HostValue::from_json(&json!("https://example.test/long"));
        let page = run_fetch(&app, vec![url]).await.unwrap().to_json().unwrap();
        assert_eq!(page["text"].as_str().unwrap().len(), FETCH_CAP_BYTES);

        let greedy = run_script(
            &app,
            ExecutionInput {
                automation_id: "auto_1",
                name: "Greedy",
                code: "const all = []; while (true) all.push('x'.repeat(100000) + all.length);",
                args: None,
                state: None,
                approved_capabilities: &[],
                run_count: 0,
                last_run_at: None,
                workdir: dir.path(),
                caller: owner_caller("project_1"),
                timeout: Some(Duration::from_secs(20)),
            },
        )
        .await
        .unwrap();
        assert!(
            matches!(&greedy, TickOutcome::Failed { error, .. } if error.to_lowercase().contains("memory")),
            "{greedy:?}"
        );
    }
}
