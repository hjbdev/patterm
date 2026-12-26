//! SQLite persistence for sandbox workspaces, concurrency reservation,
//! immutable session placement queries, and retrieval history.

use std::collections::HashMap;
use std::path::PathBuf;

use axum::http::StatusCode;
use patterm_protocol::harnesses::HarnessId;
use patterm_protocol::sandboxes::{
    PROVIDER_LABEL, SandboxGitCommit, SandboxGitPullRequest, SandboxPhase, SandboxProvider,
    SandboxPublishRequest, SandboxRetrievalSummary, SandboxSourceKind, SandboxState,
    SandboxWorkspace, SessionPlacement, SessionSandboxSummary,
};

use crate::agents::prompts::Resolved;
use crate::database::Database;
use crate::error::{AppError, AppResult};
use crate::time::now_iso;

#[derive(Clone, Debug, sqlx::FromRow)]
pub struct SandboxRow {
    pub id: String,
    pub project_id: String,
    pub session_id: String,
    pub process_id: String,
    pub worktree_id: Option<String>,
    pub harness: String,
    pub provider: String,
    pub sprite_name: String,
    pub sprite_id: Option<String>,
    pub sprite_created: i64,
    pub state: String,
    pub phase: String,
    pub status_message: Option<String>,
    pub error: Option<String>,
    pub source_kind: String,
    pub source_path: String,
    pub base_commit: Option<String>,
    pub remote_dir: String,
    pub host_cwd: String,
    pub remote_codex_bin: Option<String>,
    pub remote_daemon_bin: Option<String>,
    pub cleanup_verified: i64,
    pub cleanup_verified_at: Option<String>,
    pub created_at: String,
    pub ready_at: Option<String>,
    pub destroyed_at: Option<String>,
    pub updated_at: String,
    pub assigned_branch: Option<String>,
    pub imported_commit: Option<String>,
    pub imported_retrieval_id: Option<String>,
    pub imported_at: Option<String>,
    pub pushed_commit: Option<String>,
    pub pushed_retrieval_id: Option<String>,
    pub pushed_at: Option<String>,
    pub pr_provider: Option<String>,
    pub pr_url: Option<String>,
    pub pr_number: Option<String>,
    pub pr_title: Option<String>,
    pub pr_base_branch: Option<String>,
    pub pr_head_branch: Option<String>,
    pub pr_commit_sha: Option<String>,
    pub pr_draft: i64,
    pub pr_opened_at: Option<String>,
    pub pr_reference_id: Option<String>,
    pub failed_prompts_json: String,
    pub unconfirmed_prompts_json: String,
}

#[derive(Clone, Debug, sqlx::FromRow)]
pub struct RetrievalRow {
    pub id: String,
    pub sandbox_id: String,
    pub source_kind: String,
    pub retrieved_at: String,
    pub remote_head: Option<String>,
    pub remote_branch: Option<String>,
    pub base_commit: Option<String>,
    pub changed_files_json: String,
    pub patch_path: Option<String>,
    pub patch_bytes: i64,
    pub patch_sha256: Option<String>,
    pub bundle_path: Option<String>,
    pub bundle_bytes: i64,
    pub archive_path: Option<String>,
    pub archive_bytes: i64,
    pub archive_sha256: Option<String>,
    pub clean_apply_verified: Option<i64>,
    pub commit_count: i64,
    pub commits_json: String,
    pub combined_patch_path: Option<String>,
    pub combined_patch_bytes: i64,
    pub combined_patch_sha256: Option<String>,
    pub base_is_ancestor: i64,
    pub publish_request_json: Option<String>,
    pub publish_request_dismissed: i64,
    pub publish_request_error: Option<String>,
}

/// Parameters for atomically reserving a new sandboxed agent session.
pub struct ReserveLaunch {
    pub project_id: String,
    pub worktree_id: Option<String>,
    pub harness: HarnessId,
    pub model: Option<String>,
    pub reasoning: Option<String>,
    pub service_tier: Option<String>,
    pub name: String,
    pub display_name: Option<String>,
    pub source_kind: SandboxSourceKind,
    pub source_path: String,
    pub base_commit: Option<String>,
    pub remote_dir: String,
    pub sandboxes_dir: PathBuf,
    pub max_concurrent: u32,
    pub initial_prompt: Option<String>,
}

pub struct ReservedLaunch {
    pub sandbox_id: String,
    pub session_id: String,
    pub process_id: String,
    pub sprite_name: String,
    pub mcp_identity: String,
    pub host_cwd: PathBuf,
    pub assigned_branch: Option<String>,
}

/// Active sandboxes counting against the concurrency cap.
pub async fn active_count(db: &Database) -> AppResult<u32> {
    let count: i64 = sqlx::query_scalar(
        "select count(*) from sandboxes
         where state in ('provisioning', 'ready', 'cancelling', 'destroying')",
    )
    .fetch_one(db.read())
    .await?;
    Ok(u32::try_from(count).unwrap_or(u32::MAX))
}

/// Sandboxes that still exist or whose remote cleanup has not been verified.
pub async fn existing_unverified_count(db: &Database) -> AppResult<u32> {
    let count: i64 = sqlx::query_scalar(
        "select count(*) from sandboxes
         where state != 'destroyed' or cleanup_verified = 0",
    )
    .fetch_one(db.read())
    .await?;
    Ok(u32::try_from(count).unwrap_or(u32::MAX))
}

/// Unverified or non-destroyed sandboxes belonging to `project_id`.
pub async fn project_existing_unverified_count(db: &Database, project_id: &str) -> AppResult<u32> {
    let count: i64 = sqlx::query_scalar(
        "select count(*) from sandboxes
         where project_id = ? and (state != 'destroyed' or cleanup_verified = 0)",
    )
    .bind(project_id)
    .fetch_one(db.read())
    .await?;
    Ok(u32::try_from(count).unwrap_or(u32::MAX))
}

/// Returns `(placement, sandbox_id)` for a session.
pub async fn session_placement(
    db: &Database,
    session_id: &str,
) -> AppResult<Option<(SessionPlacement, Option<String>)>> {
    let row: Option<(String, Option<String>)> =
        sqlx::query_as("select placement, sandbox_id from sessions where id = ?")
            .bind(session_id)
            .fetch_optional(db.read())
            .await?;
    Ok(row.map(|(placement, sandbox_id)| {
        (
            SessionPlacement::parse(&placement).unwrap_or(SessionPlacement::Local),
            sandbox_id,
        )
    }))
}

