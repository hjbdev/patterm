//! Worktrees and their diffs.

use patterm_protocol::changes::ChangeTopic;
use patterm_protocol::diffs::DiffScope;
use patterm_protocol::worktrees::{CreateWorktree, LinkWorktree, WorktreeList};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::diffs::Diffs;
use crate::mcp::{Call, Registry};
use crate::session_worktrees::{self, ContextActor};
use crate::timeline::{Actor, ActorKind};
use crate::worktrees;

const AGENT_LINK_NOTE: &str = "An agent's result includes attached: true once the worktree is linked to its session, or attached: false with a warning, for example when the session already links 10 worktrees. The worktree is kept either way.";

pub fn register(registry: &mut Registry) {
    registry
        .tool(
            "worktree_create",
            "worktree",
            "Create a project-owned git worktree with a branch derived from its name. When an agent calls it, the worktree is also linked to the agent's session.",
        )
        .usage(&[AGENT_LINK_NOTE])
        .handle(create);
    registry
        .tool(
            "worktree_link",
            "worktree",
            "Register an existing git worktree directory with a project. A directory the project already registers returns that registration. When an agent calls it, the worktree is also linked to the agent's session.",
        )
        .usage(&[AGENT_LINK_NOTE])
        .handle(link);
    registry
        .tool(
            "worktree_list",
            "worktree",
            "List worktrees linked to a project.",
        )
        .reads()
        .handle(list);
    registry
        .tool(
            "worktree_abandon",
            "worktree",
            "Remove a worktree registration from the project and from every session it is linked to, while preserving its directory and branch.",
        )
        .destructive()
        .handle(abandon);
    registry
        .tool(
            "worktree_attach",
            "worktree",
            "Link a project worktree to a session so it is listed with that session and its diff can be reviewed. Agents may omit session_id for their own session. Repeated attachment is idempotent; a session links at most 10 worktrees. worktree_create and worktree_link already link the worktree to the calling agent.",
        )
        .usage(crate::context::operations::NOTES)
        .changes(&[ChangeTopic::Context])
        .handle(async |call: Call, args: Attach| attach(call, args, false).await);
    registry
        .tool(
            "worktree_detach",
            "worktree",
            "Unlink a worktree from a session without changing its files, branch, or project registration. Agents may omit session_id for their own session. A session's own working directory cannot be detached.",
        )
        .usage(crate::context::operations::NOTES)
        .destructive()
        .changes(&[ChangeTopic::Context])
        .handle(async |call: Call, args: Attach| attach(call, args, true).await);
    registry
        .tool(
            "diff_current",
            "diff",
            "Summarise the changes in a worktree without patch text. By default this is everything on its branch since it split from the default branch: committed, staged, unstaged, and untracked files. scope \"uncommitted\" compares with HEAD instead.",
        )
        .usage(&[
            "Agents may omit worktree_id to use their session's own worktree, else the first worktree linked to it. Owner requests require worktree_id.",
            "The split point is the merge base with the default branch (origin/HEAD's branch, else main, else master), using whichever of the local or origin branch is nearer HEAD. base.ref is \"HEAD\" when no default branch exists, and null before the first commit.",
            "Each file has status, additions, deletions, and binary, untracked, docs, and tests flags; files are sorted by path. Up to 500 untracked files are listed, and truncated is true when there are more.",
            "Read one file's old and new contents with diff_file.",
        ])
        .reads()
        .handle(diff_current);
    registry
        .tool(
            "diff_file",
            "diff",
            "Return the old and new contents of one file from diff_current, compared with the same base.",
        )
        .usage(&[
            "path is the repository-relative path that diff_current reports. Absolute paths, \"..\" segments, and files without changes are rejected.",
            "oldContents is null for added files and newContents is null for deleted files. A symlink's contents are its target.",
            "Binary files and files over 1 MiB return binary or tooLarge with null contents.",
            "Agents may omit worktree_id, as with diff_current.",
        ])
        .reads()
        .handle(diff_file);
}

