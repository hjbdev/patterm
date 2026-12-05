//! Imported conversation history for agents: `history_list`, `history_get`
//! and `search_conversation_history`.

use patterm_history::{GetQuery, ListQuery, MessageSearch, Provider};
use patterm_protocol::harnesses::HarnessId;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::Value;

use crate::app::App;
use crate::error::{AppError, AppResult};
use crate::history::{Running, sources};
use crate::mcp::{Call, Registry};

pub fn register(registry: &mut Registry) {
    registry
        .tool(
            "search_conversation_history",
            "cli.history",
            "Search prior imported conversations in the current project. Pass a returned conversation_id to spawn_agent to continue that exact conversation.",
        )
        .usage(&[
            "Results are restricted to the active caller project and exclude unlinked conversations.",
            "For a message result, call history_get with conversation_id and anchor_message_id. For a conversation result, pass conversation_id only.",
            "Call spawn_agent with conversation_id to resume the provider conversation with its original context.",
            "When the owner has turned on semantic search on this host, results also include messages related in meaning, marked match: \"semantic\". A plain-language description of what you are looking for works as well as exact words.",
        ])
        .reads()
        .handle(search);
    registry
        .tool(
            "history_list",
            "history",
            "List imported conversations, optionally scoped by project, provider, or session.",
        )
        .reads()
        .handle(list);
    registry
        .tool(
            "history_get",
            "history",
            "Get one imported conversation with a paginated message window.",
        )
        .usage(&["Pages from the oldest message. To read an agent's latest messages, or page back from them, use get_conversation_output."])
        .reads()
        .handle(get);
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct SearchArgs {
    #[schemars(length(min = 1))]
    query: String,
    provider: Option<HarnessId>,
    #[serde(default = "twenty")]
    #[schemars(range(max = 50), extend("exclusiveMinimum" = 0))]
    limit: i64,
}

fn twenty() -> i64 {
    20
}

async fn running(app: &App) -> AppResult<std::sync::Arc<Running>> {
    app.history
        .get()
        .map_err(|error| AppError::msg(error.to_string()))
}

fn history_provider(harness: HarnessId) -> Provider {
    match harness {
        HarnessId::Claude => Provider::Claude,
        HarnessId::Codex => Provider::Codex,
        HarnessId::OpenCode => Provider::Opencode,
        HarnessId::Agy => Provider::Agy,
    }
}

async fn search(call: Call, args: SearchArgs) -> AppResult<Value> {
    let history = running(&call.app).await?;
    let input = MessageSearch {
        query: args.query,
        project_id: call.caller.project_id.clone(),
        provider: args.provider.map(history_provider),
        limit: args.limit,
    };
    let semantic = history.semantic.query(&call.app.db, &input.query).await;
    let found = history
        .history
        .reader()
        .hybrid_search_messages(
            &input,
            semantic
                .as_ref()
                .map(|(vector, deadline)| history.semantic.semantic_query(vector, *deadline)),
        )
        .await
        .map_err(|error| AppError::msg(error.to_string()))?;
    Ok(serde_json::to_value(found)?)
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ListArgs {
    #[schemars(length(min = 1))]
    project_id: Option<String>,
    provider: Option<HarnessId>,
    #[schemars(length(min = 1))]
    session_id: Option<String>,
    #[serde(default)]
    resumable: bool,
    #[serde(default = "thirty")]
    #[schemars(range(max = 100), extend("exclusiveMinimum" = 0))]
    limit: i64,
    #[serde(default)]
    #[schemars(range(min = 0))]
    offset: i64,
}

fn thirty() -> i64 {
    30
}

async fn list(call: Call, args: ListArgs) -> AppResult<Value> {
    let history = running(&call.app).await?;
    let project_id = call
        .caller
        .project_for(&call.app.db, args.project_id.as_deref())
        .await?;
    let sessions = match (&project_id, args.resumable) {
        (Some(project_id), true) => sources::session_states(&call.app.db, project_id).await?,
        _ => Vec::new(),
    };
    let found = history
        .history
        .reader()
        .list(
            &ListQuery {
                project_id,
                provider: args.provider.map(history_provider),
                session_id: args.session_id,
                resumable: args.resumable,
                limit: args.limit,
                offset: args.offset,
            },
            &sessions,
        )
        .await
        .map_err(|error| AppError::msg(error.to_string()))?;
    Ok(serde_json::to_value(found)?)
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct GetArgs {
    #[schemars(length(min = 1))]
    conversation_id: String,
    #[schemars(length(min = 1))]
    anchor_message_id: Option<String>,
    #[serde(default = "eighty")]
    #[schemars(range(max = 200), extend("exclusiveMinimum" = 0))]
    limit: i64,
    #[serde(default)]
    #[schemars(range(min = 0))]
    offset: i64,
}

fn eighty() -> i64 {
    80
}

async fn get(call: Call, args: GetArgs) -> AppResult<Value> {
    let history = running(&call.app).await?;
    // One snapshot, so the project checked is the one the messages are read
    // under, even while an import moves the conversation.
    let page = history
        .history
        .reader()
        .get(&GetQuery {
            conversation_id: args.conversation_id.clone(),
            anchor_message_id: args.anchor_message_id,
            limit: args.limit,
            offset: args.offset,
        })
        .await
        .map_err(|error| AppError::msg(error.to_string()))?;
    let conversation = page.conversation.as_ref().ok_or_else(|| {
        AppError::refused(format!("unknown conversation: {}", args.conversation_id))
    })?;
    let caller = &call.caller;
    // A project agent reads only conversations linked to its project; the
    // assistant and workspace routines read across projects, and a bot the
    // projects its purview names. Unlinked conversations are workspace-only.
    let allowed = caller.has_workspace_scope()
        || match conversation.project_id.as_deref() {
            Some(project_id) if project_id == caller.project_id => true,
            Some(project_id) => {
                caller.is_bot() && caller.purview_allows(&call.app.db, project_id).await?
            }
            None => false,
        };
    if !allowed {
        return Err(AppError::refused(
            "conversation is outside the caller project scope",
        ));
    }
    Ok(serde_json::to_value(page)?)
}
