//! An agent's own session: `session_rename`, and the status labels it
//! pins on itself (`status_set`, `status_label_list`,
//! `status_label_create`).

use axum::http::StatusCode;
use patterm_protocol::changes::ChangeTopic;
use patterm_protocol::status_labels::{StatusLabel, StatusLabelColor};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::error::{AppError, AppResult};
use crate::mcp::{Call, Registry, refused};
use crate::status_labels::{self, Source};

pub fn register(registry: &mut Registry) {
    registry
        .tool(
            "session_rename",
            "session",
            "Rename your own agent session to describe your current work. Discards renames after a user sets the title.",
        )
        .usage(&["Requires authenticated agent identity. Returns {renamed:false,reason:\"user_override\"} when the user has renamed this session. The override persists across application restarts."])
        .handle(rename);
    registry
        .tool(
            "status_set",
            "session",
            "Pin a status label on your own agent session, such as \"Waiting for review\" while a review loop runs, or clear it with label null. Shown beside your name to the user and in list_processes.",
        )
        .usage(&[
            "Idle detection still reports whether you are working; the label says why you are waiting. Set it when you start waiting on something, and clear it when that is over or the label no longer fits.",
            "Only configured labels can be set; an unknown name fails and lists them. The user configures labels in Settings; create one with status_label_create only when the user explicitly asks.",
            "Your label clears when the user sends you a message, and is not shown once you exit.",
        ])
        .handle(async |call: Call, args: StatusSet| {
            let Some(process_id) = call.caller.process_id.as_deref() else {
                return Err(refused(
                    "status_set requires an authenticated agent session on this host",
                ));
            };
            status_labels::set(&call.app, process_id, args.label.as_deref(), Source::Agent).await
        });
    registry
        .tool(
            "status_label_list",
            "session",
            "List the status labels the user configured, with when to use each, for status_set.",
        )
        .reads()
        .handle(async |call: Call, _args: NoArgs| {
            let labels = status_labels::settings(&call.app.db).await?.labels;
            Ok(json!({ "labels": labels.iter().map(describe).collect::<Vec<_>>() }))
        });
    registry
        .tool(
            "status_label_create",
            "session",
            "Add a status label to the user's settings. Only call this when the user explicitly asks you to create a status label; otherwise pick an existing one with status_label_list.",
        )
        .usage(&["A label with the same name is returned with created false instead of a duplicate. The user can edit or delete it in Settings."])
        .changes(&[ChangeTopic::Settings, ChangeTopic::Workbench])
        .handle(async |call: Call, args: StatusLabelCreate| {
            let (label, created) = status_labels::create(
                &call.app,
                &args.name,
                args.color.into(),
                args.description.as_deref(),
            )
            .await?;
            Ok(json!({ "label": describe(&label), "created": created }))
        });
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Rename {
    #[schemars(length(min = 1, max = 500))]
    name: String,
}

/// An agent's rename gives way to the user's: once the user has named the
/// session (`display_name`), the agent's title is kept aside.
async fn rename(call: Call, args: Rename) -> AppResult<Value> {
    let trimmed = args.name.trim();
    if trimmed.is_empty() || trimmed.chars().count() > 500 {
        return Err(AppError::http(
            StatusCode::UNPROCESSABLE_ENTITY,
            "A name needs 1 to 500 characters",
        ));
    }
    let caller = &call.caller;
    let mut tx = call.app.db.begin().await?;
    let display_name: Option<String> =
        sqlx::query_scalar::<_, Option<String>>("select display_name from sessions where id = ?")
            .bind(&caller.session_id)
            .fetch_optional(&mut *tx)
            .await?
            .flatten();
    if display_name.is_some() {
        return Ok(json!({ "renamed": false, "reason": "user_override" }));
    }
    sqlx::query("update sessions set auto_title = ? where id = ?")
        .bind(trimmed)
        .bind(&caller.session_id)
        .execute(&mut *tx)
        .await?;
    if let Some(process_id) = &caller.process_id {
        let renamed = sqlx::query("update processes set name = ?, updated_at = ? where id = ?")
            .bind(trimmed)
            .bind(crate::time::now_iso())
            .bind(process_id)
            .execute(&mut *tx)
            .await?
            .rows_affected();
        if renamed == 0 {
            return Err(AppError::http(
                StatusCode::NOT_FOUND,
                format!("unknown process: {process_id}"),
            ));
        }
    }
    tx.commit().await?;
    Ok(json!({ "renamed": true }))
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct StatusSet {
    /// A configured label's name or id (see status_label_list), or null to clear.
    #[schemars(required, length(min = 1, max = 80), extend("type" = ["string", "null"]))]
    label: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct NoArgs {}

// The colours, as their names, for the input schema.
#[derive(Clone, Copy, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
enum Color {
    Red,
    Orange,
    Amber,
    Yellow,
    Lime,
    Green,
    Teal,
    Cyan,
    Sky,
    Blue,
    Indigo,
    Violet,
    Purple,
    Pink,
    Graphite,
}

impl From<Color> for StatusLabelColor {
    fn from(color: Color) -> Self {
        match color {
            Color::Red => Self::Red,
            Color::Orange => Self::Orange,
            Color::Amber => Self::Amber,
            Color::Yellow => Self::Yellow,
            Color::Lime => Self::Lime,
            Color::Green => Self::Green,
            Color::Teal => Self::Teal,
            Color::Cyan => Self::Cyan,
            Color::Sky => Self::Sky,
            Color::Blue => Self::Blue,
            Color::Indigo => Self::Indigo,
            Color::Violet => Self::Violet,
            Color::Purple => Self::Purple,
            Color::Pink => Self::Pink,
            Color::Graphite => Self::Graphite,
        }
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct StatusLabelCreate {
    #[schemars(length(min = 1, max = 40))]
    name: String,
    color: Color,
    /// When agents should use it.
    #[schemars(length(max = 200))]
    description: Option<String>,
}

/// A label as agents see it: its description only when it has one.
fn describe(label: &StatusLabel) -> Value {
    let mut described = json!({ "id": label.id, "name": label.name, "color": label.color });
    if !label.description.is_empty() {
        described["description"] = json!(label.description);
    }
    described
}
