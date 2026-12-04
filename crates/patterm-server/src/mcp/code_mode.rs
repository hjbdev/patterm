//! Code mode, for harnesses without their own (Claude, Codex, Antigravity):
//! `help` describes the tools a caller can reach and `execute` runs a
//! JavaScript program that calls them, in psychoscript's sandbox.
//!
//! Only Patterm's own tools are reachable until external MCP servers
//! arrive (M7), when each becomes another namespace beside `patterm`.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use laravel::context::Context;
use psychoscript::{
    Data, Failure, HostFunction, HostString, HostValue, Limits, Namespace, ProgramOptions,
    Resolved, Runtime, Translate, TranslateFunctions, TranslatePromises,
};
use serde::Serialize;
use serde_json::value::RawValue;
use serde_json::{Map, Value, json};
use tokio::sync::watch;

use super::permissions::{self, PATTERM_SERVER, Policies};
use super::registry::{Descriptor, Tool, refused};
use super::schema::signature;
use super::{Call, Caller, Tools};

/// The harnesses that use Patterm's code mode; OpenCode has its own.
pub const CODE_MODE_HARNESSES: [&str; 3] = ["claude", "codex", "agy"];
pub const DEFAULT_TIMEOUT_SECONDS: u32 = 60;
pub const MAX_TIMEOUT_SECONDS: u32 = 300;
/// What a run may return and log before psychoscript truncates it.
const MAX_OUTPUT_BYTES: usize = 128_000;

/// Whether `help` answers this caller in code mode's shape. A session that
/// hasn't recorded its harness gets code mode, as in the TypeScript server.
pub fn uses_code_mode(caller: &Caller) -> bool {
    caller
        .harness
        .as_deref()
        .is_none_or(|harness| CODE_MODE_HARNESSES.contains(&harness))
}

/// Whether the catalogue describes code mode's `help` to this caller.
pub fn lists_code_mode(caller: Option<&Caller>) -> bool {
    caller
        .and_then(|caller| caller.harness.as_deref())
        .is_some_and(|harness| CODE_MODE_HARNESSES.contains(&harness))
}

/// Why `execute` is off for a caller.
pub fn execute_unavailable(caller: Option<&Caller>) -> Option<String> {
    match caller {
        None => Some("Code mode requires a Patterm agent identity.".to_owned()),
        Some(caller) if !uses_code_mode(caller) => {
            Some("This harness uses its built-in code mode.".to_owned())
        }
        Some(_) => None,
    }
}

/// The tools a program can call: everything listed to the caller but
/// `execute` itself.
fn reachable<'a>(tools: &'a Tools, caller: &'a Caller) -> impl Iterator<Item = &'a Tool> + 'a {
    tools
        .listed(Some(caller))
        .filter(|tool| tool.name != "execute")
}

/// A listed tool by name, for `help`.
fn listed_tool<'a>(tools: &'a Tools, name: &str) -> laravel::Result<&'a Tool> {
    tools
        .get(name)
        .filter(|tool| !tool.hidden)
        .ok_or_else(|| refused(format!("unknown MCP tool {name}")))
}

/// The text up to the end of its first sentence.
pub fn first_sentence(text: &str) -> &str {
    let text = text.trim();
    let mut chars = text.char_indices().peekable();
    while let Some((index, c)) = chars.next() {
        if c == '.' && chars.peek().is_some_and(|(_, next)| next.is_whitespace()) {
            return &text[..=index];
        }
    }
    text
}

