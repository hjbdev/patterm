//! Agents on paired hosts: `host_read`, and the routing that sends a read
//! tool's `host:process` address to the host it names.

use std::borrow::Cow;

use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::Deserialize;
use serde_json::{Map, Value};

use crate::cross_host::{self, REMOTE_READ_TOOLS};
use crate::mcp::{Call, Caller, Registry, refused};
use crate::pairing::Peers;

pub fn register(registry: &mut Registry) {
    registry
        .tool(
            "host_read",
            "cli.hosts",
            "Run a read-only tool on a paired host, within the project linked with yours.",
        )
        .usage(&[
            "For reads without a process ID, such as todo_list, scratchpad_get, worktree_list, or diff_current on another host. Process reads also accept host:process addresses directly.",
            "Agents on other hosts can be read but never controlled. To make something happen there, send_message the agent.",
        ])
        .reads()
        .handle(host_read);
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct HostRead {
    host: String,
    tool: String,
    #[serde(default)]
    arguments: Option<Map<String, Value>>,
}

impl JsonSchema for HostRead {
    fn schema_name() -> Cow<'static, str> {
        "HostRead".into()
    }

    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        json_schema!({
            "type": "object",
            "required": ["host", "tool"],
            "properties": {
                "host": { "type": "string", "description": "Paired host name, as in the host field of list_processes." },
                "tool": { "type": "string", "enum": REMOTE_READ_TOOLS, "description": "Read-only tool to run there." },
                "arguments": { "type": "object", "description": "The tool's usual arguments. Process IDs are the other host's own, without the host prefix." }
            }
        })
    }
}

/// Whether the caller may read agents on other hosts: an agent in a
/// project, not a workspace caller or another host's.
fn reaches_hosts(caller: &Caller) -> bool {
    !caller.has_workspace_scope() && caller.session_role != "remote"
}

async fn host_read(call: Call, args: HostRead) -> laravel::Result<Value> {
    if !reaches_hosts(&call.caller) {
        return Err(refused(
            "host_read: only agents in a linked project can read other hosts",
        ));
    }
    let host = cross_host::host_named(&args.host).await?;
    let peers = laravel::resolve::<Peers>().await?;
    cross_host::read(
        &peers,
        &call.caller.project_id,
        &host.host_id,
        &args.tool,
        Value::Object(args.arguments.unwrap_or_default()),
    )
    .await
}

/// Sends a call whose `process_id` names an agent on a paired host to that
/// host, as the TypeScript registry's router did. `None` leaves the call
/// local. Agents on other hosts are read and messaged, never controlled.
pub async fn route(name: &str, args: &Value, caller: &Caller) -> Option<laravel::Result<Value>> {
    if let Some(host) = args
        .get("host")
        .filter(|_| cross_host::REMOTE_ROUTINE_TOOLS.contains(&name))
    {
        return Some(routine(name, host, args, caller).await);
    }
    if caller.session_role == "remote" {
        return None;
    }
    let process_id = args.get("process_id").and_then(Value::as_str)?;
    let target = match cross_host::parse_address(process_id).await {
        Ok(target) => target?,
        Err(error) => return Some(Err(error)),
    };
    if !REMOTE_READ_TOOLS.contains(&name) {
        return Some(Err(refused(format!(
            "{name} cannot act on {}, an agent on another host. Send it a message with send_message instead.",
            target.address
        ))));
    }
    if caller.has_workspace_scope() {
        return Some(Err(refused(
            "Only agents in a linked project can read agents on other hosts.",
        )));
    }
    let mut args = args.clone();
    args["process_id"] = Value::String(target.process_id.clone());
    Some(
        async {
            let peers = laravel::resolve::<Peers>().await?;
            cross_host::read(&peers, &caller.project_id, &target.host_id, name, args).await
        }
        .await,
    )
}

/// A routine tool with `host` is saved or read on that paired host, which
/// owns and runs the routine, as the TypeScript registry's forward did.
async fn routine(
    name: &str,
    host: &Value,
    args: &Value,
    caller: &Caller,
) -> laravel::Result<Value> {
    let host = host
        .as_str()
        .filter(|host| !host.is_empty())
        .ok_or_else(|| refused("host must be a paired host name"))?;
    let Some(process_id) = caller
        .process_id
        .clone()
        .filter(|_| !caller.has_workspace_scope() && caller.session_role != "remote")
    else {
        return Err(refused(format!(
            "{name}: only agents in a linked project can use routines on other hosts"
        )));
    };
    let peer = cross_host::host_named(host).await?;
    let mut rest = args.clone();
    if let Value::Object(fields) = &mut rest {
        fields.remove("host");
    }
    let peers = laravel::resolve::<Peers>().await?;
    cross_host::routine(
        &peers,
        &caller.project_id,
        &peer.host_id,
        name,
        rest,
        cross_host::RoutineAgent {
            session_id: caller.session_id.clone(),
            process_id: Some(process_id),
            name: caller
                .title
                .clone()
                .unwrap_or_else(|| "An agent".to_owned()),
        },
    )
    .await
}

/// Paired agents in the caller's project, for `list_processes` and
/// `get_project_status`. Reads made for another host never reach back
/// out, so two hosts never list each other in a loop.
pub async fn remote_rows(
    caller: &Caller,
    project_id: Option<&str>,
    arguments: Value,
) -> laravel::Result<(Vec<Value>, Vec<String>)> {
    let Some(project_id) = project_id.filter(|_| reaches_hosts(caller)) else {
        return Ok((Vec::new(), Vec::new()));
    };
    let peers = laravel::resolve::<Peers>().await?;
    cross_host::remote_processes(&peers, project_id, arguments).await
}