/// Returns `(placement, sandbox_id)` for the latest session of a process.
pub async fn process_placement(
    db: &Database,
    process_id: &str,
) -> AppResult<Option<(SessionPlacement, Option<String>)>> {
    let row: Option<(String, Option<String>)> = sqlx::query_as(
        "select placement, sandbox_id from sessions
         where process_id = ?
         order by exited_at is null desc, started_at desc limit 1",
    )
    .bind(process_id)
    .fetch_optional(db.read())
    .await?;
    Ok(row.map(|(placement, sandbox_id)| {
        (
            SessionPlacement::parse(&placement).unwrap_or(SessionPlacement::Local),
            sandbox_id,
        )
    }))
}

/// Atomically verifies concurrency headroom inside a SQLite write transaction,
/// creates the process, session (`placement = 'sandbox'`), sandbox ownership
/// row, and optional initial held prompt.
pub async fn reserve_launch(
    db: &Database,
    sprite_prefix: &str,
    input: &ReserveLaunch,
) -> AppResult<ReservedLaunch> {
    let now = now_iso();
    let short_id = uuid::Uuid::new_v4().simple().to_string();
    let sandbox_id = format!("sandbox_{}", &short_id[..16]);
    let session_id = format!("session_{}", uuid::Uuid::new_v4());
    let mcp_identity = format!("mcp_{}", uuid::Uuid::new_v4());
    let sprite_name = format!("{sprite_prefix}{}", &short_id[..16]);
    let assigned_branch = (input.source_kind == SandboxSourceKind::GitBundle)
        .then(|| super::git::assigned_branch_for(&sandbox_id, None));

    let mut tx = db.begin().await?;
    let active: i64 = sqlx::query_scalar(
        "select count(*) from sandboxes
         where state in ('provisioning', 'ready', 'cancelling', 'destroying')",
    )
    .fetch_one(&mut *tx)
    .await?;
    if active >= i64::from(input.max_concurrent) {
        return Err(AppError::http(
            StatusCode::CONFLICT,
            format!(
                "Maximum concurrent {PROVIDER_LABEL} sandboxes ({}) reached on this host. Destroy an existing sandbox or increase the limit in Settings › Experimental › Sandboxes.",
                input.max_concurrent
            ),
        ));
    }

    let process_id = crate::processes::next_id(&mut tx).await?;
    let host_cwd = input.sandboxes_dir.join(&sandbox_id).join("host-cwd");
    ensure_empty_private_dir(&host_cwd)?;
    let host_cwd_str = host_cwd.to_string_lossy().into_owned();

    sqlx::query(
        "insert into processes (id, project_id, parent_process_id, kind, name, status,
           activity, cwd, argv, created_at, updated_at)
         values (?, ?, null, 'agent', ?, 'running', 'working', ?, '[]', ?, ?)",
    )
    .bind(&process_id)
    .bind(&input.project_id)
    .bind(&input.name)
    .bind(&host_cwd_str)
    .bind(&now)
    .bind(&now)
    .execute(&mut *tx)
    .await?;

    sqlx::query(
        "insert into sessions (id, project_id, process_id, mcp_identity, harness, interface_mode,
           session_role, resume_status, started_at, cwd, worktree_id, last_title,
           display_name, model, reasoning, service_tier, created_by_actor, placement,
           sandbox_id, runtime_state)
         values (?, ?, ?, ?, ?, 'integrated', 'orchestrator', 'unknown', ?, ?, ?, ?, ?, ?, ?, ?,
           'user', 'sandbox', ?, null)",
    )
    .bind(&session_id)
    .bind(&input.project_id)
    .bind(&process_id)
    .bind(&mcp_identity)
    .bind(input.harness.as_str())
    .bind(&now)
    .bind(&host_cwd_str)
    .bind(input.worktree_id.as_deref())
    .bind(&input.name)
    .bind(input.display_name.as_deref())
    .bind(input.model.as_deref())
    .bind(input.reasoning.as_deref())
    .bind(input.service_tier.as_deref())
    .bind(&sandbox_id)
    .execute(&mut *tx)
    .await?;

    sqlx::query(
        "insert into sandboxes (
           id, project_id, session_id, process_id, worktree_id, harness, provider,
           sprite_name, sprite_created, state, phase, status_message, source_kind,
           source_path, base_commit, remote_dir, host_cwd, cleanup_verified,
           assigned_branch, created_at, updated_at
         ) values (
           ?, ?, ?, ?, ?, ?, 'sprites',
           ?, 0, 'provisioning', 'queued', 'Queued for provisioning', ?,
           ?, ?, ?, ?, 0,
           ?, ?, ?
         )",
    )
    .bind(&sandbox_id)
    .bind(&input.project_id)
    .bind(&session_id)
    .bind(&process_id)
    .bind(input.worktree_id.as_deref())
    .bind(input.harness.as_str())
    .bind(&sprite_name)
    .bind(input.source_kind.as_str())
    .bind(&input.source_path)
    .bind(input.base_commit.as_deref())
    .bind(&input.remote_dir)
    .bind(&host_cwd_str)
    .bind(assigned_branch.as_deref())
    .bind(&now)
    .bind(&now)
    .execute(&mut *tx)
    .await?;

    // Queue any initial prompt atomically so it is visible immediately and
    // delivered once after provisioning finishes.
    if let Some(prompt) = input
        .initial_prompt
        .as_deref()
        .map(str::trim)
        .filter(|text| !text.is_empty())
    {
        let resolved = Resolved {
            text: prompt.to_owned(),
            ..Resolved::default()
        };
        let hash = resolved.payload_hash();
        let payload = serde_json::to_string(&resolved).map_err(AppError::internal)?;
        // Claude and Codex require a bare UUID as the prompt's client message ID.
        let message_id = uuid::Uuid::new_v4().to_string();
        sqlx::query(
            "insert into integrated_held_prompts (process_id, message_id, payload, payload_hash, turn_kind, created_at)
             values (?, ?, ?, ?, 'provisioning', ?)",
        )
        .bind(&process_id)
        .bind(&message_id)
        .bind(payload)
        .bind(hash)
        .bind(&now)
        .execute(&mut *tx)
        .await?;
    }

    tx.commit().await?;

    Ok(ReservedLaunch {
        sandbox_id,
        session_id,
        process_id,
        sprite_name,
        mcp_identity,
        host_cwd,
        assigned_branch,
    })
}

/// Creates a private (`0700` on Unix / owner-only ACL on Windows) empty host
/// working directory for a sandboxed harness process so zero local project
/// files are ever present in its cwd.
pub fn ensure_empty_private_dir(path: &std::path::Path) -> AppResult<()> {
    patterm_platform::fs::create_private_dir(path).map_err(|error| {
        AppError::http(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("could not create sandbox host directory: {error}"),
        )
    })
}