/// `help` for a harness that declares every tool itself: one tool's
/// descriptor, or the tools listed to the caller.
pub fn help_direct(
    call: &Call,
    tool: Option<&str>,
    server: Option<&str>,
    query: Option<&str>,
) -> laravel::Result<Value> {
    if server.is_some_and(|server| !server.eq_ignore_ascii_case(PATTERM_SERVER)) {
        return Err(refused(
            "Direct help only inspects Patterm tools; external MCP servers are managed natively in this harness.",
        ));
    }
    if let Some(name) = tool {
        let descriptor = listed_tool(&call.tools, name)?.descriptor(Some(&call.caller));
        return Ok(serde_json::to_value(descriptor)?);
    }
    let words = words(query);
    let tools: Vec<Value> = call
        .tools
        .listed(Some(&call.caller))
        .map(|tool| tool.descriptor(Some(&call.caller)))
        .filter(|tool| {
            let haystack = format!("{} {}", tool.name, tool.description).to_lowercase();
            words.iter().all(|word| haystack.contains(word.as_str()))
        })
        .map(|tool| json!({ "name": tool.name, "description": first_sentence(tool.description) }))
        .collect();
    Ok(json!({ "tools": tools }))
}

/// `help` in code mode: one tool with its signature and policy, one
/// namespace's tools, or every reachable tool.
pub async fn help_code_mode(
    call: &Call,
    tool: Option<&str>,
    server: Option<&str>,
    query: Option<&str>,
) -> laravel::Result<Value> {
    let policies = Policies::load().await?;
    let server = server.map(str::trim).filter(|server| !server.is_empty());
    if let Some(raw) = tool {
        let raw = raw.trim();
        let dot = raw.find('.').filter(|&dot| dot > 0);
        let target_server = server.or_else(|| dot.map(|dot| &raw[..dot])).unwrap_or("");
        let target_tool = match (dot, server) {
            (Some(dot), None) => &raw[dot + 1..],
            _ => raw,
        };
        if !target_server.is_empty() && !target_server.eq_ignore_ascii_case(PATTERM_SERVER) {
            return Err(refused(format!("Unknown MCP server: {target_server}")));
        }
        let tool = listed_tool(&call.tools, target_tool)?;
        let mut described = descriptor_object(tool.descriptor(Some(&call.caller)))?;
        described.insert("namespace".to_owned(), PATTERM_SERVER.into());
        described.insert("server".to_owned(), PATTERM_SERVER.into());
        described.insert(
            "signature".to_owned(),
            signature(PATTERM_SERVER, tool.name, &tool.input_schema).into(),
        );
        described.insert(
            "policy".to_owned(),
            serde_json::to_value(policies.effective(tool))?,
        );
        return Ok(Value::Object(described));
    }

    let words = words(query);
    let summaries: Vec<Value> = reachable(&call.tools, &call.caller)
        .filter(|tool| {
            let haystack = format!(
                "{PATTERM_SERVER} {PATTERM_SERVER} {} {}",
                tool.name,
                tool.descriptor(Some(&call.caller)).description
            )
            .to_lowercase();
            words.iter().all(|word| haystack.contains(word.as_str()))
        })
        .map(|tool| summary(tool, &call.caller, &policies))
        .collect::<laravel::Result<_>>()?;
    if let Some(server) = server {
        if !server.eq_ignore_ascii_case(PATTERM_SERVER) {
            return Err(refused(format!("Unknown MCP server: {server}")));
        }
        return Ok(
            json!({ "server": PATTERM_SERVER, "namespace": PATTERM_SERVER, "tools": summaries }),
        );
    }
    let mut namespace = json!({
        "server": PATTERM_SERVER,
        "namespace": PATTERM_SERVER,
        "tools_cached": summaries.len(),
    });
    if !words.is_empty() {
        namespace["ok"] = true.into();
    }
    Ok(json!({ "namespaces": [namespace], "tools": summaries }))
}

fn words(query: Option<&str>) -> Vec<String> {
    query
        .unwrap_or("")
        .to_lowercase()
        .split_whitespace()
        .map(str::to_owned)
        .collect()
}

fn descriptor_object(descriptor: Descriptor) -> laravel::Result<Map<String, Value>> {
    match serde_json::to_value(descriptor)? {
        Value::Object(fields) => Ok(fields),
        _ => Err(laravel::Error::msg("a tool descriptor is a JSON object")),
    }
}

