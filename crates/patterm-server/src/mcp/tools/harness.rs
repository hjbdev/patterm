//! Installed harnesses, their presets and models: `harness_list`,
//! `harness_presets` and `harness_models`.

use patterm_protocol::harnesses::HarnessList;
use schemars::JsonSchema;
use serde::Deserialize;

use crate::error::AppResult;
use crate::harnesses::models;
use crate::harnesses::presets::{self, Description};
use crate::mcp::{Call, Registry};

pub fn register(registry: &mut Registry) {
    registry
        .tool(
            "harness_list",
            "harness",
            "List discovered agent-harness installations (claude, codex, opencode, agy) with status and version.",
        )
        .reads()
        .handle(async |call: Call, _args: NoArgs| {
            Ok(HarnessList {
                harnesses: crate::harnesses::list(&call.app.db).await?,
            })
        });

    registry
        .tool(
            "harness_presets",
            "harness",
            "List configured model presets per harness (name, model, reasoning, Codex service tier, which one is the default). Use a preset name with spawn_agent.",
        )
        .reads()
        .handle(async |call: Call, _args: NoArgs| -> AppResult<Description> {
            Ok(presets::describe(presets::read(&call.app.db).await?))
        });

    registry
        .tool(
            "harness_models",
            "harness",
            "List the cached model catalog per harness, including reasoning levels, Codex service tiers, and the last refresh error.",
        )
        .reads()
        .handle(async |call: Call, _args: NoArgs| models::read(&call.app.db).await);
}

/// The TypeScript schemas were `{type: "object"}`, and callers such as the
/// launch menu pass `project_id`, which these tools ignore.
#[derive(Deserialize, JsonSchema)]
struct NoArgs {}
