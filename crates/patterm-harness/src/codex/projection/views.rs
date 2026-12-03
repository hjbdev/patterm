//! Pending requests, tasks, usage, the goal and the composer controls, as
//! the client shows them.

use serde_json::{Value, json};

use super::items::{PLAN_TITLE, subagent_label, text};
use crate::codex::{
    CodexGoal, CodexRequest, CodexSettings, CodexSnapshot, CodexStatus, CodexUsage,
    GoalStatus as Native, RequestKind, SubagentThread,
};
use crate::projection::{
    ControlOption, ControlSelector, Controls, DeliveryStatus, FormField, FormFieldType, FormOption,
    FormRequest, Goal, GoalStatus, GoalSupport, Message, NativeCommand, Permission, Question,
    QuestionOption, QuestionRequest, Role, Task, TaskStatus, Usage, UsageLimit, iso,
};

/// A plan's approval card answers to this id prefix.
pub(super) const PLAN_REQUEST: &str = "plan:";

pub(super) fn delivery(status: CodexStatus) -> DeliveryStatus {
    match status {
        CodexStatus::Idle => DeliveryStatus::Idle,
        CodexStatus::Working => DeliveryStatus::Working,
        CodexStatus::Permission => DeliveryStatus::Permission,
        CodexStatus::Question => DeliveryStatus::Question,
        CodexStatus::Error | CodexStatus::Exited => DeliveryStatus::Error,
    }
}

