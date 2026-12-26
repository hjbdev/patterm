//! What the composer shows besides rows: pending permissions, questions and
//! forms, usage, background tasks and the composer controls.

use std::collections::HashMap;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::claude::{
    CanUseTool, ClaudeControls, ClaudePending, ClaudeStatus, ClaudeTask, ClaudeUsage, TaskDetail,
};
use crate::elicitation::{self, Elicitation};
use crate::projection::{
    ControlOption, ControlSelector, Controls, DeliveryStatus, FormRequest, GoalSupport,
    NativeAgent, NativeCommand, Permission, Question, QuestionOption, QuestionRequest, Task,
    TaskStatus, Usage, UsageLimit, iso,
};

const FALLBACK_MODELS: [&str; 5] = ["default", "fable", "opus", "sonnet", "haiku"];
const FALLBACK_EFFORTS: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];
const MODES: [(&str, &str); 5] = [
    ("auto", "Auto"),
    ("manual", "Manual"),
    ("acceptEdits", "Accept edits"),
    ("plan", "Plan"),
    ("dontAsk", "Don't ask"),
];
// An edit preview past this many lines is cut, so a large file cannot flood
// the permission card.
const PREVIEW_LINES: usize = 200;

pub(super) fn delivery_status(status: ClaudeStatus) -> DeliveryStatus {
    match status {
        ClaudeStatus::Idle => DeliveryStatus::Idle,
        ClaudeStatus::Working => DeliveryStatus::Working,
        ClaudeStatus::Permission => DeliveryStatus::Permission,
        ClaudeStatus::Question => DeliveryStatus::Question,
        ClaudeStatus::Failed => DeliveryStatus::Error,
    }
}

pub(super) fn pending(
    items: &[ClaudePending],
) -> (Vec<Permission>, Vec<QuestionRequest>, Vec<FormRequest>) {
    let (mut permissions, mut questions, mut forms) = (Vec::new(), Vec::new(), Vec::new());
    for item in items {
        match item {
            ClaudePending::Permission {
                request_id,
                request,
            } => permissions.push(permission(request_id, request)),
            ClaudePending::Question {
                request_id,
                request,
            } => questions.push(question(request_id, request)),
            ClaudePending::Form {
                request_id,
                request,
            } => forms.push(form(request_id, request).view),
        }
    }
    (permissions, questions, forms)
}

/// The form a pending elicitation shows, which also shapes its answer.
pub(super) fn form(
    request_id: &str,
    request: &crate::claude::protocol::Elicitation,
) -> elicitation::ElicitationForm {
    let source = request
        .mcp_server_name
        .as_deref()
        .filter(|server| !server.is_empty())
        .map(|server| {
            format!(
                "the {} MCP server",
                request.display_name.as_deref().unwrap_or(server)
            )
        });
    elicitation::form(&Elicitation {
        id: request_id,
        message: &request.message,
        title: request.title.as_deref(),
        source,
        mode: request.mode.as_deref(),
        schema: request.requested_schema.as_ref(),
        url: request.url.as_deref(),
        pair_other_fields: false,
    })
}

// Claude persists a rule only when the request offers permission
// suggestions; otherwise Always allow would silently degrade to once.
fn permission(request_id: &str, request: &CanUseTool) -> Permission {
    let input = &request.input;
    let plan = (request.tool_name == "ExitPlanMode")
        .then(|| input.get("plan").and_then(Value::as_str))
        .flatten()
        .map(str::to_owned);
    let action = if plan.is_some() {
        "Approve the plan?".to_owned()
    } else {
        request
            .title
            .clone()
            .unwrap_or_else(|| request.tool_name.clone())
    };
    // A subagent's request pauses the whole turn; say whose it is.
    let action = if request.from_subagent() {
        format!("Subagent: {action}")
    } else {
        action
    };
    let detail = [
        request.description.clone(),
        request.decision_reason.clone(),
        request
            .blocked_path
            .as_ref()
            .map(|path| format!("Outside the allowed directories: {path}")),
    ]
    .into_iter()
    .flatten()
    .filter(|line| !line.is_empty())
    .collect::<Vec<_>>()
    .join("\n");
    let command = input
        .get("command")
        .and_then(Value::as_str)
        .filter(|command| !command.is_empty());
    let patch = edit_preview(input);
    let resources = if command.is_some() || patch.is_some() || plan.is_some() || input.is_null() {
        Vec::new()
    } else {
        vec![serde_json::to_string(input).unwrap_or_default()]
    };
    let suggested = request
        .permission_suggestions
        .as_ref()
        .and_then(Value::as_array)
        .is_some_and(|suggestions| !suggestions.is_empty());
    let planned = plan.is_some();
    Permission {
        id: request_id.to_owned(),
        action,
        resources,
        always: (!planned && !suggested).then_some(false),
        always_label: planned.then(|| "Yes, auto-accept edits".into()),
        once_label: planned.then(|| "Yes, approve edits manually".into()),
        reject_label: planned.then(|| "No, keep planning".into()),
        detail: (!detail.is_empty()).then_some(detail),
        command: command.map(str::to_owned),
        patch,
        plan,
        feedback: Some(true),
        ..Permission::default()
    }
}

