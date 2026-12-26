//! What the composer shows besides rows: status, pending permissions and
//! forms, usage, tasks, controls and the notices the driver reports.

use agent_client_protocol_schema::v1::{PermissionOptionKind, RequestPermissionRequest};
use serde_json::{Value, json};

use super::activity;
use crate::acp::{
    AcpControls, AcpNotice, AcpPending, AcpStatus, AcpTask, AcpUsage, AgentTask, McpPolicy,
    StopScope, SubagentDetail, TaskStatus as AgentStatus, WorkingDetail, tool_kind_str,
};
use crate::elicitation::{self, Elicitation};
use crate::projection::{
    ControlOption, ControlSelector, Controls, DeliveryStatus, FormRequest, NativeAgent,
    NativeCommand, NoticeLevel, Permission, Task, TaskStatus, Usage, iso,
};

pub(super) fn status(status: &AcpStatus) -> (DeliveryStatus, Option<String>) {
    match status {
        AcpStatus::Starting => (DeliveryStatus::Unknown, None),
        AcpStatus::Idle => (DeliveryStatus::Idle, None),
        AcpStatus::Working(detail) => (
            DeliveryStatus::Working,
            detail.map(|detail| {
                match detail {
                    WorkingDetail::Stopping => "Stopping…",
                    WorkingDetail::BackgroundTools => "Background tools running…",
                    WorkingDetail::RecentActivity => "Recent background activity",
                }
                .to_owned()
            }),
        ),
        AcpStatus::Permission => (DeliveryStatus::Permission, None),
        AcpStatus::Question => (DeliveryStatus::Question, None),
        AcpStatus::Failed(detail) => (
            DeliveryStatus::Error,
            (!detail.is_empty()).then(|| detail.clone()),
        ),
    }
}

pub(super) fn pending(items: &[AcpPending]) -> (Vec<Permission>, Vec<FormRequest>) {
    let (mut permissions, mut forms) = (Vec::new(), Vec::new());
    for item in items {
        match item {
            AcpPending::Permission {
                request_id,
                request,
            } => {
                permissions.push(permission(request_id, request));
            }
            AcpPending::Form {
                request_id,
                request,
                pair_other_fields,
            } => forms.push(form(request_id, request, *pair_other_fields).view),
        }
    }
    (permissions, forms)
}

/// The form a pending elicitation shows, which also shapes its answer.
pub(super) fn form(
    request_id: &str,
    request: &crate::acp::Elicitation,
    pair_other_fields: bool,
) -> elicitation::ElicitationForm {
    elicitation::form(&Elicitation {
        id: request_id,
        message: &request.message,
        title: request.title.as_deref(),
        source: None,
        mode: request.mode.as_deref(),
        schema: request.requested_schema.as_ref(),
        url: request.url.as_deref(),
        pair_other_fields,
    })
}

fn permission(id: &str, request: &RequestPermissionRequest) -> Permission {
    let fields = &request.tool_call.fields;
    let input = fields.raw_input.as_ref().unwrap_or(&Value::Null);
    let text = |value: Option<&Value>| {
        value
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty())
            .map(str::to_owned)
    };
    let mut resources: Vec<String> = fields
        .locations
        .as_deref()
        .unwrap_or_default()
        .iter()
        .map(|location| location.path.to_string_lossy().into_owned())
        .collect();
    if let Some(target) = input
        .get("Path")
        .or_else(|| input.get("path"))
        .and_then(Value::as_str)
        && !resources.iter().any(|resource| resource == target)
    {
        resources.push(target.to_owned());
    }
    let kind = fields.kind.map(tool_kind_str);
    let name = fields.name.as_deref();
    let reads = kind == Some("read")
        || (kind.is_none_or(|kind| kind == "other")
            && matches!(name, Some("view_file" | "read_file")));
    let option =
        |wanted: PermissionOptionKind| request.options.iter().find(|option| option.kind == wanted);
    let (once, always, reject) = (
        option(PermissionOptionKind::AllowOnce),
        option(PermissionOptionKind::AllowAlways),
        option(PermissionOptionKind::RejectOnce),
    );
    let label = |option: Option<&agent_client_protocol_schema::v1::PermissionOption>| {
        option
            .map(|option| option.name.as_str())
            .filter(|name| !name.is_empty())
            .map(str::to_owned)
    };
    Permission {
        id: id.to_owned(),
        action: fields
            .title
            .as_deref()
            .unwrap_or("Tool permission")
            .to_owned(),
        tool_kind: if reads {
            Some("read".into())
        } else {
            kind.or(name)
                .filter(|kind| !kind.is_empty())
                .map(str::to_owned)
        },
        resources,
        once: Some(once.is_some()),
        always: always.is_none().then_some(false),
        always_label: label(always),
        once_label: label(once),
        reject_label: label(reject),
        detail: text(input.get("Reason")),
        command: text(input.get("command").or_else(|| input.get("CommandLine"))),
        patch: fields.content.as_deref().and_then(super::diff::preview),
        ..Permission::default()
    }
}

