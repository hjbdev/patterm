//! What a snapshot carries besides rows, in the client contract's shape:
//! the dock's requests, tasks, usage, the queue, the goal and the controls.

use serde_json::Value;

use super::super::{
    GoalStatus as NativeGoalStatus, OpenCodeControls, OpenCodeGoal, OpenCodeStatus, OpenCodeTask,
    OpenCodeUsage, QueueDelivery as NativeDelivery, Queued, TaskStatus as NativeTaskStatus,
};
use super::rows::string;
use crate::projection::{
    ControlOption, ControlSelector, Controls, DeliveryStatus, FormCondition, FormConditionOp,
    FormField, FormFieldType, FormOption, FormRequest, Goal, GoalStatus, GoalSupport, NativeAgent,
    NativeCommand, Permission, QueueDelivery, QueuedMessage, Task, TaskStatus, Usage, iso,
};

pub(super) fn status(status: Option<&OpenCodeStatus>) -> (DeliveryStatus, Option<String>) {
    match status {
        None => (DeliveryStatus::Unknown, None),
        Some(OpenCodeStatus::Idle) => (DeliveryStatus::Idle, None),
        Some(OpenCodeStatus::Working) => (DeliveryStatus::Working, None),
        Some(OpenCodeStatus::Permission) => (DeliveryStatus::Permission, None),
        Some(OpenCodeStatus::Question) => (DeliveryStatus::Question, None),
        Some(OpenCodeStatus::Failed(detail)) => (
            DeliveryStatus::Error,
            detail.clone().filter(|detail| !detail.is_empty()),
        ),
    }
}

/// A native permission request: the agent's message, the resources, and
/// the patterns an "always" reply would save. Always is offered only when
/// there is a pattern to save, and names it. Every reply can carry
/// feedback.
pub(super) fn permission(row: &Value) -> Option<Permission> {
    let id = string(&row["id"])?;
    let save: Option<Vec<&str>> = row["save"].as_array().map(|save| {
        save.iter()
            .filter_map(Value::as_str)
            .filter(|item| !item.is_empty())
            .collect()
    });
    let detail = row["message"]
        .as_str()
        .map(str::trim)
        .filter(|message| !message.is_empty())
        .or_else(|| string(&row["detail"]));
    let patch = string(&row["metadata"]["diff"]).or_else(|| string(&row["patch"]));
    let optional = |key: &str, alias: &str| {
        string(&row[key])
            .or_else(|| string(&row[alias]))
            .map(str::to_owned)
    };
    let always_label = save.as_ref().filter(|save| !save.is_empty()).map(|save| {
        let more = if save.len() > 3 { "…" } else { "" };
        format!(
            "Always allow {}{more}",
            save[..save.len().min(3)].join(", ")
        )
    });
    let action = match row.get("action") {
        None | Some(Value::Null) => "Request".to_owned(),
        Some(Value::String(action)) => action.clone(),
        Some(other) => other.to_string(),
    };
    let resources: Vec<String> = row["resources"]
        .as_array()
        .map(|resources| resources.iter().map(super::value_string).collect())
        .unwrap_or_default();
    let action_lower = action.trim().to_ascii_lowercase();
    let action_norm = action_lower
        .strip_prefix("subagent:")
        .map(str::trim)
        .unwrap_or(action_lower.as_str());
    let tool_kind = string(&row["tool_kind"])
        .map(str::to_owned)
        .or_else(|| match action_norm {
            "bash" | "shell" => Some("execute".to_owned()),
            "edit" | "write" | "patch" => Some("edit".to_owned()),
            "delete" | "remove" => Some("delete".to_owned()),
            "read" | "glob" | "grep" | "list" => Some("read".to_owned()),
            _ => None,
        });
    let command = string(&row["command"])
        .or_else(|| string(&row["metadata"]["command"]))
        .map(str::to_owned)
        .or_else(|| {
            matches!(action_norm, "bash" | "shell")
                .then(|| {
                    let joined: Vec<&str> = resources
                        .iter()
                        .map(String::as_str)
                        .filter(|s| !s.trim().is_empty())
                        .collect();
                    (!joined.is_empty()).then(|| joined.join("\n"))
                })
                .flatten()
        });
    let cwd = string(&row["cwd"])
        .or_else(|| string(&row["metadata"]["cwd"]))
        .map(str::to_owned);
    Some(Permission {
        id: id.to_owned(),
        action,
        tool_kind,
        resources,
        once: row["once"].as_bool(),
        always: match &save {
            Some(save) if save.is_empty() => Some(false),
            Some(_) => None,
            None => (row["always"] == false).then_some(false),
        },
        always_label: always_label.or_else(|| optional("always_label", "alwaysLabel")),
        once_label: optional("once_label", "onceLabel"),
        reject_label: optional("reject_label", "rejectLabel"),
        detail: detail.map(str::to_owned),
        command,
        cwd,
        patch: patch.map(str::to_owned),
        plan: string(&row["plan"]).map(str::to_owned),
        feedback: Some(true),
        auto_reason: None,
    })
}