fn summary(tool: &Tool, caller: &Caller, policies: &Policies) -> laravel::Result<Value> {
    let descriptor = tool.descriptor(Some(caller));
    Ok(json!({
        "server": PATTERM_SERVER,
        "namespace": PATTERM_SERVER,
        "name": tool.name,
        "signature": signature(PATTERM_SERVER, tool.name, &tool.input_schema),
        "description": first_sentence(descriptor.description),
        "policy": policies.effective(tool),
        "annotations": descriptor.annotations,
    }))
}

/// One call a program made, as `execute` reports it.
#[derive(Serialize)]
struct Traced {
    server: &'static str,
    tool: String,
    ok: bool,
    ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

/// A figure `html_render` stored during a run. The run's result lists
/// them, latest per id, and the replies inside it keep no hash, so pages
/// never travel back through the agent's context.
#[derive(Serialize)]
struct FigureRef {
    id: String,
    sha256: String,
}

/// What a run's calls leave behind for its result.
#[derive(Default)]
struct Run {
    calls: Vec<Traced>,
    figures: Vec<FigureRef>,
}

type Trace = Arc<Mutex<Run>>;

/// `execute`'s result: the program's value or error, its logs, and the
/// calls it made. Values are psychoscript's JSON text, so strings a
/// `serde_json::Value` can't hold, such as lone surrogates, pass through.
#[derive(Serialize)]
struct Executed {
    ok: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    figures: Vec<FigureRef>,
    #[serde(skip_serializing_if = "Option::is_none")]
    value: Option<Box<RawValue>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<RunError>,
    #[serde(skip_serializing_if = "Option::is_none")]
    logs: Option<Box<RawValue>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    warnings: Option<Box<RawValue>>,
    calls: Vec<Traced>,
}

#[derive(Serialize)]
struct RunError {
    kind: String,
    message: Box<RawValue>,
    #[serde(skip_serializing_if = "Option::is_none")]
    suggestions: Option<Box<RawValue>>,
}

/// Runs `code` with the caller's tools under `patterm`, for at most
/// `timeout_seconds` of running time. Dropping the future stops the run
/// and the calls it is waiting on.
pub async fn execute(
    call: Call,
    code: &str,
    timeout_seconds: u32,
) -> laravel::Result<Box<RawValue>> {
    let timeout_seconds = timeout_seconds.clamp(1, MAX_TIMEOUT_SECONDS);
    let names: Vec<&'static str> = reachable(&call.tools, &call.caller)
        .map(|tool| tool.name)
        .collect();
    let trace: Trace = Arc::default();
    let context = Context::current()
        .ok_or_else(|| laravel::Error::msg("execute runs in the application's context"))?;
    let deadline = Deadline::new(Duration::from_secs(u64::from(timeout_seconds)));
    let namespace = patterm_namespace(call, names, Arc::clone(&trace), context);
    let runtime = Runtime::make()
        .limits(Limits {
            max_output_bytes: Some(MAX_OUTPUT_BYTES),
            ..Limits::default()
        })
        .translate(Translate {
            functions: TranslateFunctions::Drop,
            promises: TranslatePromises::Await,
        })
        .globals(move |_| vec![(PATTERM_SERVER.to_owned(), namespace.clone())]);
    let options = ProgramOptions::new();
    let finished = tokio::select! {
        biased;
        () = deadline.expired() => None,
        run = runtime.execute_async(code, &options) => Some(run),
    };
    let Run { calls, figures } =
        std::mem::take(&mut *trace.lock().unwrap_or_else(PoisonError::into_inner));
    let executed = match finished {
        None => Executed {
            ok: false,
            figures,
            value: None,
            error: Some(RunError {
                kind: "TimeoutOrCancelled".to_owned(),
                message: raw(&Data::from(format!(
                    "Code execution timed out after {timeout_seconds} seconds."
                ))),
                suggestions: None,
            }),
            logs: None,
            warnings: None,
            calls,
        },
        Some(Err(interrupted)) => Executed {
            ok: false,
            figures,
            value: None,
            error: Some(RunError {
                kind: "ExecutionFailure".to_owned(),
                message: raw(&Data::from(interrupted.to_string())),
                suggestions: None,
            }),
            logs: None,
            warnings: None,
            calls,
        },
        Some(Ok(run)) => {
            let logs = (!run.logs.is_empty()).then(|| strings(run.logs));
            match run.result {
                Ok(value) => Executed {
                    ok: true,
                    figures,
                    value: Some(raw(&value)),
                    error: None,
                    logs,
                    warnings: (!run.warnings.is_empty())
                        .then(|| strings(run.warnings.into_iter().map(|warning| warning.message))),
                    calls,
                },
                Err(error) => Executed {
                    ok: false,
                    figures,
                    value: None,
                    error: Some(RunError {
                        kind: error.kind.name().to_owned(),
                        message: raw(&Data::String(error.message)),
                        suggestions: (!error.suggestions.is_empty())
                            .then(|| strings(error.suggestions)),
                    }),
                    logs,
                    warnings: None,
                    calls,
                },
            }
        }
    };
    Ok(serde_json::value::to_raw_value(&executed)?)
}

/// psychoscript's JSON text for `data`, kept as written.
fn raw(data: &Data) -> Box<RawValue> {
    let text = data.to_json_string();
    // psychoscript writes valid JSON; should it not, its lossy form stands in.
    RawValue::from_string(text)
        .or_else(|_| serde_json::value::to_raw_value(&data.to_json()))
        .unwrap_or_else(|_| RawValue::NULL.to_owned())
}

fn strings(items: impl IntoIterator<Item = HostString>) -> Box<RawValue> {
    raw(&Data::Array(items.into_iter().map(Data::String).collect()))
}

/// The `patterm` global: each reachable tool, resolved when the program
/// names it.
fn patterm_namespace(
    call: Call,
    names: Vec<&'static str>,
    trace: Trace,
    context: Context,
) -> Namespace {
    let listed = names.clone();
    Namespace::new(
        move |path| {
            Ok(if path.is_empty() {
                listed.iter().map(|name| HostString::from(*name)).collect()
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
                    .suggestions(suggestions(first, &names)),
                );
            }
            let Some(&name) = names.iter().find(|name| **name == first) else {
                return Resolved::from(
                    Failure::missing(format!("Unknown Patterm tool {PATTERM_SERVER}.{first}"))
                        .suggestions(suggestions(first, &names)),
                );
            };
            let (call, trace, context) = (call.clone(), Arc::clone(&trace), context.clone());
            HostFunction::new_async(move |args, _| {
                let (call, trace, context) = (call.clone(), Arc::clone(&trace), context.clone());
                context.scope(async move { run_tool(call, name, args, trace).await })
            })
            .into()
        },
    )
}

/// Up to five tool names that contain `target` or that it contains.
fn suggestions(target: &str, names: &[&'static str]) -> Vec<&'static str> {
    let target = target.to_lowercase();
    if target.is_empty() {
        return names.iter().take(5).copied().collect();
    }
    names
        .iter()
        .filter(|name| {
            let name = name.to_lowercase();
            name.contains(&target) || target.contains(&name)
        })
        .take(5)
        .copied()
        .collect()
}

/// One call from a program: checked against the owner's policy, then run
/// as the agent calling `execute`.
async fn run_tool(
    call: Call,
    name: &'static str,
    args: Vec<HostValue>,
    trace: Trace,
) -> psychoscript::HostResult {
    let label = format!("{PATTERM_SERVER}.{name}");
    let args = match args.as_slice() {
        [] | [HostValue::Undefined, ..] => Value::Object(Map::new()),
        [object @ HostValue::Object(_)] => object
            .to_json()
            .unwrap_or_else(|| Value::Object(Map::new())),
        _ => {
            return Err(Failure::new(
                "InvalidArguments",
                format!("{label} expects a single arguments object, e.g. {label}({{ ... }})"),
            )
            .into());
        }
    };
    let started = Instant::now();
    let outcome = async {
        let tool = call
            .tools
            .public(name, &call.caller)
            .map_err(|error| ("ToolError", shown(error)))?;
        permissions::authorize(tool)
            .await
            .map_err(|error| ("ToolError", shown(error)))?
            .map_err(|denied| ("PermissionDenied", denied))?;
        let result = call
            .tools
            .call_public(name, args, call.clone())
            .await
            .map_err(|error| ("ToolError", shown(error)))?;
        serde_json::from_str::<Value>(result.get())
            .map_err(|error| ("ToolError", error.to_string()))
    }
    .await;
    let ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    let (ok, error) = match &outcome {
        Ok(_) => (true, None),
        Err((_, message)) => (false, Some(message.clone())),
    };
    let mut run = trace.lock().unwrap_or_else(PoisonError::into_inner);
    run.calls.push(Traced {
        server: PATTERM_SERVER,
        tool: name.to_owned(),
        ok,
        ms,
        error,
    });
    match outcome {
        Ok(mut value) => {
            if name == "html_render" {
                take_figure(&mut value, &mut run.figures);
            }
            Ok(HostValue::from_json(&value))
        }
        Err((kind, message)) => Err(Failure::new(kind, message).into()),
    }
}

/// Moves a rendered figure's hash from `html_render`'s reply into the
/// run's figures, replacing an earlier one with the same id.
fn take_figure(reply: &mut Value, figures: &mut Vec<FigureRef>) {
    let Some(fields) = reply.as_object_mut() else {
        return;
    };
    let Some(sha256) = fields
        .get("sha256")
        .and_then(Value::as_str)
        .filter(|sha256| crate::figures::is_sha256(sha256))
        .map(str::to_owned)
    else {
        return;
    };
    let id = fields
        .get("ref")
        .and_then(Value::as_str)
        .and_then(|reference| reference.strip_prefix("[patterm_figure:"))
        .and_then(|rest| rest.strip_suffix(']'));
    if let Some(id) = id {
        figures.retain(|figure| figure.id != id);
        figures.push(FigureRef {
            id: id.to_owned(),
            sha256,
        });
    }
    fields.remove("sha256");
}

/// What a program sees of a failed call: the message of one it caused, or
/// "Server Error" for a fault, which is reported.
fn shown(error: laravel::Error) -> String {
    if error.status().is_client_error() {
        error.to_string()
    } else {
        laravel::report(error);
        "Server Error".to_owned()
    }
}

/// A run's time limit, which stops counting while the run waits for the
/// owner to approve a call.
pub struct Deadline(watch::Sender<Clock>);

#[derive(Clone, Copy)]
struct Clock {
    until: tokio::time::Instant,
    remaining: Duration,
    paused: usize,
}

impl Deadline {
    pub fn new(limit: Duration) -> Self {
        let (clock, _) = watch::channel(Clock {
            until: tokio::time::Instant::now() + limit,
            remaining: limit,
            paused: 0,
        });
        Self(clock)
    }

    /// Stops the clock until the returned guard drops. Pauses nest.
    pub fn pause(&self) -> Paused {
        self.0.send_modify(|clock| {
            if clock.paused == 0 {
                clock.remaining = clock
                    .until
                    .saturating_duration_since(tokio::time::Instant::now());
            }
            clock.paused += 1;
        });
        Paused(self.0.clone())
    }

    /// Completes when the running time is used up.
    pub async fn expired(&self) {
        let mut changes = self.0.subscribe();
        loop {
            let clock = *changes.borrow_and_update();
            if clock.paused > 0 {
                // The sender lives as long as `self`, so this only waits.
                let _ = changes.changed().await;
                continue;
            }
            tokio::select! {
                biased;
                _ = changes.changed() => {}
                () = tokio::time::sleep_until(clock.until) => return,
            }
        }
    }
}

/// Holds a [`Deadline`] paused.
pub struct Paused(watch::Sender<Clock>);

impl Drop for Paused {
    fn drop(&mut self) {
        self.0.send_modify(|clock| {
            clock.paused -= 1;
            if clock.paused == 0 {
                clock.until = tokio::time::Instant::now() + clock.remaining;
            }
        });
    }
}