// Who did it, as an owner call may say. Agents are always recorded as
// themselves.
#[derive(Clone, Copy, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
enum ActorType {
    #[default]
    User,
    Agent,
    System,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Create {
    #[schemars(length(min = 1))]
    name: String,
    #[schemars(length(min = 1))]
    project_id: String,
    repo_path: Option<String>,
    #[serde(default = "head")]
    #[schemars(length(min = 1))]
    base_ref: String,
    branch: Option<String>,
    worktree_path: Option<String>,
    #[serde(default)]
    #[allow(dead_code)]
    actor_type: ActorType,
    #[serde(default)]
    #[schemars(extend("x-nullable" = true, "default" = null))]
    #[allow(dead_code)]
    actor_id: Option<String>,
}

fn head() -> String {
    "HEAD".to_owned()
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Link {
    #[schemars(length(min = 1))]
    project_id: String,
    #[schemars(length(min = 1))]
    worktree_path: String,
    repo_path: Option<String>,
    // Absent reads the worktree's branch; null records none.
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(extend("x-nullable" = true))]
    branch: Option<Option<String>>,
    #[serde(default)]
    #[allow(dead_code)]
    actor_type: ActorType,
    #[serde(default)]
    #[schemars(extend("x-nullable" = true, "default" = null))]
    #[allow(dead_code)]
    actor_id: Option<String>,
}

fn present<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Option<String>>, D::Error> {
    Option::<String>::deserialize(deserializer).map(Some)
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct List {
    project_id: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Abandon {
    #[schemars(length(min = 1))]
    worktree_id: String,
    #[serde(default)]
    #[allow(dead_code)]
    actor_type: ActorType,
    #[serde(default)]
    #[schemars(extend("x-nullable" = true, "default" = null))]
    #[allow(dead_code)]
    actor_id: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Attach {
    #[schemars(length(min = 1, max = 200))]
    project_id: Option<String>,
    #[schemars(length(min = 1, max = 200))]
    worktree_id: String,
    #[schemars(length(min = 1, max = 200))]
    session_id: Option<String>,
}

#[derive(Clone, Copy, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
enum Scope {
    #[default]
    Branch,
    Uncommitted,
}

impl From<Scope> for DiffScope {
    fn from(scope: Scope) -> Self {
        match scope {
            Scope::Branch => Self::Branch,
            Scope::Uncommitted => Self::Uncommitted,
        }
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Current {
    #[schemars(length(min = 1))]
    worktree_id: Option<String>,
    #[serde(default)]
    scope: Scope,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct File {
    #[schemars(length(min = 1))]
    worktree_id: Option<String>,
    #[serde(default)]
    scope: Scope,
    #[schemars(length(min = 1, max = 4096))]
    path: String,
}

/// The calling agent, recorded by its session as who made the change.
fn agent(call: &Call) -> Actor {
    Actor {
        kind: ActorKind::Agent,
        id: Some(call.caller.session_id.clone()),
    }
}

/// The worktree's result, with whether it was linked to the caller's session.
async fn linked(
    call: &Call,
    project_id: &str,
    created: impl serde::Serialize,
    worktree_id: &str,
) -> laravel::Result<Value> {
    let mut result = serde_json::to_value(created)?;
    if !call.caller.has_workspace_scope()
        && let Value::Object(fields) = &mut result
        && let Value::Object(link) =
            session_worktrees::link_agent_worktree(&call.caller.session_id, project_id, worktree_id)
                .await?
    {
        fields.extend(link);
    }
    Ok(result)
}

async fn project(call: &Call, project_id: &str) -> laravel::Result<String> {
    Ok(call
        .caller
        .project_for(Some(project_id))
        .await?
        .unwrap_or_else(|| project_id.to_owned()))
}

async fn create(call: Call, args: Create) -> laravel::Result<Value> {
    let project_id = project(&call, &args.project_id).await?;
    let created = worktrees::create(
        &project_id,
        CreateWorktree {
            name: args.name,
            repo_path: args.repo_path,
            base_ref: Some(args.base_ref),
            branch: args.branch,
            worktree_path: args.worktree_path,
        },
        &agent(&call),
    )
    .await?;
    let id = created.worktree.id.clone();
    linked(&call, &project_id, created, &id).await
}

async fn link(call: Call, args: Link) -> laravel::Result<Value> {
    let project_id = project(&call, &args.project_id).await?;
    let created = worktrees::link(
        &project_id,
        LinkWorktree {
            worktree_path: args.worktree_path,
            repo_path: args.repo_path,
            branch: args.branch,
        },
        &agent(&call),
    )
    .await?;
    let id = created.worktree.id.clone();
    linked(&call, &project_id, created, &id).await
}

async fn list(call: Call, args: List) -> laravel::Result<WorktreeList> {
    let rows = match call.caller.project_for(args.project_id.as_deref()).await? {
        Some(project_id) => worktrees::list(&project_id).await?,
        None => worktrees::list_all().await?,
    };
    Ok(WorktreeList {
        worktrees: rows.into_iter().map(Into::into).collect(),
    })
}

async fn abandon(call: Call, args: Abandon) -> laravel::Result<Value> {
    let worktree_id = call.caller.worktree_for(&args.worktree_id).await?;
    Ok(serde_json::to_value(
        worktrees::abandon(&worktree_id, &agent(&call)).await?,
    )?)
}

async fn attach(call: Call, args: Attach, detach: bool) -> laravel::Result<Value> {
    let actor = ContextActor::of(&call.caller, args.project_id.as_deref()).await?;
    let Some(session_id) = args.session_id.or_else(|| actor.session_id.clone()) else {
        return Err(crate::mcp::refused(
            "session_id is required for owner requests",
        ));
    };
    let attachment = if detach {
        session_worktrees::detach(&actor, &args.worktree_id, &session_id).await?
    } else {
        session_worktrees::attach(&actor, &args.worktree_id, &session_id).await?
    };
    Ok(json!(attachment))
}

async fn worktree(call: &Call, worktree_id: Option<&str>) -> laravel::Result<String> {
    match worktree_id {
        Some(worktree_id) => call.caller.worktree_for(worktree_id).await,
        None => session_worktrees::default_worktree_id(Some(&call.caller.session_id)).await,
    }
}

async fn diff_current(call: Call, args: Current) -> laravel::Result<Value> {
    let worktree_id = worktree(&call, args.worktree_id.as_deref()).await?;
    let diffs = laravel::resolve::<Diffs>().await?;
    Ok(serde_json::to_value(
        diffs.current(&worktree_id, args.scope.into()).await?,
    )?)
}

async fn diff_file(call: Call, args: File) -> laravel::Result<Value> {
    let worktree_id = worktree(&call, args.worktree_id.as_deref()).await?;
    let diffs = laravel::resolve::<Diffs>().await?;
    Ok(serde_json::to_value(
        diffs
            .file(&worktree_id, args.scope.into(), &args.path)
            .await?,
    )?)
}
