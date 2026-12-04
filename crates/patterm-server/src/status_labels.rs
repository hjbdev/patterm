//! Status labels: a short state an agent or the owner pins on an agent,
//! such as "Waiting for review". It sits beside the agent's activity, which
//! idle detection still reports. The owner keeps the list in Settings
//! (`status_labels.v1`); the pin is on the agent's process.
//!
//! An agent's own label clears when the owner talks to it, since the owner
//! has taken over: M4's prompt paths call [`user_input`].

use std::collections::{HashMap, HashSet};

use axum::http::StatusCode;
use laravel::db;
use patterm_protocol::changes::ChangeTopic;
use patterm_protocol::status_labels::{
    PinnedStatusLabel, SaveStatusLabel, StatusLabel, StatusLabelBadge, StatusLabelColor,
    StatusLabelCreator, StatusLabelSettings,
};
use serde_json::json;

use crate::database::{APP, APP_READ};
use crate::events::DataChanged;
use crate::timeline::{Actor, ActorKind, TimelineEvent};

const KEY: &str = "status_labels.v1";
pub const LIMIT: usize = 30;
const NAME_MAX: usize = 40;
const DESCRIPTION_MAX: usize = 200;
const ID_MAX: usize = 80;

/// Who pins a label.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Agent,
    User,
}

impl Source {
    fn as_str(self) -> &'static str {
        match self {
            Self::Agent => "agent",
            Self::User => "user",
        }
    }

    fn actor(self) -> Actor {
        Actor {
            kind: match self {
                Self::Agent => ActorKind::Agent,
                Self::User => ActorKind::User,
            },
            id: None,
        }
    }
}

/// What a fresh install starts with; the owner can edit or delete each one.
pub fn defaults() -> StatusLabelSettings {
    let label = |id: &str, name: &str, color, description: &str| StatusLabel {
        id: id.to_owned(),
        name: name.to_owned(),
        color,
        description: description.to_owned(),
        created_by: StatusLabelCreator::User,
    };
    StatusLabelSettings {
        labels: vec![
            label(
                "waiting-for-review",
                "Waiting for review",
                StatusLabelColor::Amber,
                "A review of your work is running, such as a review loop, and you are waiting for its findings.",
            ),
            label(
                "waiting-on-ci",
                "Waiting on CI",
                StatusLabelColor::Sky,
                "Your change is pushed and you are waiting for CI checks.",
            ),
            label(
                "blocked",
                "Blocked",
                StatusLabelColor::Red,
                "You cannot go on until something outside your control changes.",
            ),
            label(
                "needs-input",
                "Needs input",
                StatusLabelColor::Violet,
                "You need a decision or information from the user before going on.",
            ),
            label(
                "ready-to-merge",
                "Ready to merge",
                StatusLabelColor::Green,
                "Your work is reviewed and green, waiting for the user to merge or ship it.",
            ),
        ],
    }
}

/// The configured labels. Missing reads as [`defaults`]; a stored list
/// that no longer reads, or breaks the rules, reads as none.
pub async fn settings() -> laravel::Result<StatusLabelSettings> {
    read(APP_READ).await
}

async fn read(connection: &str) -> laravel::Result<StatusLabelSettings> {
    let stored: Option<String> = db::connection(connection)?
        .query("select value from settings where key = ?")
        .bind(KEY)
        .scalar()
        .await?;
    let Some(json) = stored else {
        return Ok(defaults());
    };
    let parsed = serde_json::from_str::<StatusLabelSettings>(&json)
        .map_err(|error| error.to_string())
        .and_then(normalised);
    Ok(parsed.unwrap_or_else(|error| {
        tracing::warn!(key = KEY, %error, "the stored status labels no longer read; showing none");
        StatusLabelSettings::default()
    }))
}

