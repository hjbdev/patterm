//! The context operations, each with its arguments as TypeScript's schema
//! had them. Agents call them as MCP tools; the owner through `POST
//! /api/projects/{id}/context/{operation}`. Writes run in a transaction,
//! so a todo created with an assignee, or a scratchpad with a session,
//! isn't kept when the link fails.

use std::collections::HashMap;
use std::sync::LazyLock;

use jsonschema::Validator;
use patterm_protocol::changes::ChangeTopic;
use patterm_protocol::context::{
    Page, Reference, ScratchpadStatus, SessionContext, SessionWorktree, TodoPriority, TodoStatus,
};
use schemars::JsonSchema;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use serde_json::value::RawValue;

use super::references::{NewReference, ReferenceChanges, TargetType};
use super::scratchpads::{ReadMode, ScratchpadChanges};
use super::todos::{LeaseOperation, NewTodo, TodoChanges};
use super::{ContextActor, Paging, decisions, invalid, references, scratchpads, todos, trimmed};
use crate::app::App;
use crate::error::{AppError, AppResult};
use crate::events;
use crate::mcp::{Call, Registry};
use crate::session_worktrees;

/// Usage notes every context tool shares.
pub const NOTES: &[&str] = &[
    "Agents infer project_id from authenticated identity; owner/UI calls require project_id. All linked records must belong to that project.",
    "List reads return {items,total}, omit note bodies, and accept limit (1–100, default 50) and offset (default 0).",
    "Edits and deletions require the current revision. On conflict, preserve your draft and fetch the latest record before retrying.",
    "Assignments persist independently of leases. Omit assignee_id to assign yourself (the owner is user). Dependencies indicate blockers without controlling processes.",
    "Lease acquisition returns a secret token; retain it to renew/release. TTL is 1–86400 seconds, default 300. Expired/replaced tokens fail. Only the owner can revoke another holder.",
    "Scratchpad reads return body, total_lines, offset, and truncated; paginate using the same revision to obtain a consistent full body. Default 200 lines, maximum 1000. Atomic append may omit revision; it appends exactly the supplied text.",
    "Titles allow 500 characters and note bodies 262144. Only requested content is loaded; terminal output is never collected automatically.",
    "Resolve PR and issue identifiers with your provider MCP or CLI first, then attach the verified URL. Patterm stores references and does not fetch or synchronise external resources.",
    "Session scratchpad and worktree attachments, session references, and session context infer the caller's session for agents; owner requests require it.",
    "After opening or finding a PR or issue for your work, attach it to your session, for example reference_attach {target_type:\"session\", url, provider:\"github\", resource_type:\"pull_request\", identifier:\"#42\"}. Providers are github, linear, and generic; resource types are pull_request, issue, preview, and generic.",
    "When you start or find a dev server, preview deploy, or other page the user will want to open, attach it with resource_type preview, for example reference_attach {target_type:\"session\", url:\"http://localhost:5173\", resource_type:\"preview\", title:\"Vite dev server\"}. Local URLs need no provider check.",
];

/// Assignments change the workbench too: it keeps ended sessions a todo is
/// assigned to.
const ASSIGNMENTS: &[ChangeTopic] = &[ChangeTopic::Workbench, ChangeTopic::Context];
const CONTEXT: &[ChangeTopic] = &[ChangeTopic::Context];

/// Declares the operations once, for the MCP registry and for the owner's
/// route: name, namespace, description, arguments, handler, and the
/// tool's effect and whether agents see it. [`changes`] says what each
/// makes stale.
macro_rules! operations {
    ($($name:literal, $namespace:literal, $description:expr, $args:ty, $handler:ident,
        |$tool:ident| $builder:expr;)+) => {
        pub fn register(registry: &mut Registry) {
            $({
                let $tool = registry
                    .tool($name, $namespace, $description)
                    .usage(NOTES)
                    .changes(changes($name).unwrap_or(&[]));
                $builder.handle(async |call: Call, args: $args| {
                    // Agents usually leave the project to their identity.
                    let actor = ContextActor::of(&call.app.db, &call.caller, args.project_id.as_deref()).await?;
                    $handler(&call.app, &actor, args).await
                });
            })+
        }

        /// Runs `operation` as the owner. `args` have been checked against
        /// its schema.
        pub async fn run_as_user(
            app: &App,
            operation: &str,
            actor: &ContextActor,
            args: Value,
        ) -> AppResult<Box<RawValue>> {
            match operation {
                $($name => {
                    let args: $args = parse($name, args)?;
                    let result = $handler(app, actor, args).await?;
                    if let Some(topics) = changes($name) {
                        events::data_changed(app, topics).await;
                    }
                    Ok(serde_json::value::to_raw_value(&result)?)
                })+
                _ => Err(AppError::http(
                    axum::http::StatusCode::NOT_FOUND,
                    format!("unknown context operation: {operation}"),
                )),
            }
        }

        static VALIDATORS: LazyLock<HashMap<&'static str, Validator>> = LazyLock::new(|| {
            HashMap::from([
                $(
                    (
                        $name,
                        crate::mcp::schema::compile(
                            &crate::mcp::schema::input_schema::<$args>(),
                        )
                        .expect("registered context operation schema is valid"),
                    ),
                )+
            ])
        });

        /// Checks `args` against `operation`'s cached compiled schema, or returns
        /// `None` if `operation` does not exist.
        pub fn validate(operation: &str, args: &Value) -> Option<Result<(), String>> {
            VALIDATORS
                .get(operation)
                .map(|validator| crate::mcp::schema::validate_compiled(validator, args))
        }
    };
}