/// A readable preview of what an Edit, MultiEdit or Write would change.
fn edit_preview(input: &Value) -> Option<String> {
    let mut lines = Vec::new();
    let mut hunk = |before: Option<&Value>, after: Option<&Value>| {
        lines.push("@@".to_owned());
        for (value, sign) in [(before, '-'), (after, '+')] {
            if let Some(text) = value
                .and_then(Value::as_str)
                .filter(|text| !text.is_empty())
            {
                lines.extend(text.split('\n').map(|line| format!("{sign}{line}")));
            }
        }
    };
    let text = |key: &str| input.get(key).filter(|value| value.is_string());
    if text("old_string").is_some() || text("new_string").is_some() {
        hunk(text("old_string"), text("new_string"));
    } else if let Some(edits) = input.get("edits").and_then(Value::as_array) {
        for edit in edits {
            hunk(edit.get("old_string"), edit.get("new_string"));
        }
    } else if let Some(content) = text("content") {
        hunk(None, Some(content));
    }
    if lines.is_empty() {
        return None;
    }
    let more = lines.len().saturating_sub(PREVIEW_LINES);
    lines.truncate(PREVIEW_LINES);
    if more > 0 {
        lines.push(format!("… {more} more lines"));
    }
    let file = input
        .get("file_path")
        .and_then(Value::as_str)
        .filter(|file| !file.is_empty());
    Some(
        file.map(|file| format!("+++ {file}"))
            .into_iter()
            .chain(lines)
            .collect::<Vec<_>>()
            .join("\n"),
    )
}

