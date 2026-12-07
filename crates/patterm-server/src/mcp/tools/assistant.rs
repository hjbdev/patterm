//! The assistant's own tools: `assistant_overview`, which workspace
//! routines also reach, and `assistant_project_list`, `_create` and
//! `_rename`. Removing a project stays an owner action behind the UI's
//! confirmation, so no agent can remove one.

use patterm_protocol::changes::ChangeTopic;
use patterm_protocol::projects::{NewProject, ProjectName};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::project::workspace_overview;
use crate::error::{AppError, AppResult};
use crate::mcp::{Availability, Call, Caller, Registry};
use crate::timeline::{Actor, ActorKind};

const NOT_ASSISTANT: &str = "Only the assistant session can manage projects.";

pub fn register(registry: &mut Registry) {
    registry
        .tool(
            "assistant_overview",
            "assistant",
            "Assistant only: every workspace project with its running agents and processes, plus open notifications.",
        )
        .reads()
        .usage(&["Only the global assistant session can call this. Other agents use get_project_status."])
        .handle(overview);
    registry
        .tool(
            "assistant_project_list",
            "assistant.project",
            "Assistant only: every workspace project with its ID, name, and directory path.",
        )
        .reads()
        .unavailable(not_assistant)
        .handle(list);
    registry
        .tool(
            "assistant_project_create",
            "assistant.project",
            "Assistant only: register a directory as a Patterm project, optionally creating the directory first. Idempotent by path.",
        )
        .changes(&[ChangeTopic::Workbench])
        .unavailable(not_assistant)
        .usage(&[
            "To register an existing folder, pass its path. A missing path fails unless create_directory is true.",
            "To make a new folder and project together, as in \"create ~/Dev/app and add it to Patterm\", pass create_directory: true. Only the last folder is created; a missing parent fails.",
            "A path that is already a project returns that project with existed: true, unchanged; created_directory says whether this call made the folder.",
            "Paths are on the machine Patterm runs on. Nothing is cloned or initialised: run git init or git clone yourself first if the user wants a repository.",
        ])
        .handle(create);
    registry
        .tool(
            "assistant_project_rename",
            "assistant.project",
            "Assistant only: rename a workspace project. Its folder is not renamed.",
        )
        .changes(&[ChangeTopic::Workbench, ChangeTopic::Routines])
        .unavailable(not_assistant)
        .usage(&["Projects cannot be removed through MCP. Ask the user to remove one from the project menu, which confirms first."])
        .handle(rename);
}

fn not_assistant(caller: Option<&Caller>, _availability: &Availability) -> Option<String> {
    (!caller.is_some_and(Caller::is_assistant)).then(|| NOT_ASSISTANT.to_owned())
}

/// The assistant, recorded by its process as who made the change, as the
/// TypeScript server did.
fn manager(call: &Call, tool: &str) -> AppResult<Actor> {
    if !call.caller.is_assistant() {
        return Err(AppError::refused(format!(
            "{tool}: only the assistant session can manage projects"
        )));
    }
    Ok(Actor {
        kind: ActorKind::Agent,
        id: call.caller.process_id.clone(),
    })
}

/// The TypeScript schemas were `{type: "object"}`, taking anything.
#[derive(Deserialize, JsonSchema)]
struct Anything {}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct CreateArgs {
    /// Absolute directory path on the machine Patterm runs on, or one starting with ~/ for the home directory.
    #[schemars(length(min = 1))]
    path: String,
    /// Display name for a new project; defaults to the directory name. Ignored when the path is already a project.
    #[schemars(length(max = 200))]
    name: Option<String>,
    /// Create the directory first if it is missing. Its parent must already exist. Leave false to register only an existing directory.
    #[serde(default)]
    #[schemars(extend("default" = false))]
    create_directory: bool,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct RenameArgs {
    /// The project to rename, from assistant_project_list.
    #[schemars(length(min = 1))]
    project_id: String,
    /// The new display name. The folder is not renamed.
    #[schemars(with = "String", length(min = 1, max = 200))]
    name: ProjectName,
}

#[derive(Serialize)]
struct Listed {
    project_id: String,
    name: String,
    path: String,
    kind: patterm_protocol::projects::ProjectKind,
}

async fn overview(call: Call, _: Anything) -> AppResult<Value> {
    if !call.caller.has_workspace_scope() {
        return Err(AppError::refused(
            "assistant_overview: only the assistant and workspace routines can call this",
        ));
    }
    workspace_overview(&call.app, &call.caller).await
}

async fn list(call: Call, _: Anything) -> AppResult<Value> {
    manager(&call, "assistant_project_list")?;
    let projects: Vec<Listed> = crate::projects::list(&call.app.db)
        .await?
        .into_iter()
        .map(|project| Listed {
            project_id: project.id,
            name: project.name,
            path: project.path,
            kind: project.kind,
        })
        .collect();
    Ok(json!({ "projects": projects }))
}

async fn create(call: Call, args: CreateArgs) -> AppResult<Value> {
    let actor = manager(&call, "assistant_project_create")?;
    let created = crate::projects::create(
        &call.app,
        NewProject {
            path: args.path,
            name: args
                .name
                .map(|name| name.trim().to_owned())
                .unwrap_or_default(),
            create_directory: args.create_directory,
        },
        &actor,
    )
    .await?;
    Ok(json!({
        "project_id": created.project.id,
        "name": created.project.name,
        "path": created.project.path,
        "existed": created.existed,
        "created_directory": created.created_directory,
    }))
}

async fn rename(call: Call, args: RenameArgs) -> AppResult<Value> {
    let actor = manager(&call, "assistant_project_rename")?;
    let project = crate::projects::rename(&call.app, &args.project_id, &args.name, &actor).await?;
    Ok(json!({ "project_id": project.id, "name": project.name }))
}
