//! Todos: work items with blockers, assignees and an expiring lease for
//! whoever is working on one. Assignments and leases are independent: an
//! assignee need not hold the lease.

use std::collections::HashMap;

use laravel::db;
use patterm_protocol::context::{
    LeaseGrant, Page, Todo, TodoBlocker, TodoLease, TodoPriority, TodoStatus,
};
use serde::Serialize;
use serde_json::json;

use super::{
    ContextActor, Deleted, Paging, Table, check_revision, not_found, now_ms, require, text_enum,
};
use crate::database::APP;
use crate::mcp::refused;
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

#[derive(db::FromRow)]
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
pub async fn get(actor: &ContextActor, id: &str) -> laravel::Result<Todo> {
    let row = db::connection(APP)?
        .query("select * from todos where id = ? and project_id = ?")
        .bind(id)
        .bind(&actor.project_id)
        .select_one_as::<Row>()
        .await?
        .ok_or_else(|| not_found(Table::Todos))?;
    Ok(decorate(vec![row]).await?.remove(0))
}

/// Highest priority first, then the most recently changed. Notes are left
/// out.
pub async fn list(
    actor: &ContextActor,
    filter: &ListFilter,
    page: Paging,
) -> laravel::Result<Page<Todo>> {
    let status = filter.status.map(|status| text(&status));
    let priority = filter.priority.map(|priority| text(&priority));
    let total: i64 = db::connection(APP)?
        .query(concat!("select count(*) ", matching!()))
        .bind(&actor.project_id)
        .bind(&status)
        .bind(&priority)
        .bind(&filter.assignee_id)
        .bind(&filter.query)
        .bind(filter.blocked)
        .scalar()
        .await?
        .unwrap_or(0);
    let rows = db::connection(APP)?
        .query(concat!(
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
        .select_as::<Row>()
        .await?;
    Ok(Page {
        items: decorate(rows).await?,
        total,
    })
}

/// Creates a todo, assigned in the same transaction when asked.
pub async fn create(actor: &ContextActor, todo: NewTodo) -> laravel::Result<Todo> {
    let id = format!("todo_{}", laravel::str::uuid());
    let now = now_iso();
    db::connection(APP)?
        .query(
            "insert into todos (id, project_id, title, notes, status, priority, created_at,
               updated_at, completed_at, created_by_actor)
             values (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&id)
        .bind(&actor.project_id)
        .bind(&todo.title)
        .bind(&todo.notes)
        .bind(text(&todo.status))
        .bind(text(&todo.priority))
        .bind(&now)
        .bind(&now)
        .bind((todo.status == TodoStatus::Completed).then_some(&now))
        .bind(&actor.actor_id)
        .statement()
        .await?;
    actor
        .event("todo.created", json!({ "todo_id": id }))
        .await?;
    match todo.assignee_id {
        Some(assignee) => assign(actor, &id, &assignee, false).await,
        None => get(actor, &id).await,
    }
}

/// Edits a todo read at `changes.revision`. Completing it ends its lease;
/// reopening it clears when it was completed.
pub async fn update(actor: &ContextActor, id: &str, changes: TodoChanges) -> laravel::Result<Todo> {
    let row = get(actor, id).await?;
    check_revision(row.revision, changes.revision)?;
    let now = now_iso();
    let status = changes.status.unwrap_or(row.status);
    let completed = status == TodoStatus::Completed;
    db::connection(APP)?
        .query(
            "update todos set title = ?, notes = ?, status = ?, priority = ?, completed_at = ?,
               revision = revision + 1, updated_at = ?
             where id = ?",
        )
        .bind(changes.title.unwrap_or(row.title))
        .bind(changes.notes.or(row.notes).unwrap_or_default())
        .bind(text(&status))
        .bind(text(&changes.priority.unwrap_or(row.priority)))
        .bind(completed.then(|| row.completed_at.unwrap_or_else(|| now.clone())))
        .bind(&now)
        .bind(id)
        .statement()
        .await?;
    if completed {
        db::connection(APP)?
            .query("delete from todo_leases where todo_id = ?")
            .bind(id)
            .statement()
            .await?;
    }
    actor
        .event("todo.updated", json!({ "todo_id": id, "status": status }))
        .await?;
    get(actor, id).await
}

/// Deletes a todo read at `revision`, unless another todo waits on it.
pub async fn delete(actor: &ContextActor, id: &str, revision: i64) -> laravel::Result<Deleted> {
    check_revision(get(actor, id).await?.revision, revision)?;
    let blocking: Option<i64> = db::connection(APP)?
        .query("select 1 from todo_dependencies where blocker_id = ? limit 1")
        .bind(id)
        .scalar()
        .await?;
    if blocking.is_some() {
        return Err(refused(
            "Remove dependencies on this todo before deleting it",
        ));
    }
    db::connection(APP)?
        .query("delete from todos where id = ?")
        .bind(id)
        .statement()
        .await?;
    actor
        .event("todo.deleted", json!({ "todo_id": id }))
        .await?;
    Ok(Deleted { deleted: true })
}

/// Assigns a todo to `user` or a session in the project, or unassigns it.
/// Either is idempotent.
pub async fn assign(
    actor: &ContextActor,
    id: &str,
    assignee: &str,
    remove: bool,
) -> laravel::Result<Todo> {
    require(Table::Todos, id, actor).await?;
    if assignee != "user" {
        require(Table::Sessions, assignee, actor).await?;
    }
    let changed = if remove {
        db::connection(APP)?
            .query("delete from todo_assignments where todo_id = ? and assignee_id = ?")
            .bind(id)
            .bind(assignee)
            .update()
            .await?
    } else {
        db::connection(APP)?
            .query(
                "insert or ignore into todo_assignments (todo_id, assignee_id, session_id)
                 values (?, ?, ?)",
            )
            .bind(id)
            .bind(assignee)
            .bind((assignee != "user").then_some(assignee))
            .update()
            .await?
    };
    if changed > 0 {
        touch(id).await?;
        let event = if remove {
            "todo.unassigned"
        } else {
            "todo.assigned"
        };
        actor
            .event(event, json!({ "todo_id": id, "assignee_id": assignee }))
            .await?;
    }
    get(actor, id).await
}

/// Records that `blocker` blocks a todo, or that it no longer does.
/// Refuses a cycle.
pub async fn dependency(
    actor: &ContextActor,
    id: &str,
    blocker: &str,
    remove: bool,
) -> laravel::Result<Todo> {
    require(Table::Todos, id, actor).await?;
    require(Table::Todos, blocker, actor).await?;
    if id == blocker {
        return Err(refused("A todo cannot block itself"));
    }
    if !remove {
        let cycle: Option<i64> = db::connection(APP)?
            .query(
                "with recursive ancestors(id) as (
                   select ? union
                   select d.blocker_id from todo_dependencies d join ancestors a on d.todo_id = a.id)
                 select 1 from ancestors where id = ?",
            )
            .bind(blocker)
            .bind(id)
            .scalar()
            .await?;
        if cycle.is_some() {
            return Err(refused("Dependency would create a cycle"));
        }
    }
    let changed = if remove {
        db::connection(APP)?
            .query("delete from todo_dependencies where todo_id = ? and blocker_id = ?")
            .bind(id)
            .bind(blocker)
            .update()
            .await?
    } else {
        db::connection(APP)?
            .query("insert or ignore into todo_dependencies (todo_id, blocker_id) values (?, ?)")
            .bind(id)
            .bind(blocker)
            .update()
            .await?
    };
    if changed > 0 {
        touch(id).await?;
        actor
            .event(
                "todo.dependency_changed",
                json!({ "todo_id": id, "blocker_id": blocker, "removed": remove }),
            )
            .await?;
    }
    get(actor, id).await
}

/// Acquires, renews, releases or (the owner only) revokes a todo's lease.
/// Only the holder of a live token renews or releases it.
pub async fn lease(
    actor: &ContextActor,
    id: &str,
    operation: LeaseOperation,
    ttl_seconds: i64,
    token: Option<&str>,
) -> laravel::Result<LeaseResult> {
    let todo = get(actor, id).await?;
    if operation == LeaseOperation::Revoke && !actor.is_user() {
        return Err(refused("Only the owner can revoke another holder’s lease"));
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
                return Err(refused(
                    "Reopen a completed todo before acquiring its lease",
                ));
            }
            // Expired leases go, and so do dead holders' before their
            // leases expire.
            db::connection(APP)?
                .query(concat!(
                    "delete from todo_leases where todo_id = ? and (expires_at <= ? or not ",
                    live_holder!(),
                    ")"
                ))
                .bind(id)
                .bind(now)
                .statement()
                .await?;
            let token = laravel::str::uuid().to_string();
            let inserted = db::connection(APP)?
                .query(
                    "insert or ignore into todo_leases
                       (todo_id, holder_actor, holder_session_id, token, expires_at)
                     values (?, ?, ?, ?, ?)",
                )
                .bind(id)
                .bind(&actor.actor_id)
                .bind(&actor.session_id)
                .bind(&token)
                .bind(expires_at)
                .update()
                .await?;
            if inserted == 0 {
                #[derive(db::FromRow)]
                struct Holder {
                    holder_actor: String,
                    expires_at: i64,
                }
                let holder = db::connection(APP)?
                    .query("select holder_actor, expires_at from todo_leases where todo_id = ?")
                    .bind(id)
                    .select_one_as::<Holder>()
                    .await?
                    .ok_or_else(|| refused("Lease conflict"))?;
                let until = laravel::time::Timestamp::from_millisecond(holder.expires_at)
                    .map(iso)
                    .unwrap_or_default();
                return Err(refused(format!(
                    "Lease conflict: held by {} until {until}",
                    holder.holder_actor
                )));
            }
            actor
                .event(
                    "todo.lease_acquired",
                    json!({ "todo_id": id, "expires_at": expires_at }),
                )
                .await?;
            return Ok(grant(token));
        }
        LeaseOperation::Revoke => {
            db::connection(APP)?
                .query("delete from todo_leases where todo_id = ?")
                .bind(id)
                .update()
                .await?
        }
        LeaseOperation::Renew => {
            db::connection(APP)?
                .query(
                    "update todo_leases set expires_at = ?
                     where todo_id = ? and holder_actor = ? and token = ? and expires_at > ?",
                )
                .bind(expires_at)
                .bind(id)
                .bind(&actor.actor_id)
                .bind(token)
                .bind(now)
                .update()
                .await?
        }
        LeaseOperation::Release => {
            db::connection(APP)?
                .query(
                    "delete from todo_leases
                     where todo_id = ? and holder_actor = ? and token = ? and expires_at > ?",
                )
                .bind(id)
                .bind(&actor.actor_id)
                .bind(token)
                .bind(now)
                .update()
                .await?
        }
    };
    if changed == 0 && operation != LeaseOperation::Revoke {
        return Err(refused(
            "Lease is expired, replaced, or owned by another actor",
        ));
    }
    if changed > 0 {
        let event = match operation {
            LeaseOperation::Renew => "todo.lease_renewed",
            LeaseOperation::Release => "todo.lease_released",
            _ => "todo.lease_revoked",
        };
        actor.event(event, json!({ "todo_id": id })).await?;
    }
    Ok(match operation {
        LeaseOperation::Renew => grant(token.unwrap_or_default().to_owned()),
        _ => LeaseResult::Released { released: true },
    })
}