/// Removes already-destroyed, cleanup-verified (or never-created) sandbox rows
/// for `project_id` inside a project-deletion transaction. Any unverified row
/// remains and is blocked by both `projects::remove` and SQLite triggers/FKs.
pub async fn delete_verified_for_project_in(
    tx: &mut sqlx::SqliteConnection,
    project_id: &str,
) -> AppResult<()> {
    sqlx::query(
        "delete from sandboxes
         where project_id = ?
           and (sprite_created = 0 or (state = 'destroyed' and cleanup_verified = 1))",
    )
    .bind(project_id)
    .execute(tx)
    .await?;
    Ok(())
}

/// Prompt texts archived out of `integrated_held_prompts`, strictly partitioned
/// by delivery certainty so unconfirmed deliveries are never presented as never sent.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ArchivedPrompts {
    pub unsent: Vec<String>,
    pub unconfirmed: Vec<String>,
}

async fn archive_and_clear_held_prompts_in(
    tx: &mut sqlx::SqliteConnection,
    sandbox_id: &str,
    process_id: &str,
) -> AppResult<ArchivedPrompts> {
    let rows: Vec<(String, String)> = sqlx::query_as(
        "select state, payload from integrated_held_prompts
         where process_id = ?
         order by seq asc",
    )
    .bind(process_id)
    .fetch_all(&mut *tx)
    .await?;

    let existing: Option<(String, String)> = sqlx::query_as(
        "select failed_prompts_json, unconfirmed_prompts_json from sandboxes where id = ?",
    )
    .bind(sandbox_id)
    .fetch_optional(&mut *tx)
    .await?;

    let (mut unsent, mut unconfirmed) = existing
        .map(|(failed_raw, unconfirmed_raw)| {
            (
                serde_json::from_str::<Vec<String>>(&failed_raw).unwrap_or_default(),
                serde_json::from_str::<Vec<String>>(&unconfirmed_raw).unwrap_or_default(),
            )
        })
        .unwrap_or_default();

    let mut changed = false;
    for (state, payload) in rows {
        if let Ok(resolved) = serde_json::from_str::<Resolved>(&payload) {
            let trimmed = resolved.text.trim();
            if !trimmed.is_empty() {
                if state == "unconfirmed" {
                    unconfirmed.push(resolved.text);
                } else {
                    unsent.push(resolved.text);
                }
                changed = true;
            }
        }
    }

    if changed {
        let unsent_json = serde_json::to_string(&unsent)?;
        let unconfirmed_json = serde_json::to_string(&unconfirmed)?;
        sqlx::query(
            "update sandboxes
             set failed_prompts_json = ?, unconfirmed_prompts_json = ?, updated_at = ?
             where id = ?",
        )
        .bind(&unsent_json)
        .bind(&unconfirmed_json)
        .bind(now_iso())
        .bind(sandbox_id)
        .execute(&mut *tx)
        .await?;
    }

    sqlx::query("delete from integrated_held_prompts where process_id = ?")
        .bind(process_id)
        .execute(&mut *tx)
        .await?;

    Ok(ArchivedPrompts {
        unsent,
        unconfirmed,
    })
}

/// Atomically snapshots any remaining `integrated_held_prompts` rows for a
/// sandboxed process into `sandboxes.failed_prompts_json` (`state = 'held'`)
/// and `sandboxes.unconfirmed_prompts_json` (`state = 'unconfirmed'`), then
/// deletes all `integrated_held_prompts` rows so zero auto-replay can occur.
pub async fn archive_and_clear_held_prompts(
    db: &Database,
    sandbox_id: &str,
    process_id: &str,
) -> AppResult<ArchivedPrompts> {
    let mut tx = db.begin().await?;
    let archived = archive_and_clear_held_prompts_in(&mut tx, sandbox_id, process_id).await?;
    tx.commit().await?;
    Ok(archived)
}

/// Atomically closes prompt admission (moving `sandboxes.state` out of
/// `'provisioning'` without overwriting an in-flight/completed destroy) AND
/// archives + clears all held/unconfirmed prompts in ONE SQLite transaction.
///
/// Must be called while holding `app.agents.hold_send_chain(process_id)` and
/// BEFORE any remote cleanup I/O so no racing `send()` can enqueue prompts
/// after archiving.
#[allow(clippy::too_many_arguments)]
pub async fn close_admission_and_archive_prompts(
    db: &Database,
    sandbox_id: &str,
    process_id: &str,
    target_state: SandboxState,
    target_phase: SandboxPhase,
    status_message: &str,
    error: Option<&str>,
    cleanup_verified: bool,
) -> AppResult<ArchivedPrompts> {
    let now = now_iso();
    let verified_at = cleanup_verified.then(|| now.clone());
    let mut tx = db.begin().await?;
    sqlx::query(
        "update sandboxes
         set state = ?, phase = ?, status_message = ?,
             error = coalesce(?, error),
             cleanup_verified = case when ? then 1 else cleanup_verified end,
             cleanup_verified_at = coalesce(?, cleanup_verified_at),
             updated_at = ?
         where id = ? and state not in ('destroying', 'destroyed')",
    )
    .bind(target_state.as_str())
    .bind(target_phase.as_str())
    .bind(status_message)
    .bind(error)
    .bind(cleanup_verified)
    .bind(verified_at)
    .bind(&now)
    .bind(sandbox_id)
    .execute(&mut *tx)
    .await?;
    let archived = archive_and_clear_held_prompts_in(&mut tx, sandbox_id, process_id).await?;
    tx.commit().await?;
    Ok(archived)
}

pub async fn find_row(db: &Database, sandbox_id: &str) -> AppResult<Option<SandboxRow>> {
    Ok(
        sqlx::query_as::<_, SandboxRow>("select * from sandboxes where id = ?")
            .bind(sandbox_id)
            .fetch_optional(db.read())
            .await?,
    )
}

pub async fn find_row_by_process(db: &Database, process_id: &str) -> AppResult<Option<SandboxRow>> {
    Ok(sqlx::query_as::<_, SandboxRow>(
        "select sandboxes.* from sandboxes
         where sandboxes.process_id = ?
            or sandboxes.id = (
                select sandbox_id from sessions where process_id = ? and sandbox_id is not null
                order by started_at desc limit 1
            )
         limit 1",
    )
    .bind(process_id)
    .bind(process_id)
    .fetch_optional(db.read())
    .await?)
}

pub async fn find_row_by_session(db: &Database, session_id: &str) -> AppResult<Option<SandboxRow>> {
    Ok(sqlx::query_as::<_, SandboxRow>(
        "select sandboxes.* from sandboxes
         where sandboxes.session_id = ?
            or sandboxes.id = (select sandbox_id from sessions where id = ?)
         limit 1",
    )
    .bind(session_id)
    .bind(session_id)
    .fetch_optional(db.read())
    .await?)
}