/// Pending requests and the effective status together, an approval in
/// either first.
pub(super) fn snapshot_status(
    pending: &[CodexRequest],
    plans: usize,
    status: DeliveryStatus,
) -> DeliveryStatus {
    let approvals = plans
        + pending
            .iter()
            .filter(|request| request.kind == RequestKind::Approval)
            .count();
    if approvals > 0 || status == DeliveryStatus::Permission {
        DeliveryStatus::Permission
    } else if !pending.is_empty() {
        DeliveryStatus::Question
    } else {
        status
    }
}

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
fn display(value: &Value) -> String {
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

/// Spawned subagent threads and background terminals as tasks. Later collab
/// calls and activity rows carry newer states, so the last one seen for a
/// thread wins.
pub(super) fn tasks(
    rows: &[Message],
    subagents: &[SubagentThread],
    background: &[(String, String)],
) -> Vec<Task> {
    fn set(task: Task, tasks: &mut Vec<Task>) {
        match tasks.iter_mut().find(|known| known.id == task.id) {
            Some(known) => *known = task,
            None => tasks.push(task),
        }
    }
    let mut tasks: Vec<Task> = Vec::new();
    for row in rows {
        let Some(tool) = &row.tool else { continue };
        let input = tool.input.clone().unwrap_or_default();
        if tool.name == "subAgentActivity"
            && let Some(thread) = input["agentThreadId"].as_str()
        {
            let mut task = tasks
                .iter()
                .find(|task| task.id == thread)
                .cloned()
                .unwrap_or_else(|| subagent(thread, subagent_label(&input["path"])));
            match input["kind"].as_str() {
                Some("completed") => task.status = TaskStatus::Completed,
                Some("interrupted") => task.status = TaskStatus::Stopped,
                Some("started") => task.status = TaskStatus::Running,
                _ => {}
            }
            set(task, &mut tasks);
            continue;
        }
        if tool.name == "commandExecution" && background.iter().any(|(item, _)| *item == row.id) {
            let failed = tool.state == Some(json!("failed"))
                || input["exitCode"].as_f64().is_some_and(|code| code != 0.0);
            let status = match tool.state.as_ref().and_then(Value::as_str) {
                Some("inProgress") => TaskStatus::Running,
                Some("declined") => TaskStatus::Stopped,
                _ if failed => TaskStatus::Failed,
                _ => TaskStatus::Completed,
            };
            set(
                Task {
                    id: row.id.clone(),
                    label: shell_command(text(&input["command"])),
                    kind: Some("shell".into()),
                    status,
                    detail: None,
                    stoppable: status == TaskStatus::Running,
                    stops_all: false,
                },
                &mut tasks,
            );
            continue;
        }
        if tool.name != "agent" {
            continue;
        }
        if input["tool"] == "spawnAgent" {
            let label = match &input["description"] {
                Value::Null => "Subagent".to_owned(),
                description => display(description),
            };
            for thread in input["receiverThreadIds"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
            {
                set(subagent(thread, label.clone()), &mut tasks);
            }
        }
        for (thread, state) in input["agentsStates"].as_object().into_iter().flatten() {
            let Some(task) = tasks.iter_mut().find(|task| task.id == *thread) else {
                continue;
            };
            if let Some(status) = state["status"].as_str().and_then(agent_status) {
                task.status = status;
            }
            if let Some(message) = state["message"]
                .as_str()
                .filter(|message| !message.is_empty())
            {
                task.detail = Some(message.to_owned());
            }
        }
    }
    let skip = tasks.len().saturating_sub(20);
    tasks
        .into_iter()
        .skip(skip)
        .map(|mut task| {
            if task.kind.as_deref() == Some("shell") {
                return task;
            }
            let thread = subagents.iter().find(|thread| thread.thread_id == task.id);
            let active = thread.is_some_and(|thread| thread.active_turn.is_some());
            // A thread whose own turn ended is not running, even if the
            // parent never asked for its state again.
            if task.status == TaskStatus::Running
                && !active
                && let Some(ended) = thread.and_then(|thread| thread.last_turn.as_deref())
            {
                task.status = match ended {
                    "failed" => TaskStatus::Failed,
                    "interrupted" => TaskStatus::Stopped,
                    _ => TaskStatus::Completed,
                };
            }
            task.stoppable = task.status == TaskStatus::Running && active;
            task
        })
        .collect()
}

fn subagent(thread: &str, label: String) -> Task {
    Task {
        id: thread.to_owned(),
        label: if label.is_empty() {
            "Background task".into()
        } else {
            label
        },
        kind: Some("subagent".into()),
        status: TaskStatus::Running,
        detail: None,
        stoppable: false,
        stops_all: false,
    }
}

fn agent_status(status: &str) -> Option<TaskStatus> {
    Some(match status {
        "pendingInit" => TaskStatus::Pending,
        "running" => TaskStatus::Running,
        "completed" => TaskStatus::Completed,
        "errored" => TaskStatus::Failed,
        "interrupted" | "shutdown" | "notFound" => TaskStatus::Stopped,
        _ => return None,
    })
}

/// Codex runs commands through a login shell; show the command itself.
pub(super) fn shell_command(command: &str) -> String {
    let inner = ["/bin/sh -lc ", "/bin/bash -lc ", "/bin/zsh -lc "]
        .iter()
        .find_map(|shell| command.strip_prefix(shell))
        .and_then(|quoted| {
            let quote = quoted
                .chars()
                .next()
                .filter(|quote| matches!(quote, '\'' | '"'))?;
            quoted[1..].strip_suffix(quote)
        });
    non_empty(inner.unwrap_or(command), "Command")
}

pub(super) fn usage(usage: &CodexUsage) -> Option<Usage> {
    let usage = Usage {
        context_tokens: usage.context_tokens,
        context_window: usage.context_window,
        input_tokens: usage.input_tokens,
        output_tokens: usage.output_tokens,
        cost_usd: None,
        limits: usage
            .limits
            .values()
            .map(|limit| UsageLimit {
                label: limit.label.clone(),
                used_percent: limit.reading.used_percent.min(100.0),
                resets_at: limit.reading.resets_at.map(iso),
                observed_at: Some(iso(limit.reading.observed_at)),
            })
            .collect(),
        last_model_activity_at: usage.last_model_activity_at.map(iso),
    };
    (usage != Usage::default()).then_some(usage)
}

/// Codex counts tokens and seconds but gives no check verdict or rounds.
pub(super) fn goal(goal: &CodexGoal) -> Goal {
    let (status, reason) = match goal.status {
        Native::Active => (GoalStatus::Active, None),
        Native::Paused => (GoalStatus::Paused, None),
        Native::Blocked => (GoalStatus::Blocked, None),
        Native::UsageLimited => (GoalStatus::Limited, Some("Usage limit reached")),
        Native::BudgetLimited => (GoalStatus::Limited, Some("Token budget used up")),
        Native::Complete => (GoalStatus::Complete, None),
    };
    Goal {
        objective: goal.objective.clone(),
        status,
        rounds: None,
        max_rounds: None,
        reason: reason.map(str::to_owned),
        tokens_used: goal.tokens_used,
        token_budget: goal.token_budget,
        time_used_seconds: goal.time_used_seconds,
        updated_at: goal.updated_at.map(iso),
    }
}

/// The composer's selectors and slash commands, from `model/list` and the
/// agent's picks.
pub(super) fn controls(
    models: &Value,
    settings: &CodexSettings,
    config_tier: Option<&str>,
) -> Controls {
    let list: Vec<&Value> = models["data"].as_array().into_iter().flatten().collect();
    let id = |model: &Value| {
        model["id"]
            .as_str()
            .or(model["model"].as_str())
            .map(str::to_owned)
    };
    let options: Vec<ControlOption> = list
        .iter()
        .filter_map(|model| {
            let value = id(model)?;
            let label = model["displayName"]
                .as_str()
                .map_or_else(|| value.clone(), str::to_owned);
            Some(option(&value, &label))
        })
        .collect();
    let default = list.iter().find(|model| model["isDefault"] == true);
    let model = settings
        .model
        .clone()
        .or_else(|| default.and_then(|model| id(model)))
        .or_else(|| options.first().map(|option| option.value.clone()))
        .unwrap_or_default();
    let selected = list
        .iter()
        .find(|candidate| id(candidate).as_deref() == Some(model.as_str()));
    let field = |key: &str| selected.map_or(&Value::Null, |model| &model[key]);
    let efforts: Vec<ControlOption> = field("supportedReasoningEfforts")
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|option| option["reasoningEffort"].as_str())
        .map(|effort| option(effort, &capitalised(effort)))
        .collect();
    let tiers: Vec<ControlOption> = field("serviceTiers")
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|tier| {
            let value = tier["id"].as_str().filter(|id| *id != "default")?;
            let label = tier["name"]
                .as_str()
                .filter(|name| !name.is_empty())
                .unwrap_or(value);
            Some(option(value, label))
        })
        .collect();
    let speeds: Vec<ControlOption> = if tiers.is_empty() {
        Vec::new()
    } else {
        std::iter::once(option("default", "Standard"))
            .chain(tiers.iter().cloned())
            .collect()
    };
    // Codex still takes the older `fast` alias for its first faster tier.
    let tier = |value: Option<&str>| -> Option<String> {
        let value = value?;
        if speeds.iter().any(|option| option.value == value) {
            Some(value.to_owned())
        } else if value == "fast" {
            tiers.first().map(|tier| tier.value.clone())
        } else {
            None
        }
    };
    let mut selectors = Vec::new();
    if !options.is_empty() {
        selectors.push(selector("model", "Model", model, options));
    }
    if let Some(first) = efforts.first() {
        let effort = settings
            .effort
            .clone()
            .or_else(|| field("defaultReasoningEffort").as_str().map(str::to_owned))
            .unwrap_or_else(|| first.value.clone());
        selectors.push(selector("effort", "Thinking", effort, efforts));
    }
    if !speeds.is_empty() {
        let speed = tier(settings.service_tier.as_deref())
            .or_else(|| tier(config_tier))
            .or_else(|| tier(field("defaultServiceTier").as_str()))
            .unwrap_or_else(|| "default".into());
        selectors.push(selector("speed", "Speed", speed, speeds.clone()));
    }
    selectors.push(selector(
        "mode",
        "Mode",
        settings.mode.as_str().into(),
        vec![option("default", "Default"), option("plan", "Plan")],
    ));
    let command = |name: &str, description: &str| NativeCommand {
        name: name.into(),
        description: Some(description.into()),
    };
    let mut commands = vec![command("compact", "Compact the current conversation")];
    if !speeds.is_empty() {
        commands.push(command("fast", "Toggle Fast mode, or pass on or off"));
    }
    commands.extend([
        command(
            "review",
            "Review uncommitted changes, or base <branch>, commit <sha>, or instructions",
        ),
        command(
            "undo",
            "Remove the latest turn from the conversation history (files are not reverted)",
        ),
        command("rename", "Rename the thread"),
        command(
            "goal",
            "Set a goal to work toward, or pause, resume, or clear it",
        ),
        command("shell", "Run a shell command outside the sandbox"),
    ]);
    Controls {
        selectors,
        commands,
        revision: Some(revision(settings)),
        goals: Some(GoalSupport {
            can_pause: true,
            can_resume: true,
            can_edit: true,
            can_budget: true,
        }),
    }
}

