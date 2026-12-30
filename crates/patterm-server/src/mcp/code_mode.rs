//! Code mode, for harnesses without their own (Claude, Codex, Antigravity):
//! `help` describes the tools a caller can reach and `execute` runs a
//! JavaScript program that calls them, in psychoscript's sandbox.
//!
//! Patterm's own tools are under `patterm`; each enabled external MCP
//! server delivered through code mode is another namespace beside it.

use std::borrow::Cow;
use std::collections::HashSet;
use std::sync::{Arc, Mutex, PoisonError, RwLock};
use std::time::{Duration, Instant};

use psychoscript::{
    Data, Failure, HostFunction, HostString, HostValue, Limits, Namespace, ProgramOptions,
    Resolved, Runtime, Translate, TranslateFunctions, TranslatePromises,
};
use serde::Serialize;
use serde_json::value::RawValue;
use serde_json::{Map, Value, json};
use tokio::sync::watch;

use patterm_mcp_client::{ExternalImage, ExternalTool, Hub};
use patterm_protocol::mcp_servers::McpToolPolicy;

use super::external::{servers, settings};
use super::permissions::{self, PATTERM_SERVER, Policies};
use super::registry::{Descriptor, Tool};
use super::schema::signature;
use super::{Availability, Call, Caller, Tools};
use crate::app::App;
use crate::database::Database;
use crate::error::{AppError, AppResult};

/// The harnesses that use Patterm's code mode; OpenCode has its own.
pub const CODE_MODE_HARNESSES: [&str; 3] = ["claude", "codex", "agy"];
pub const DEFAULT_TIMEOUT_SECONDS: u32 = 60;
pub const MAX_TIMEOUT_SECONDS: u32 = 300;
/// What a run may return and log before psychoscript truncates it.
const MAX_OUTPUT_BYTES: usize = 128_000;
/// The most memory a script's values may take. Its console output isn't counted:
/// the engine caps that only once the script ends.
pub const MAX_HEAP_BYTES: u64 = 256 * 1024 * 1024;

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
pub fn execute_unavailable(
    caller: Option<&Caller>,
    _availability: &Availability,
) -> Option<String> {
    match caller {
        None => Some("Code mode requires a Patterm agent identity.".to_owned()),
        Some(caller) if !uses_code_mode(caller) => {
            Some("This harness uses its built-in code mode.".to_owned())
        }
        Some(_) => None,
    }
}

/// How long `help` waits for one server's tools when searching them all.
const DISCOVERY_TIMEOUT: Duration = Duration::from_secs(10);

/// Names a program can't take for a namespace.
const RESERVED_GLOBALS: &[&str] = &[
    "patterm",
    "Object",
    "Array",
    "String",
    "Number",
    "BigInt",
    "Boolean",
    "Symbol",
    "Math",
    "JSON",
    "Date",
    "RegExp",
    "Map",
    "Set",
    "WeakMap",
    "WeakSet",
    "Promise",
    "Error",
    "TypeError",
    "RangeError",
    "SyntaxError",
    "ReferenceError",
    "URIError",
    "EvalError",
    "AggregateError",
    "URL",
    "URLSearchParams",
    "Headers",
    "TextEncoder",
    "TextDecoder",
    "Uint8Array",
    "ArrayBuffer",
    "Buffer",
    "console",
    "crypto",
    "atob",
    "btoa",
    "structuredClone",
    "Infinity",
    "NaN",
    "undefined",
    "globalThis",
    "isNaN",
    "isFinite",
    "parseInt",
    "parseFloat",
    "encodeURI",
    "decodeURI",
    "encodeURIComponent",
    "decodeURIComponent",
    "break",
    "case",
    "catch",
    "class",
    "const",
    "continue",
    "debugger",
    "default",
    "delete",
    "do",
    "else",
    "enum",
    "export",
    "extends",
    "false",
    "finally",
    "for",
    "function",
    "if",
    "import",
    "in",
    "instanceof",
    "let",
    "new",
    "null",
    "return",
    "super",
    "switch",
    "this",
    "throw",
    "true",
    "try",
    "typeof",
    "var",
    "void",
    "while",
    "with",
    "yield",
    "await",
    "async",
    "static",
    "arguments",
    "eval",
];