/// CAS phase update during provisioning: updates ONLY while `state = 'provisioning'`.
/// Returns `Ok(false)` if a concurrent cancel or destroy already transitioned the row.
pub async fn update_provisioning_phase(
    db: &Database,
    sandbox_id: &str,
    phase: SandboxPhase,
    status_message: Option<&str>,
) -> AppResult<bool> {
    let result = sqlx::query(
        "update sandboxes
         set phase = ?, status_message = ?, updated_at = ?
         where id = ? and state = 'provisioning'",
    )
    .bind(phase.as_str())
    .bind(status_message)
    .bind(now_iso())
    .bind(sandbox_id)
    .execute(db.write())
    .await?;
    Ok(result.rows_affected() > 0)
}

/// CAS transition from `provisioning` -> `cancelling`.
pub async fn mark_cancelling_cas(db: &Database, sandbox_id: &str) -> AppResult<bool> {
    let result = sqlx::query(
        "update sandboxes
         set state = 'cancelling', phase = 'cancelling',
             status_message = 'Cancelling provisioning and cleaning up sandbox',
             updated_at = ?
         where id = ? and state = 'provisioning'",
    )
    .bind(now_iso())
    .bind(sandbox_id)
    .execute(db.write())
    .await?;
    Ok(result.rows_affected() > 0)
}

/// CAS transition to `destroying`, refusing a concurrent destroy in flight or
/// an already-destroyed and cleanup-verified sandbox.
pub async fn mark_destroying_cas(db: &Database, sandbox_id: &str) -> AppResult<bool> {
    let result = sqlx::query(
        "update sandboxes
         set state = 'destroying', phase = 'destroying',
             status_message = 'Destroying Sprites sandbox and verifying cleanup',
             updated_at = ?
         where id = ? and state != 'destroying'
           and not (state = 'destroyed' and cleanup_verified = 1)",
    )
    .bind(now_iso())
    .bind(sandbox_id)
    .execute(db.write())
    .await?;
    Ok(result.rows_affected() > 0)
}

/// Persists `sprite_created = 1` BEFORE calling `POST /v1/sprites` so a crash
/// mid-request still tracks ownership for verified cleanup. Guarded by CAS on
/// `state = 'provisioning'` so a concurrent cancel prevents sprite creation.
pub async fn mark_sprite_creating(db: &Database, sandbox_id: &str) -> AppResult<bool> {
    let result = sqlx::query(
        "update sandboxes
         set sprite_created = 1, state = 'provisioning', phase = 'creating-sprite',
             status_message = 'Creating Sprites sandbox', updated_at = ?
         where id = ? and state = 'provisioning'",
    )
    .bind(now_iso())
    .bind(sandbox_id)
    .execute(db.write())
    .await?;
    Ok(result.rows_affected() > 0)
}

/// Persists the provider-assigned `sprite_id` immediately upon creation.
pub async fn record_sprite_id(
    db: &Database,
    sandbox_id: &str,
    sprite_id: Option<&str>,
) -> AppResult<()> {
    sqlx::query(
        "update sandboxes
         set sprite_created = 1, sprite_id = coalesce(?, sprite_id), updated_at = ?
         where id = ?",
    )
    .bind(sprite_id)
    .bind(now_iso())
    .bind(sandbox_id)
    .execute(db.write())
    .await?;
    Ok(())
}

pub async fn record_remote_bins(
    db: &Database,
    sandbox_id: &str,
    remote_codex_bin: Option<&str>,
    remote_daemon_bin: Option<&str>,
) -> AppResult<()> {
    sqlx::query(
        "update sandboxes
         set remote_codex_bin = coalesce(?, remote_codex_bin),
             remote_daemon_bin = coalesce(?, remote_daemon_bin),
             updated_at = ?
         where id = ?",
    )
    .bind(remote_codex_bin)
    .bind(remote_daemon_bin)
    .bind(now_iso())
    .bind(sandbox_id)
    .execute(db.write())
    .await?;
    Ok(())
}

/// Atomic CAS transition `provisioning` -> `ready`. Returns `Ok(false)` if a
/// concurrent cancel or destroy already moved the sandbox out of `provisioning`.
pub async fn mark_ready_cas(db: &Database, sandbox_id: &str) -> AppResult<bool> {
    let now = now_iso();
    let result = sqlx::query(
        "update sandboxes
         set state = 'ready', phase = 'ready', status_message = 'Sandbox ready',
             error = null, ready_at = coalesce(ready_at, ?), updated_at = ?
         where id = ? and state = 'provisioning'",
    )
    .bind(&now)
    .bind(&now)
    .bind(sandbox_id)
    .execute(db.write())
    .await?;
    Ok(result.rows_affected() > 0)
}

pub async fn mark_failed(
    db: &Database,
    sandbox_id: &str,
    error: &str,
    cleanup_verified: bool,
) -> AppResult<()> {
    let now = now_iso();
    let verified_at = cleanup_verified.then(|| now.clone());
    sqlx::query(
        "update sandboxes
         set state = 'failed', phase = 'failed', status_message = 'Provisioning failed',
             error = ?,
             cleanup_verified = case when ? then 1 else cleanup_verified end,
             cleanup_verified_at = coalesce(?, cleanup_verified_at),
             updated_at = ?
         where id = ? and state not in ('destroying', 'destroyed')",
    )
    .bind(error)
    .bind(cleanup_verified)
    .bind(verified_at)
    .bind(&now)
    .bind(sandbox_id)
    .execute(db.write())
    .await?;
    Ok(())
}

pub async fn mark_cancelled(
    db: &Database,
    sandbox_id: &str,
    cleanup_verified: bool,
    error: Option<&str>,
) -> AppResult<()> {
    let now = now_iso();
    let verified_at = cleanup_verified.then(|| now.clone());
    let destroyed_at = cleanup_verified.then(|| now.clone());
    sqlx::query(
        "update sandboxes
         set state = 'cancelled', phase = 'cancelled',
             status_message = case when ? then 'Cancelled and cleaned up' else 'Cancelled (cleanup unverified)' end,
             error = ?,
             cleanup_verified = case when ? then 1 else cleanup_verified end,
             cleanup_verified_at = coalesce(?, cleanup_verified_at),
             destroyed_at = coalesce(?, destroyed_at),
             updated_at = ?
         where id = ? and state not in ('destroying', 'destroyed')",
    )
    .bind(cleanup_verified)
    .bind(error)
    .bind(cleanup_verified)
    .bind(verified_at)
    .bind(destroyed_at)
    .bind(&now)
    .bind(sandbox_id)
    .execute(db.write())
    .await?;
    Ok(())
}