/// The list with names and descriptions trimmed, or why it breaks the
/// rules: lengths, at most 30 labels, and unique IDs and names.
fn normalised(mut settings: StatusLabelSettings) -> Result<StatusLabelSettings, String> {
    if settings.labels.len() > LIMIT {
        return Err(format!("more than {LIMIT} status labels"));
    }
    let mut ids = HashSet::new();
    let mut names = HashSet::new();
    for label in &mut settings.labels {
        label.id = label.id.trim().to_owned();
        label.name = label.name.trim().to_owned();
        label.description = label.description.trim().to_owned();
        if !(1..=ID_MAX).contains(&length(&label.id)) {
            return Err("a status label id must be 1 to 80 characters".to_owned());
        }
        check_name(&label.name)?;
        check_description(&label.description)?;
        if !ids.insert(label.id.clone()) {
            return Err(format!("Duplicate status label id {}", label.id));
        }
        if !names.insert(label.name.to_lowercase()) {
            return Err(format!("Duplicate status label {}", label.name));
        }
    }
    Ok(settings)
}

/// Lengths count UTF-16 units, as the TypeScript server's did.
fn length(text: &str) -> usize {
    text.encode_utf16().count()
}

fn check_name(name: &str) -> Result<(), String> {
    if (1..=NAME_MAX).contains(&length(name)) {
        Ok(())
    } else {
        Err(format!("name must be 1 to {NAME_MAX} characters"))
    }
}

fn check_description(description: &str) -> Result<(), String> {
    if length(description) <= DESCRIPTION_MAX {
        Ok(())
    } else {
        Err(format!(
            "description must be at most {DESCRIPTION_MAX} characters"
        ))
    }
}

fn invalid(message: impl Into<String>) -> laravel::Error {
    laravel::abort_with(StatusCode::UNPROCESSABLE_ENTITY, message.into())
}

async fn write(settings: &StatusLabelSettings) -> laravel::Result<()> {
    db::connection(APP)?
        .query(
            "insert into settings (key, value, updated_at) values (?, ?, ?)
             on conflict(key) do update set value = excluded.value, updated_at = excluded.updated_at",
        )
        .bind(KEY)
        .bind(serde_json::to_string(settings)?)
        .bind(crate::time::now_iso())
        .statement()
        .await?;
    Ok(())
}

async fn changed(topics: &[ChangeTopic]) -> laravel::Result<()> {
    DataChanged {
        topics: topics.to_vec(),
    }
    .dispatch()
    .await
}

/// Label names by ID, for listings.
pub async fn names() -> laravel::Result<HashMap<String, String>> {
    Ok(settings()
        .await?
        .labels
        .into_iter()
        .map(|label| (label.id, label.name))
        .collect())
}

/// A label named by ID, or by name ignoring case and surrounding spaces.
pub fn find<'a>(labels: &'a [StatusLabel], wanted: &str) -> Option<&'a StatusLabel> {
    let wanted = wanted.trim();
    let key = wanted.to_lowercase();
    labels
        .iter()
        .find(|label| label.id == wanted)
        .or_else(|| labels.iter().find(|label| label.name.to_lowercase() == key))
}

/// A stable ID from a label's name, unique within `taken`.
pub fn label_id<'a>(name: &str, taken: impl IntoIterator<Item = &'a str>) -> String {
    let used: HashSet<&str> = taken.into_iter().collect();
    let mut base = String::new();
    for c in name.to_lowercase().chars() {
        if c.is_ascii_lowercase() || c.is_ascii_digit() {
            base.push(c);
        } else if !base.ends_with('-') {
            base.push('-');
        }
    }
    let mut base: String = base.trim_matches('-').chars().take(60).collect();
    if base.is_empty() {
        base = "label".to_owned();
    }
    let mut id = base.clone();
    let mut n = 2;
    while used.contains(id.as_str()) {
        id = format!("{base}-{n}");
        n += 1;
    }
    id
}