// AskUserQuestion uses `multiSelect` and always offers a free-text answer.
// A question's id is its text, namespaced by the request so two requests
// never share answer state.
fn question(request_id: &str, request: &CanUseTool) -> QuestionRequest {
    let questions = request
        .input
        .get("questions")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .filter_map(|item| {
            let text = item.get("question")?.as_str()?;
            let options = item
                .get("options")
                .and_then(Value::as_array)
                .map(|options| {
                    options
                        .iter()
                        .filter_map(|option| {
                            Some(QuestionOption {
                                label: option.get("label")?.as_str()?.to_owned(),
                                description: option
                                    .get("description")
                                    .and_then(Value::as_str)
                                    .map(str::to_owned),
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();
            Some(Question {
                key: format!("{request_id}:{text}"),
                question: text.to_owned(),
                header: item
                    .get("header")
                    .and_then(Value::as_str)
                    .filter(|header| !header.is_empty())
                    .map(str::to_owned),
                options,
                multiple: item.get("multiSelect") == Some(&Value::Bool(true)),
                custom: true,
                optional: None,
            })
        })
        .collect();
    QuestionRequest {
        id: request_id.to_owned(),
        questions,
    }
}

pub(super) fn usage(usage: &ClaudeUsage) -> Option<Usage> {
    let limits = usage
        .limits
        .iter()
        .filter(|(_, reading)| reading.used_percent.is_finite() && reading.used_percent >= 0.0)
        .map(|(kind, reading)| UsageLimit {
            label: limit_label(kind).to_owned(),
            used_percent: reading.used_percent.min(100.0),
            resets_at: reading.resets_at.map(iso),
            observed_at: Some(iso(reading.observed_at)),
        })
        .collect();
    let view = Usage {
        context_tokens: usage.context_tokens,
        context_window: usage.context_window,
        input_tokens: usage.input_tokens,
        output_tokens: usage.output_tokens,
        cost_usd: usage
            .cost_usd
            .filter(|cost| cost.is_finite() && *cost >= 0.0),
        limits,
        last_model_activity_at: usage.last_model_activity_at.map(iso),
    };
    (view != Usage::default()).then_some(view)
}

fn limit_label(kind: &str) -> &str {
    match kind {
        "five_hour" => "5h limit",
        "seven_day" => "Weekly limit",
        "seven_day_opus" => "Weekly Opus",
        "seven_day_sonnet" => "Weekly Sonnet",
        "overage" => "Overage",
        other => other,
    }
}

/// A workflow's detail is its own progress until Claude reports an error or
/// a summary for it.
pub(super) fn tasks(tasks: &[ClaudeTask], workflow_details: &HashMap<String, String>) -> Vec<Task> {
    tasks
        .iter()
        .map(|task| {
            let status = match task.status.as_str() {
                "pending" => TaskStatus::Pending,
                "paused" => TaskStatus::Paused,
                "completed" => TaskStatus::Completed,
                "failed" => TaskStatus::Failed,
                "stopped" => TaskStatus::Stopped,
                _ => TaskStatus::Running,
            };
            let detail = workflow_details.get(&task.id).cloned().or_else(|| {
                task.detail.as_ref().map(|detail| match detail {
                    TaskDetail::Summary(text) | TaskDetail::Error(text) => text.clone(),
                    TaskDetail::UsingTool(tool) => format!("Using {tool}"),
                })
            });
            Task {
                native_agent: task.native_agent.as_ref().map(|native| NativeAgent {
                    parent_native_id: native.parent_id.clone(),
                    tool_ids: native.tool_ids.clone(),
                    readable: native.readable,
                }),
                id: task.id.clone(),
                label: if task.label.is_empty() {
                    "Background task".into()
                } else {
                    task.label.clone()
                },
                kind: task.kind.clone().filter(|kind| !kind.is_empty()),
                status,
                detail: detail.filter(|detail| !detail.is_empty()),
                stoppable: task.stoppable
                    && matches!(
                        status,
                        TaskStatus::Running | TaskStatus::Pending | TaskStatus::Paused
                    ),
                stops_all: false,
            }
        })
        .collect()
}

pub(super) fn controls(state: &ClaudeControls, salt: Uuid, remote: bool) -> Controls {
    let commands: Vec<NativeCommand> = state
        .commands
        .iter()
        .filter_map(|command| {
            let name = command.get("name")?.as_str()?;
            // Names with a leading `__` are Claude Code internals.
            (!name.is_empty() && !name.starts_with("__")).then(|| NativeCommand {
                name: name.to_owned(),
                description: command
                    .get("description")
                    .and_then(Value::as_str)
                    .filter(|text| !text.is_empty())
                    .map(str::to_owned),
            })
        })
        .collect();
    // Claude's goal is a stop condition: it can be replaced or cleared,
    // never paused.
    let goals = commands
        .iter()
        .any(|command| command.name == "goal")
        .then_some(GoalSupport {
            can_pause: false,
            can_resume: false,
            can_edit: true,
            can_budget: false,
        });
    let models: Vec<&Value> = state
        .models
        .iter()
        .filter(|model| {
            model
                .get("value")
                .and_then(Value::as_str)
                .is_some_and(|value| !value.is_empty())
        })
        .collect();
    let current = models
        .iter()
        .find(|model| model.get("value").and_then(Value::as_str) == Some(state.model.as_str()))
        .copied();
    Controls {
        selectors: [
            Some(model_selector(state, &models)),
            effort_selector(state, current),
            Some(mode_selector(state, current, remote)),
        ]
        .into_iter()
        .flatten()
        .collect(),
        commands,
        revision: Some(revision(state, salt)),
        goals,
    }
}

// Options come from Claude Code's own model list, so they name the account's
// versioned models. The default entry shows which model it resolves to.
fn model_selector(state: &ClaudeControls, models: &[&Value]) -> ControlSelector {
    let mut options: Vec<ControlOption> = if models.is_empty() {
        FALLBACK_MODELS
            .iter()
            .map(|alias| option(alias, &capitalised(alias)))
            .collect()
    } else {
        models
            .iter()
            .map(|model| {
                let value = model
                    .get("value")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let display = model
                    .get("displayName")
                    .and_then(Value::as_str)
                    .filter(|name| !name.is_empty())
                    .unwrap_or(value);
                let resolved = model
                    .get("description")
                    .and_then(Value::as_str)
                    .and_then(|text| text.split(" · ").next())
                    .map(str::trim)
                    .unwrap_or_default();
                if value == "default" && !resolved.is_empty() {
                    option(value, &format!("Default ({resolved})"))
                } else {
                    option(value, display)
                }
            })
            .collect()
    };
    // A launch model typed as a full id or alias outside the list stays
    // selectable.
    if !options.iter().any(|option| option.value == state.model) {
        options.push(option(&state.model, &state.model));
    }
    selector("model", "Model", &state.model, options)
}

// Levels come from the selected model's native `supportedEffortLevels`; a
// model without them has no effort control. A model outside the native list,
// or a list that has not arrived, falls back to the `--effort` levels.
fn effort_selector(state: &ClaudeControls, current: Option<&Value>) -> Option<ControlSelector> {
    let value = state
        .effort
        .as_deref()
        .filter(|effort| !effort.is_empty())
        .unwrap_or("default");
    let levels: Vec<&str> = match current {
        Some(model) => model
            .get("supportedEffortLevels")
            .and_then(Value::as_array)
            .map(|levels| {
                levels
                    .iter()
                    .filter_map(Value::as_str)
                    .filter(|level| !level.is_empty())
                    .collect()
            })
            .unwrap_or_default(),
        None => FALLBACK_EFFORTS.to_vec(),
    };
    if levels.is_empty() && value == "default" {
        return None;
    }
    let resolved = (value == "default")
        .then_some(state.applied_effort.as_deref())
        .flatten();
    let mut options = vec![option(
        "default",
        &resolved.map_or_else(
            || "Default".to_owned(),
            |level| format!("Default ({})", effort_label(level)),
        ),
    )];
    options.extend(
        levels
            .iter()
            .map(|level| option(level, &effort_label(level))),
    );
    if !options.iter().any(|option| option.value == value) {
        options.push(option(value, &effort_label(value)));
    }
    Some(selector("effort", "Effort", value, options))
}

// Claude Code marks the models that can run in auto mode. Sandboxed sessions
// and Patterm Auto mode hide native auto-approval modes (`auto`,
// `acceptEdits`, `dontAsk`) so Claude only runs in `manual` or `plan`.
fn mode_selector(state: &ClaudeControls, current: Option<&Value>, remote: bool) -> ControlSelector {
    let restricted = remote || state.auto_approval_managed;
    let auto = !restricted
        && (current.is_none_or(|model| model.get("supportsAutoMode") == Some(&Value::Bool(true)))
            || state.mode == "auto");
    let options = MODES
        .iter()
        .filter(|(value, _)| {
            if restricted {
                matches!(*value, "manual" | "plan")
            } else {
                *value != "auto" || auto
            }
        })
        .map(|(value, label)| option(value, label))
        .collect();
    selector("mode", "Mode", &state.mode, options)
}

// Changes whenever anything the controls are built from changes, or the
// projection restarts, so a client holding controls can tell from a snapshot
// whether to read them again.
fn revision(state: &ClaudeControls, salt: Uuid) -> String {
    let key = json!([
        salt.to_string(),
        state.model,
        state.mode,
        state.effort,
        state.applied_effort,
        state.auto_approval_managed,
        state.models,
        state.commands
    ]);
    let digest = Sha256::digest(key.to_string().as_bytes());
    URL_SAFE_NO_PAD.encode(digest).chars().take(16).collect()
}

fn effort_label(level: &str) -> String {
    if level == "xhigh" {
        "Extra high".into()
    } else {
        capitalised(level)
    }
}

fn capitalised(text: &str) -> String {
    let mut characters = text.chars();
    characters
        .next()
        .map(|first| first.to_uppercase().chain(characters).collect())
        .unwrap_or_default()
}

fn option(value: &str, label: &str) -> ControlOption {
    ControlOption {
        value: value.to_owned(),
        label: label.to_owned(),
        description: None,
    }
}

fn selector(id: &str, label: &str, value: &str, options: Vec<ControlOption>) -> ControlSelector {
    ControlSelector {
        id: id.to_owned(),
        label: label.to_owned(),
        value: value.to_owned(),
        options,
    }
}