pub async fn mark_destroyed(db: &Database, sandbox_id: &str) -> AppResult<()> {
    let now = now_iso();
    sqlx::query(
        "update sandboxes
         set state = 'destroyed', phase = 'destroyed', status_message = 'Destroyed and verified',
             error = null, cleanup_verified = 1, cleanup_verified_at = ?,
             destroyed_at = ?, updated_at = ?
         where id = ?",
    )
    .bind(&now)
    .bind(&now)
    .bind(&now)
    .bind(sandbox_id)
    .execute(db.write())
    .await?;
    Ok(())
}

pub async fn mark_destroy_failed(
    db: &Database,
    sandbox_id: &str,
    previous_state: SandboxState,
    error: &str,
) -> AppResult<()> {
    let restore = match previous_state {
        SandboxState::Ready => ("ready", "ready"),
        SandboxState::Cancelled => ("cancelled", "cancelled"),
        _ => ("failed", "failed"),
    };
    sqlx::query(
        "update sandboxes
         set state = ?, phase = ?, status_message = 'Destroy failed — retry to verify cleanup',
             error = ?, cleanup_verified = 0, updated_at = ?
         where id = ?",
    )
    .bind(restore.0)
    .bind(restore.1)
    .bind(error)
    .bind(now_iso())
    .bind(sandbox_id)
    .execute(db.write())
    .await?;
    Ok(())
}

pub async fn rebind_session(
    db: &Database,
    sandbox_id: &str,
    session_id: &str,
    process_id: &str,
) -> AppResult<()> {
    sqlx::query("update sandboxes set session_id = ?, process_id = ?, updated_at = ? where id = ?")
        .bind(session_id)
        .bind(process_id)
        .bind(now_iso())
        .bind(sandbox_id)
        .execute(db.write())
        .await?;
    Ok(())
}

pub struct NewRetrieval {
    pub id: String,
    pub sandbox_id: String,
    pub source_kind: SandboxSourceKind,
    pub remote_head: Option<String>,
    pub remote_branch: Option<String>,
    pub base_commit: Option<String>,
    pub changed_files: Vec<String>,
    pub patch_path: Option<String>,
    pub patch_bytes: u64,
    pub patch_sha256: Option<String>,
    pub bundle_path: Option<String>,
    pub bundle_bytes: u64,
    pub archive_path: Option<String>,
    pub archive_bytes: u64,
    pub archive_sha256: Option<String>,
    pub clean_apply_verified: Option<bool>,
    pub commit_count: u32,
    pub commits: Vec<SandboxGitCommit>,
    pub combined_patch_path: Option<String>,
    pub combined_patch_bytes: u64,
    pub combined_patch_sha256: Option<String>,
    pub base_is_ancestor: bool,
    pub publish_request: Option<SandboxPublishRequest>,
    pub publish_request_error: Option<String>,
}

pub async fn insert_retrieval(
    db: &Database,
    item: &NewRetrieval,
) -> AppResult<SandboxRetrievalSummary> {
    let now = now_iso();
    let files_json = serde_json::to_string(&item.changed_files)?;
    let commits_json = serde_json::to_string(&item.commits)?;
    let publish_request_json = item
        .publish_request
        .as_ref()
        .map(serde_json::to_string)
        .transpose()?;
    sqlx::query(
        "insert into sandbox_retrievals (
           id, sandbox_id, source_kind, retrieved_at, remote_head, remote_branch,
           base_commit, changed_files_json, patch_path, patch_bytes, patch_sha256,
           bundle_path, bundle_bytes, archive_path, archive_bytes, archive_sha256,
           clean_apply_verified, commit_count, commits_json, combined_patch_path,
           combined_patch_bytes, combined_patch_sha256, base_is_ancestor,
           publish_request_json, publish_request_dismissed, publish_request_error
         ) values (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 0, ?)",
    )
    .bind(&item.id)
    .bind(&item.sandbox_id)
    .bind(item.source_kind.as_str())
    .bind(&now)
    .bind(item.remote_head.as_deref())
    .bind(item.remote_branch.as_deref())
    .bind(item.base_commit.as_deref())
    .bind(&files_json)
    .bind(item.patch_path.as_deref())
    .bind(i64::try_from(item.patch_bytes).unwrap_or(i64::MAX))
    .bind(item.patch_sha256.as_deref())
    .bind(item.bundle_path.as_deref())
    .bind(i64::try_from(item.bundle_bytes).unwrap_or(i64::MAX))
    .bind(item.archive_path.as_deref())
    .bind(i64::try_from(item.archive_bytes).unwrap_or(i64::MAX))
    .bind(item.archive_sha256.as_deref())
    .bind(item.clean_apply_verified.map(i64::from))
    .bind(i64::from(item.commit_count))
    .bind(&commits_json)
    .bind(item.combined_patch_path.as_deref())
    .bind(i64::try_from(item.combined_patch_bytes).unwrap_or(i64::MAX))
    .bind(item.combined_patch_sha256.as_deref())
    .bind(i64::from(item.base_is_ancestor))
    .bind(publish_request_json.as_deref())
    .bind(item.publish_request_error.as_deref())
    .execute(db.write())
    .await?;

    let is_git = item.source_kind == SandboxSourceKind::GitBundle;
    Ok(SandboxRetrievalSummary {
        id: item.id.clone(),
        sandbox_id: item.sandbox_id.clone(),
        source_kind: item.source_kind,
        retrieved_at: now,
        remote_head: item.remote_head.clone(),
        remote_branch: item.remote_branch.clone(),
        base_commit: item.base_commit.clone(),
        changed_files: item.changed_files.clone(),
        patch_path: item.patch_path.clone(),
        patch_bytes: item.patch_bytes,
        patch_sha256: item.patch_sha256.clone(),
        bundle_path: item.bundle_path.clone(),
        bundle_bytes: item.bundle_bytes,
        archive_path: item.archive_path.clone(),
        archive_bytes: item.archive_bytes,
        archive_sha256: item.archive_sha256.clone(),
        clean_apply_verified: item.clean_apply_verified,
        commit_count: is_git.then_some(item.commit_count),
        has_dirty_patch: is_git.then_some(item.patch_bytes > 0),
        publish_request: item.publish_request.clone(),
    })
}

pub async fn find_retrieval(
    db: &Database,
    sandbox_id: &str,
    retrieval_id: &str,
) -> AppResult<Option<RetrievalRow>> {
    Ok(sqlx::query_as::<_, RetrievalRow>(
        "select * from sandbox_retrievals where sandbox_id = ? and id = ?",
    )
    .bind(sandbox_id)
    .bind(retrieval_id)
    .fetch_optional(db.read())
    .await?)
}

pub async fn latest_retrieval_row(
    db: &Database,
    sandbox_id: &str,
) -> AppResult<Option<RetrievalRow>> {
    Ok(sqlx::query_as::<_, RetrievalRow>(
        "select * from sandbox_retrievals where sandbox_id = ?
         order by retrieved_at desc, rowid desc limit 1",
    )
    .bind(sandbox_id)
    .fetch_optional(db.read())
    .await?)
}