/// A server name as a JavaScript global no other server or built-in has.
pub fn namespace_identifier(name: &str, used: &mut HashSet<String>) -> String {
    let mut base = String::new();
    let mut gap = false;
    for c in name.chars() {
        if c.is_ascii_alphanumeric() || c == '_' || c == '$' {
            if gap && !base.is_empty() {
                base.push('_');
            }
            gap = false;
            base.push(c);
        } else {
            gap = true;
        }
    }
    let mut base = base.trim_matches('_').to_owned();
    if base.is_empty() || base.starts_with(|c: char| c.is_ascii_digit()) {
        base = format!("mcp_{}", if base.is_empty() { "server" } else { &base });
    }
    if RESERVED_GLOBALS.contains(&base.as_str()) {
        base.push_str("_mcp");
    }
    let mut candidate = base.clone();
    let mut index = 2;
    while used.contains(&candidate) || RESERVED_GLOBALS.contains(&candidate.as_str()) {
        candidate = format!("{base}_{index}");
        index += 1;
    }
    used.insert(candidate.clone());
    candidate
}

/// An external server as code mode shows it.
#[derive(Clone)]
pub(crate) struct ExternalServer {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) namespace: String,
}

/// The servers code mode offers, with their namespaces, in name order.
pub(crate) async fn external_servers(app: &App) -> AppResult<Vec<ExternalServer>> {
    let mut used = HashSet::from([PATTERM_SERVER.to_owned()]);
    Ok(servers::for_code_mode(app)
        .await?
        .into_iter()
        .map(|server| ExternalServer {
            namespace: namespace_identifier(&server.name, &mut used),
            id: server.id,
            name: server.name,
        })
        .collect())
}

/// The namespaces of [`external_servers`], in the same order.
pub async fn external_namespaces(app: &App) -> AppResult<Vec<String>> {
    Ok(external_servers(app)
        .await?
        .into_iter()
        .map(|server| server.namespace)
        .collect())
}

const EXECUTE_BASE: &str = "Run plain JavaScript in Patterm's confined sandbox to call peripheral Patterm tools (patterm.<tool>(args)) and external MCP servers (<server>.<tool>(args)), chaining or filtering results in one turn. Call help first to inspect available servers and tool signatures.";
const EXECUTE_DEFAULT: &str = "Run plain JavaScript in Patterm's confined sandbox to call peripheral Patterm tools (patterm.<tool>(args)) and external MCP servers (<server>.<tool>(args)), chaining or filtering results in one turn. Call help first to inspect available servers and tool signatures. Available namespaces: patterm.";

/// `execute`'s dynamically updated description when external servers change.
static EXECUTE_DESCRIPTION: RwLock<Option<String>> = RwLock::new(None);

pub fn execute_description(_caller: Option<&Caller>) -> Cow<'static, str> {
    EXECUTE_DESCRIPTION
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .as_deref()
        .map_or(Cow::Borrowed(EXECUTE_DEFAULT), |text| {
            Cow::Owned(text.to_owned())
        })
}

/// Refreshes `execute`'s namespace list after the servers change.
pub async fn refresh_execute_description(app: &App) -> AppResult<()> {
    let mut namespaces = vec![PATTERM_SERVER.to_owned()];
    namespaces.extend(external_namespaces(app).await?);
    let text = format!(
        "{EXECUTE_BASE} Available namespaces: {}.",
        namespaces.join(", ")
    );
    let mut current = EXECUTE_DESCRIPTION
        .write()
        .unwrap_or_else(PoisonError::into_inner);
    if current.as_deref() != Some(text.as_str()) {
        *current = Some(text);
    }
    Ok(())
}

