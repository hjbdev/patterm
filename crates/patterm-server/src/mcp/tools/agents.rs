//! Starting Integrated agents from an agent: `spawn_agent`.
//!
//! Field comments here are `//`, not `///`: the TypeScript schema had no
//! field descriptions, and doc comments would become them.

use patterm_protocol::harnesses::HarnessId;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::agents::start::{self, Request};
use crate::error::{AppError, AppResult};
use crate::mcp::permissions::ActionAsk;
use crate::mcp::{Call, Registry};

pub fn register(registry: &mut Registry) {
    registry
        .tool(
            "spawn_agent",
            "cli.process",
            "Start another agent in Patterm, or resume an imported conversation by conversation_id.",
        )
        .usage(&[
            "Pass agent (claude, codex, opencode, or agy), a preset, or a conversation_id. harness_list, harness_presets and harness_models show what is available.",
            "Spawn only for work explicitly delegated within your current task, never to replace a host-native subagent. The agent is your child: it reports to you and closes when you do.",
            "First check list_processes for a running child that already worked on this, such as a reviewer that reported, and send_message it the follow-up instead.",
            "Children join the caller's project, and their worktree must belong to it. Only the assistant, bots and workspace routines pass project_id.",
            "A user message token [patterm_preset:<name>], [patterm_preset:<harness>/<name>] or [patterm_harness:<agent>] asks you to spawn with that preset or agent.",
            "service_tier (Codex only) overrides the preset speed, such as priority for Fast or default for Standard.",
            "A conversation_id comes from history_grep or history_list; its provider, worktree, cwd and model are kept.",
            "Pass detached: true only when the user asked for it. A detached agent is a top-level tab that outlives you, cannot report to you, and cannot be waited for with report timers.",
        ])
        .handle(spawn);
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(extend(
    "$schema" = "http://json-schema.org/draft-07/schema#",
    "anyOf" = [{ "required": ["agent"] }, { "required": ["preset"] }, { "required": ["conversation_id"] }]
))]
struct Spawn {
    agent: Option<HarnessId>,
    #[schemars(length(min = 1))]
    conversation_id: Option<String>,
    #[schemars(length(min = 1, max = 160))]
    preset: Option<String>,
    #[schemars(length(min = 1, max = 160))]
    model: Option<String>,
    #[schemars(length(min = 1, max = 60))]
    reasoning: Option<String>,
    #[schemars(length(min = 1, max = 60))]
    service_tier: Option<String>,
    #[serde(default)]
    agent_instructions: String,
    prompt: Option<String>,
    name: Option<String>,
    #[schemars(extend("x-nullable" = true))]
    worktree_id: Option<String>,
    #[serde(default)]
    detached: bool,
    // Only the assistant may name another project; other agents spawn in
    // their own.
    #[schemars(length(min = 1))]
    project_id: Option<String>,
}

const DETACHED_AGENT_INSTRUCTION: &str = "You were started as a detached agent with no parent, so do not call report_to_parent. Report results to the user in this conversation, and call notify_user only if you are blocked on a human decision.";

const CHILD_AGENT_COMPLETION_INSTRUCTION: &str = "When this delegated work is done, blocked, failed, or has no findings, call report_to_parent with your result. Do not rely on terminal idle or get_process_output as the completion signal. Stay available after reporting: your parent may send follow-ups, such as re-reviewing fixes, and you should report again after each one.";

