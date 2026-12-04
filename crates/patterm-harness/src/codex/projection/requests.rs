//! What waits on the user: approvals, the plan's approval card, questions
//! and MCP elicitation forms, as the client's dock shows them.

use serde_json::Value;

use super::items::{PLAN_TITLE, text};
use super::views::non_empty;
use crate::codex::CodexRequest;
use crate::projection::{
    FormField, FormFieldType, FormOption, FormRequest, Message, Permission, Question,
    QuestionOption, QuestionRequest, Role,
};

/// A plan's approval card answers to this id prefix.
/// The prefix of a plan approval's request ID.
pub const PLAN_REQUEST: &str = "plan:";

pub(super) fn permission(request: &CodexRequest, thread_id: &str, rows: &[Message]) -> Permission {
    let params = &request.params;
    let command = match params.get("command") {
        Some(Value::String(command)) => command.clone(),
        Some(Value::Array(parts)) => parts
            .iter()
            .map(|part| {
                part.as_str()
                    .map_or_else(|| part.to_string(), str::to_owned)
            })
            .collect::<Vec<_>>()
            .join(" "),
        _ => String::new(),
    };
    let file_change = matches!(
        request.method.as_str(),
        "item/fileChange/requestApproval" | "applyPatchApproval"
    );
    let action = if file_change {
        "Apply these file changes?".to_owned()
    } else if request.method == "item/permissions/requestApproval" {
        "Grant additional permissions?".to_owned()
    } else if !command.is_empty() {
        "Run this command?".to_owned()
    } else {
        params
            .get("reason")
            .filter(|reason| !reason.is_null())
            .map_or_else(
                || request.method.clone(),
                |reason| {
                    reason
                        .as_str()
                        .map_or_else(|| reason.to_string(), str::to_owned)
                },
            )
    };
    let field = |key: &str| params.get(key).and_then(Value::as_str);
    let detail = [
        field("reason").map(str::to_owned),
        params
            .get("networkApprovalContext")
            .and_then(|network| network["host"].as_str())
            .map(|host| format!("Network access to {host}")),
        field("grantRoot").map(|root| format!("Write access under {root} for this session")),
    ]
    .into_iter()
    .flatten()
    .filter(|part| !part.is_empty())
    .collect::<Vec<_>>()
    .join("\n");
    // A file change approval names its item, whose row holds the diff.
    let changes = field("itemId")
        .filter(|_| file_change)
        .and_then(|item| rows.iter().find(|row| row.id == item))
        .and_then(|row| {
            row.tool.as_ref()?.input.as_ref()?["changes"]
                .as_array()
                .cloned()
        })
        .unwrap_or_default();
    let patch = changes
        .iter()
        .map(|change| {
            let path = change["path"]
                .as_str()
                .map_or_else(|| display_or_empty(&change["path"]), str::to_owned);
            match text(&change["diff"]) {
                "" => format!("+++ {path}"),
                diff => format!("+++ {path}\n{diff}"),
            }
        })
        .collect::<Vec<_>>()
        .join("\n");
    // A subagent's request pauses the parent turn too; say whose it is.
    let child = field("threadId").is_some_and(|thread| thread != thread_id);
    let some = |value: String| (!value.is_empty()).then_some(value);
    Permission {
        id: request.id.clone(),
        action: if child {
            format!("Subagent: {action}")
        } else {
            action
        },
        resources: some(command.clone()).into_iter().collect(),
        detail: some(detail),
        command: some(command),
        cwd: field("cwd").map(str::to_owned).and_then(some),
        patch: some(patch),
        // Codex keeps session-scoped approvals, so the label says so rather
        // than promising a permanent rule.
        always_label: Some("Allow for this session".into()),
        ..Permission::default()
    }
}

fn display_or_empty(value: &Value) -> String {
    if value.is_null() {
        String::new()
    } else {
        value.to_string()
    }
}

/// A plan proposed in Plan mode waits for an answer once its turn ends,
/// until a later prompt or a reply settles it.
pub(super) fn plan_approval(rows: &[Message], answered: Option<&str>) -> Option<Permission> {
    let plan = rows
        .iter()
        .rev()
        .take_while(|row| row.role != Role::User)
        .find(|row| row.title.as_deref() == Some(PLAN_TITLE) && row.parent_id.is_none())?;
    if plan.text.trim().is_empty() || answered == Some(plan.id.as_str()) {
        return None;
    }
    Some(Permission {
        id: format!("{PLAN_REQUEST}{}", plan.id),
        action: "Implement this plan?".into(),
        always: Some(false),
        once_label: Some("Yes, implement it".into()),
        reject_label: Some("No, keep planning".into()),
        plan: Some(plan.text.clone()),
        feedback: Some(true),
        ..Permission::default()
    })
}