// Opaque: it changes when the picks do.
fn revision(settings: &CodexSettings) -> String {
    use base64::Engine as _;
    use sha2::{Digest as _, Sha256};
    let picks = json!([
        settings.model,
        settings.effort,
        settings.service_tier,
        settings.service_tier_explicit,
        settings.mode.as_str(),
    ]);
    let digest = Sha256::digest(picks.to_string());
    let mut encoded = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(digest);
    encoded.truncate(16);
    encoded
}

fn selector(id: &str, label: &str, value: String, options: Vec<ControlOption>) -> ControlSelector {
    ControlSelector {
        id: id.into(),
        label: label.into(),
        value,
        options,
    }
}

fn option(value: &str, label: &str) -> ControlOption {
    ControlOption {
        value: value.into(),
        label: label.into(),
        description: None,
    }
}

fn capitalised(text: &str) -> String {
    let mut chars = text.chars();
    chars
        .next()
        .map(|first| first.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}

fn non_empty(value: &str, fallback: &str) -> String {
    if value.is_empty() { fallback } else { value }.to_owned()
}

/// The status a snapshot shows for the driver's: unknown is never
/// reported.
pub(super) fn shown(snapshot: &CodexSnapshot) -> (DeliveryStatus, Option<String>) {
    let status = delivery(snapshot.status);
    let detail = (status == DeliveryStatus::Error)
        .then(|| snapshot.status_detail.clone())
        .flatten();
    (status, detail)
}
