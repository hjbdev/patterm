//! External references: HTTP(S) links to pull requests, issues, previews
//! and the like, attached to todos, scratchpads and sessions. A project
//! keeps one per URL, shared by everything it's attached to, so editing
//! one changes it everywhere. Patterm never fetches them.

use patterm_protocol::context::{Page, Reference};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::SqliteConnection;
use uuid::Uuid;

use super::{
    ContextActor, Paging, Table, check_revision, check_revision_write, not_found, require,
    require_in,
};
use crate::database::Database;
use crate::error::{AppError, AppResult};
use crate::time::now_iso;

// What a reference is attached to. (A doc comment would show in the tools'
// schemas.)
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum TargetType {
    Todo,
    Scratchpad,
    Session,
}

impl TargetType {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Todo => "todo",
            Self::Scratchpad => "scratchpad",
            Self::Session => "session",
        }
    }

    fn table(self) -> Table {
        match self {
            Self::Todo => Table::Todos,
            Self::Scratchpad => Table::Scratchpads,
            Self::Session => Table::Sessions,
        }
    }
}

pub struct NewReference {
    pub url: String,
    pub provider: String,
    pub resource_type: String,
    pub external_id: Option<String>,
    pub identifier: Option<String>,
    pub title: Option<String>,
}

pub struct ReferenceChanges {
    pub revision: i64,
    pub url: Option<String>,
    pub resource_type: Option<String>,
    pub title: Option<String>,
    pub identifier: Option<String>,
    pub external_id: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct Detached {
    pub detached: bool,
}

#[derive(sqlx::FromRow)]
struct Row {
    id: String,
    project_id: String,
    url: String,
    provider: String,
    resource_type: String,
    external_id: Option<String>,
    identifier: Option<String>,
    title: Option<String>,
    revision: i64,
    created_at: String,
    updated_at: String,
}

impl From<Row> for Reference {
    fn from(row: Row) -> Self {
        Self {
            id: row.id,
            project_id: row.project_id,
            url: row.url,
            provider: row.provider,
            resource_type: row.resource_type,
            external_id: row.external_id,
            identifier: row.identifier,
            title: row.title,
            revision: row.revision,
            created_at: row.created_at,
            updated_at: row.updated_at,
        }
    }
}

async fn get_in(
    conn: &mut SqliteConnection,
    actor: &ContextActor,
    id: &str,
) -> AppResult<Reference> {
    sqlx::query_as::<_, Row>("select * from external_references where id = ? and project_id = ?")
        .bind(id)
        .bind(&actor.project_id)
        .fetch_optional(&mut *conn)
        .await?
        .map(Into::into)
        .ok_or_else(|| not_found(Table::References))
}

/// A target's references, oldest first.
pub async fn list(
    db: &Database,
    actor: &ContextActor,
    target_type: TargetType,
    target_id: &str,
    page: Paging,
) -> AppResult<Page<Reference>> {
    require(db, target_type.table(), target_id, actor).await?;
    let (count, select) = match target_type {
        TargetType::Todo => (
            "select count(*) from todo_references where todo_id = ?",
            "select r.* from external_references r join todo_references a on a.reference_id = r.id
             where a.todo_id = ? order by r.created_at, r.id limit ? offset ?",
        ),
        TargetType::Scratchpad => (
            "select count(*) from scratchpad_references where scratchpad_id = ?",
            "select r.* from external_references r join scratchpad_references a on a.reference_id = r.id
             where a.scratchpad_id = ? order by r.created_at, r.id limit ? offset ?",
        ),
        TargetType::Session => (
            "select count(*) from session_references where session_id = ?",
            "select r.* from external_references r join session_references a on a.reference_id = r.id
             where a.session_id = ? order by r.created_at, r.id limit ? offset ?",
        ),
    };
    let total: i64 = sqlx::query_scalar(count)
        .bind(target_id)
        .fetch_one(db.read())
        .await?;
    let rows = sqlx::query_as::<_, Row>(select)
        .bind(target_id)
        .bind(page.limit)
        .bind(page.offset)
        .fetch_all(db.read())
        .await?;
    Ok(Page {
        items: rows.into_iter().map(Into::into).collect(),
        total,
    })
}

/// Attaches the project's reference for `reference.url` to a target,
/// recording the reference first if the project has none for it. Either
/// is idempotent; an existing reference keeps its fields.
pub async fn attach(
    tx: &mut SqliteConnection,
    actor: &ContextActor,
    target_type: TargetType,
    target_id: &str,
    reference: NewReference,
) -> AppResult<Reference> {
    require_in(tx, target_type.table(), target_id, actor).await?;
    let url = canonical(&reference.url)?;
    let now = now_iso();
    sqlx::query(
        "insert or ignore into external_references
           (id, project_id, url, provider, resource_type, external_id, identifier, title,
            created_at, updated_at)
         values (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(format!("reference_{}", Uuid::new_v4()))
    .bind(&actor.project_id)
    .bind(&url)
    .bind(&reference.provider)
    .bind(&reference.resource_type)
    .bind(&reference.external_id)
    .bind(&reference.identifier)
    .bind(&reference.title)
    .bind(&now)
    .bind(&now)
    .execute(&mut *tx)
    .await?;
    let saved: Reference =
        sqlx::query_as::<_, Row>("select * from external_references where project_id = ? and url = ?")
            .bind(&actor.project_id)
            .bind(&url)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or_else(|| not_found(Table::References))?
            .into();
    let attach = match target_type {
        TargetType::Todo => {
            "insert or ignore into todo_references (todo_id, reference_id) values (?, ?)"
        }
        TargetType::Scratchpad => {
            "insert or ignore into scratchpad_references (scratchpad_id, reference_id) values (?, ?)"
        }
        TargetType::Session => {
            "insert or ignore into session_references (session_id, reference_id) values (?, ?)"
        }
    };
    let changed = sqlx::query(attach)
        .bind(target_id)
        .bind(&saved.id)
        .execute(&mut *tx)
        .await?
        .rows_affected();
    if changed > 0 {
        actor
            .event_in(
                tx,
                "reference.attached",
                json!({ "target_type": target_type, "target_id": target_id, "reference_id": saved.id }),
            )
            .await?;
    }
    Ok(saved)
}

/// Edits a reference read at `changes.revision`, wherever it's attached.
pub async fn update(
    tx: &mut SqliteConnection,
    actor: &ContextActor,
    id: &str,
    changes: ReferenceChanges,
) -> AppResult<Reference> {
    let current = get_in(tx, actor, id).await?;
    check_revision(current.revision, changes.revision)?;
    let url = match &changes.url {
        Some(url) => canonical(url)?,
        None => current.url.clone(),
    };
    if url != current.url {
        let taken: Option<i64> = sqlx::query_scalar(
            "select 1 from external_references where project_id = ? and url = ? and id <> ?",
        )
        .bind(&actor.project_id)
        .bind(&url)
        .bind(id)
        .fetch_optional(&mut *tx)
        .await?;
        if taken.is_some() {
            return Err(AppError::refused(
                "Another reference in this project already uses that URL",
            ));
        }
    }
    let updated = sqlx::query(
        "update external_references set url = ?, resource_type = ?, title = ?, identifier = ?,
           external_id = ?, revision = revision + 1, updated_at = ?
         where id = ? and project_id = ? and revision = ?",
    )
    .bind(&url)
    .bind(changes.resource_type.unwrap_or(current.resource_type))
    .bind(changes.title.or(current.title))
    .bind(changes.identifier.or(current.identifier))
    .bind(changes.external_id.or(current.external_id))
    .bind(now_iso())
    .bind(id)
    .bind(&actor.project_id)
    .bind(changes.revision)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    check_revision_write(
        tx,
        Table::References,
        id,
        actor,
        updated,
        Some(changes.revision),
    )
    .await?;
    actor
        .event_in(tx, "reference.updated", json!({ "reference_id": id }))
        .await?;
    get_in(tx, actor, id).await
}

/// Detaches a reference from a target; the reference stays in the
/// project.
pub async fn detach(
    tx: &mut SqliteConnection,
    actor: &ContextActor,
    target_type: TargetType,
    target_id: &str,
    reference_id: &str,
) -> AppResult<Detached> {
    require_in(tx, target_type.table(), target_id, actor).await?;
    require_in(tx, Table::References, reference_id, actor).await?;
    let detach = match target_type {
        TargetType::Todo => "delete from todo_references where todo_id = ? and reference_id = ?",
        TargetType::Scratchpad => {
            "delete from scratchpad_references where scratchpad_id = ? and reference_id = ?"
        }
        TargetType::Session => {
            "delete from session_references where session_id = ? and reference_id = ?"
        }
    };
    let changed = sqlx::query(detach)
        .bind(target_id)
        .bind(reference_id)
        .execute(&mut *tx)
        .await?
        .rows_affected();
    if changed > 0 {
        actor
            .event_in(
                tx,
                "reference.detached",
                json!({
                    "target_type": target_type,
                    "target_id": target_id,
                    "reference_id": reference_id,
                }),
            )
            .await?;
    }
    Ok(Detached { detached: true })
}

/// The URL as WHATWG serialises it: lower-case host, no default port,
/// path, query and fragment kept. Only HTTP(S) without credentials.
fn canonical(value: &str) -> AppResult<String> {
    let url = url::Url::parse(value).map_err(|_| AppError::refused("url must be a valid URL"))?;
    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err(AppError::refused(
            "References require an HTTP(S) URL without credentials",
        ));
    }
    Ok(url.into())
}
