//! `feed_post`: an agent's update or question on the user's feed.

use patterm_protocol::feed::FeedKind;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::error::AppResult;
use crate::feed::{self, BODY_LIMIT, Draft, IMAGE_LIMIT, LABEL_LIMIT};
use crate::mcp::{Call, Registry};

pub fn register(registry: &mut Registry) {
    registry
        .tool(
            "feed_post",
            "cli.coordination",
            "Post a short update or question to the user's feed, which they read instead of your conversation.",
        )
        .usage(&[
            "Post when something the user would notice is finished, or when you need their answer; never for steps, plans or progress.",
            "Say what is different now in one or two plain sentences, as you would tell the user, without file names or jargon. Add screenshots of anything visual.",
            "A question must make sense on its own. The user's reply reaches you as a message starting [feed reply]. A question also notifies the user, so don't call notify_user as well.",
        ])
        .changes(&[])
        .handle(feed_post);
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct FeedPostArgs {
    /// Plain text.
    #[schemars(length(min = 1, max = BODY_LIMIT))]
    body: String,
    kind: FeedKind,
    /// An issue key or PR number, such as DRV-251.
    #[schemars(length(max = LABEL_LIMIT))]
    label: Option<String>,
    /// Paths of images in your working directory or project.
    #[serde(default)]
    #[schemars(length(max = IMAGE_LIMIT))]
    images: Vec<String>,
    /// A post of yours to follow up on, instead of starting a new one.
    reply_to: Option<String>,
    /// Bots and the assistant: the project the post is about.
    project_id: Option<String>,
}

async fn feed_post(call: Call, args: FeedPostArgs) -> AppResult<Value> {
    let post_id = feed::post(
        &call.app,
        &call.caller,
        Draft {
            kind: args.kind,
            body: args.body,
            label: args.label,
            images: args.images,
            reply_to: args.reply_to,
            project_id: args.project_id,
        },
    )
    .await?;
    Ok(json!({ "post_id": post_id }))
}