pub async fn record_git_import(
    db: &Database,
    sandbox_id: &str,
    assigned_branch: &str,
    imported_commit: &str,
    retrieval_id: &str,
) -> AppResult<()> {
    let now = now_iso();
    sqlx::query(
        "update sandboxes
         set assigned_branch = coalesce(assigned_branch, ?),
             imported_commit = ?,
             imported_retrieval_id = ?,
             imported_at = ?,
             updated_at = ?
         where id = ?",
    )
    .bind(assigned_branch)
    .bind(imported_commit)
    .bind(retrieval_id)
    .bind(&now)
    .bind(&now)
    .bind(sandbox_id)
    .execute(db.write())
    .await?;
    Ok(())
}

pub async fn record_git_push(
    db: &Database,
    sandbox_id: &str,
    pushed_commit: &str,
    retrieval_id: &str,
) -> AppResult<()> {
    let now = now_iso();
    sqlx::query(
        "update sandboxes
         set pushed_commit = ?,
             pushed_retrieval_id = ?,
             pushed_at = ?,
             updated_at = ?
         where id = ?",
    )
    .bind(pushed_commit)
    .bind(retrieval_id)
    .bind(&now)
    .bind(&now)
    .bind(sandbox_id)
    .execute(db.write())
    .await?;
    Ok(())
}

pub async fn record_git_pr(
    db: &Database,
    sandbox_id: &str,
    pr: &SandboxGitPullRequest,
) -> AppResult<()> {
    let now = now_iso();
    sqlx::query(
        "update sandboxes
         set pr_provider = ?,
             pr_url = ?,
             pr_number = ?,
             pr_title = ?,
             pr_base_branch = ?,
             pr_head_branch = ?,
             pr_commit_sha = ?,
             pr_draft = ?,
             pr_opened_at = ?,
             pr_reference_id = ?,
             updated_at = ?
         where id = ?",
    )
    .bind(pr.provider.as_str())
    .bind(&pr.url)
    .bind(pr.number.as_deref())
    .bind(&pr.title)
    .bind(&pr.base_branch)
    .bind(&pr.head_branch)
    .bind(&pr.commit_sha)
    .bind(i64::from(pr.draft))
    .bind(&pr.opened_at)
    .bind(pr.reference_id.as_deref())
    .bind(&now)
    .bind(sandbox_id)
    .execute(db.write())
    .await?;
    Ok(())
}

pub async fn dismiss_publish_request(
    db: &Database,
    sandbox_id: &str,
    retrieval_id: &str,
) -> AppResult<bool> {
    let result = sqlx::query(
        "update sandbox_retrievals
         set publish_request_dismissed = 1
         where sandbox_id = ? and id = ?",
    )
    .bind(sandbox_id)
    .bind(retrieval_id)
    .execute(db.write())
    .await?;
    Ok(result.rows_affected() > 0)
}

async fn latest_retrieval(
    db: &Database,
    sandbox_id: &str,
) -> AppResult<Option<SandboxRetrievalSummary>> {
    let row = latest_retrieval_row(db, sandbox_id).await?;
    Ok(row.map(map_retrieval))
}

fn map_retrieval(row: RetrievalRow) -> SandboxRetrievalSummary {
    let source_kind =
        SandboxSourceKind::parse(&row.source_kind).unwrap_or(SandboxSourceKind::Empty);
    let is_git = source_kind == SandboxSourceKind::GitBundle;
    let changed_files = serde_json::from_str(&row.changed_files_json).unwrap_or_default();
    let patch_bytes = u64::try_from(row.patch_bytes).unwrap_or(0);
    let publish_request = row
        .publish_request_json
        .as_deref()
        .and_then(|raw| serde_json::from_str::<SandboxPublishRequest>(raw).ok())
        .map(|mut req| {
            req.dismissed = row.publish_request_dismissed != 0;
            req
        });
    SandboxRetrievalSummary {
        id: row.id,
        sandbox_id: row.sandbox_id,
        source_kind,
        retrieved_at: row.retrieved_at,
        remote_head: row.remote_head,
        remote_branch: row.remote_branch,
        base_commit: row.base_commit,
        changed_files,
        patch_path: row.patch_path,
        patch_bytes,
        patch_sha256: row.patch_sha256,
        bundle_path: row.bundle_path,
        bundle_bytes: u64::try_from(row.bundle_bytes).unwrap_or(0),
        archive_path: row.archive_path,
        archive_bytes: u64::try_from(row.archive_bytes).unwrap_or(0),
        archive_sha256: row.archive_sha256,
        clean_apply_verified: row.clean_apply_verified.map(|v| v != 0),
        commit_count: is_git.then_some(u32::try_from(row.commit_count).unwrap_or(0)),
        has_dirty_patch: is_git.then_some(patch_bytes > 0),
        publish_request,
    }
}

/// Builds the full `SandboxWorkspace` DTO for one sandbox row.
pub async fn workspace_dto(db: &Database, row: SandboxRow) -> AppResult<SandboxWorkspace> {
    let last_retrieval = latest_retrieval(db, &row.id).await?;
    let session_info: Option<(Option<String>, Option<String>)> = sqlx::query_as(
        "select sessions.resume_id, processes.status
         from sessions left join processes on processes.id = sessions.process_id
         where sessions.id = ?",
    )
    .bind(&row.session_id)
    .fetch_optional(db.read())
    .await?;
    let (resume_id, process_status) = session_info.unwrap_or((None, None));
    Ok(build_workspace(
        row,
        last_retrieval,
        resume_id.as_deref(),
        process_status.as_deref(),
    ))
}

