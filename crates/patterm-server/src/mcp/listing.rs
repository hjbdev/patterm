//! Agents and processes as MCP tools list them: agents from their
//! sessions, everything else from `processes`.
//!
//! A running agent shows what it waits on the user for (`waiting_for`),
//! when its turn began, and its status label by name.

use std::collections::{HashMap, HashSet};

use laravel::db;
use serde::Serialize;

use crate::database::APP_READ;

/// How many ended agents, and separately ended processes, project status
/// lists after the running ones.
const RECENT_ENDED: i64 = 25;

/// One agent or process.
#[derive(Clone, Debug, Serialize)]
pub struct Listed {
    pub process_id: String,
    pub name: String,
    pub kind: String,
    pub status: String,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub is_current: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_process_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub activity: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub waiting_for: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub turn_started_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status_label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i64>,
}

/// What an agent waiting on the user asks, or the kind of wait when it
/// didn't say.
fn waiting_for(activity: Option<&str>, asking: Option<&str>) -> Option<String> {
    match activity {
        Some(activity @ ("permission" | "question")) => Some(
            asking
                .map(str::trim)
                .filter(|asking| !asking.is_empty())
                .unwrap_or(activity)
                .to_owned(),
        ),
        _ => None,
    }
}

#[derive(db::FromRow)]
struct SessionRow {
    process_id: String,
    title: Option<String>,
    harness: Option<String>,
    exited_at: Option<String>,
    exit_code: Option<i64>,
    parent_process_id: Option<String>,
    process_status: Option<String>,
    activity: Option<String>,
    asking: Option<String>,
    turn_started_at: Option<String>,
    updated_at: Option<String>,
    status_label_id: Option<String>,
}

impl SessionRow {
    fn listed(self, current: Option<&str>, labels: &HashMap<String, String>) -> Listed {
        let status = match self.process_status {
            Some(status) if status != "running" => status,
            _ if self.exited_at.is_some() => "exited".to_owned(),
            _ => "running".to_owned(),
        };
        let running = status == "running";
        Listed {
            is_current: current == Some(self.process_id.as_str()),
            name: self
                .title
                .or(self.harness)
                .unwrap_or_else(|| "agent".to_owned()),
            process_id: self.process_id,
            kind: "agent".to_owned(),
            status,
            parent_process_id: self.parent_process_id,
            waiting_for: waiting_for(self.activity.as_deref(), self.asking.as_deref())
                .filter(|_| running),
            turn_started_at: self.turn_started_at.filter(|_| running),
            activity: self.activity.filter(|_| running),
            updated_at: self.updated_at.filter(|_| running),
            status_label: label_name(self.status_label_id.as_deref(), running, labels),
            exit_code: self.exit_code,
        }
    }
}

#[derive(db::FromRow)]
struct ProcessRow {
    id: String,
    parent_process_id: Option<String>,
    kind: String,
    name: String,
    status: String,
}

impl ProcessRow {
    fn listed(self, current: Option<&str>) -> Listed {
        Listed {
            is_current: current == Some(self.id.as_str()),
            process_id: self.id,
            name: self.name,
            kind: self.kind,
            status: self.status,
            parent_process_id: self.parent_process_id,
            activity: None,
            waiting_for: None,
            turn_started_at: None,
            updated_at: None,
            status_label: None,
            exit_code: None,
        }
    }
}

/// A running agent's label, by name, while it is still configured.
pub fn label_name(
    label_id: Option<&str>,
    running: bool,
    labels: &HashMap<String, String>,
) -> Option<String> {
    label_id
        .filter(|_| running)
        .and_then(|id| labels.get(id).cloned())
}

/// Label names, read only when some running agent has a label.
pub async fn label_names(wanted: bool) -> laravel::Result<HashMap<String, String>> {
    if wanted {
        crate::status_labels::names().await
    } else {
        Ok(HashMap::new())
    }
}

/// `select <SessionRow columns> from sessions left join processes`.
macro_rules! select_sessions {
    ($rest:literal) => {
        concat!(
            "select sessions.process_id, sessions.title, sessions.harness, sessions.exited_at,
                    sessions.exit_code, processes.parent_process_id,
                    processes.status as process_status, processes.activity, processes.asking,
                    processes.turn_started_at, processes.updated_at, processes.status_label_id
             from sessions left join processes on processes.id = sessions.process_id
             where sessions.process_id is not null and (? is null or sessions.project_id = ?) ",
            $rest
        )
    };
}

/// `select <ProcessRow columns> from processes`, other than agents.
macro_rules! select_processes {
    ($rest:literal) => {
        concat!(
            "select id, parent_process_id, kind, name, status from processes
             where kind != 'agent' and (? is null or project_id = ?) ",
            $rest
        )
    };
}

