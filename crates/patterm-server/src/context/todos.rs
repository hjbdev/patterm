//! Todos: work items with blockers, assignees and an expiring lease for
//! whoever is working on one. Assignments and leases are independent: an
//! assignee need not hold the lease.

use std::collections::HashMap;

use patterm_protocol::context::{
    LeaseGrant, Page, Todo, TodoBlocker, TodoLease, TodoPriority, TodoStatus,
};
use serde::Serialize;
use serde_json::json;
use sqlx::SqliteConnection;
use uuid::Uuid;

use super::{
    ContextActor, Deleted, Paging, Table, check_revision, check_revision_write, not_found, now_ms,
    require_in, text_enum,
};
use crate::database::Database;
use crate::error::{AppError, AppResult};
use crate::time::{iso, now_iso};

/// Whether a lease's holder is live: its session's agent still runs. The
/// owner's and the assistant's leases have no session and last until they
/// expire.
macro_rules! live_holder {
    () => {
        "(holder_session_id is null or exists (
           select 1 from sessions s join processes p on p.id = s.process_id
           where s.id = holder_session_id and s.exited_at is null and p.status = 'running'))"
    };
}

/// The todos a list matches. ?1 is the project; ?2 to ?6 are the filters,
/// null when unset.
macro_rules! matching {
    () => {
        "from todos t where t.project_id = ?1
           and (?2 is null or t.status = ?2)
           and (?3 is null or t.priority = ?3)
           and (?4 is null or exists (select 1 from todo_assignments a
                where a.todo_id = t.id and a.assignee_id = ?4))
           and (?5 is null or instr(lower(t.title), lower(?5)) > 0
                or instr(lower(t.notes), lower(?5)) > 0)
           and (?6 is null or ?6 = exists (select 1 from todo_dependencies d
                join todos b on b.id = d.blocker_id
                where d.todo_id = t.id and b.status != 'completed'))"
    };
}

#[derive(sqlx::FromRow)]
struct Row {
    id: String,
    project_id: String,
    title: String,
    notes: Option<String>,
    status: String,
    priority: String,
    revision: i64,
    created_at: String,
    updated_at: String,
    completed_at: Option<String>,
    created_by_actor: Option<String>,
}

#[derive(Default)]
pub struct ListFilter {
    pub status: Option<TodoStatus>,
    pub priority: Option<TodoPriority>,
    pub assignee_id: Option<String>,
    pub blocked: Option<bool>,
    pub query: Option<String>,
}

pub struct NewTodo {
    pub title: String,
    pub notes: String,
    pub status: TodoStatus,
    pub priority: TodoPriority,
    pub assignee_id: Option<String>,
}

