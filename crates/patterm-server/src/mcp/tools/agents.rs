//! Starting Integrated agents from an agent: `spawn_agent`.
//!
//! Field comments here are `//`, not `///`: the TypeScript schema had no
//! field descriptions, and doc comments would become them.

use patterm_protocol::harnesses::HarnessId;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::agents::start::{self, Request};
use crate::error::AppResult;
use crate::mcp::{Call, Registry, refused};

pub fn register(registry: &mut Registry) {
    registry
        .tool(
            "spawn_agent",
            "cli.process",
            "Spawn a new Patterm-managed sub-agent, optionally with a configured model preset, or resume an imported conversation by conversation_id.",
        )
        .usage(&[
            "Pass agent (claude, codex, opencode, or agy), a preset, or a conversation_id. harness_list shows which agents are installed.",
            "Any agent can spawn child agents, including a sub-agent splitting up its own delegated task. The new agent is your child: it reports to you, and closing you closes it.",
            "Spawn only for work within your current task. A delegated sub-agent must not start unrelated work; ask your parent or the user first.",
            "Do not use this to replace an unavailable host-native subagent; continue planning directly unless the user explicitly requests Patterm delegation.",
            "Children join the caller's project, and their worktree must belong to it. Only the assistant passes project_id, to choose a workspace project.",
            "Before spawning, check list_processes for a running child that already worked on this, such as a reviewer that reported. Send it the follow-up with send_message instead of spawning a replacement; it keeps its earlier context.",
            "Pass preset to launch with one of the user's configured model presets by name (case-insensitive); call harness_presets to list them. Omit preset to use the harness default.",
            "A user message token such as [patterm_preset:<name>], [patterm_preset:<harness>/<name>], or [patterm_harness:<agent>] asks you to spawn with that preset or agent.",
            "Codex only: pass service_tier to override the preset speed, such as priority for Fast or default for Standard. harness_models lists the tiers each model supports.",
            "To continue prior work, pass a conversation_id returned by search_conversation_history. Provider, worktree, and cwd are inferred; presets cannot be switched while resuming.",
            "Pass detached: true to open the agent as a regular top-level tab that outlives the calling agent. It also works with conversation_id. A detached agent has no parent: it cannot call report_to_parent, its notify_user requests go straight to the user, and you cannot wait for it with timer_fire_when_reported_any/all.",
            "Only spawn detached agents when the user has specifically asked for one; never detach on your own initiative.",
        ])
        .handle(spawn);
}

#[derive(Clone, Copy, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
enum Agent {
    Claude,
    Codex,
    #[serde(rename = "opencode")]
    OpenCode,
    Agy,
}

impl From<Agent> for HarnessId {
    fn from(agent: Agent) -> Self {
        match agent {
            Agent::Claude => HarnessId::Claude,
            Agent::Codex => HarnessId::Codex,
            Agent::OpenCode => HarnessId::OpenCode,
            Agent::Agy => HarnessId::Agy,
        }
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(extend(
    "$schema" = "http://json-schema.org/draft-07/schema#",
    "anyOf" = [{ "required": ["agent"] }, { "required": ["preset"] }, { "required": ["conversation_id"] }]
))]
struct Spawn {
    agent: Option<Agent>,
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
    let trimmed = |value: &Option<String>| {
        value
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
    };
    if args.conversation_id.is_some() && args.agent.is_some() {
        return Err(refused("spawn_agent infers agent from conversation_id"));
    }
    if args.conversation_id.is_some() && args.worktree_id.is_some() {
        return Err(refused(
            "spawn_agent infers worktree_id from conversation_id",
        ));
    }
    if args.conversation_id.is_some()
        && (args.preset.is_some()
            || args.model.is_some()
            || args.reasoning.is_some()
            || args.service_tier.is_some())
    {
        return Err(refused(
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
        return Err(refused(
            "spawn_agent: pass the project_id of one of this bot's projects. A bot's helpers run there; a bot without projects can't start them.",
        ));
    }
    let Some(project_id) = caller
        .project_for(&call.app.db, args.project_id.as_deref())
        .await?
    else {
        return Err(refused(if caller.has_workspace_scope() {
            "spawn_agent: pass the project_id to spawn in"
        } else {
            "spawn_agent: no project is available"
        }));
    };
    let resuming = args.conversation_id.is_some();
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
    if resuming {
        if caller.process_id.is_none() {
            return Err(refused(
                "spawn_agent: resuming a conversation requires an active agent",
            ));
        }
        let resumed = crate::agents::resume::resume(
            &call.app,
            crate::agents::resume::Conversation {
                conversation_id: args.conversation_id.clone().unwrap_or_default(),
                project_id,
                actor_id: Some(caller.session_id.clone()),
                parent_process_id: parent_process_id.clone(),
                name: args.name.clone(),
                initial_prompt: Some(instructions),
                replace_process_id: None,
            },
        )
        .await?;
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
    let worktree_id = match args.worktree_id.as_deref().filter(|id| !id.is_empty()) {
        Some(worktree_id) => Some(caller.worktree_for(&call.app.db, worktree_id).await?),
        None => None,
    };
    let launched = start::start(
        &call.app,
        Request {
            harness: args.agent.map(HarnessId::from),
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
            initial_attachments: Vec::new(),
            resume: None,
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
