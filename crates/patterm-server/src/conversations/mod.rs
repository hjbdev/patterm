//! Agents' conversations as text for other agents: rows, pages and the
//! terminal-style text that output reads and searches use.

pub mod archive;
pub mod output;
pub mod text;

/// A live Integrated agent's conversation as text, for output reads,
/// searches and pattern watches.
pub async fn conversation_text(process_id: &str) -> laravel::Result<String> {
    let agents = laravel::resolve::<crate::agents::Agents>().await?;
    let subscribed = agents.snapshot(process_id).await?;
    Ok(text::snapshot_text(&subscribed.snapshot))
}