pub struct TodoChanges {
    pub revision: i64,
    pub title: Option<String>,
    pub notes: Option<String>,
    pub status: Option<TodoStatus>,
    pub priority: Option<TodoPriority>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LeaseOperation {
    Acquire,
    Renew,
    Release,
    Revoke,
}

/// A lease operation's result: the grant for acquire and renew.
#[derive(Debug, Serialize)]
#[serde(untagged)]
pub enum LeaseResult {
    Granted(LeaseGrant),
    Released { released: bool },
}

/// One todo, with its notes.
pub async fn get(db: &Database, actor: &ContextActor, id: &str) -> AppResult<Todo> {
    let mut conn = db.read().acquire().await?;
    get_in(&mut conn, actor, id).await
}

async fn get_in(conn: &mut SqliteConnection, actor: &ContextActor, id: &str) -> AppResult<Todo> {
    let row = sqlx::query_as::<_, Row>("select * from todos where id = ? and project_id = ?")
        .bind(id)
        .bind(&actor.project_id)
        .fetch_optional(&mut *conn)
        .await?
        .ok_or_else(|| not_found(Table::Todos))?;
    decorate(conn, vec![row])
        .await?
        .into_iter()
        .next()
        .ok_or_else(|| not_found(Table::Todos))
}

/// Highest priority first, then the most recently changed. Notes are left
/// out.
pub async fn list(
    db: &Database,
    actor: &ContextActor,
    filter: &ListFilter,
    page: Paging,
) -> AppResult<Page<Todo>> {
    let status = filter.status.map(|status| text(&status));
    let priority = filter.priority.map(|priority| text(&priority));
    let total: i64 = sqlx::query_scalar(concat!("select count(*) ", matching!()))
        .bind(&actor.project_id)
        .bind(&status)
        .bind(&priority)
        .bind(&filter.assignee_id)
        .bind(&filter.query)
        .bind(filter.blocked)
        .fetch_one(db.read())
        .await?;
    let rows = sqlx::query_as::<_, Row>(concat!(
        "select t.id, t.project_id, t.title, null as notes, t.status, t.priority, t.revision,
           t.created_at, t.updated_at, t.completed_at, null as created_by_actor ",
        matching!(),
        " order by case t.priority when 'high' then 0 when 'medium' then 1 else 2 end,
           t.updated_at desc, t.id
         limit ?7 offset ?8"
    ))
    .bind(&actor.project_id)
    .bind(&status)
    .bind(&priority)
    .bind(&filter.assignee_id)
    .bind(&filter.query)
    .bind(filter.blocked)
    .bind(page.limit)
    .bind(page.offset)
    .fetch_all(db.read())
    .await?;
    let mut conn = db.read().acquire().await?;
    Ok(Page {
        items: decorate(&mut conn, rows).await?,
        total,
    })
}

/// Creates a todo, assigned in the same transaction when asked.
pub async fn create(
    tx: &mut SqliteConnection,
    actor: &ContextActor,
    todo: NewTodo,
) -> AppResult<Todo> {
    let id = format!("todo_{}", Uuid::new_v4());
    let now = now_iso();
    let completed_at = (todo.status == TodoStatus::Completed).then_some(&now);
    let status = text(&todo.status);
    let priority = text(&todo.priority);
    sqlx::query(
        "insert into todos (id, project_id, title, notes, status, priority, created_at,
           updated_at, completed_at, created_by_actor)
         values (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&id)
    .bind(&actor.project_id)
    .bind(&todo.title)
    .bind(&todo.notes)
    .bind(&status)
    .bind(&priority)
    .bind(&now)
    .bind(&now)
    .bind(completed_at)
    .bind(&actor.actor_id)
    .execute(&mut *tx)
    .await?;
    actor
        .event_in(tx, "todo.created", json!({ "todo_id": id }))
        .await?;
    match todo.assignee_id {
        Some(assignee) => assign(tx, actor, &id, &assignee, false).await,
        None => get_in(tx, actor, &id).await,
    }
}

/// Edits a todo read at `changes.revision`. Completing it ends its lease;
/// reopening it clears when it was completed.
pub async fn update(
    tx: &mut SqliteConnection,
    actor: &ContextActor,
    id: &str,
    changes: TodoChanges,
) -> AppResult<Todo> {
    let row = get_in(tx, actor, id).await?;
    check_revision(row.revision, changes.revision)?;
    let now = now_iso();
    let status = changes.status.unwrap_or(row.status);
    let completed = status == TodoStatus::Completed;
    let title = changes.title.unwrap_or(row.title);
    let notes = changes.notes.or(row.notes).unwrap_or_default();
    let priority = text(&changes.priority.unwrap_or(row.priority));
    let status_text = text(&status);
    let completed_at = completed.then(|| row.completed_at.unwrap_or_else(|| now.clone()));
    let updated = sqlx::query(
        "update todos set title = ?, notes = ?, status = ?,
           priority = ?, completed_at = ?,
           revision = revision + 1, updated_at = ?
         where id = ? and project_id = ? and revision = ?",
    )
    .bind(&title)
    .bind(&notes)
    .bind(&status_text)
    .bind(&priority)
    .bind(&completed_at)
    .bind(&now)
    .bind(id)
    .bind(&actor.project_id)
    .bind(changes.revision)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    check_revision_write(
        tx,
        Table::Todos,
        id,
        actor,
        updated,
        Some(changes.revision),
    )
    .await?;
    if completed {
        sqlx::query("delete from todo_leases where todo_id = ?")
            .bind(id)
            .execute(&mut *tx)
            .await?;
    }
    actor
        .event_in(tx, "todo.updated", json!({ "todo_id": id, "status": status }))
        .await?;
    get_in(tx, actor, id).await
}

/// Deletes a todo read at `revision`, unless another todo waits on it.
pub async fn delete(
    tx: &mut SqliteConnection,
    actor: &ContextActor,
    id: &str,
    revision: i64,
) -> AppResult<Deleted> {
    check_revision(get_in(tx, actor, id).await?.revision, revision)?;
    let blocking: Option<i64> =
        sqlx::query_scalar("select 1 from todo_dependencies where blocker_id = ? limit 1")
            .bind(id)
            .fetch_optional(&mut *tx)
            .await?;
    if blocking.is_some() {
        return Err(AppError::refused(
            "Remove dependencies on this todo before deleting it",
        ));
    }
    let deleted = sqlx::query("delete from todos where id = ? and project_id = ? and revision = ?")
        .bind(id)
        .bind(&actor.project_id)
        .bind(revision)
        .execute(&mut *tx)
        .await?
        .rows_affected();
    check_revision_write(tx, Table::Todos, id, actor, deleted, Some(revision)).await?;
    actor
        .event_in(tx, "todo.deleted", json!({ "todo_id": id }))
        .await?;
    Ok(Deleted { deleted: true })
}

/// Assigns a todo to `user` or a session in the project, or unassigns it.
/// Either is idempotent.
pub async fn assign(
    tx: &mut SqliteConnection,
    actor: &ContextActor,
    id: &str,
    assignee: &str,
    remove: bool,
) -> AppResult<Todo> {
    require_in(tx, Table::Todos, id, actor).await?;
    if assignee != "user" {
        require_in(tx, Table::Sessions, assignee, actor).await?;
    }
    let session_id = (assignee != "user").then_some(assignee);
    let changed = if remove {
        sqlx::query("delete from todo_assignments where todo_id = ? and assignee_id = ?")
            .bind(id)
            .bind(assignee)
            .execute(&mut *tx)
            .await?
            .rows_affected()
    } else {
        sqlx::query(
            "insert or ignore into todo_assignments (todo_id, assignee_id, session_id)
             values (?, ?, ?)",
        )
        .bind(id)
        .bind(assignee)
        .bind(session_id)
        .execute(&mut *tx)
        .await?
        .rows_affected()
    };
    if changed > 0 {
        touch_in(tx, id).await?;
        let event = if remove {
            "todo.unassigned"
        } else {
            "todo.assigned"
        };
        actor
            .event_in(tx, event, json!({ "todo_id": id, "assignee_id": assignee }))
            .await?;
    }
    get_in(tx, actor, id).await
}

/// Records that `blocker` blocks a todo, or that it no longer does.
/// Refuses a cycle.
pub async fn dependency(
    tx: &mut SqliteConnection,
    actor: &ContextActor,
    id: &str,
    blocker: &str,
    remove: bool,
) -> AppResult<Todo> {
    require_in(tx, Table::Todos, id, actor).await?;
    require_in(tx, Table::Todos, blocker, actor).await?;
    if id == blocker {
        return Err(AppError::refused("A todo cannot block itself"));
    }
    if !remove {
        let cycle: Option<i64> = sqlx::query_scalar(
            "with recursive ancestors(id) as (
               select ? union
               select d.blocker_id from todo_dependencies d join ancestors a on d.todo_id = a.id)
             select 1 from ancestors where id = ?",
        )
        .bind(blocker)
        .bind(id)
        .fetch_optional(&mut *tx)
        .await?;
        if cycle.is_some() {
            return Err(AppError::refused("Dependency would create a cycle"));
        }
    }
    let changed = if remove {
        sqlx::query("delete from todo_dependencies where todo_id = ? and blocker_id = ?")
            .bind(id)
            .bind(blocker)
            .execute(&mut *tx)
            .await?
            .rows_affected()
    } else {
        sqlx::query(
            "insert or ignore into todo_dependencies (todo_id, blocker_id)
             values (?, ?)",
        )
        .bind(id)
        .bind(blocker)
        .execute(&mut *tx)
        .await?
        .rows_affected()
    };
    if changed > 0 {
        touch_in(tx, id).await?;
        actor
            .event_in(
                tx,
                "todo.dependency_changed",
                json!({ "todo_id": id, "blocker_id": blocker, "removed": remove }),
            )
            .await?;
    }
    get_in(tx, actor, id).await
}