/// The tools a program can call: everything listed to the caller but
/// `execute` itself.
fn reachable<'a>(tools: &'a Tools, caller: &'a Caller) -> impl Iterator<Item = &'a Tool> + 'a {
    tools
        .listed(Some(caller))
        .filter(|tool| tool.name != "execute")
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
) -> AppResult<Value> {
    if server.is_some_and(|server| !server.eq_ignore_ascii_case(PATTERM_SERVER)) {
        return Err(AppError::refused(
            "Direct help only inspects Patterm tools; external MCP servers are managed natively in this harness.",
        ));
    }
    if let Some(name) = tool {
        let descriptor = call
            .tools
            .public(name, &call.caller)?
            .descriptor(Some(&call.caller));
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
        .map(|tool| json!({ "name": tool.name, "description": first_sentence(&tool.description) }))
        .collect();
    Ok(json!({ "tools": tools }))
}

/// `help` in code mode: one tool in full, one namespace's tools, or every
/// reachable tool. Lists stay short: names and one-line descriptions, with
/// signatures only for a search's matches.
pub async fn help_code_mode(
    call: &Call,
    tool: Option<&str>,
    server: Option<&str>,
    query: Option<&str>,
) -> AppResult<Value> {
    let externals = external_servers(&call.app).await?;
    let find = |name: &str| {
        externals.iter().find(|entry| {
            entry.name.eq_ignore_ascii_case(name) || entry.namespace.eq_ignore_ascii_case(name)
        })
    };
    let server = server.map(str::trim).filter(|server| !server.is_empty());
    if let Some(raw) = tool {
        let raw = raw.trim();
        let dot = raw.find('.').filter(|&dot| dot > 0);
        let target_server = server.or_else(|| dot.map(|dot| &raw[..dot])).unwrap_or("");
        let target_tool = match (dot, server) {
            (Some(dot), None) => &raw[dot + 1..],
            _ => raw,
        };
        if target_server.is_empty() || target_server.eq_ignore_ascii_case(PATTERM_SERVER) {
            let found = call.tools.public(target_tool, &call.caller);
            let tool = match found {
                Ok(tool) => tool,
                // Without a server, the tool may be an external one.
                Err(error) if target_server.is_empty() => {
                    let hub = call.app.external.get()?.hub.clone();
                    for entry in &externals {
                        if let Ok(tools) = listed_tools(&hub, &entry.id).await
                            && let Some(found) = tools
                                .iter()
                                .find(|tool| tool.name == target_tool && model_visible(tool))
                        {
                            return describe_external(&call.app.db, entry, found).await;
                        }
                    }
                    return Err(error);
                }
                Err(error) => return Err(error),
            };
            let mut described = descriptor_object(tool.descriptor(Some(&call.caller)))?;
            described.insert("namespace".to_owned(), PATTERM_SERVER.into());
            described.insert("server".to_owned(), PATTERM_SERVER.into());
            described.insert(
                "signature".to_owned(),
                signature(PATTERM_SERVER, tool.name, &tool.input_schema).into(),
            );
            described.insert(
                "policy".to_owned(),
                serde_json::to_value(Policies::load(&call.app.db).await?.effective(tool))?,
            );
            return Ok(Value::Object(described));
        }
        let entry = find(target_server)
            .ok_or_else(|| AppError::refused(format!("Unknown MCP server: {target_server}")))?;
        let hub = call.app.external.get()?.hub.clone();
        let tools = hub
            .list_tools(&entry.id, false)
            .await
            .map_err(client_refused)?;
        let found = tools
            .iter()
            .find(|tool| tool.name == target_tool && model_visible(tool))
            .ok_or_else(|| {
                AppError::refused(format!(
                    "Unknown tool {target_tool} on MCP server {}",
                    entry.name
                ))
            })?;
        return describe_external(&call.app.db, entry, found).await;
    }

    let words = words(query);
    let searching = !words.is_empty();
    let matches = |server: &str, namespace: &str, name: &str, description: &str| {
        let haystack = format!("{server} {namespace} {name} {description}").to_lowercase();
        words.iter().all(|word| haystack.contains(word.as_str()))
    };
    let summaries: Vec<Value> = reachable(&call.tools, &call.caller)
        .filter(|tool| {
            matches(
                PATTERM_SERVER,
                PATTERM_SERVER,
                tool.name,
                &tool.descriptor(Some(&call.caller)).description,
            )
        })
        .map(|tool| {
            listing(
                PATTERM_SERVER,
                tool.name,
                &tool.descriptor(Some(&call.caller)).description,
                &tool.input_schema,
                searching,
            )
        })
        .collect();
    if let Some(server) = server {
        if server.eq_ignore_ascii_case(PATTERM_SERVER) {
            return Ok(
                json!({ "server": PATTERM_SERVER, "namespace": PATTERM_SERVER, "tools": summaries }),
            );
        }
        let entry = find(server)
            .ok_or_else(|| AppError::refused(format!("Unknown MCP server: {server}")))?;
        let hub = call.app.external.get()?.hub.clone();
        let tools = hub
            .list_tools(&entry.id, false)
            .await
            .map_err(client_refused)?;
        let listed: Vec<Value> = tools
            .iter()
            .filter(|tool| {
                model_visible(tool)
                    && matches(&entry.name, &entry.namespace, &tool.name, &tool.description)
            })
            .map(|tool| external_listing(entry, tool, searching))
            .collect();
        return Ok(json!({ "server": entry.name, "namespace": entry.namespace, "tools": listed }));
    }
    let mut namespace = json!({
        "server": PATTERM_SERVER,
        "namespace": PATTERM_SERVER,
        "tools_cached": summaries.len(),
    });
    let mut namespaces = Vec::new();
    let mut tools = summaries;
    if externals.is_empty() {
        if !words.is_empty() {
            namespace["ok"] = true.into();
        }
        return Ok(json!({ "namespaces": [namespace], "tools": tools }));
    }
    let hub = call.app.external.get()?.hub.clone();
    if words.is_empty() {
        // A quick overview that doesn't wait on any server: cached counts,
        // so agents drill in with help({ server }) or search with a query.
        namespaces.push(namespace);
        for entry in &externals {
            namespaces.push(json!({
                "server": entry.name,
                "namespace": entry.namespace,
                "tools_cached": hub.cached_tools(&entry.id).map(|tools| {
                    tools.iter().filter(|tool| model_visible(tool)).count()
                }),
            }));
        }
        return Ok(json!({ "namespaces": namespaces, "tools": tools }));
    }
    // With a query, every server is searched at once, each for a bounded
    // time.
    namespace["ok"] = true.into();
    namespaces.push(namespace);
    let listed = futures_util::future::join_all(externals.iter().map(|entry| {
        let hub = &hub;
        async move { (entry, listed_tools(hub, &entry.id).await) }
    }))
    .await;
    for (entry, result) in listed {
        match result {
            Ok(found) => {
                let visible_count = found.iter().filter(|tool| model_visible(tool)).count();
                namespaces.push(json!({
                    "server": entry.name,
                    "namespace": entry.namespace,
                    "tools_cached": visible_count,
                    "ok": true,
                }));
                tools.extend(
                    found
                        .iter()
                        .filter(|tool| {
                            model_visible(tool)
                                && matches(
                                    &entry.name,
                                    &entry.namespace,
                                    &tool.name,
                                    &tool.description,
                                )
                        })
                        .map(|tool| external_listing(entry, tool, searching)),
                );
            }
            Err(error) => namespaces.push(json!({
                "server": entry.name,
                "namespace": entry.namespace,
                "tools_cached": null,
                "ok": false,
                "error": error,
            })),
        }
    }
    Ok(json!({ "namespaces": namespaces, "tools": tools }))
}

/// A server's tools within [`DISCOVERY_TIMEOUT`], or why not.
async fn listed_tools(hub: &Hub, server_id: &str) -> Result<Arc<Vec<ExternalTool>>, String> {
    match tokio::time::timeout(DISCOVERY_TIMEOUT, hub.list_tools(server_id, false)).await {
        Ok(Ok(tools)) => Ok(tools),
        Ok(Err(error)) => Err(error.to_string()),
        Err(_) => Err("Timed out listing tools".to_owned()),
    }
}

fn client_refused(error: patterm_mcp_client::Error) -> AppError {
    AppError::refused(error.to_string())
}

/// An external tool's policy: the owner's rule, else its default.
pub(crate) async fn external_policy(
    db: &Database,
    server_id: &str,
    tool: &ExternalTool,
) -> AppResult<McpToolPolicy> {
    Ok(permissions::tool_policy(db, server_id, &tool.name)
        .await?
        .unwrap_or_else(|| settings::default_policy(tool.annotations.as_ref())))
}

/// A tool as `help` lists it. The signature starts with the namespace to
/// call it under.
fn listing(namespace: &str, name: &str, description: &str, schema: &Value, signed: bool) -> Value {
    let mut listed = json!({ "name": name, "description": first_sentence(description) });
    if signed {
        listed["signature"] = signature(namespace, name, schema).into();
    }
    listed
}

fn external_listing(entry: &ExternalServer, tool: &ExternalTool, signed: bool) -> Value {
    listing(
        &entry.namespace,
        &tool.name,
        &tool.description,
        &tool.input_schema,
        signed,
    )
}

fn model_visible(tool: &ExternalTool) -> bool {
    tool.ui.as_ref().is_none_or(|ui| ui.visible_to_model())
}

async fn describe_external(
    db: &Database,
    entry: &ExternalServer,
    tool: &ExternalTool,
) -> AppResult<Value> {
    let mut described = json!({
        "server": entry.name,
        "namespace": entry.namespace,
        "name": tool.name,
        "description": tool.description,
        "inputSchema": tool.input_schema,
        "signature": signature(&entry.namespace, &tool.name, &tool.input_schema),
    });
    if let Some(annotations) = &tool.annotations {
        described["annotations"] = serde_json::to_value(annotations)?;
    }
    if let Some(uri) = tool.ui.as_ref().and_then(|ui| ui.resource_uri()) {
        described["ui"] = json!({ "resourceUri": uri });
    }
    described["policy"] = serde_json::to_value(external_policy(db, &entry.id, tool).await?)?;
    Ok(described)
}

fn words(query: Option<&str>) -> Vec<String> {
    query
        .unwrap_or("")
        .to_lowercase()
        .split_whitespace()
        .map(str::to_owned)
        .collect()
}

fn descriptor_object(descriptor: Descriptor) -> AppResult<Map<String, Value>> {
    match serde_json::to_value(descriptor)? {
        Value::Object(fields) => Ok(fields),
        _ => Err(AppError::msg("a tool descriptor is a JSON object")),
    }
}

/// One call a program made, as `execute` reports it.
#[derive(Serialize)]
struct Traced {
    server: String,
    tool: String,
    ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

/// The calls worth reporting from a program that succeeded: each failure,
/// and each tool that worked once, which is what clients title the run with.
fn distinct(calls: Vec<Traced>) -> Vec<Traced> {
    let mut seen = HashSet::new();
    calls
        .into_iter()
        .filter(|call| !call.ok || seen.insert((call.server.clone(), call.tool.clone())))
        .map(|call| Traced { ms: None, ..call })
        .collect()
}

/// A figure rendered during a run (`html_render` or native `figure_render`).
/// The run's result lists them, latest per id, and the replies inside it keep
/// no hash, so pages never travel back through the agent's context.
#[derive(Serialize)]
struct FigureRef {
    id: String,
    sha256: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    kind: Option<&'static str>,
}

/// What a run's calls leave behind for its result.
#[derive(Default)]
struct Run {
    calls: Vec<Traced>,
    figures: Vec<FigureRef>,
}

type Trace = Arc<Mutex<Run>>;
/// Images the run's tools returned, Patterm's (such as html_preview's
/// screenshot) and external servers', in call order. Harnesses show images
/// only at the top of a tool's result, so `execute` lifts them out of the
/// program's value.
type Images = Arc<Mutex<Vec<ExternalImage>>>;

/// `execute`'s result: the program's value or error, its logs, and the
/// calls it made: all of them after an error, else [`distinct`] ones. Values
/// are psychoscript's JSON text, so strings a `serde_json::Value` can't hold,
/// such as lone surrogates, pass through.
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
    #[serde(skip_serializing_if = "Vec::is_empty")]
    calls: Vec<Traced>,
    /// The run's images; the helper turns them into image content.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    mcp_images: Vec<ExternalImage>,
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
pub async fn execute(call: Call, code: &str, timeout_seconds: u32) -> AppResult<Box<RawValue>> {
    let timeout_seconds = timeout_seconds.clamp(1, MAX_TIMEOUT_SECONDS);
    let names: Vec<&'static str> = reachable(&call.tools, &call.caller)
        .map(|tool| tool.name)
        .collect();
    let trace: Trace = Arc::default();
    let app = Arc::clone(&call.app);
    let deadline = Arc::new(Deadline::new(Duration::from_secs(u64::from(
        timeout_seconds,
    ))));
    let images: Images = Arc::default();
    let externals = external_servers(&app).await?;
    let process_id = call.caller.process_id.clone();
    let is_bot = call.caller.is_bot() || call.caller.is_assistant();
    let mut globals = vec![(
        PATTERM_SERVER.to_owned(),
        patterm_namespace(
            call,
            names,
            Arc::clone(&trace),
            Arc::clone(&images),
            Arc::clone(&deadline),
        ),
    )];
    if !externals.is_empty() {
        let hub = app.external.get()?.hub.clone();
        for entry in externals {
            globals.push((
                entry.namespace.clone(),
                external_namespace(
                    Arc::clone(&app),
                    entry,
                    hub.clone(),
                    Arc::clone(&trace),
                    Arc::clone(&images),
                    ExternalCaller {
                        process_id: process_id.clone(),
                        is_bot,
                        deadline: Arc::clone(&deadline),
                    },
                ),
            ));
        }
    }
    let runtime = Runtime::make()
        .limits(Limits {
            max_output_bytes: Some(MAX_OUTPUT_BYTES),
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
        run = runtime.execute_async(code, &options) => Some(run),
    };
    let Run { calls, figures } = std::mem::take(&mut *crate::util::lock(&trace));
    let mcp_images = std::mem::take(&mut *crate::util::lock(&images));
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
            mcp_images,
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
            mcp_images,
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
                    calls: distinct(calls),
                    mcp_images,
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
                    mcp_images,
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
    images: Images,
    deadline: Arc<Deadline>,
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
                if let Some(replacement) = call.tools.replacement(first, &call.caller) {
                    return Resolved::from(Failure::missing(replacement.to_owned()));
                }
                return Resolved::from(
                    Failure::missing(format!("Unknown Patterm tool {PATTERM_SERVER}.{first}"))
                        .suggestions(suggestions(first, &names)),
                );
            };
            let (call, trace, images, deadline) = (
                call.clone(),
                Arc::clone(&trace),
                Arc::clone(&images),
                Arc::clone(&deadline),
            );
            HostFunction::new_async(move |args, _| {
                let (call, trace, images, deadline) = (
                    call.clone(),
                    Arc::clone(&trace),
                    Arc::clone(&images),
                    Arc::clone(&deadline),
                );
                async move { run_tool(call, name, args, trace, images, &deadline).await }
            })
            .into()
        },
    )
}

