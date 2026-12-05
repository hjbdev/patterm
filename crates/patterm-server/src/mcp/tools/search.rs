//! `search`: keyword search over the caller's project's sessions and
//! timeline, and (from M6) its agent history.

use schemars::JsonSchema;
use serde::Deserialize;

use crate::mcp::{Call, Registry};
use crate::search::{self, Search};

pub fn register(registry: &mut Registry) {
    registry
        .tool(
            "search",
            "search",
            "Search session, timeline, and agent-history records. Raw PTY logs are not indexed.",
        )
        .reads()
        .handle(async |call: Call, args: SearchArgs| {
            let project_id = call
                .caller
                .project_for(&call.app.db, args.project_id.as_deref())
                .await?;
            search::search(
                &call.app,
                Search {
                    query: args.query,
                    project_id,
                    kinds: args.kinds.unwrap_or_default(),
                    limit: args.limit,
                },
            )
            .await
        });
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct SearchArgs {
    #[schemars(length(min = 1))]
    query: String,
    #[schemars(length(min = 1))]
    project_id: Option<String>,
    #[schemars(inner(length(min = 1)))]
    kinds: Option<Vec<String>>,
    #[serde(default = "default_limit")]
    #[schemars(range(max = 100), extend("exclusiveMinimum" = 0))]
    limit: i64,
}

fn default_limit() -> i64 {
    search::DEFAULT_LIMIT
}