pub(super) fn usage(usage: &AcpUsage) -> Option<Usage> {
    let view = Usage {
        context_tokens: usage.context_tokens,
        context_window: usage.context_window,
        input_tokens: usage.input_tokens,
        output_tokens: usage.output_tokens,
        cost_usd: None,
        limits: Vec::new(),
        last_model_activity_at: usage.last_model_activity_at.map(iso),
    };
    (view != Usage::default()).then_some(view)
}

pub(super) fn running_tasks(tasks: &[AcpTask]) -> u32 {
    let running = tasks
        .iter()
        .filter(|task| match task {
            AcpTask::Agent(agent) => agent.status().is_live(),
            AcpTask::Command { status, .. } => status.is_live(),
        })
        .count();
    u32::try_from(running).unwrap_or(u32::MAX)
}

pub(super) fn tasks(tasks: &[AcpTask]) -> Vec<Task> {
    tasks
        .iter()
        .map(|task| match task {
            AcpTask::Agent(agent) => agent_task(agent),
            // Command ids are their tool rows', as the task drawer opens them.
            AcpTask::Command {
                id,
                label,
                status,
                stoppable,
                stop_scope,
            } => {
                let (detail, stops_all) = match stop_scope {
                    Some(StopScope::Turn) => (Some("Stop also ends the current turn"), true),
                    Some(StopScope::AllCommands) => {
                        (Some("Stop ends every background command"), true)
                    }
                    None => (None, false),
                };
                let status = task_status(*status);
                Task {
                    native_agent: None,
                    id: format!("tool:{id}"),
                    label: label.clone(),
                    kind: Some("local_bash".into()),
                    status,
                    detail: detail.map(str::to_owned),
                    stoppable: *stoppable
                        && matches!(status, TaskStatus::Running | TaskStatus::Pending),
                    stops_all,
                }
            }
        })
        .collect()
}

fn agent_task(agent: &AgentTask) -> Task {
    let plural = |count: usize, one: &str, many: &str| {
        format!("{count} {}", if count == 1 { one } else { many })
    };
    let (id, label, kind, status, detail, native_agent) = match agent {
        AgentTask::Subagent {
            id,
            label,
            kind,
            status,
            detail,
            tool_ids,
            readable,
        } => (
            id,
            label,
            kind.clone(),
            *status,
            detail.as_ref().map(|detail| match detail {
                SubagentDetail::Reply(text) | SubagentDetail::Error(text) => text.clone(),
                SubagentDetail::Tool { name, input } => activity::label(name, input),
            }),
            Some(NativeAgent {
                // Only children spawned by the managed root are tracked today.
                parent_native_id: None,
                tool_ids: tool_ids.clone(),
                readable: *readable,
            }),
        ),
        AgentTask::Workflow {
            id,
            label,
            status,
            phase,
            agents_done,
            agents,
            ..
        } => {
            let prefix = phase
                .as_ref()
                .map(|phase| format!("{phase} · "))
                .unwrap_or_default();
            let detail = if *agents > 0 {
                Some(format!("{prefix}{agents_done}/{agents} agents"))
            } else {
                phase.clone()
            };
            (id, label, "workflow".to_owned(), *status, detail, None)
        }
        AgentTask::Swarm {
            id,
            label,
            status,
            working,
            workers,
            messages,
        } => {
            let messages = plural(*messages, "msg", "msgs");
            let detail = if *working > 0 {
                format!("{working} working · {messages}")
            } else {
                format!("{} · {messages}", plural(*workers, "worker", "workers"))
            };
            (id, label, "swarm".to_owned(), *status, Some(detail), None)
        }
    };
    Task {
        native_agent,
        id: id.clone(),
        label: label.clone(),
        kind: (!kind.is_empty()).then_some(kind),
        status: task_status(status),
        detail: detail.filter(|detail| !detail.is_empty()),
        stoppable: false,
        stops_all: false,
    }
}

fn task_status(status: AgentStatus) -> TaskStatus {
    match status {
        AgentStatus::Pending => TaskStatus::Pending,
        AgentStatus::Running => TaskStatus::Running,
        AgentStatus::Completed => TaskStatus::Completed,
        AgentStatus::Failed => TaskStatus::Failed,
        AgentStatus::Stopped => TaskStatus::Stopped,
    }
}

