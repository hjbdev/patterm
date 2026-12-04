//! The timeline: what happened in Patterm, to what, and who did it.

use laravel::db;
use serde_json::Value;

use crate::database::APP;

/// Who did something.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Actor {
    pub kind: ActorKind,
    /// The agent's process or session, for an agent, as the TypeScript
    /// server recorded each event.
    pub id: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActorKind {
    User,
    Agent,
    System,
    /// An agent on a paired host.
    RemoteAgent,
}

impl Actor {
    pub fn user() -> Self {
        Self {
            kind: ActorKind::User,
            id: None,
        }
    }
}

impl ActorKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Agent => "agent",
            Self::System => "system",
            Self::RemoteAgent => "remote_agent",
        }
    }
}

pub struct TimelineEvent<'a> {
    /// `<subject>.<what happened>`, such as `project.created`.
    pub event_type: &'a str,
    pub project_id: Option<&'a str>,
    pub session_id: Option<&'a str>,
    pub process_id: Option<&'a str>,
    pub actor: &'a Actor,
    pub metadata: Value,
}

impl TimelineEvent<'_> {
    /// Records the event and indexes it for search, in the caller's
    /// transaction when there is one. Returns its ID.
    pub async fn append(self) -> laravel::Result<String> {
        let id = format!("event_{}", laravel::str::uuid());
        db::connection(APP)?
            .query(
                "insert into timeline_events
                 (id, event_type, project_id, session_id, process_id, actor_type, actor_id, metadata, created_at)
                 values (?, ?, ?, ?, ?, ?, ?, ?, ?)",
            )
            .bind(&id)
            .bind(self.event_type)
            .bind(self.project_id)
            .bind(self.session_id)
            .bind(self.process_id)
            .bind(self.actor.kind.as_str())
            .bind(self.actor.id.as_deref())
            .bind(self.metadata.to_string())
            .bind(crate::time::now_iso())
            .statement()
            .await?;
        crate::search::index_timeline_event(&id).await?;
        Ok(id)
    }
}
