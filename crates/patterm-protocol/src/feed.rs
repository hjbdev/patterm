//! The feed: agents' short posts about what changed, the questions they
//! wait on, and the user's replies.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::agents::DeliveryOutcome;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[serde(rename_all = "lowercase")]
#[ts(export_to = "feed.ts")]
pub enum FeedKind {
    /// Something new, or that works differently.
    Change,
    Fix,
    /// Upkeep the user wouldn't notice, such as dependencies or refactors.
    Routine,
    /// Waits for the user's answer.
    Question,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export_to = "feed.ts")]
pub enum FeedAuthor {
    User,
    Agent,
}

/// An image in a post, read through `GET /api/transcript-images/{sha256}`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "feed.ts")]
pub struct FeedImage {
    pub sha256: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "feed.ts")]
pub struct FeedReply {
    pub id: String,
    pub author: FeedAuthor,
    pub body: String,
    pub images: Vec<FeedImage>,
    pub created_at: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "feed.ts")]
pub struct FeedPost {
    pub id: String,
    pub project_id: String,
    pub project_name: String,
    /// The conversation to open: the author's, or the one it was resumed as.
    pub session_id: Option<String>,
    pub author_name: String,
    pub author_harness: Option<String>,
    /// The author's process while it runs, which a reply is sent to.
    pub process_id: Option<String>,
    pub kind: FeedKind,
    pub label: Option<String>,
    pub body: String,
    pub images: Vec<FeedImage>,
    /// A question the user has neither answered nor dismissed.
    pub waiting: bool,
    pub created_at: String,
    /// Oldest first.
    pub replies: Vec<FeedReply>,
}

/// `GET /api/feed`: the newest posts, with every waiting question.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "feed.ts")]
pub struct FeedPage {
    /// Newest first.
    pub posts: Vec<FeedPost>,
    pub has_more: bool,
    /// When the user last looked at the feed.
    pub seen_at: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, TS)]
#[serde(default, deny_unknown_fields)]
#[ts(export_to = "feed.ts")]
pub struct FeedQuery {
    /// 1 to 500; 100 when left out.
    #[ts(optional)]
    pub limit: Option<u32>,
}

/// `patterm:feed:reply`: sends the text to the post's agent, from the client
/// that controls it.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
#[ts(export_to = "feed.ts")]
pub struct FeedReplyInput {
    pub process_id: String,
    pub post_id: String,
    /// A UUID the client makes, so a retry isn't sent twice.
    pub message_id: String,
    pub text: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "feed.ts")]
pub struct FeedReplied {
    pub delivery: DeliveryOutcome,
    pub reply: FeedReply,
}

/// `POST /api/feed/{post}/dismiss` and `POST /api/feed/seen`.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "feed.ts")]
pub struct FeedUpdated {
    pub ok: bool,
}