/// Acquires, renews, releases or (the owner only) revokes a todo's lease.
/// Only the holder of a live token renews or releases it.
pub async fn lease(
    tx: &mut SqliteConnection,
    actor: &ContextActor,
    id: &str,
    operation: LeaseOperation,
    ttl_seconds: i64,
    token: Option<&str>,
) -> AppResult<LeaseResult> {
    let todo = get_in(tx, actor, id).await?;
    if operation == LeaseOperation::Revoke && !actor.is_user() {
        return Err(AppError::refused("Only the owner can revoke another holder’s lease"));
    }
    let now = now_ms();
    let expires_at = now + ttl_seconds * 1000;
    let grant = |token: String| {
        LeaseResult::Granted(LeaseGrant {
            token,
            holder_actor: actor.actor_id.clone(),
            holder_session_id: actor.session_id.clone(),
            expires_at,
        })
    };
    let changed = match operation {
        LeaseOperation::Acquire => {
            if todo.status == TodoStatus::Completed {
                return Err(AppError::refused(
                    "Reopen a completed todo before acquiring its lease",
                ));
            }
            // Expired leases go, and so do dead holders' before their
            // leases expire.
            sqlx::query(concat!(
                "delete from todo_leases where todo_id = ? and (expires_at <= ? or not ",
                live_holder!(),
                ")"
            ))
            .bind(id)
            .bind(now)
            .execute(&mut *tx)
            .await?;
            let token = Uuid::new_v4().to_string();
            let inserted = sqlx::query(
                "insert or ignore into todo_leases
                   (todo_id, holder_actor, holder_session_id, token, expires_at)
                 values (?, ?, ?, ?, ?)",
            )
            .bind(id)
            .bind(&actor.actor_id)
            .bind(&actor.session_id)
            .bind(&token)
            .bind(expires_at)
            .execute(&mut *tx)
            .await?
            .rows_affected();
            if inserted == 0 {
                #[derive(sqlx::FromRow)]
                struct Holder {
                    holder_actor: String,
                    expires_at: i64,
                }
                let holder = sqlx::query_as::<_, Holder>(
                    "select holder_actor, expires_at from todo_leases where todo_id = ?",
                )
                .bind(id)
                .fetch_optional(&mut *tx)
                .await?
                .ok_or_else(|| AppError::refused("Lease conflict"))?;
                let until = jiff::Timestamp::from_millisecond(holder.expires_at)
                    .map(iso)
                    .unwrap_or_default();
                return Err(AppError::refused(format!(
                    "Lease conflict: held by {} until {until}",
                    holder.holder_actor
                )));
            }
            actor
                .event_in(
                    tx,
                    "todo.lease_acquired",
                    json!({ "todo_id": id, "expires_at": expires_at }),
                )
                .await?;
            return Ok(grant(token));
        }
        LeaseOperation::Revoke => sqlx::query("delete from todo_leases where todo_id = ?")
            .bind(id)
            .execute(&mut *tx)
            .await?
            .rows_affected(),
        LeaseOperation::Renew => sqlx::query(
            "update todo_leases set expires_at = ?
             where todo_id = ? and holder_actor = ? and token = ? and expires_at > ?",
        )
        .bind(expires_at)
        .bind(id)
        .bind(&actor.actor_id)
        .bind(token)
        .bind(now)
        .execute(&mut *tx)
        .await?
        .rows_affected(),
        LeaseOperation::Release => sqlx::query(
            "delete from todo_leases
             where todo_id = ? and holder_actor = ? and token = ? and expires_at > ?",
        )
        .bind(id)
        .bind(&actor.actor_id)
        .bind(token)
        .bind(now)
        .execute(&mut *tx)
        .await?
        .rows_affected(),
    };
    if changed == 0 && operation != LeaseOperation::Revoke {
        return Err(AppError::refused(
            "Lease is expired, replaced, or owned by another actor",
        ));
    }
    if changed > 0 {
        let event = match operation {
            LeaseOperation::Renew => "todo.lease_renewed",
            LeaseOperation::Release => "todo.lease_released",
            _ => "todo.lease_revoked",
        };
        actor
            .event_in(tx, event, json!({ "todo_id": id }))
            .await?;
    }
    Ok(match operation {
        LeaseOperation::Renew => grant(token.unwrap_or_default().to_owned()),
        _ => LeaseResult::Released { released: true },
    })
}