/// Up to five tool names that contain `target` or that it contains.
pub(crate) fn suggestions<S: AsRef<str> + Clone>(target: &str, names: &[S]) -> Vec<S> {
    let target = target.to_lowercase();
    if target.is_empty() {
        return names.iter().take(5).cloned().collect();
    }
    names
        .iter()
        .filter(|name| {
            let name = name.as_ref().to_lowercase();
            name.contains(&target) || target.contains(&name)
        })
        .take(5)
        .cloned()
        .collect()
}

/// A call's single arguments object, `{}` when it passed none.
pub(crate) fn arguments(args: &[HostValue], label: &str) -> Result<Map<String, Value>, HostValue> {
    match args {
        [] | [HostValue::Undefined, ..] => Ok(Map::new()),
        [object @ HostValue::Object(_)] => Ok(match object.to_json() {
            Some(Value::Object(fields)) => fields,
            _ => Map::new(),
        }),
        _ => Err(Failure::new(
            "InvalidArguments",
            format!("{label} expects a single arguments object, e.g. {label}({{ ... }})"),
        )
        .into()),
    }
}

/// An external server's global: its tools by name, as last listed, each
/// resolved when the program calls it.
fn external_namespace(
    app: App,
    entry: ExternalServer,
    hub: Hub,
    trace: Trace,
    images: Images,
    caller: ExternalCaller,
) -> Namespace {
    let (keys_hub, keys_id) = (hub.clone(), entry.id.clone());
    let cached = move |hub: &Hub, id: &str| -> Vec<String> {
        hub.cached_tools(id)
            .map(|tools| {
                tools
                    .iter()
                    .filter(|tool| model_visible(tool))
                    .map(|tool| tool.name.clone())
                    .collect()
            })
            .unwrap_or_default()
    };
    Namespace::new(
        move |path| {
            Ok(if path.is_empty() {
                cached(&keys_hub, &keys_id)
                    .into_iter()
                    .map(HostString::from)
                    .collect()
            } else {
                Vec::new()
            })
        },
        move |path| {
            let segments: Vec<String> = path
                .iter()
                .map(|segment| segment.to_string_lossy().into_owned())
                .collect();
            if segments.len() != 1 {
                let first = segments.first().map_or("", String::as_str);
                return Resolved::from(
                    Failure::missing(format!(
                        "{}.{} is not a tool",
                        entry.namespace,
                        segments.join(".")
                    ))
                    .suggestions(suggestions(first, &cached(&hub, &entry.id))),
                );
            }
            let tool = segments[0].clone();
            let (app, entry, hub, trace, images, caller) = (
                Arc::clone(&app),
                entry.clone(),
                hub.clone(),
                Arc::clone(&trace),
                Arc::clone(&images),
                caller.clone(),
            );
            HostFunction::new_async(move |args, _| {
                let (app, entry, hub, trace, images, tool, caller) = (
                    Arc::clone(&app),
                    entry.clone(),
                    hub.clone(),
                    Arc::clone(&trace),
                    Arc::clone(&images),
                    tool.clone(),
                    caller.clone(),
                );
                async move {
                    run_external(
                        ExternalExec {
                            app: &app,
                            entry: &entry,
                            hub: &hub,
                            caller: &caller,
                        },
                        &tool,
                        args,
                        trace,
                        images,
                    )
                    .await
                }
            })
            .into()
        },
    )
}

