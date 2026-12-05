//! Agents' conversations as text for other agents: rows, pages and the
//! terminal-style text that output reads and searches use.

pub mod archive;
pub mod output;
pub mod text;

use crate::app::App;
use crate::error::AppResult;

/// A live Integrated agent's conversation as text, for output reads,
/// searches and pattern watches.
pub async fn conversation_text(app: &App, process_id: &str) -> AppResult<String> {
    let subscribed = app.agents.snapshot(app, process_id).await?;
    Ok(text::snapshot_text(&subscribed.snapshot))
}