operations! {
    "todo_create", "todo",
    "Create a todo. Pass assignee_id to assign it in the same call; the todo is not created if the assignment fails.",
    TodoCreate, todo_create, |tool| tool;
    "todo_list", "todo", "todo list within the caller's project.",
    TodoList, todo_list, |tool| tool.reads();
    "todo_get", "todo", "todo get within the caller's project.",
    TodoGet, todo_get, |tool| tool.reads();
    "todo_update", "todo",
    "Edit a todo with a revision guard; set status to completed to complete, or open to reopen. Completion releases its lease.",
    TodoUpdate, todo_update, |tool| tool;
    "todo_delete", "todo", "todo delete within the caller's project.",
    TodoDelete, todo_delete, |tool| tool.destructive();
    "todo_assign", "todo", "todo assign within the caller's project.",
    TodoAssign, todo_assign, |tool| tool;
    "todo_unassign", "todo", "todo unassign within the caller's project.",
    TodoAssign, todo_unassign, |tool| tool;
    "todo_dependency_add", "todo", "todo dependency add within the caller's project.",
    TodoDependency, todo_dependency_add, |tool| tool;
    "todo_dependency_remove", "todo", "todo dependency remove within the caller's project.",
    TodoDependency, todo_dependency_remove, |tool| tool;
    "todo_lease_acquire", "todo",
    "Acquire exclusive, expiring work ownership of a todo. Returns the token required for renewal and release.",
    LeaseAcquire, todo_lease_acquire, |tool| tool;
    "todo_lease_renew", "todo", "todo lease renew within the caller's project.",
    LeaseRenew, todo_lease_renew, |tool| tool;
    "todo_lease_release", "todo", "todo lease release within the caller's project.",
    LeaseRelease, todo_lease_release, |tool| tool;
    "todo_lease_revoke", "todo", "todo lease revoke within the caller's project.",
    TodoGet, todo_lease_revoke, |tool| tool.hidden();
    "scratchpad_create", "scratchpad",
    "Create a scratchpad. Pass session_id to attach it to that session in the same call; the scratchpad is not created if the attachment fails.",
    ScratchpadCreate, scratchpad_create, |tool| tool;
    "scratchpad_list", "scratchpad", "scratchpad list within the caller's project.",
    ScratchpadList, scratchpad_list, |tool| tool.reads();
    "scratchpad_get", "scratchpad", "scratchpad get within the caller's project.",
    ScratchpadGet, scratchpad_get, |tool| tool.reads();
    "scratchpad_update", "scratchpad",
    "Replace scratchpad content or metadata with a revision guard; set status to archived or active to archive or restore.",
    ScratchpadUpdate, scratchpad_update, |tool| tool;
    "scratchpad_append", "scratchpad", "scratchpad append within the caller's project.",
    ScratchpadAppend, scratchpad_append, |tool| tool;
    "scratchpad_delete", "scratchpad", "scratchpad delete within the caller's project.",
    ScratchpadDelete, scratchpad_delete, |tool| tool.destructive();
    "scratchpad_attach", "scratchpad", "scratchpad attach within the caller's project.",
    ScratchpadAttach, scratchpad_attach, |tool| tool;
    "scratchpad_detach", "scratchpad", "scratchpad detach within the caller's project.",
    ScratchpadAttach, scratchpad_detach, |tool| tool;
    "reference_attach", "reference",
    "Attach an HTTP(S) link, such as a PR, issue, or dev server preview, to a todo, scratchpad, or session. Agents may omit target_id for their own session. Repeated attachment is idempotent.",
    ReferenceAttach, reference_attach, |tool| tool;
    // TypeScript left this out of its reads, so it isn't marked read-only.
    "reference_list", "reference", "reference list within the caller's project.",
    ReferenceList, reference_list, |tool| tool;
    "reference_update", "reference", "reference update within the caller's project.",
    ReferenceUpdate, reference_update, |tool| tool;
    "reference_detach", "reference", "reference detach within the caller's project.",
    ReferenceDetach, reference_detach, |tool| tool.destructive();
    "worktree_attach", "worktree",
    "Link a project worktree to a session so it is listed with that session and its diff can be reviewed. Agents may omit session_id for their own session. Repeated attachment is idempotent; a session links at most 10 worktrees. worktree_create and worktree_link already link the worktree to the calling agent.",
    WorktreeAttach, worktree_attach, |tool| tool;
    "worktree_detach", "worktree",
    "Unlink a worktree from a session without changing its files, branch, or project registration. Agents may omit session_id for their own session. A session's own working directory cannot be detached.",
    WorktreeAttach, worktree_detach, |tool| tool.destructive();
    "session_context", "session",
    "Read an agent session's worktrees (its own working directory first, then up to 10 linked worktrees, unpaginated), plus paginated assigned todos, attached scratchpads, and external references.",
    SessionContextArgs, session_context, |tool| tool.reads();
    "store_decision", "decision",
    "Append an auditable decision entry (phase, decision, why, concrete evidence, result) to the session/project trail. Append-only; pass supersedes_id to supersede an earlier entry.",
    StoreDecision, store_decision, |tool| tool;
    "list_decisions", "decision",
    "List decision trail entries in chronological order, scoped to caller session by default or project_id when specified.",
    ListDecisions, list_decisions, |tool| tool.reads();
}

