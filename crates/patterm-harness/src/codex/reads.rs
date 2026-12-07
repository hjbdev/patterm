//! Paged thread reads, subagent items and background terminals.

use super::*;

impl CodexDriver {
    /// Items of the agent's thread or one of its subagents, newest page
    /// first, each page oldest first.
    pub async fn items(
        &self,
        thread_id: &str,
        limit: u32,
        cursor: Option<&str>,
    ) -> Result<ItemsPage, CodexError> {
        let mut params = json!({ "threadId": thread_id, "limit": limit, "sortDirection": "desc" });
        if let Some(cursor) = cursor {
            params["cursor"] = parse_cursor(cursor);
        }
        let response = match self.call("thread/items/list", params).await {
            Ok(response) => response,
            // Codex 0.156 advertises the method but answers this; 0.158
            // gives a new thread before its first message the same answer,
            // which is not missing history.
            Err(failure)
                if failure
                    .message
                    .contains("thread/items/list is not supported yet") =>
            {
                let unavailable = !self.unmaterialized(thread_id).await;
                return Ok(ItemsPage {
                    items: Vec::new(),
                    cursor: None,
                    unavailable,
                });
            }
            Err(failure) => return Err(failure.into_error()),
        };
        let mut items = response["data"].as_array().cloned().unwrap_or_default();
        items.reverse();
        Ok(ItemsPage {
            cursor: next_cursor(&response),
            items,
            unavailable: false,
        })
    }

    /// A subagent's own items for the task drawer. Its rollout also holds a
    /// copy of the parent's history, which app-server leaves out.
    pub async fn subagent_items(
        &self,
        thread_id: &str,
        limit: u32,
        cursor: Option<&str>,
    ) -> Result<ItemsPage, CodexError> {
        let own = self.thread_id();
        let thread = self.read_thread(thread_id).await?;
        if thread_id == own || thread["parentThreadId"] != own.as_str() {
            return Err(CodexError::NotSubagent);
        }
        self.items(thread_id, limit, cursor).await
    }

    /// Terminals still running in the background, as `(item id, process
    /// id)`. Builds without the experimental method report none.
    pub async fn background_terminals(&self) -> Vec<(String, String)> {
        let Ok(response) = self
            .thread_call("thread/backgroundTerminals/list", json!({}))
            .await
        else {
            return Vec::new();
        };
        response["data"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|terminal| {
                Some((
                    terminal["itemId"].as_str()?.to_owned(),
                    terminal["processId"].as_str()?.to_owned(),
                ))
            })
            .filter(|(item, process)| !item.is_empty() && !process.is_empty())
            .collect()
    }

    pub async fn terminate_terminal(&self, process_id: &str) -> Result<(), CodexError> {
        self.thread_call(
            "thread/backgroundTerminals/terminate",
            json!({ "processId": process_id }),
        )
        .await
        .map(drop)
    }

    pub(super) async fn read_thread(&self, thread_id: &str) -> Result<Value, CodexError> {
        let response = self
            .call(
                "thread/read",
                json!({ "threadId": thread_id, "includeTurns": false }),
            )
            .await
            .map_err(RpcFailure::into_error)?;
        Ok(response["thread"].clone())
    }

    pub(super) async fn latest_turn(&self) -> Result<Value, CodexError> {
        let response = self
            .thread_call(
                "thread/turns/list",
                json!({ "limit": 1, "sortDirection": "desc", "itemsView": "notLoaded" }),
            )
            .await?;
        Ok(response["data"][0].clone())
    }

    pub(super) async fn unmaterialized(&self, thread_id: &str) -> bool {
        let params = json!({ "threadId": thread_id, "limit": 1, "sortDirection": "desc", "itemsView": "notLoaded" });
        match self.call("thread/turns/list", params).await {
            Ok(_) => false,
            Err(failure) => failure.message.contains("not materialized yet"),
        }
    }
}

// Cursors travel as strings. Codex 0.159 returns an opaque string, which
// happens to hold JSON, and takes it back only as that string; builds that
// returned an object get an object back, so it is marked. Only the cursor
// marks the start of the thread: Codex caps a page below the limit asked
// for, so a short page can still have older items.
pub(super) const OBJECT_CURSOR: &str = "object:";

pub(super) fn next_cursor(response: &Value) -> Option<String> {
    if response["data"].as_array().is_none_or(Vec::is_empty) {
        return None;
    }
    match &response["nextCursor"] {
        Value::String(cursor) if !cursor.is_empty() => Some(cursor.clone()),
        Value::Object(_) => Some(format!("{OBJECT_CURSOR}{}", response["nextCursor"])),
        _ => None,
    }
}

pub(super) fn parse_cursor(cursor: &str) -> Value {
    cursor
        .strip_prefix(OBJECT_CURSOR)
        .and_then(|object| serde_json::from_str(object).ok())
        .unwrap_or_else(|| json!(cursor))
}