/// agy's select options as selectors, then Patterm's MCP approval policy.
pub(super) fn controls(state: &AcpControls, revision: u64) -> Controls {
    let policy = match state.mcp_policy {
        McpPolicy::Allow => "allow",
        McpPolicy::Ask => "ask",
    };
    let mcp = json!({ "id": "patterm_mcp", "name": "MCP in Auto", "type": "select", "currentValue": policy, "options": [
        { "value": "allow", "name": "Allow MCP tools", "description": "In Auto mode, approve reads and writes on MCP servers supplied to this session. Other tool requests still follow agy permissions." },
        { "value": "ask", "name": "Ask for MCP tools", "description": "Show native MCP approval requests, including in Auto mode." }
    ] });
    let string = |value: Option<&Value>| match value {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Null) | None => "undefined".into(),
        Some(other) => other.to_string(),
    };
    let selectors = state
        .config_options
        .iter()
        .chain((!state.auto_approval_managed).then_some(&mcp))
        .filter(|option| option.get("type").and_then(Value::as_str) == Some("select"))
        .map(|option| ControlSelector {
            id: string(option.get("id")),
            label: string(option.get("name")),
            value: string(option.get("currentValue")),
            options: crate::acp::start::option_entries(option)
                .filter(|entry| {
                    if state.auto_approval_managed && option["id"] == "mode" {
                        !matches!(
                            entry.get("value").and_then(Value::as_str),
                            Some("auto" | "accept-edits")
                        )
                    } else {
                        true
                    }
                })
                .map(|entry| ControlOption {
                    value: string(entry.get("value")),
                    label: if option["id"] == "thought_level"
                        && entry["value"]
                            .as_str()
                            .is_some_and(crate::acp::start::is_xhigh)
                    {
                        "XHigh".into()
                    } else {
                        string(entry.get("name"))
                    },
                    description: entry
                        .get("description")
                        .and_then(Value::as_str)
                        .filter(|text| !text.is_empty())
                        .map(str::to_owned),
                })
                .collect(),
        })
        .collect();
    Controls {
        selectors,
        commands: state
            .commands
            .iter()
            .map(|command| NativeCommand {
                name: string(command.get("name")),
                description: Some(
                    command
                        .get("description")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned(),
                ),
            })
            .collect(),
        revision: Some(revision.to_string()),
        goals: None,
    }
}

/// A notice's row id when it is updated in place, its level and text.
pub(super) fn notice(notice: &AcpNotice) -> (Option<&'static str>, NoticeLevel, String) {
    let warning = |text: String| (None, NoticeLevel::Warning, text);
    match notice {
        AcpNotice::StoppedAtTokenLimit => warning("Antigravity stopped at its token limit.".into()),
        AcpNotice::StoppedAtRequestLimit => warning("Antigravity stopped at its request limit.".into()),
        AcpNotice::Refused => warning("Antigravity declined to continue.".into()),
        AcpNotice::SettingsUnreadable(error) => warning(format!(
            "Saved Antigravity settings could not be read and were reset to ask for MCP approvals ({error})."
        )),
        AcpNotice::SavedModelUnavailable(model) => {
            warning(format!("Saved Antigravity model “{model}” is no longer available; keeping its current model."))
        }
        AcpNotice::SavedReasoningNotRestored(level) => warning(format!(
            "Saved Antigravity reasoning level “{level}” could not be restored; keeping its current setting."
        )),
        AcpNotice::SavedReasoningNotOffered(level) => warning(format!(
            "Saved Antigravity reasoning level “{level}” is no longer offered; keeping its current setting."
        )),
        AcpNotice::ModeNotOffered(mode) => warning(format!(
            "Antigravity does not offer {mode} mode for this account or platform. Its native mode is unchanged; MCP requests still ask for approval."
        )),
        AcpNotice::ManyMcpServers => warning(
            "Antigravity may omit MCP tools when the combined catalogue is large. Patterm sent all configured servers but cannot tell which tools Antigravity makes available.".into(),
        ),
        AcpNotice::SettingsNotSaved { code } => (
            Some("acp-settings-save"),
            NoticeLevel::Warning,
            format!(
                "Could not save Antigravity controls{}. Current controls still apply, but resume may use older settings.",
                code.as_ref().map(|code| format!(" ({code})")).unwrap_or_default()
            ),
        ),
        AcpNotice::SettingsSavedAgain => {
            (Some("acp-settings-save"), NoticeLevel::Info, "Antigravity controls are saved again.".into())
        }
    }
}