/// A native form. Every one can be cancelled, so it is declinable; fields
/// keep their native types and conditions, and unsupported ones are
/// dropped.
pub(super) fn form(row: &Value) -> Option<FormRequest> {
    let id = string(&row["id"])?;
    let fields = row["fields"].as_array()?;
    Some(FormRequest {
        id: id.to_owned(),
        title: string(&row["title"]).unwrap_or("Request").to_owned(),
        detail: string(&row["detail"]).map(str::to_owned),
        declinable: Some(true),
        fields: fields.iter().filter_map(field).collect(),
    })
}

fn field(field: &Value) -> Option<FormField> {
    let key = string(&field["key"])?;
    let kind = match string(&field["type"])? {
        "string" => FormFieldType::String,
        "number" => FormFieldType::Number,
        "integer" => FormFieldType::Integer,
        "boolean" => FormFieldType::Boolean,
        "multiselect" => FormFieldType::Multiselect,
        "external" => FormFieldType::External,
        _ => return None,
    };
    let number = |key: &str| field[key].as_f64().filter(|value| value.is_finite());
    let count = |key: &str| {
        // Item counts are whole; anything else is not a count.
        number(key)
            .filter(|value| value.fract() == 0.0 && *value >= 0.0 && *value <= f64::from(u32::MAX))
            .map(|value| {
                #[expect(
                    clippy::cast_possible_truncation,
                    clippy::cast_sign_loss,
                    reason = "checked above"
                )]
                let value = value as u32;
                value
            })
    };
    let text = |key: &str| field[key].as_str().map(str::to_owned);
    let options = field["options"].as_array().map_or(&[][..], Vec::as_slice);
    let conditions = field["when"].as_array().map_or(&[][..], Vec::as_slice);
    Some(FormField {
        key: key.to_owned(),
        kind,
        title: string(&field["title"]).map(str::to_owned),
        description: string(&field["description"]).map(str::to_owned),
        required: field["required"] == true,
        options: options
            .iter()
            .filter_map(|option| {
                Some(FormOption {
                    value: option["value"].as_str()?.to_owned(),
                    label: option["label"].as_str()?.to_owned(),
                    description: option["description"].as_str().map(str::to_owned),
                })
            })
            .collect(),
        custom: field["custom"] == true,
        placeholder: text("placeholder"),
        format: text("format"),
        minimum: number("minimum"),
        maximum: number("maximum"),
        min_items: count("minItems"),
        max_items: count("maxItems"),
        default_value: field.get("default").cloned(),
        when: conditions
            .iter()
            .filter_map(|condition| {
                let op = match condition["op"].as_str()? {
                    "eq" => FormConditionOp::Eq,
                    "neq" => FormConditionOp::Neq,
                    _ => return None,
                };
                let value = &condition["value"];
                if !(value.is_string() || value.is_number() || value.is_boolean()) {
                    return None;
                }
                Some(FormCondition {
                    key: string(&condition["key"])?.to_owned(),
                    op,
                    value: value.clone(),
                })
            })
            .collect(),
        url: text("url"),
    })
}

pub(super) fn task(task: &OpenCodeTask) -> Task {
    let status = match task.status {
        NativeTaskStatus::Running => TaskStatus::Running,
        NativeTaskStatus::Completed => TaskStatus::Completed,
        NativeTaskStatus::Failed => TaskStatus::Failed,
    };
    Task {
        id: task.id.clone(),
        label: Some(task.label.clone())
            .filter(|label| !label.is_empty())
            .unwrap_or_else(|| "Background task".into()),
        kind: Some(task.kind.clone()).filter(|kind| !kind.is_empty()),
        status,
        detail: None,
        stoppable: task.stoppable && status == TaskStatus::Running,
        stops_all: false,
        native_agent: task.native.then(|| NativeAgent {
            parent_native_id: task.parent_native_id.clone(),
            tool_ids: task.tool_ids.clone(),
            readable: task.readable,
        }),
    }
}

/// Usage, or none when OpenCode reported nothing.
pub(super) fn usage(usage: &OpenCodeUsage) -> Option<Usage> {
    let shown = Usage {
        context_tokens: usage.context_tokens,
        context_window: usage.context_window,
        input_tokens: usage.input_tokens,
        output_tokens: usage.output_tokens,
        cost_usd: usage.cost_usd.filter(|cost| cost.is_finite()),
        limits: Vec::new(),
        last_model_activity_at: usage.last_model_activity_at.map(iso),
    };
    (shown != Usage::default()).then_some(shown)
}

