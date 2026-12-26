//! The status, tasks, usage, the goal and the composer controls, as the
//! client shows them.

use serde_json::{Value, json};

use super::ChildView;
use super::items::text;
use crate::codex::{
    CodexGoal, CodexRequest, CodexSettings, CodexSnapshot, CodexStatus, CodexUsage,
    GoalStatus as Native, RequestKind, SubagentThread,
};
use crate::projection::{
    ControlOption, ControlSelector, Controls, DeliveryStatus, Goal, GoalStatus, GoalSupport,
    Message, NativeAgent, NativeCommand, Task, TaskStatus, Usage, UsageLimit, iso,
};
use std::collections::HashMap;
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

/// Native subagent threads, background terminals and shells as tasks.
/// Native agents come from explicit ownership metadata, never inferred from
/// the visible window, and survive past the ordinary task cap.
pub(super) fn tasks(
    rows: &[Message],
    children: &[ChildView],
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
    for child in children {
        set(
            Task {
                native_agent: Some(NativeAgent {
                    parent_native_id: child.parent_native_id.clone(),
                    tool_ids: child.tool_ids.clone(),
                    readable: child.parent_native_id.is_none(),
                }),
                id: child.thread_id.clone(),
                label: child
                    .label
                    .clone()
                    .filter(|label| !label.trim().is_empty())
                    .unwrap_or_else(|| "Subagent".into()),
                kind: Some("subagent".into()),
                status: TaskStatus::Running,
                detail: None,
                stoppable: false,
                stops_all: false,
            },
            &mut tasks,
        );
    }
    for row in rows {
        let Some(tool) = &row.tool else { continue };
        let input = tool.input.clone().unwrap_or_default();
        if tool.name == "subAgentActivity"
            && let Some(thread) = input["agentThreadId"].as_str()
            && let Some(task) = tasks.iter_mut().find(|task| task.id == thread)
        {
            match input["kind"].as_str() {
                Some("completed") => task.status = TaskStatus::Completed,
                Some("interrupted") => task.status = TaskStatus::Stopped,
                Some("started") => task.status = TaskStatus::Running,
                _ => {}
            }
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
                    native_agent: None,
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
    for task in &mut tasks {
        if task.native_agent.is_none() {
            continue;
        }
        let thread = subagents.iter().find(|thread| thread.thread_id == task.id);
        let active = thread.is_some_and(|thread| thread.active_turn.is_some());
        // A thread whose own turn ended is not running, even if the parent
        // never asked for its state again.
        if active {
            // A new child turn supersedes the last wait result in the parent.
            task.status = TaskStatus::Running;
            task.detail = None;
        } else if task.status == TaskStatus::Running
            && let Some(thread) = thread
        {
            task.status = match thread.last_turn.as_deref() {
                Some("failed") => TaskStatus::Failed,
                Some("interrupted") => TaskStatus::Stopped,
                Some(_) => TaskStatus::Completed,
                None if thread.status == Some(CodexStatus::Idle) => TaskStatus::Completed,
                None => task.status,
            };
        }
        task.stoppable = task.status == TaskStatus::Running && active;
    }
    // Generic labels stay distinguishable when several children share one.
    let mut counts: HashMap<String, usize> = HashMap::new();
    for task in &tasks {
        if task.native_agent.is_some() {
            *counts.entry(task.label.clone()).or_default() += 1;
        }
    }
    for task in &mut tasks {
        if task.native_agent.is_some() && counts.get(&task.label).copied().unwrap_or_default() > 1 {
            task.label = format!("{} ({})", task.label, short_id(&task.id));
        }
    }
    // Native agents are never dropped by the ordinary task cap; shells keep
    // their tail.
    let ordinary = tasks
        .iter()
        .filter(|task| task.native_agent.is_none())
        .count();
    let mut skip = ordinary.saturating_sub(20);
    tasks
        .into_iter()
        .filter(|task| {
            if task.native_agent.is_some() {
                return true;
            }
            if skip > 0 {
                skip -= 1;
                return false;
            }
            true
        })
        .collect()
}

fn short_id(id: &str) -> String {
    let suffix: String = id
        .chars()
        .rev()
        .filter(|character| character.is_ascii_alphanumeric())
        .take(6)
        .collect::<String>()
        .chars()
        .rev()
        .collect();
    if suffix.is_empty() {
        id.to_owned()
    } else {
        suffix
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

/// Codex runs commands through a login shell, or PowerShell on Windows; show
/// the command itself.
pub(super) fn shell_command(command: &str) -> String {
    let inner = ["/bin/sh -lc ", "/bin/bash -lc ", "/bin/zsh -lc "]
        .iter()
        .find_map(|shell| command.strip_prefix(shell))
        .or_else(|| powershell_command(command))
        .and_then(|quoted| {
            let quote = quoted
                .chars()
                .next()
                .filter(|quote| matches!(quote, '\'' | '"'))?;
            quoted[1..].strip_suffix(quote)
        });
    non_empty(inner.unwrap_or(command), "Command")
}

/// What follows `"C:\...\pwsh.exe" -Command `.
fn powershell_command(command: &str) -> Option<&str> {
    let (shell, rest) = command.split_once(" -Command ")?;
    let shell = shell.trim_matches(['"', '\'']).to_ascii_lowercase();
    ["pwsh.exe", "powershell.exe"]
        .iter()
        .any(|name| shell.ends_with(name))
        .then_some(rest)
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
    remote: bool,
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
        .find(|candidate| id(candidate).as_deref() == Some(model.as_str()))
        .or_else(|| list.iter().find(|candidate| candidate["model"] == model));
    let field = |key: &str| selected.map_or(&Value::Null, |model| &model[key]);
    let mut levels = field("supportedReasoningEfforts")
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|option| option["reasoningEffort"].as_str())
        .map(str::to_owned)
        .collect();
    crate::codex::complete_reasoning_efforts(
        field("model").as_str().unwrap_or(&model),
        &mut levels,
    );
    let efforts: Vec<ControlOption> = levels
        .iter()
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
    ]);
    if !remote {
        commands.push(command("shell", "Run a shell command outside the sandbox"));
    }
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

pub(super) fn non_empty(value: &str, fallback: &str) -> String {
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