fn build_workspace(
    row: SandboxRow,
    last_retrieval: Option<SandboxRetrievalSummary>,
    resume_id: Option<&str>,
    process_status: Option<&str>,
) -> SandboxWorkspace {
    let state = SandboxState::parse(&row.state).unwrap_or(SandboxState::Failed);
    let phase = SandboxPhase::parse(&row.phase).unwrap_or(SandboxPhase::Failed);
    let provider = SandboxProvider::parse(&row.provider).unwrap_or(SandboxProvider::Sprites);
    let harness = HarnessId::parse(&row.harness).unwrap_or(HarnessId::Codex);
    let source_kind =
        SandboxSourceKind::parse(&row.source_kind).unwrap_or(SandboxSourceKind::Empty);
    let sprite_exists = row.sprite_created != 0 && state != SandboxState::Destroyed;
    let cleanup_verified = row.cleanup_verified != 0;
    let has_resume_id = resume_id.is_some_and(|id| !id.trim().is_empty());

    let can_cancel = state == SandboxState::Provisioning;
    let can_retrieve = state == SandboxState::Ready && sprite_exists;
    let can_resume = state == SandboxState::Ready
        && sprite_exists
        && has_resume_id
        && process_status != Some("running");
    let can_destroy = state != SandboxState::Destroyed || !cleanup_verified;

    let assigned_branch = (source_kind == SandboxSourceKind::GitBundle)
        .then(|| super::git::assigned_branch_for(&row.id, row.assigned_branch.as_deref()));
    let has_publish_request = last_retrieval
        .as_ref()
        .and_then(|r| r.publish_request.as_ref())
        .is_some_and(|req| !req.dismissed);
    let unsent_prompts: Vec<String> =
        serde_json::from_str(&row.failed_prompts_json).unwrap_or_default();
    let unconfirmed_prompts: Vec<String> =
        serde_json::from_str(&row.unconfirmed_prompts_json).unwrap_or_default();

    SandboxWorkspace {
        id: row.id,
        project_id: row.project_id,
        session_id: row.session_id,
        process_id: row.process_id,
        worktree_id: row.worktree_id,
        harness,
        provider,
        provider_label: provider.label().to_owned(),
        sprite_name: row.sprite_name,
        sprite_id: row.sprite_id,
        state,
        phase,
        status_message: row.status_message,
        error: row.error,
        source_kind,
        source_path: row.source_path,
        base_commit: row.base_commit,
        remote_dir: row.remote_dir,
        can_resume,
        can_retrieve,
        can_cancel,
        can_destroy,
        cleanup_verified,
        cleanup_verified_at: row.cleanup_verified_at,
        last_retrieval,
        created_at: row.created_at,
        ready_at: row.ready_at,
        destroyed_at: row.destroyed_at,
        updated_at: row.updated_at,
        host: None,
        assigned_branch,
        imported_commit: row.imported_commit,
        pushed_commit: row.pushed_commit,
        pr_url: row.pr_url,
        has_publish_request: has_publish_request.then_some(true),
        unsent_prompts,
        unconfirmed_prompts,
    }
}

pub async fn get_workspace(db: &Database, sandbox_id: &str) -> AppResult<Option<SandboxWorkspace>> {
    let Some(row) = find_row(db, sandbox_id).await? else {
        return Ok(None);
    };
    Ok(Some(workspace_dto(db, row).await?))
}

pub async fn get_workspace_for_process(
    db: &Database,
    process_id: &str,
) -> AppResult<Option<SandboxWorkspace>> {
    let Some(row) = find_row_by_process(db, process_id).await? else {
        return Ok(None);
    };
    Ok(Some(workspace_dto(db, row).await?))
}

pub async fn list_workspaces(
    db: &Database,
    project_id: Option<&str>,
    include_destroyed: bool,
) -> AppResult<Vec<SandboxWorkspace>> {
    let rows: Vec<SandboxRow> = match (project_id, include_destroyed) {
        (Some(project_id), true) => {
            sqlx::query_as::<_, SandboxRow>(
                "select * from sandboxes where project_id = ? order by created_at desc",
            )
            .bind(project_id)
            .fetch_all(db.read())
            .await?
        }
        (Some(project_id), false) => {
            sqlx::query_as::<_, SandboxRow>(
                "select * from sandboxes
                 where project_id = ? and (state != 'destroyed' or cleanup_verified = 0)
                 order by created_at desc",
            )
            .bind(project_id)
            .fetch_all(db.read())
            .await?
        }
        (None, true) => {
            sqlx::query_as::<_, SandboxRow>("select * from sandboxes order by created_at desc")
                .fetch_all(db.read())
                .await?
        }
        (None, false) => {
            sqlx::query_as::<_, SandboxRow>(
                "select * from sandboxes
                 where state != 'destroyed' or cleanup_verified = 0
                 order by created_at desc",
            )
            .fetch_all(db.read())
            .await?
        }
    };
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        out.push(workspace_dto(db, row).await?);
    }
    Ok(out)
}