/// Codex's `requestUserInput` has no multi-select; `isOther` allows a typed
/// answer.
pub(super) fn questions(request: &CodexRequest) -> QuestionRequest {
    let asked = request
        .params
        .get("questions")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .enumerate()
        .filter(|(_, question)| question["question"].is_string());
    let questions = asked
        .enumerate()
        .map(|(shown, (index, question))| {
            let text = text(&question["question"]);
            let header = Some(display(&question["header"])).filter(|header| !header.is_empty());
            let id = match &question["id"] {
                Value::Null => index.to_string(),
                id => display(id),
            };
            // Namespaced by request, so two requests reusing a question id
            // never share answer state.
            let id = if !id.is_empty() {
                id
            } else if let Some(header) = &header {
                header.clone()
            } else {
                format!("{shown}:{text}")
            };
            Question {
                key: format!("{}:{id}", request.id),
                question: text.to_owned(),
                header,
                options: question["options"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|option| {
                        Some(QuestionOption {
                            label: option["label"].as_str()?.to_owned(),
                            description: option["description"].as_str().map(str::to_owned),
                        })
                    })
                    .collect(),
                multiple: false,
                custom: question["isOther"] == true,
                optional: None,
            }
        })
        .collect();
    QuestionRequest {
        id: request.id.clone(),
        questions,
    }
}

// JavaScript's String().
pub(super) fn display(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

/// An MCP elicitation: a flat object of primitive properties, or a link to
/// open. Unsupported property shapes are dropped; a form left with none
/// still shows its message, so it can be declined.
pub(super) fn form(request: &CodexRequest) -> FormRequest {
    let params = &request.params;
    let message = params
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let detail = params
        .get("serverName")
        .and_then(Value::as_str)
        .map(|server| format!("Requested by the {server} MCP server"));
    let schema = params
        .get("requestedSchema")
        .filter(|schema| !schema.is_null());
    let url = params.get("url").and_then(Value::as_str);
    if params.get("mode").and_then(Value::as_str) == Some("url")
        || (url.is_some() && schema.is_none())
    {
        let fields = url
            .map(|url| FormField {
                url: Some(url.to_owned()),
                ..field("url", FormFieldType::External, Some("Link".into()), false)
            })
            .into_iter()
            .collect();
        return FormRequest {
            id: request.id.clone(),
            title: non_empty(message, "Open the link to continue"),
            detail,
            declinable: Some(true),
            fields,
        };
    }
    let schema = schema.cloned().unwrap_or_default();
    let required: Vec<&str> = schema["required"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    let fields = schema["properties"]
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(key, property)| form_field(key, property, required.contains(&key.as_str())))
        .collect();
    FormRequest {
        id: request.id.clone(),
        title: non_empty(message, "Input requested"),
        detail,
        declinable: Some(true),
        fields,
    }
}

fn form_field(key: &str, property: &Value, required: bool) -> Option<FormField> {
    let title = property["title"].as_str().filter(|title| !title.is_empty());
    let base = |kind| FormField {
        description: property["description"]
            .as_str()
            .filter(|text| !text.is_empty())
            .map(str::to_owned),
        default_value: property.get("default").cloned(),
        ..field(key, kind, title.map(str::to_owned), required)
    };
    let number = |key: &str| property[key].as_f64();
    let count = |key: &str| {
        property[key]
            .as_u64()
            .and_then(|count| u32::try_from(count).ok())
    };
    match property.get("type").map(Value::as_str) {
        Some(Some("boolean")) => Some(base(FormFieldType::Boolean)),
        Some(Some(kind @ ("number" | "integer"))) => Some(FormField {
            minimum: number("minimum"),
            maximum: number("maximum"),
            ..base(if kind == "number" {
                FormFieldType::Number
            } else {
                FormFieldType::Integer
            })
        }),
        Some(Some("array")) => {
            let items = &property["items"];
            let options = enum_options(
                &items["enum"],
                &Value::Null,
                first_present(&items["anyOf"], &items["oneOf"]),
            );
            (!options.is_empty()).then(|| FormField {
                options,
                min_items: count("minItems"),
                max_items: count("maxItems"),
                ..base(FormFieldType::Multiselect)
            })
        }
        Some(Some("string")) | None => Some(FormField {
            options: enum_options(
                &property["enum"],
                &property["enumNames"],
                first_present(&property["oneOf"], &property["anyOf"]),
            ),
            format: property["format"].as_str().map(str::to_owned),
            ..base(FormFieldType::String)
        }),
        _ => None,
    }
}

fn first_present<'a>(first: &'a Value, second: &'a Value) -> &'a Value {
    if first.is_null() { second } else { first }
}

fn enum_options(values: &Value, names: &Value, titled: &Value) -> Vec<FormOption> {
    if let Some(titled) = titled.as_array() {
        return titled
            .iter()
            .filter_map(|option| {
                let value = option["const"].as_str()?;
                Some(FormOption {
                    value: value.to_owned(),
                    label: option["title"].as_str().unwrap_or(value).to_owned(),
                    description: None,
                })
            })
            .collect();
    }
    values
        .as_array()
        .into_iter()
        .flatten()
        .enumerate()
        .filter_map(|(index, value)| {
            let value = value.as_str()?;
            Some(FormOption {
                value: value.to_owned(),
                label: names[index].as_str().unwrap_or(value).to_owned(),
                description: None,
            })
        })
        .collect()
}

fn field(key: &str, kind: FormFieldType, title: Option<String>, required: bool) -> FormField {
    FormField {
        key: key.to_owned(),
        kind,
        title,
        description: None,
        required,
        options: Vec::new(),
        custom: false,
        placeholder: None,
        format: None,
        minimum: None,
        maximum: None,
        min_items: None,
        max_items: None,
        default_value: None,
        when: Vec::new(),
        url: None,
    }
}