/// A todo's revision moves when its assignments or blockers change.
/// Drops the leases a process's sessions hold, once it stops or closes.
pub async fn release_process_leases(db: &Database, process_id: &str) -> AppResult<()> {
    sqlx::query(
        "delete from todo_leases where holder_session_id in
           (select s.id from sessions s left join processes p on p.id = s.process_id
            where s.process_id = ? or p.pty_process_id = ?)",
    )
    .bind(process_id)
    .bind(process_id)
    .execute(db.write())
    .await?;
    Ok(())
}

/// Drops expired leases and those whose holder's session or process has
/// ended, as at start-up after processes are reconciled.
pub async fn reconcile_leases(db: &Database) -> AppResult<()> {
    let now = super::now_ms();
    sqlx::query(
        "delete from todo_leases where expires_at <= ? or holder_session_id in
           (select s.id from sessions s left join processes p on p.id = s.process_id
            where s.exited_at is not null or p.id is null or p.status != 'running')",
    )
    .bind(now)
    .execute(db.write())
    .await?;
    Ok(())
}

async fn touch_in(tx: &mut SqliteConnection, id: &str) -> AppResult<()> {
    let updated_at = now_iso();
    sqlx::query("update todos set revision = revision + 1, updated_at = ? where id = ?")
        .bind(&updated_at)
        .bind(id)
        .execute(&mut *tx)
        .await?;
    Ok(())
}