/// The data a call makes stale; `None` for those that only read.
fn changes(operation: &str) -> Option<&'static [ChangeTopic]> {
    match operation {
        "todo_create" | "todo_delete" | "todo_assign" | "todo_unassign" => Some(ASSIGNMENTS),
        "todo_list" | "todo_get" | "scratchpad_list" | "scratchpad_get" | "reference_list"
        | "session_context" | "list_decisions" => None,
        _ => Some(CONTEXT),
    }
}

/// Runs a write operation inside a transaction.
macro_rules! tx_run {
    ($app:expr, $tx:ident, $body:expr) => {{
        let mut tx = $app.db.begin().await?;
        let value = {
            let $tx = &mut *tx;
            $body
        };
        tx.commit().await?;
        Ok(value)
    }};
}

fn parse<T: DeserializeOwned>(operation: &str, args: Value) -> AppResult<T> {
    serde_json::from_value(args)
        .map_err(|error| AppError::refused(format!("invalid arguments for {operation}: {error}")))
}

/// The session a session-scoped call is about: the one named, else the
/// calling agent's.
fn session(actor: &ContextActor, session_id: Option<String>) -> AppResult<String> {
    session_id
        .or_else(|| actor.session_id.clone())
        .ok_or_else(|| AppError::refused("session_id is required for owner requests"))
}

// Arguments. Lengths and ranges are TypeScript's.

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum Provider {
    #[default]
    Generic,
    Linear,
    Github,
}

impl Provider {
    fn as_str(self) -> &'static str {
        match self {
            Self::Generic => "generic",
            Self::Linear => "linear",
            Self::Github => "github",
        }
    }
}

// `preview` is a dev server, preview deploy or other page the user opens
// to see the work.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum ResourceType {
    #[default]
    Generic,
    Issue,
    PullRequest,
    Preview,
}

impl ResourceType {
    fn as_str(self) -> &'static str {
        match self {
            Self::Generic => "generic",
            Self::Issue => "issue",
            Self::PullRequest => "pull_request",
            Self::Preview => "preview",
        }
    }
}

fn fifty() -> i64 {
    50
}

fn two_hundred() -> i64 {
    200
}