/// The agent running a program, for approving its external calls.
#[derive(Clone)]
struct ExternalCaller {
    process_id: Option<String>,
    is_bot: bool,
    deadline: Arc<Deadline>,
}

struct ExternalExec<'a> {
    app: &'a App,
    entry: &'a ExternalServer,
    hub: &'a Hub,
    caller: &'a ExternalCaller,
}

/// One call to an external server: checked against the owner's policy,
/// then sent on the server's shared connection.
async fn run_external(
    exec: ExternalExec<'_>,
    tool: &str,
    args: Vec<HostValue>,
    trace: Trace,
    images: Images,
) -> psychoscript::HostResult {
    let ExternalExec {
        app,
        entry,
        hub,
        caller,
    } = exec;
    let label = format!("{}.{tool}", entry.namespace);
    let args = arguments(&args, &label)?;
    let started = Instant::now();
    let outcome = async {
        let prepared = hub
            .prepare_call(&entry.id, tool)
            .await
            .map_err(|error| Failure::new("ToolError", error.to_string()))?;
        let Some(descriptor) = prepared.tool.filter(model_visible) else {
            return Err(Failure::new("UnknownTool", format!("Unknown tool {label}"))
                .suggestions(suggestions(tool, &prepared.available)));
        };
        let policy = external_policy(&app.db, &entry.id, &descriptor)
            .await
            .map_err(|error| Failure::new("ToolError", shown(error)))?;
        let name = &entry.name;
        let mut connection = prepared.connection;
        match policy {
            McpToolPolicy::Allow => {}
            McpToolPolicy::Deny => {
                return Err(Failure::new(
                    "PermissionDenied",
                    format!("Tool {name}.{tool} is blocked by your MCP tool permission settings."),
                ));
            }
            // Without an agent to show it to, the owner allows the tool in
            // Settings first.
            McpToolPolicy::Ask => {
                let Some(process_id) = &caller.process_id else {
                    return Err(Failure::new(
                        "PermissionDenied",
                        format!(
                            "Tool {name}.{tool} requires approval. Allow it in Settings → MCP servers first."
                        ),
                    ));
                };
                let hints = descriptor.annotations.as_ref();
                let hint = if hints.and_then(|hints| hints.destructive_hint) == Some(true) {
                    format!("Destructive tool on {name}")
                } else if hints.and_then(|hints| hints.read_only_hint) == Some(false) {
                    format!("Write tool on {name}")
                } else {
                    format!("Tool on {name}")
                };
                let ask = permissions::Ask {
                    server_key: &entry.id,
                    server_name: name,
                    tool_name: tool,
                    description: &descriptor.description,
                    hint,
                };
                app.approvals
                    .ask_external(app, process_id, &ask, &Value::Object(args.clone()), &caller.deadline)
                    .await
                    .map_err(|denied| Failure::new("PermissionDenied", denied))?;
                // The idle reaper may have closed the connection while the
                // card waited, so the call takes a live one, but only to the
                // server and tool the user approved.
                let fresh = hub
                    .prepare_call(&entry.id, tool)
                    .await
                    .map_err(|error| Failure::new("ToolError", error.to_string()))?;
                if fresh.connection.server() != connection.server()
                    || fresh.tool.as_ref() != Some(&descriptor)
                {
                    return Err(Failure::new(
                        "ToolError",
                        format!("{name} changed while {label} waited for approval; run it again."),
                    ));
                }
                connection = fresh.connection;
            }
        }
        let (call_result, raw_result) = hub
            .dispatch_call_with_raw(&connection, tool, args.clone())
            .await
            .map_err(|error| Failure::new("ToolError", error.to_string()))?;
        let app_figure = if !caller.is_bot
            && let Some(resource_uri) = descriptor.ui.as_ref().and_then(|ui| ui.resource_uri())
            && crate::figures::enabled(&app.db).await.unwrap_or(false)
        {
            match crate::figures::mcp_apps::capture(
                &app.db,
                hub,
                crate::figures::mcp_apps::CaptureInput {
                    server_id: &entry.id,
                    server_name: &entry.name,
                    tool: &descriptor,
                    resource_uri,
                    tool_input: &args,
                    raw_result: &raw_result,
                },
            )
            .await
            {
                Ok((id, sha256)) => Some(FigureRef {
                    id,
                    sha256,
                    kind: Some("mcp_app"),
                }),
                Err(error) => {
                    tracing::warn!(
                        server = %entry.name,
                        tool,
                        resource_uri,
                        %error,
                        "MCP App UI resource could not be captured; degrading to tool result"
                    );
                    None
                }
            }
        } else {
            None
        };
        Ok((call_result, app_figure))
    }
    .await;
    let ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    {
        let mut run = crate::util::lock(&trace);
        run.calls.push(Traced {
            server: entry.name.clone(),
            tool: tool.to_owned(),
            ok: outcome.is_ok(),
            ms: Some(ms),
            error: outcome.as_ref().err().map(ToString::to_string),
        });
        if let Ok((_, Some(figure))) = &outcome {
            run.figures.retain(|existing| existing.id != figure.id);
            run.figures.push(FigureRef {
                id: figure.id.clone(),
                sha256: figure.sha256.clone(),
                kind: figure.kind,
            });
        }
    }
    let (result, _) = outcome.map_err(HostValue::from)?;
    crate::util::lock(&images).extend(result.images);
    Ok(HostValue::from_json(&result.value))
}