/// Batch-fetches compact sandbox summaries keyed by `sandbox_id` for the
/// workbench session list, avoiding N+1 queries.
pub async fn summaries_by_id(
    db: &Database,
    sandbox_ids: &[String],
) -> AppResult<HashMap<String, SessionSandboxSummary>> {
    if sandbox_ids.is_empty() {
        return Ok(HashMap::new());
    }
    #[derive(sqlx::FromRow)]
    struct SummaryRow {
        id: String,
        provider: String,
        sprite_name: String,
        state: String,
        phase: String,
        status_message: Option<String>,
        error: Option<String>,
        source_kind: String,
        base_commit: Option<String>,
        cleanup_verified: i64,
        updated_at: String,
        assigned_branch: Option<String>,
        imported_commit: Option<String>,
        pushed_commit: Option<String>,
        pr_url: Option<String>,
        last_retrieved_at: Option<String>,
        has_publish_request: i64,
    }
    let ids_json = serde_json::to_string(sandbox_ids)?;
    let rows = sqlx::query_as::<_, SummaryRow>(
        "select s.id, s.provider, s.sprite_name, s.state, s.phase, s.status_message,
                s.error, s.source_kind, s.base_commit, s.cleanup_verified, s.updated_at,
                s.assigned_branch, s.imported_commit, s.pushed_commit, s.pr_url,
                (select max(r.retrieved_at) from sandbox_retrievals r where r.sandbox_id = s.id)
                  as last_retrieved_at,
                coalesce((
                    select case
                        when r.publish_request_json is not null and r.publish_request_dismissed = 0
                        then 1 else 0
                    end
                    from sandbox_retrievals r
                    where r.sandbox_id = s.id
                    order by r.retrieved_at desc, r.rowid desc
                    limit 1
                ), 0) as has_publish_request
         from sandboxes s
         where s.id in (select value from json_each(?))",
    )
    .bind(ids_json)
    .fetch_all(db.read())
    .await?;
    let mut out = HashMap::with_capacity(rows.len());
    for row in rows {
        let provider = SandboxProvider::parse(&row.provider).unwrap_or(SandboxProvider::Sprites);
        let source_kind =
            SandboxSourceKind::parse(&row.source_kind).unwrap_or(SandboxSourceKind::Empty);
        let assigned_branch = (source_kind == SandboxSourceKind::GitBundle)
            .then(|| super::git::assigned_branch_for(&row.id, row.assigned_branch.as_deref()));
        out.insert(
            row.id.clone(),
            SessionSandboxSummary {
                sandbox_id: row.id,
                provider_label: provider.label().to_owned(),
                sprite_name: row.sprite_name,
                state: SandboxState::parse(&row.state).unwrap_or(SandboxState::Failed),
                phase: SandboxPhase::parse(&row.phase).unwrap_or(SandboxPhase::Failed),
                status_message: row.status_message,
                error: row.error,
                source_kind,
                base_commit: row.base_commit,
                cleanup_verified: row.cleanup_verified != 0,
                last_retrieved_at: row.last_retrieved_at,
                updated_at: row.updated_at,
                assigned_branch,
                imported_commit: row.imported_commit,
                pushed_commit: row.pushed_commit,
                pr_url: row.pr_url,
                has_publish_request: (row.has_publish_request != 0).then_some(true),
            },
        );
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use patterm_protocol::sandboxes::SandboxTokenUpdate;

    #[tokio::test]
    async fn reserve_launch_uses_bare_uuid_enforces_immutability_cas_and_anti_cascade() {
        let dir = tempfile::tempdir().expect("tempdir");
        let db = Database::open(&dir.path().join("app.db"))
            .await
            .expect("open db");
        db.migrate().await.expect("migrate");
        let now = now_iso();
        sqlx::query(
            "insert into projects (id, name, path, kind, created_at, updated_at)
             values ('project_test', 'Test', '/tmp', 'workspace', ?, ?)",
        )
        .bind(&now)
        .bind(&now)
        .execute(db.write())
        .await
        .expect("insert project");

        let reserved = reserve_launch(
            &db,
            "patterm-sb-",
            &ReserveLaunch {
                project_id: "project_test".to_owned(),
                worktree_id: None,
                harness: HarnessId::Claude,
                model: Some("claude-haiku-4-5".to_owned()),
                reasoning: None,
                service_tier: None,
                name: "Haiku Sandbox".to_owned(),
                display_name: Some("Haiku Sandbox".to_owned()),
                source_kind: SandboxSourceKind::Empty,
                source_path: dir.path().to_string_lossy().into_owned(),
                base_commit: None,
                remote_dir: "/home/sprite/patterm-workspace".to_owned(),
                sandboxes_dir: dir.path().join("sandboxes"),
                max_concurrent: 5,
                initial_prompt: Some("hello claude".to_owned()),
            },
        )
        .await
        .expect("reserve launch");

        // 1. Initial prompt ID MUST be a bare UUID (Claude & Codex requirement).
        let msg_id: String = sqlx::query_scalar(
            "select message_id from integrated_held_prompts where process_id = ?",
        )
        .bind(&reserved.process_id)
        .fetch_one(db.read())
        .await
        .expect("held initial prompt");
        assert!(
            uuid::Uuid::parse_str(&msg_id).is_ok(),
            "expected bare UUID, got {msg_id}"
        );
        assert!(!msg_id.starts_with("msg_"));

        // 2. Non-default model persisted verbatim.
        let model: Option<String> = sqlx::query_scalar("select model from sessions where id = ?")
            .bind(&reserved.session_id)
            .fetch_one(db.read())
            .await
            .expect("session model");
        assert_eq!(model.as_deref(), Some("claude-haiku-4-5"));

        // 3. Placement immutability enforced by SQLite trigger.
        let mutate = sqlx::query("update sessions set placement = 'local' where id = ?")
            .bind(&reserved.session_id)
            .execute(db.write())
            .await;
        assert!(mutate.is_err(), "sessions.placement must be immutable");

        // 4. CAS race guard: once cancelling wins, mark_ready_cas MUST fail closed.
        assert!(
            mark_sprite_creating(&db, &reserved.sandbox_id)
                .await
                .expect("sprite creating")
        );
        assert!(
            mark_cancelling_cas(&db, &reserved.sandbox_id)
                .await
                .expect("cancelling cas")
        );
        assert!(
            !mark_ready_cas(&db, &reserved.sandbox_id)
                .await
                .expect("ready cas"),
            "mark_ready_cas must never overwrite cancelling"
        );

        // 4b. Archiving held prompts strictly separates confirmed-unsent (`held`)
        // from delivery-unconfirmed (`unconfirmed`) prompts while emptying
        // `integrated_held_prompts` so zero auto-replay can happen.
        sqlx::query(
            "insert into integrated_held_prompts (process_id, message_id, payload, payload_hash, turn_kind, state, created_at)
             values (?, ?, '{\"text\":\"maybe arrived\"}', 'h', 'turn', 'unconfirmed', ?)",
        )
        .bind(&reserved.process_id)
        .bind(uuid::Uuid::new_v4().to_string())
        .bind(&now)
        .execute(db.write())
        .await
        .expect("insert unconfirmed prompt");
        let archived = close_admission_and_archive_prompts(
            &db,
            &reserved.sandbox_id,
            &reserved.process_id,
            SandboxState::Failed,
            SandboxPhase::Failed,
            "Provisioning failed",
            Some("boom"),
            false,
        )
        .await
        .expect("close admission and archive prompts");
        assert_eq!(archived.unsent, vec!["hello claude".to_owned()]);
        assert_eq!(archived.unconfirmed, vec!["maybe arrived".to_owned()]);
        let remaining_held: i64 =
            sqlx::query_scalar("select count(*) from integrated_held_prompts where process_id = ?")
                .bind(&reserved.process_id)
                .fetch_one(db.read())
                .await
                .expect("count held");
        assert_eq!(remaining_held, 0);
        let ws = get_workspace(&db, &reserved.sandbox_id)
            .await
            .expect("get workspace")
            .expect("workspace exists");
        assert_eq!(ws.state, SandboxState::Failed);
        assert_eq!(ws.unsent_prompts, vec!["hello claude".to_owned()]);
        assert_eq!(ws.unconfirmed_prompts, vec!["maybe arrived".to_owned()]);

        // 5. Anti-cascade trigger prevents deleting unverified sandbox record.
        let delete_unverified = sqlx::query("delete from sandboxes where id = ?")
            .bind(&reserved.sandbox_id)
            .execute(db.write())
            .await;
        assert!(
            delete_unverified.is_err(),
            "unverified sandbox row must not be deletable"
        );

        // 6. Once destroyed & verified, row can be cleaned up on project delete.
        mark_destroyed(&db, &reserved.sandbox_id)
            .await
            .expect("mark destroyed");
        let mut tx = db.begin().await.expect("tx");
        delete_verified_for_project_in(&mut tx, "project_test")
            .await
            .expect("delete verified");
        tx.commit().await.expect("commit");
        assert!(
            find_row(&db, &reserved.sandbox_id)
                .await
                .expect("find")
                .is_none()
        );
    }

    #[test]
    fn token_update_debug_redacts_secret() {
        let secret = "sprites_super_secret_token_xyz";
        let update = SandboxTokenUpdate {
            token: Some(secret.to_owned()),
            force: false,
        };
        let rendered = format!("{update:?}");
        assert!(!rendered.contains(secret));
        assert!(rendered.contains("<redacted>"));
    }
}