/// The owner's edit of one label from Settings: an ID edits that label,
/// none adds one. Each edit reads and writes the list in one transaction,
/// so a label an agent adds meanwhile is never overwritten.
pub async fn save(input: SaveStatusLabel) -> laravel::Result<StatusLabelSettings> {
    let id = input
        .id
        .as_deref()
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .map(str::to_owned);
    if id.as_deref().is_some_and(|id| length(id) > ID_MAX) {
        return Err(invalid("id must be at most 80 characters"));
    }
    let name = input.name.trim().to_owned();
    let description = input.description.unwrap_or_default().trim().to_owned();
    check_name(&name).map_err(invalid)?;
    check_description(&description).map_err(invalid)?;
    let saved = db::transaction(async |_| {
        let mut labels = read(APP).await?.labels;
        let lower = name.to_lowercase();
        if labels
            .iter()
            .any(|label| Some(&label.id) != id.as_ref() && label.name.to_lowercase() == lower)
        {
            return Err(invalid(format!("There is already a label called {name}.")));
        }
        match &id {
            Some(id) => {
                let Some(label) = labels.iter_mut().find(|label| &label.id == id) else {
                    return Err(invalid("This label was deleted."));
                };
                label.name.clone_from(&name);
                label.color = input.color;
                label.description.clone_from(&description);
            }
            None => {
                if labels.len() >= LIMIT {
                    return Err(invalid(format!("There are already {LIMIT} status labels.")));
                }
                let id = label_id(&name, labels.iter().map(|label| label.id.as_str()));
                labels.push(StatusLabel {
                    id,
                    name: name.clone(),
                    color: input.color,
                    description: description.clone(),
                    created_by: StatusLabelCreator::User,
                });
            }
        }
        let settings = StatusLabelSettings { labels };
        write(&settings).await?;
        Ok(settings)
    })
    .await?;
    changed(&[ChangeTopic::Settings, ChangeTopic::Workbench]).await?;
    Ok(saved)
}

/// Deletes a label and unpins it from every agent, so a later label that
/// reuses its ID never revives the old pin.
pub async fn delete(id: &str) -> laravel::Result<StatusLabelSettings> {
    let id = id.trim().to_owned();
    if !(1..=ID_MAX).contains(&length(&id)) {
        return Err(invalid("id must be 1 to 80 characters"));
    }
    let saved = db::transaction(async |_| {
        let mut settings = read(APP).await?;
        settings.labels.retain(|label| label.id != id);
        write(&settings).await?;
        db::connection(APP)?
            .query(
                "update processes set status_label_id = null, status_label_set_at = null,
                 status_label_set_by = null where status_label_id = ?",
            )
            .bind(&id)
            .statement()
            .await?;
        Ok(settings)
    })
    .await?;
    changed(&[ChangeTopic::Settings, ChangeTopic::Workbench]).await?;
    Ok(saved)
}

/// An agent adds a label, only when the owner asks. A label already named
/// so is returned instead of a duplicate, with `false`.
pub async fn create(
    name: &str,
    color: StatusLabelColor,
    description: Option<&str>,
) -> laravel::Result<(StatusLabel, bool)> {
    let name = name.trim().to_owned();
    let description = description.unwrap_or_default().trim().to_owned();
    check_name(&name).map_err(invalid)?;
    check_description(&description).map_err(invalid)?;
    let result = db::transaction(async |_| {
        let mut labels = read(APP).await?.labels;
        if let Some(existing) = find(&labels, &name) {
            return Ok((existing.clone(), false));
        }
        if labels.len() >= LIMIT {
            return Err(invalid(format!(
                "There are already {LIMIT} status labels. Ask the user to remove one in Settings › Status labels."
            )));
        }
        let label = StatusLabel {
            id: label_id(&name, labels.iter().map(|label| label.id.as_str())),
            name,
            color,
            description,
            created_by: StatusLabelCreator::Agent,
        };
        labels.push(label.clone());
        write(&StatusLabelSettings { labels }).await?;
        Ok((label, true))
    })
    .await?;
    if result.1 {
        changed(&[ChangeTopic::Settings, ChangeTopic::Workbench]).await?;
    }
    Ok(result)
}

#[derive(db::FromRow)]
struct AgentProcess {
    id: String,
    project_id: String,
    status: String,
    status_label_id: Option<String>,
    status_label_set_by: Option<String>,
    session_id: Option<String>,
}

