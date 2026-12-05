//! `usage_summary`: token usage and quota windows, with the threads that used
//! each window. Usage covers every project, so only callers with workspace
//! scope (the assistant and workspace routines) see it; Patterm's own pages
//! read it through `/api/usage`.

use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::Deserialize;
use serde_json::Value;

use crate::error::AppResult;
use crate::mcp::{Availability, Call, Caller, Registry};
use crate::usage::time::now_ms;

pub fn register(registry: &mut Registry) {
    registry
        .tool(
            "usage_summary",
            "usage",
            "Summarise token usage from imported transcripts and the newest harness quota windows, with the threads that used each window.",
        )
        .usage(&[
            "limits[].history.attribution ranks the threads (root conversations, with their subagents and Codex reviews) that used each quota window, in points of the window. Use it to answer what burned a quota.",
            "Attribution is an estimate: quotas are account-wide and move in whole 1% steps, so each rise is shared across the usage since the rise before it, weighted by API price. Mixed-model intervals can be misattributed.",
            "unseenPercent is usage with nothing in Patterm history behind it, such as a provider's own apps. Codex auto-review checks are free and appear as freeResponses.",
            "Claude windows have sparse readings, so their figures are coarser. OpenCode GPT models are assumed to use the ChatGPT account. Fast tiers use quota faster than their API price suggests.",
        ])
        .changes(&[])
        .unavailable(unavailable)
        .handle(summary);
}

fn unavailable(caller: Option<&Caller>, _availability: &Availability) -> Option<String> {
    caller.filter(|caller| caller.has_workspace_scope()).map_or_else(
        || {
            Some(
                "Only the assistant and workspace routines can read usage, which covers every project."
                    .to_owned(),
            )
        },
        |_| None,
    )
}

/// Unknown arguments are refused, though the schema doesn't say so, as in
/// the TypeScript catalogue.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(transform = open_object)]
struct SummaryArgs {
    #[serde(default)]
    #[schemars(schema_with = "days_schema")]
    days: Option<Days>,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(try_from = "i64")]
pub struct Days(pub u32);

impl TryFrom<i64> for Days {
    type Error = String;

    fn try_from(days: i64) -> Result<Self, Self::Error> {
        match days {
            1 | 7 | 30 | 90 => Ok(Self(u32::try_from(days).unwrap_or(30))),
            _ => Err("days must be 1, 7, 30 or 90".to_owned()),
        }
    }
}

fn open_object(schema: &mut Schema) {
    schema.remove("additionalProperties");
}

fn days_schema(_: &mut SchemaGenerator) -> Schema {
    json_schema!({ "type": "integer", "enum": [1, 7, 30, 90] })
}

/// Agents get the attribution without chart series.
async fn summary(call: Call, args: SummaryArgs) -> AppResult<Value> {
    let days = args.days.map_or(30, |days| days.0);
    Ok(serde_json::to_value(
        call.app
            .usage
            .cached_summary(&call.app, days, now_ms(), false)
            .await?,
    )?)
}