/// One call from a program: checked against the owner's policy, then run
/// as the agent calling `execute`.
async fn run_tool(
    call: Call,
    name: &'static str,
    args: Vec<HostValue>,
    trace: Trace,
    images: Images,
    deadline: &Deadline,
) -> psychoscript::HostResult {
    let label = format!("{PATTERM_SERVER}.{name}");
    let args = Value::Object(arguments(&args, &label)?);
    let started = Instant::now();
    let outcome = async {
        let tool = call
            .tools
            .public(name, &call.caller)
            .map_err(|error| ("ToolError", shown(error)))?;
        permissions::authorize(
            &call.app,
            tool,
            &args,
            call.caller.process_id.as_deref(),
            deadline,
        )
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
    let mut run = crate::util::lock(&trace);
    run.calls.push(Traced {
        server: PATTERM_SERVER.to_owned(),
        tool: name.to_owned(),
        ok,
        ms: Some(ms),
        error,
    });
    match outcome {
        Ok(mut value) => {
            match name {
                "html_render" => take_figure(&mut value, &mut run.figures, None),
                "figure_render" => take_figure(&mut value, &mut run.figures, Some("native")),
                _ => {}
            }
            drop(run);
            take_images(&mut value, &images);
            Ok(HostValue::from_json(&value))
        }
        Err((kind, message)) => Err(Failure::new(kind, message).into()),
    }
}

/// Moves a rendered figure's hash from `html_render`'s reply into the
/// run's figures, replacing an earlier one with the same id.
fn take_figure(reply: &mut Value, figures: &mut Vec<FigureRef>, kind: Option<&'static str>) {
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
            kind,
        });
    }
    fields.remove("sha256");
}

/// Moves the images in a reply's `mcp_images` into the run's.
fn take_images(reply: &mut Value, images: &Images) {
    let Some(fields) = reply.as_object_mut() else {
        return;
    };
    if !fields.get("mcp_images").is_some_and(Value::is_array) {
        return;
    }
    let Some(Value::Array(items)) = fields.remove("mcp_images") else {
        return;
    };
    let mut images = crate::util::lock(images);
    images.extend(items.iter().filter_map(|item| {
        Some(ExternalImage {
            data: item.get("data")?.as_str()?.to_owned(),
            mime_type: item.get("mimeType")?.as_str()?.to_owned(),
        })
    }));
}

/// What a program sees of a failed call: the message of one it caused, or
/// "Server Error" for a fault, which is reported.
pub(crate) fn shown(error: AppError) -> String {
    if error.status_code().is_client_error() {
        error.client_message()
    } else {
        tracing::error!(%error, "code mode MCP call failed");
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