pub(super) fn queued(queued: &Queued) -> QueuedMessage {
    QueuedMessage {
        id: queued.id.clone(),
        text: queued.text.clone(),
        delivery: match queued.delivery {
            NativeDelivery::Steer => QueueDelivery::Steer,
            NativeDelivery::Queue => QueueDelivery::Queue,
            NativeDelivery::Undelivered => QueueDelivery::Undelivered,
        },
        reason: None,
        error: None,
        created_at: queued.created_at.map(iso),
        files: u32::try_from(queued.files).unwrap_or(u32::MAX),
    }
}

pub(super) fn goal(goal: &OpenCodeGoal) -> Goal {
    let count = |value: Option<u64>| value.map(|value| u32::try_from(value).unwrap_or(u32::MAX));
    Goal {
        objective: goal.objective.clone(),
        status: match goal.status {
            NativeGoalStatus::Active => GoalStatus::Active,
            NativeGoalStatus::Paused => GoalStatus::Paused,
            NativeGoalStatus::Complete => GoalStatus::Complete,
        },
        rounds: count(goal.rounds),
        max_rounds: count(goal.max_rounds),
        reason: goal.reason.clone(),
        tokens_used: None,
        token_budget: None,
        time_used_seconds: None,
        updated_at: goal.updated_at.map(iso),
    }
}

pub(super) fn controls(controls: &OpenCodeControls) -> Controls {
    let mut selectors = Vec::new();
    if !controls.models.is_empty() {
        selectors.push(ControlSelector {
            id: "model".into(),
            label: "Model".into(),
            value: controls.model.clone(),
            options: controls
                .models
                .iter()
                .map(|model| ControlOption {
                    value: model.value.clone(),
                    label: model.label.clone(),
                    description: Some(model.provider.clone()),
                })
                .collect(),
        });
    }
    if !controls.variants.is_empty() {
        let default = ControlOption {
            value: "default".into(),
            label: "Default".into(),
            description: None,
        };
        selectors.push(ControlSelector {
            id: "variant".into(),
            label: "Thinking".into(),
            value: controls.variant.clone(),
            options: std::iter::once(default)
                .chain(controls.variants.iter().map(option))
                .collect(),
        });
    }
    if let Some(first) = controls.agents.first() {
        selectors.push(ControlSelector {
            id: "agent".into(),
            label: "Agent".into(),
            value: controls
                .agent
                .clone()
                .unwrap_or_else(|| first.value.clone()),
            options: controls.agents.iter().map(option).collect(),
        });
    }
    Controls {
        selectors,
        commands: controls
            .commands
            .iter()
            .map(|command| NativeCommand {
                name: command.name.clone(),
                description: command.description.clone(),
            })
            .collect(),
        revision: Some(controls.revision.clone()),
        goals: controls.goals.then_some(GoalSupport {
            can_pause: true,
            can_resume: true,
            can_edit: true,
            can_budget: false,
        }),
    }
}

fn option(choice: &super::super::Choice) -> ControlOption {
    ControlOption {
        value: choice.value.clone(),
        label: choice.label.clone(),
        description: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn native_opencode_bash_and_edit_requests_populate_tool_kind_and_command() {
        let bash = permission(&json!({
            "id": "perm_1",
            "action": "bash",
            "message": "Run shell command",
            "resources": ["rm -rf /tmp/demo"],
            "metadata": { "cwd": "/repo" },
            "save": ["rm -rf *"],
            "sessionID": "ses_1",
            "source": "tool"
        }))
        .expect("bash permission");
        assert_eq!(bash.tool_kind.as_deref(), Some("execute"));
        assert_eq!(bash.command.as_deref(), Some("rm -rf /tmp/demo"));
        assert_eq!(bash.cwd.as_deref(), Some("/repo"));

        let edit = permission(&json!({
            "id": "perm_2",
            "action": "edit",
            "message": "Edit file",
            "resources": ["/etc/hosts"],
            "metadata": {},
            "save": [],
            "sessionID": "ses_1",
            "source": "tool"
        }))
        .expect("edit permission");
        assert_eq!(edit.tool_kind.as_deref(), Some("edit"));
        assert_eq!(edit.command, None);
        assert_eq!(edit.resources, vec!["/etc/hosts"]);

        let subagent_bash = permission(&json!({
            "id": "perm_3",
            "action": "Subagent: bash",
            "resources": ["rm -rf /tmp/demo"]
        }))
        .expect("subagent bash permission");
        assert_eq!(subagent_bash.tool_kind.as_deref(), Some("execute"));
        assert_eq!(subagent_bash.command.as_deref(), Some("rm -rf /tmp/demo"));
    }
}