/// A unit enum as the text it's stored as.
fn text<T: Serialize>(value: &T) -> String {
    match serde_json::to_value(value) {
        Ok(serde_json::Value::String(text)) => text,
        _ => String::new(),
    }
}

/// Adds each todo's assignees, blockers and live lease.
async fn decorate(conn: &mut SqliteConnection, rows: Vec<Row>) -> AppResult<Vec<Todo>> {
    let mut assignments: HashMap<String, Vec<String>> = HashMap::new();
    let mut blockers: HashMap<String, Vec<TodoBlocker>> = HashMap::new();
    let mut leases: HashMap<String, TodoLease> = HashMap::new();
    if !rows.is_empty() {
        let ids = serde_json::to_string(&rows.iter().map(|row| &row.id).collect::<Vec<_>>())?;
        #[derive(sqlx::FromRow)]
        struct Assignment {
            todo_id: String,
            assignee_id: String,
        }
        for row in sqlx::query_as::<_, Assignment>(
            "select todo_id, assignee_id from todo_assignments
             where todo_id in (select value from json_each(?)) order by assignee_id",
        )
        .bind(&ids)
        .fetch_all(&mut *conn)
        .await?
        {
            assignments
                .entry(row.todo_id)
                .or_default()
                .push(row.assignee_id);
        }
        #[derive(sqlx::FromRow)]
        struct Blocker {
            todo_id: String,
            id: String,
            title: String,
            status: String,
        }
        for row in sqlx::query_as::<_, Blocker>(
            "select d.todo_id, t.id, t.title, t.status from todo_dependencies d
             join todos t on t.id = d.blocker_id
             where d.todo_id in (select value from json_each(?)) order by t.title",
        )
        .bind(&ids)
        .fetch_all(&mut *conn)
        .await?
        {
            blockers.entry(row.todo_id).or_default().push(TodoBlocker {
                id: row.id,
                title: row.title,
                status: text_enum(&row.status)?,
            });
        }
        #[derive(sqlx::FromRow)]
        struct Lease {
            todo_id: String,
            holder_actor: String,
            holder_session_id: Option<String>,
            expires_at: i64,
        }
        for row in sqlx::query_as::<_, Lease>(concat!(
            "select todo_id, holder_actor, holder_session_id, expires_at from todo_leases
             where todo_id in (select value from json_each(?)) and expires_at > ? and ",
            live_holder!()
        ))
        .bind(&ids)
        .bind(now_ms())
        .fetch_all(&mut *conn)
        .await?
        {
            leases.insert(
                row.todo_id,
                TodoLease {
                    holder_actor: row.holder_actor,
                    holder_session_id: row.holder_session_id,
                    expires_at: row.expires_at,
                },
            );
        }
    }
    rows.into_iter()
        .map(|row| {
            let blockers = blockers.remove(&row.id).unwrap_or_default();
            Ok(Todo {
                assignments: assignments.remove(&row.id).unwrap_or_default(),
                blocked: blockers
                    .iter()
                    .any(|blocker| blocker.status != TodoStatus::Completed),
                blockers,
                lease: leases.remove(&row.id),
                status: text_enum(&row.status)?,
                priority: text_enum(&row.priority)?,
                id: row.id,
                project_id: row.project_id,
                title: row.title,
                notes: row.notes,
                revision: row.revision,
                created_at: row.created_at,
                updated_at: row.updated_at,
                completed_at: row.completed_at,
                created_by_actor: row.created_by_actor,
            })
        })
        .collect()
}