/// A project's orientation, or every project's for `None`: each running
/// agent and process (and the caller, whatever its state), newest first,
/// then up to 25 recently ended agents and 25 ended processes. Agents come
/// first.
pub async fn project_status(
    project_id: Option<&str>,
    current: Option<&str>,
) -> laravel::Result<Vec<Listed>> {
    let connection = db::connection(APP_READ)?;
    let running_agents = connection
        .query(select_sessions!(
            "and (((processes.status is null or processes.status = 'running')
                   and sessions.exited_at is null) or sessions.process_id = ?)
             order by sessions.started_at desc"
        ))
        .bind(project_id)
        .bind(project_id)
        .bind(current)
        .select_as::<SessionRow>()
        .await?;
    let running_others = connection
        .query(select_processes!(
            "and (status = 'running' or id = ?) order by created_at desc"
        ))
        .bind(project_id)
        .bind(project_id)
        .bind(current)
        .select_as::<ProcessRow>()
        .await?;
    let ended_agents = connection
        .query(select_sessions!(
            "and not ((processes.status is null or processes.status = 'running')
                      and sessions.exited_at is null)
               and (? is null or sessions.process_id != ?)
             order by sessions.started_at desc limit ?"
        ))
        .bind(project_id)
        .bind(project_id)
        .bind(current)
        .bind(current)
        .bind(RECENT_ENDED)
        .select_as::<SessionRow>()
        .await?;
    let ended_others = connection
        .query(select_processes!(
            "and status != 'running' and (? is null or id != ?)
             order by created_at desc limit ?"
        ))
        .bind(project_id)
        .bind(project_id)
        .bind(current)
        .bind(current)
        .bind(RECENT_ENDED)
        .select_as::<ProcessRow>()
        .await?;

    let seen: HashSet<String> = running_agents
        .iter()
        .map(|row| row.process_id.clone())
        .chain(running_others.iter().map(|row| row.id.clone()))
        .collect();
    let labels = label_names(
        running_agents
            .iter()
            .chain(&ended_agents)
            .any(|row| row.status_label_id.is_some()),
    )
    .await?;
    let mut listed: Vec<Listed> = running_agents
        .into_iter()
        .map(|row| row.listed(current, &labels))
        .collect();
    listed.extend(
        ended_agents
            .into_iter()
            .filter(|row| !seen.contains(&row.process_id))
            .map(|row| row.listed(current, &labels)),
    );
    listed.extend(running_others.into_iter().map(|row| row.listed(current)));
    listed.extend(
        ended_others
            .into_iter()
            .filter(|row| !seen.contains(&row.id))
            .map(|row| row.listed(current)),
    );
    Ok(listed)
}

/// What runs in a project now, oldest first: agents, then other processes.
/// For overviews of several projects.
#[derive(Clone, Debug, Serialize)]
pub struct Active {
    pub process_id: String,
    pub name: String,
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub harness: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub activity: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub waiting_for: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub turn_started_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status_label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_process_id: Option<String>,
}

pub async fn active(project_id: &str) -> laravel::Result<Vec<Active>> {
    #[derive(db::FromRow)]
    struct AgentRow {
        process_id: String,
        name: Option<String>,
        harness: Option<String>,
        parent_process_id: Option<String>,
        activity: Option<String>,
        asking: Option<String>,
        turn_started_at: Option<String>,
        updated_at: Option<String>,
        status_label_id: Option<String>,
    }
    let connection = db::connection(APP_READ)?;
    let agents = connection
        .query(
            "select sessions.process_id, coalesce(sessions.title, sessions.harness) as name,
                    sessions.harness, processes.parent_process_id, processes.activity,
                    processes.asking, processes.turn_started_at, processes.updated_at,
                    processes.status_label_id
             from sessions join processes on processes.id = sessions.process_id
             where sessions.project_id = ? and sessions.exited_at is null
               and processes.status = 'running' and processes.kind = 'agent'
             order by sessions.started_at asc",
        )
        .bind(project_id)
        .select_as::<AgentRow>()
        .await?;
    let others = connection
        .query(
            "select id, parent_process_id, kind, name, status from processes
             where project_id = ? and kind != 'agent' and status = 'running'
             order by created_at asc",
        )
        .bind(project_id)
        .select_as::<ProcessRow>()
        .await?;
    let labels = label_names(agents.iter().any(|row| row.status_label_id.is_some())).await?;
    Ok(agents
        .into_iter()
        .map(|row| Active {
            status_label: label_name(row.status_label_id.as_deref(), true, &labels),
            process_id: row.process_id,
            name: row.name.unwrap_or_default(),
            kind: "agent".to_owned(),
            harness: row.harness,
            waiting_for: waiting_for(row.activity.as_deref(), row.asking.as_deref()),
            turn_started_at: row.turn_started_at,
            activity: row.activity,
            updated_at: row.updated_at,
            parent_process_id: row.parent_process_id,
        })
        .chain(others.into_iter().map(|row| Active {
            process_id: row.id,
            name: row.name,
            kind: row.kind,
            harness: None,
            activity: None,
            waiting_for: None,
            turn_started_at: None,
            updated_at: None,
            status_label: None,
            parent_process_id: row.parent_process_id,
        }))
        .collect())
}