/// A todo's revision moves when its assignments or blockers change.
/// Drops the leases a process's sessions hold, once it stops or closes.
pub async fn release_process_leases(process_id: &str) -> laravel::Result<()> {
    db::connection(APP)?
        .query(
            "delete from todo_leases where holder_session_id in
               (select s.id from sessions s left join processes p on p.id = s.process_id
                where s.process_id = ?1 or p.pty_process_id = ?1)",
        )
        .bind(process_id)
        .statement()
        .await?;
    Ok(())
}

/// Drops expired leases and those whose holder's session or process has
/// ended, as at start-up after processes are reconciled.
pub async fn reconcile_leases() -> laravel::Result<()> {
    db::connection(APP)?
        .query(
            "delete from todo_leases where expires_at <= ? or holder_session_id in
               (select s.id from sessions s left join processes p on p.id = s.process_id
                where s.exited_at is not null or p.id is null or p.status != 'running')",
        )
        .bind(super::now_ms())
        .statement()
        .await?;
    Ok(())
}

async fn touch(id: &str) -> laravel::Result<()> {
    db::connection(APP)?
        .query("update todos set revision = revision + 1, updated_at = ? where id = ?")
        .bind(now_iso())
        .bind(id)
        .statement()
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
async fn decorate(rows: Vec<Row>) -> laravel::Result<Vec<Todo>> {
    let mut assignments: HashMap<String, Vec<String>> = HashMap::new();
    let mut blockers: HashMap<String, Vec<TodoBlocker>> = HashMap::new();
    let mut leases: HashMap<String, TodoLease> = HashMap::new();
    if !rows.is_empty() {
        let ids = serde_json::to_string(&rows.iter().map(|row| &row.id).collect::<Vec<_>>())?;
        #[derive(db::FromRow)]
        struct Assignment {
            todo_id: String,
            assignee_id: String,
        }
        for row in db::connection(APP)?
            .query(
                "select todo_id, assignee_id from todo_assignments
                 where todo_id in (select value from json_each(?)) order by assignee_id",
            )
            .bind(&ids)
            .select_as::<Assignment>()
            .await?
        {
            assignments
                .entry(row.todo_id)
                .or_default()
                .push(row.assignee_id);
        }
        #[derive(db::FromRow)]
        struct Blocker {
            todo_id: String,
            id: String,
            title: String,
            status: String,
        }
        for row in db::connection(APP)?
            .query(
                "select d.todo_id, t.id, t.title, t.status from todo_dependencies d
                 join todos t on t.id = d.blocker_id
                 where d.todo_id in (select value from json_each(?)) order by t.title",
            )
            .bind(&ids)
            .select_as::<Blocker>()
            .await?
        {
            blockers.entry(row.todo_id).or_default().push(TodoBlocker {
                id: row.id,
                title: row.title,
                status: text_enum(&row.status)?,
            });
        }
        #[derive(db::FromRow)]
        struct Lease {
            todo_id: String,
            holder_actor: String,
            holder_session_id: Option<String>,
            expires_at: i64,
        }
        for row in db::connection(APP)?
            .query(concat!(
                "select todo_id, holder_actor, holder_session_id, expires_at from todo_leases
                 where todo_id in (select value from json_each(?)) and expires_at > ? and ",
                live_holder!()
            ))
            .bind(&ids)
            .bind(now_ms())
            .select_as::<Lease>()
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