async fn spawn(call: Call, args: Spawn) -> AppResult<Value> {
    if call.caller.is_sandboxed(&call.app.db).await? {
        return Err(AppError::refused(
            "Sandboxed agents cannot spawn local child agents",
        ));
    }
    let trimmed = |value: &Option<String>| {
        value
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
    };
    if args.conversation_id.is_some() && args.agent.is_some() {
        return Err(AppError::refused(
            "spawn_agent infers agent from conversation_id",
        ));
    }
    if args.conversation_id.is_some() && args.worktree_id.is_some() {
        return Err(AppError::refused(
            "spawn_agent infers worktree_id from conversation_id",
        ));
    }
    if args.conversation_id.is_some()
        && (args.preset.is_some()
            || args.model.is_some()
            || args.reasoning.is_some()
            || args.service_tier.is_some())
    {
        return Err(AppError::refused(
            "spawn_agent cannot switch model while resuming a conversation",
        ));
    }
    let caller = &call.caller;
    if caller.is_bot()
        && args
            .project_id
            .as_deref()
            .is_none_or(|project_id| project_id == caller.project_id)
    {
        return Err(AppError::refused(
            "spawn_agent: pass the project_id of one of this bot's projects. A bot's helpers run there; a bot without projects can't start them.",
        ));
    }
    let Some(project_id) = caller
        .project_for(&call.app.db, args.project_id.as_deref())
        .await?
    else {
        return Err(AppError::refused(if caller.has_workspace_scope() {
            "spawn_agent: pass the project_id to spawn in"
        } else {
            "spawn_agent: no project is available"
        }));
    };
    let resuming = args.conversation_id.is_some();
    if resuming && caller.process_id.is_none() {
        return Err(AppError::refused(
            "spawn_agent: resuming a conversation requires an active agent",
        ));
    }
    let instructions = instructions(
        &args.agent_instructions,
        args.prompt.as_deref(),
        args.detached,
        resuming,
    );
    // Detaching only drops the parent link; project, worktree and actor
    // still come from the caller.
    let parent_process_id = if args.detached {
        None
    } else {
        caller.process_id.clone()
    };
    let (prepared_resume, worktree_id) = if resuming {
        let prepared = crate::agents::resume::prepare(
            &call.app,
            crate::agents::resume::Conversation {
                conversation_id: args.conversation_id.clone().unwrap_or_default(),
                project_id: project_id.clone(),
                actor_id: Some(caller.session_id.clone()),
                parent_process_id: parent_process_id.clone(),
                name: args.name.clone(),
                initial_prompt: Some(instructions.clone()),
                replace_process_id: None,
            },
        )
        .await?;
        let wt = prepared.worktree_id().map(str::to_owned);
        (Some(prepared), wt)
    } else {
        let wt = match args.worktree_id.as_deref().filter(|id| !id.is_empty()) {
            Some(worktree_id) => Some(caller.worktree_for(&call.app.db, worktree_id).await?),
            None => None,
        };
        (None, wt)
    };
    if (caller.is_assistant() || caller.is_bot())
        && let Some(process_id) = caller.process_id.as_deref()
        && call
            .app
            .bots
            .has_external_context(&call.app.db, caller.bot_id.as_deref(), process_id)
            .await
    {
        let project_meta: Option<(String, Option<String>)> =
            sqlx::query_as("select name, path from projects where id = ?")
                .bind(&project_id)
                .fetch_optional(call.app.db.read())
                .await?;
        let (project_name, project_path) =
            project_meta.unwrap_or_else(|| (project_id.clone(), None));
        let target_cwd = match prepared_resume
            .as_ref()
            .and_then(|prepared| prepared.cwd().map(str::to_owned))
        {
            Some(cwd) => Some(cwd),
            None => match worktree_id.as_deref() {
                Some(wt_id) => {
                    sqlx::query_scalar("select worktree_path from worktrees where id = ?")
                        .bind(wt_id)
                        .fetch_optional(call.app.db.read())
                        .await?
                        .or(project_path)
                }
                None => project_path,
            },
        };
        let label = args
            .name
            .as_deref()
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .or_else(|| prepared_resume.as_ref().and_then(|p| p.name()));
        let action = match (resuming, label) {
            (true, Some(name)) => format!("Resume agent in {project_name}: {name}"),
            (true, None) => format!("Resume agent in {project_name}"),
            (false, Some(name)) => format!("Start agent in {project_name}: {name}"),
            (false, None) => format!("Start agent in {project_name}"),
        };
        let raw_brief = [
            Some(args.agent_instructions.as_str()),
            args.prompt.as_deref(),
        ]
        .into_iter()
        .flatten()
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n");
        let resolved_agent = args
            .agent
            .or_else(|| prepared_resume.as_ref().and_then(|p| p.harness()));
        let mut detail_parts = vec![format!("Project: {project_name}")];
        if let Some(agent) = resolved_agent {
            detail_parts.push(format!("Harness: {}", agent.as_str()));
        }
        if let Some(preset) = trimmed(&args.preset) {
            detail_parts.push(format!("Preset: {preset}"));
        }
        if let Some(conv_id) = args.conversation_id.as_deref() {
            detail_parts.push(format!("Conversation: {conv_id}"));
        }
        if args.detached {
            detail_parts.push("Detached: true".to_owned());
        }
        let detail = detail_parts.join(" · ");
        let resources = vec![project_id.clone()];
        let ask = ActionAsk {
            tool_name: "spawn_agent",
            tool_kind: "spawn_agent",
            action: &action,
            once_label: if resuming {
                "Resume agent"
            } else {
                "Start agent"
            },
            destructive: false,
            detail: Some(&detail),
            command: (!raw_brief.is_empty()).then_some(raw_brief.as_str()),
            cwd: target_cwd.as_deref(),
            resources: &resources,
            args: json!({
                "project_id": project_id,
                "project_name": project_name,
                "agent": resolved_agent.map(|h| h.as_str()),
                "preset": trimmed(&args.preset),
                "model": trimmed(&args.model),
                "reasoning": trimmed(&args.reasoning),
                "service_tier": trimmed(&args.service_tier),
                "worktree_id": worktree_id,
                "cwd": target_cwd,
                "conversation_id": args.conversation_id,
                "detached": args.detached,
                "name": label,
                "agent_instructions": args.agent_instructions,
                "prompt": args.prompt,
            }),
        };
        call.app
            .approvals
            .ask_action(&call.app, process_id, &ask)
            .await
            .map_err(AppError::refused)?;
    }
    if let Some(prepared) = prepared_resume {
        let resumed = crate::agents::resume::launch_prepared(&call.app, prepared).await?;
        let mut info = json!({
            "process_id": resumed.process_id,
            "name": resumed.name,
            "kind": "agent",
            "status": "running",
        });
        if let Some(parent) = parent_process_id {
            info["parent_process_id"] = json!(parent);
        }
        return Ok(info);
    }
    let launched = start::start(
        &call.app,
        Request {
            harness: args.agent,
            preset: trimmed(&args.preset),
            model: trimmed(&args.model),
            reasoning: trimmed(&args.reasoning),
            service_tier: trimmed(&args.service_tier),
            project_id,
            worktree_id,
            cwd: None,
            actor_id: Some(caller.session_id.clone()),
            parent_process_id: parent_process_id.clone(),
            session_role: if args.detached {
                "orchestrator"
            } else {
                "child"
            }
            .to_owned(),
            bot_id: None,
            name: args.name.clone(),
            initial_prompt: Some(instructions),
            prompt_from_owner: false,
            initial_attachments: Vec::new(),
            resume: None,
            handoff: None,
        },
    )
    .await?;
    let mut info = json!({
        "process_id": launched.process_id,
        "name": args.name.unwrap_or(launched.harness),
        "kind": "agent",
        "status": "running",
    });
    if let Some(parent) = parent_process_id {
        info["parent_process_id"] = json!(parent);
    }
    Ok(info)
}

/// The child's first prompt: its brief, then how to finish.
fn instructions(
    agent_instructions: &str,
    prompt: Option<&str>,
    detached: bool,
    resuming: bool,
) -> String {
    let body = [Some(agent_instructions), prompt]
        .into_iter()
        .flatten()
        .filter(|part| !part.trim().is_empty())
        .collect::<Vec<_>>()
        .join("\n\n");
    if body.is_empty() {
        // A resumed former child keeps its old report_to_parent
        // instructions, so it needs the correction even without new text.
        return if detached && resuming {
            DETACHED_AGENT_INSTRUCTION.to_owned()
        } else {
            String::new()
        };
    }
    let finish = if detached {
        DETACHED_AGENT_INSTRUCTION
    } else {
        CHILD_AGENT_COMPLETION_INSTRUCTION
    };
    format!("{body}\n\n{finish}")
}