async fn agent_process(process_id: &str) -> laravel::Result<Option<AgentProcess>> {
    db::connection(APP)?
        .query(
            "select processes.id, processes.project_id, processes.status,
                    processes.status_label_id, processes.status_label_set_by,
                    sessions.id as session_id
             from processes
             left join sessions on sessions.process_id = processes.id
             where processes.id = ?
             order by processes.status = 'running' desc, sessions.started_at desc limit 1",
        )
        .bind(process_id)
        .select_one_as()
        .await
}

/// Pins a label, by ID or name, on a running agent, or clears it with
/// `None`. An unknown label fails and lists the configured ones.
pub async fn set(
    process_id: &str,
    wanted: Option<&str>,
    source: Source,
) -> laravel::Result<PinnedStatusLabel> {
    let wanted = wanted.map(str::trim);
    let pinned = db::transaction(async |_| {
        let process = agent_process(process_id).await?;
        let Some((process, session_id)) =
            process.and_then(|process| process.session_id.clone().map(|id| (process, id)))
        else {
            return Err(invalid("Only an agent can have a status label"));
        };
        if process.status != "running" {
            return Err(invalid("Only a running agent can have a status label"));
        }
        let labels = read(APP).await?.labels;
        let label = match wanted {
            None => None,
            Some(wanted) => Some(find(&labels, wanted).cloned().ok_or_else(|| {
                let names: Vec<&str> = labels.iter().map(|label| label.name.as_str()).collect();
                let names = if names.is_empty() {
                    "none".to_owned()
                } else {
                    names.join(", ")
                };
                invalid(format!(
                    "Unknown status label \"{wanted}\". Configured labels: {names}. Status labels are configured in Settings › Status labels."
                ))
            })?),
        };
        let now = label.as_ref().map(|_| crate::time::now_iso());
        db::connection(APP)?
            .query(
                "update processes set status_label_id = ?, status_label_set_at = ?,
                 status_label_set_by = ? where id = ?",
            )
            .bind(label.as_ref().map(|label| label.id.as_str()))
            .bind(now.as_deref())
            .bind(label.as_ref().map(|_| source.as_str()))
            .bind(&process.id)
            .statement()
            .await?;
        TimelineEvent {
            event_type: if label.is_some() {
                "agent.status_set"
            } else {
                "agent.status_cleared"
            },
            project_id: Some(&process.project_id),
            session_id: Some(&session_id),
            process_id: Some(&process.id),
            actor: &source.actor(),
            metadata: label.as_ref().map_or_else(
                || json!({}),
                |label| json!({ "label_id": label.id, "name": label.name }),
            ),
        }
        .append()
        .await?;
        Ok(PinnedStatusLabel {
            label: label.map(|label| StatusLabelBadge {
                id: label.id,
                name: label.name,
                color: label.color,
            }),
        })
    })
    .await?;
    changed(&[ChangeTopic::Workbench]).await?;
    Ok(pinned)
}

/// The owner typed or sent a message to the agent: an agent's own label
/// clears. Labels the owner pinned stay.
pub async fn user_input(process_id: &str) -> laravel::Result<()> {
    let cleared = db::transaction(async |_| {
        let Some(process) = agent_process(process_id).await? else {
            return Ok(false);
        };
        if process.status_label_id.is_none()
            || process.status_label_set_by.as_deref() != Some("agent")
        {
            return Ok(false);
        }
        db::connection(APP)?
            .query(
                "update processes set status_label_id = null, status_label_set_at = null,
                 status_label_set_by = null where id = ?",
            )
            .bind(&process.id)
            .statement()
            .await?;
        TimelineEvent {
            event_type: "agent.status_cleared",
            project_id: Some(&process.project_id),
            session_id: process.session_id.as_deref(),
            process_id: Some(&process.id),
            actor: &Actor::user(),
            metadata: json!({ "reason": "user_input" }),
        }
        .append()
        .await?;
        Ok(true)
    })
    .await?;
    if cleared {
        changed(&[ChangeTopic::Workbench]).await?;
    }
    Ok(())
}