fn five_minutes() -> i64 {
    300
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct TodoCreate {
    #[schemars(length(min = 1, max = 200))]
    project_id: Option<String>,
    #[schemars(length(min = 1, max = 500))]
    title: String,
    #[serde(default)]
    #[schemars(length(max = 262144))]
    notes: String,
    #[serde(default)]
    status: TodoStatus,
    #[serde(default)]
    priority: TodoPriority,
    #[schemars(length(min = 1, max = 200))]
    assignee_id: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct TodoList {
    #[schemars(length(min = 1, max = 200))]
    project_id: Option<String>,
    #[serde(default = "fifty")]
    #[schemars(range(min = 1, max = 100))]
    limit: i64,
    #[serde(default)]
    #[schemars(range(min = 0))]
    offset: i64,
    status: Option<TodoStatus>,
    priority: Option<TodoPriority>,
    #[schemars(length(min = 1, max = 200))]
    assignee_id: Option<String>,
    blocked: Option<bool>,
    #[schemars(length(max = 500))]
    query: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct TodoGet {
    #[schemars(length(min = 1, max = 200))]
    project_id: Option<String>,
    #[schemars(length(min = 1, max = 200))]
    todo_id: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct TodoUpdate {
    #[schemars(length(min = 1, max = 200))]
    project_id: Option<String>,
    #[schemars(length(min = 1, max = 200))]
    todo_id: String,
    #[schemars(range(min = 0))]
    revision: i64,
    #[schemars(length(min = 1, max = 500))]
    title: Option<String>,
    #[schemars(length(max = 262144))]
    notes: Option<String>,
    status: Option<TodoStatus>,
    priority: Option<TodoPriority>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct TodoDelete {
    #[schemars(length(min = 1, max = 200))]
    project_id: Option<String>,
    #[schemars(length(min = 1, max = 200))]
    todo_id: String,
    #[schemars(range(min = 0))]
    revision: i64,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct TodoAssign {
    #[schemars(length(min = 1, max = 200))]
    project_id: Option<String>,
    #[schemars(length(min = 1, max = 200))]
    todo_id: String,
    #[schemars(length(min = 1, max = 200))]
    assignee_id: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct TodoDependency {
    #[schemars(length(min = 1, max = 200))]
    project_id: Option<String>,
    #[schemars(length(min = 1, max = 200))]
    todo_id: String,
    #[schemars(length(min = 1, max = 200))]
    blocker_id: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct LeaseAcquire {
    #[schemars(length(min = 1, max = 200))]
    project_id: Option<String>,
    #[schemars(length(min = 1, max = 200))]
    todo_id: String,
    #[serde(default = "five_minutes")]
    #[schemars(range(min = 1, max = 86400))]
    ttl_seconds: i64,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct LeaseRenew {
    #[schemars(length(min = 1, max = 200))]
    project_id: Option<String>,
    #[schemars(length(min = 1, max = 200))]
    todo_id: String,
    token: String,
    #[serde(default = "five_minutes")]
    #[schemars(range(min = 1, max = 86400))]
    ttl_seconds: i64,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct LeaseRelease {
    #[schemars(length(min = 1, max = 200))]
    project_id: Option<String>,
    #[schemars(length(min = 1, max = 200))]
    todo_id: String,
    token: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ScratchpadCreate {
    #[schemars(length(min = 1, max = 200))]
    project_id: Option<String>,
    #[schemars(length(min = 1, max = 500))]
    title: String,
    #[serde(default)]
    #[schemars(length(max = 262144))]
    body: String,
    #[schemars(length(min = 1, max = 200))]
    session_id: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ScratchpadList {
    #[schemars(length(min = 1, max = 200))]
    project_id: Option<String>,
    #[serde(default = "fifty")]
    #[schemars(range(min = 1, max = 100))]
    limit: i64,
    #[serde(default)]
    #[schemars(range(min = 0))]
    offset: i64,
    status: Option<ScratchpadStatus>,
    #[schemars(length(max = 500))]
    query: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ScratchpadGet {
    #[schemars(length(min = 1, max = 200))]
    project_id: Option<String>,
    #[schemars(length(min = 1, max = 200))]
    scratchpad_id: String,
    #[serde(default)]
    mode: ReadMode,
    #[serde(default)]
    #[schemars(range(min = 0))]
    offset: i64,
    #[serde(default = "two_hundred")]
    #[schemars(range(min = 1, max = 1000))]
    limit: i64,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ScratchpadUpdate {
    #[schemars(length(min = 1, max = 200))]
    project_id: Option<String>,
    #[schemars(length(min = 1, max = 200))]
    scratchpad_id: String,
    #[schemars(range(min = 0))]
    revision: i64,
    #[schemars(length(min = 1, max = 500))]
    title: Option<String>,
    #[schemars(length(max = 262144))]
    body: Option<String>,
    status: Option<ScratchpadStatus>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ScratchpadAppend {
    #[schemars(length(min = 1, max = 200))]
    project_id: Option<String>,
    #[schemars(length(min = 1, max = 200))]
    scratchpad_id: String,
    #[schemars(range(min = 0))]
    revision: Option<i64>,
    #[schemars(length(max = 262144))]
    body: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ScratchpadDelete {
    #[schemars(length(min = 1, max = 200))]
    project_id: Option<String>,
    #[schemars(length(min = 1, max = 200))]
    scratchpad_id: String,
    #[schemars(range(min = 0))]
    revision: i64,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ScratchpadAttach {
    #[schemars(length(min = 1, max = 200))]
    project_id: Option<String>,
    #[schemars(length(min = 1, max = 200))]
    scratchpad_id: String,
    #[schemars(length(min = 1, max = 200))]
    session_id: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ReferenceAttach {
    #[schemars(length(min = 1, max = 200))]
    project_id: Option<String>,
    target_type: TargetType,
    #[schemars(length(min = 1, max = 200))]
    target_id: Option<String>,
    #[schemars(length(max = 4096))]
    url: String,
    #[serde(default)]
    provider: Provider,
    #[serde(default)]
    resource_type: ResourceType,
    #[schemars(length(max = 500))]
    external_id: Option<String>,
    #[schemars(length(max = 500))]
    identifier: Option<String>,
    #[schemars(length(min = 1, max = 500))]
    title: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ReferenceList {
    #[schemars(length(min = 1, max = 200))]
    project_id: Option<String>,
    target_type: TargetType,
    #[schemars(length(min = 1, max = 200))]
    target_id: Option<String>,
    #[serde(default = "fifty")]
    #[schemars(range(min = 1, max = 100))]
    limit: i64,
    #[serde(default)]
    #[schemars(range(min = 0))]
    offset: i64,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ReferenceUpdate {
    #[schemars(length(min = 1, max = 200))]
    project_id: Option<String>,
    #[schemars(length(min = 1, max = 200))]
    reference_id: String,
    #[schemars(range(min = 0))]
    revision: i64,
    #[schemars(length(max = 4096))]
    url: Option<String>,
    resource_type: Option<ResourceType>,
    #[schemars(length(max = 500))]
    title: Option<String>,
    #[schemars(length(max = 500))]
    identifier: Option<String>,
    #[schemars(length(max = 500))]
    external_id: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ReferenceDetach {
    #[schemars(length(min = 1, max = 200))]
    project_id: Option<String>,
    target_type: TargetType,
    #[schemars(length(min = 1, max = 200))]
    target_id: Option<String>,
    #[schemars(length(min = 1, max = 200))]
    reference_id: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct WorktreeAttach {
    #[schemars(length(min = 1, max = 200))]
    project_id: Option<String>,
    #[schemars(length(min = 1, max = 200))]
    worktree_id: String,
    #[schemars(length(min = 1, max = 200))]
    session_id: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct SessionContextArgs {
    #[schemars(length(min = 1, max = 200))]
    project_id: Option<String>,
    #[schemars(length(min = 1, max = 200))]
    session_id: Option<String>,
    #[serde(default = "fifty")]
    #[schemars(range(min = 1, max = 100))]
    limit: i64,
    #[serde(default)]
    #[schemars(range(min = 0))]
    offset: i64,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct StoreDecision {
    #[schemars(length(min = 1, max = 200))]
    project_id: Option<String>,
    #[schemars(length(min = 1, max = 80))]
    phase: String,
    #[schemars(length(min = 1, max = 1000))]
    decision: String,
    #[schemars(length(min = 1, max = 1000))]
    why: String,
    #[schemars(length(min = 1, max = 2000))]
    evidence: String,
    #[schemars(length(min = 1, max = 80))]
    result: String,
    #[schemars(length(min = 1, max = 200))]
    supersedes_id: Option<String>,
    #[schemars(length(min = 1, max = 200))]
    session_id: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ListDecisions {
    #[schemars(length(min = 1, max = 200))]
    project_id: Option<String>,
    #[schemars(length(min = 1, max = 200))]
    session_id: Option<String>,
    #[serde(default = "fifty")]
    #[schemars(range(min = 1, max = 100))]
    limit: i64,
    #[serde(default)]
    #[schemars(range(min = 0))]
    offset: i64,
}

// Handlers.

fn paging(limit: i64, offset: i64) -> Paging {
    Paging { limit, offset }
}

fn trimmed_option(operation: &str, field: &str, text: Option<String>) -> AppResult<Option<String>> {
    text.map(|text| trimmed(operation, field, text)).transpose()
}

/// A lease token is a UUID, as TypeScript's schema required.
fn token<'a>(operation: &str, token: &'a str) -> AppResult<&'a str> {
    if patterm_protocol::telemetry::is_uuid(token) {
        Ok(token)
    } else {
        Err(invalid(operation, "token", "must be a UUID"))
    }
}

async fn todo_create(
    app: &App,
    actor: &ContextActor,
    args: TodoCreate,
) -> AppResult<impl Serialize + use<>> {
    let new_todo = NewTodo {
        title: trimmed("todo_create", "title", args.title)?,
        notes: args.notes,
        status: args.status,
        priority: args.priority,
        assignee_id: args.assignee_id,
    };
    tx_run!(app, tx, todos::create(tx, actor, new_todo).await?)
}

async fn todo_list(
    app: &App,
    actor: &ContextActor,
    args: TodoList,
) -> AppResult<impl Serialize + use<>> {
    let filter = todos::ListFilter {
        status: args.status,
        priority: args.priority,
        assignee_id: args.assignee_id,
        blocked: args.blocked,
        query: args.query.filter(|query| !query.is_empty()),
    };
    todos::list(&app.db, actor, &filter, paging(args.limit, args.offset)).await
}

async fn todo_get(
    app: &App,
    actor: &ContextActor,
    args: TodoGet,
) -> AppResult<impl Serialize + use<>> {
    todos::get(&app.db, actor, &args.todo_id).await
}

async fn todo_update(
    app: &App,
    actor: &ContextActor,
    args: TodoUpdate,
) -> AppResult<impl Serialize + use<>> {
    let changes = TodoChanges {
        revision: args.revision,
        title: trimmed_option("todo_update", "title", args.title)?,
        notes: args.notes,
        status: args.status,
        priority: args.priority,
    };
    tx_run!(
        app,
        tx,
        todos::update(tx, actor, &args.todo_id, changes).await?
    )
}

async fn todo_delete(
    app: &App,
    actor: &ContextActor,
    args: TodoDelete,
) -> AppResult<impl Serialize + use<>> {
    tx_run!(
        app,
        tx,
        todos::delete(tx, actor, &args.todo_id, args.revision).await?
    )
}

async fn todo_assign(
    app: &App,
    actor: &ContextActor,
    args: TodoAssign,
) -> AppResult<impl Serialize + use<>> {
    let assignee = args.assignee_id.unwrap_or_else(|| actor.actor_id.clone());
    tx_run!(
        app,
        tx,
        todos::assign(tx, actor, &args.todo_id, &assignee, false).await?
    )
}

async fn todo_unassign(
    app: &App,
    actor: &ContextActor,
    args: TodoAssign,
) -> AppResult<impl Serialize + use<>> {
    let assignee = args.assignee_id.unwrap_or_else(|| actor.actor_id.clone());
    tx_run!(
        app,
        tx,
        todos::assign(tx, actor, &args.todo_id, &assignee, true).await?
    )
}

async fn todo_dependency_add(
    app: &App,
    actor: &ContextActor,
    args: TodoDependency,
) -> AppResult<impl Serialize + use<>> {
    tx_run!(
        app,
        tx,
        todos::dependency(tx, actor, &args.todo_id, &args.blocker_id, false).await?
    )
}

async fn todo_dependency_remove(
    app: &App,
    actor: &ContextActor,
    args: TodoDependency,
) -> AppResult<impl Serialize + use<>> {
    tx_run!(
        app,
        tx,
        todos::dependency(tx, actor, &args.todo_id, &args.blocker_id, true).await?
    )
}

async fn todo_lease_acquire(
    app: &App,
    actor: &ContextActor,
    args: LeaseAcquire,
) -> AppResult<impl Serialize + use<>> {
    tx_run!(
        app,
        tx,
        todos::lease(
            tx,
            actor,
            &args.todo_id,
            LeaseOperation::Acquire,
            args.ttl_seconds,
            None,
        )
        .await?
    )
}

async fn todo_lease_renew(
    app: &App,
    actor: &ContextActor,
    args: LeaseRenew,
) -> AppResult<impl Serialize + use<>> {
    let token = token("todo_lease_renew", &args.token)?;
    tx_run!(
        app,
        tx,
        todos::lease(
            tx,
            actor,
            &args.todo_id,
            LeaseOperation::Renew,
            args.ttl_seconds,
            Some(token),
        )
        .await?
    )
}

async fn todo_lease_release(
    app: &App,
    actor: &ContextActor,
    args: LeaseRelease,
) -> AppResult<impl Serialize + use<>> {
    let token = token("todo_lease_release", &args.token)?;
    tx_run!(
        app,
        tx,
        todos::lease(
            tx,
            actor,
            &args.todo_id,
            LeaseOperation::Release,
            300,
            Some(token),
        )
        .await?
    )
}

async fn todo_lease_revoke(
    app: &App,
    actor: &ContextActor,
    args: TodoGet,
) -> AppResult<impl Serialize + use<>> {
    tx_run!(
        app,
        tx,
        todos::lease(tx, actor, &args.todo_id, LeaseOperation::Revoke, 300, None).await?
    )
}

async fn scratchpad_create(
    app: &App,
    actor: &ContextActor,
    args: ScratchpadCreate,
) -> AppResult<impl Serialize + use<>> {
    let title = trimmed("scratchpad_create", "title", args.title)?;
    tx_run!(
        app,
        tx,
        scratchpads::create(tx, actor, &title, &args.body, args.session_id.as_deref()).await?
    )
}

async fn scratchpad_list(
    app: &App,
    actor: &ContextActor,
    args: ScratchpadList,
) -> AppResult<impl Serialize + use<>> {
    let filter = scratchpads::ListFilter {
        status: args.status,
        query: args.query.filter(|query| !query.is_empty()),
        session_id: None,
    };
    scratchpads::list(&app.db, actor, &filter, paging(args.limit, args.offset)).await
}

async fn scratchpad_get(
    app: &App,
    actor: &ContextActor,
    args: ScratchpadGet,
) -> AppResult<impl Serialize + use<>> {
    scratchpads::get(
        &app.db,
        actor,
        &args.scratchpad_id,
        args.mode,
        paging(args.limit, args.offset),
    )
    .await
}

async fn scratchpad_update(
    app: &App,
    actor: &ContextActor,
    args: ScratchpadUpdate,
) -> AppResult<impl Serialize + use<>> {
    let changes = ScratchpadChanges {
        revision: Some(args.revision),
        title: trimmed_option("scratchpad_update", "title", args.title)?,
        body: args.body,
        status: args.status,
    };
    tx_run!(
        app,
        tx,
        scratchpads::update(tx, actor, &args.scratchpad_id, changes, false).await?
    )
}

async fn scratchpad_append(
    app: &App,
    actor: &ContextActor,
    args: ScratchpadAppend,
) -> AppResult<impl Serialize + use<>> {
    let changes = ScratchpadChanges {
        revision: args.revision,
        title: None,
        body: Some(args.body),
        status: None,
    };
    tx_run!(
        app,
        tx,
        scratchpads::update(tx, actor, &args.scratchpad_id, changes, true).await?
    )
}

async fn scratchpad_delete(
    app: &App,
    actor: &ContextActor,
    args: ScratchpadDelete,
) -> AppResult<impl Serialize + use<>> {
    tx_run!(
        app,
        tx,
        scratchpads::delete(tx, actor, &args.scratchpad_id, args.revision).await?
    )
}

async fn scratchpad_attach(
    app: &App,
    actor: &ContextActor,
    args: ScratchpadAttach,
) -> AppResult<impl Serialize + use<>> {
    let session_id = session(actor, args.session_id)?;
    tx_run!(
        app,
        tx,
        scratchpads::attach(tx, actor, &args.scratchpad_id, &session_id, false).await?
    )
}

async fn scratchpad_detach(
    app: &App,
    actor: &ContextActor,
    args: ScratchpadAttach,
) -> AppResult<impl Serialize + use<>> {
    let session_id = session(actor, args.session_id)?;
    tx_run!(
        app,
        tx,
        scratchpads::attach(tx, actor, &args.scratchpad_id, &session_id, true).await?
    )
}

/// The target a reference call names. Agents may leave out their own
/// session.
fn target(
    actor: &ContextActor,
    target_type: TargetType,
    target_id: Option<String>,
) -> AppResult<String> {
    let session = (target_type == TargetType::Session)
        .then(|| actor.session_id.clone())
        .flatten();
    target_id.or(session).ok_or_else(|| {
        AppError::refused(match target_type {
            TargetType::Session => "target_id is required for owner requests".to_owned(),
            other => format!("target_id is required for {} targets", other.as_str()),
        })
    })
}

/// TypeScript's schema refused a URL it couldn't parse.
fn parses(operation: &str, url: &str) -> AppResult<()> {
    url::Url::parse(url)
        .map(drop)
        .map_err(|_| invalid(operation, "url", "must be a valid URL"))
}

async fn reference_attach(
    app: &App,
    actor: &ContextActor,
    args: ReferenceAttach,
) -> AppResult<impl Serialize + use<>> {
    parses("reference_attach", &args.url)?;
    let target_id = target(actor, args.target_type, args.target_id)?;
    let reference = NewReference {
        url: args.url,
        provider: args.provider.as_str().to_owned(),
        resource_type: args.resource_type.as_str().to_owned(),
        external_id: args.external_id,
        identifier: args.identifier,
        title: trimmed_option("reference_attach", "title", args.title)?,
    };
    tx_run!(
        app,
        tx,
        references::attach(tx, actor, args.target_type, &target_id, reference).await?
    )
}

async fn reference_list(
    app: &App,
    actor: &ContextActor,
    args: ReferenceList,
) -> AppResult<impl Serialize + use<>> {
    let target_id = target(actor, args.target_type, args.target_id)?;
    let page: Page<Reference> = references::list(
        &app.db,
        actor,
        args.target_type,
        &target_id,
        paging(args.limit, args.offset),
    )
    .await?;
    Ok(page)
}

async fn reference_update(
    app: &App,
    actor: &ContextActor,
    args: ReferenceUpdate,
) -> AppResult<impl Serialize + use<>> {
    if let Some(url) = &args.url {
        parses("reference_update", url)?;
    }
    let changes = ReferenceChanges {
        revision: args.revision,
        url: args.url,
        resource_type: args.resource_type.map(|kind| kind.as_str().to_owned()),
        title: args.title,
        identifier: args.identifier,
        external_id: args.external_id,
    };
    tx_run!(
        app,
        tx,
        references::update(tx, actor, &args.reference_id, changes).await?
    )
}

async fn reference_detach(
    app: &App,
    actor: &ContextActor,
    args: ReferenceDetach,
) -> AppResult<impl Serialize + use<>> {
    let target_id = target(actor, args.target_type, args.target_id)?;
    tx_run!(
        app,
        tx,
        references::detach(tx, actor, args.target_type, &target_id, &args.reference_id).await?
    )
}

async fn worktree_attach(
    app: &App,
    actor: &ContextActor,
    args: WorktreeAttach,
) -> AppResult<impl Serialize + use<>> {
    let session_id = session(actor, args.session_id)?;
    session_worktrees::attach(&app.db, actor, &args.worktree_id, &session_id).await
}

async fn worktree_detach(
    app: &App,
    actor: &ContextActor,
    args: WorktreeAttach,
) -> AppResult<impl Serialize + use<>> {
    let session_id = session(actor, args.session_id)?;
    session_worktrees::detach(&app.db, actor, &args.worktree_id, &session_id).await
}

async fn session_context(
    app: &App,
    actor: &ContextActor,
    args: SessionContextArgs,
) -> AppResult<impl Serialize + use<>> {
    let session_id = session(actor, args.session_id)?;
    super::require(&app.db, super::Table::Sessions, &session_id, actor).await?;
    let page = paging(args.limit, args.offset);
    let todos = todos::list(
        &app.db,
        actor,
        &todos::ListFilter {
            assignee_id: Some(session_id.clone()),
            ..Default::default()
        },
        page,
    )
    .await?;
    let scratchpads = scratchpads::list(
        &app.db,
        actor,
        &scratchpads::ListFilter {
            status: None,
            query: None,
            session_id: Some(session_id.clone()),
        },
        page,
    )
    .await?;
    let references =
        references::list(&app.db, actor, TargetType::Session, &session_id, page).await?;
    let worktrees: Vec<SessionWorktree> = session_worktrees::list(&app.db, &session_id)
        .await?
        .into_iter()
        .map(Into::into)
        .collect();
    Ok(SessionContext {
        session_id,
        todos,
        scratchpads,
        references,
        worktrees: Page {
            total: worktrees.len() as i64,
            items: worktrees,
        },
    })
}

async fn store_decision(
    app: &App,
    actor: &ContextActor,
    args: StoreDecision,
) -> AppResult<impl Serialize + use<>> {
    let entry = decisions::NewDecision {
        phase: trimmed("store_decision", "phase", args.phase)?,
        decision: trimmed("store_decision", "decision", args.decision)?,
        why: trimmed("store_decision", "why", args.why)?,
        evidence: trimmed("store_decision", "evidence", args.evidence)?,
        result: trimmed("store_decision", "result", args.result)?,
        supersedes_id: args.supersedes_id,
        session_id: args.session_id,
    };
    tx_run!(app, tx, decisions::store(tx, actor, entry).await?)
}

async fn list_decisions(
    app: &App,
    actor: &ContextActor,
    args: ListDecisions,
) -> AppResult<impl Serialize + use<>> {
    // A named project lists its whole trail; otherwise the caller's
    // session's.
    let session_id = args.session_id.or(if args.project_id.is_some() {
        None
    } else {
        actor.session_id.clone()
    });
    decisions::list(
        &app.db,
        actor,
        session_id.as_deref(),
        paging(args.limit, args.offset),
    )
    .await
}
