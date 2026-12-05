//! Automatic summaries (TypeScript `AutoSummaryService`): a harness CLI
//! recaps each agent's conversation and names agents nobody has named.
//!
//! This holds the `auto_summaries.v1` setting and the recap the workbench
//! shows. Recaps live on `processes` (`auto_summary`, `auto_status` and
//! friends), titles on `sessions.auto_title`.

pub mod history;
pub mod service;

pub use service::{AutoSummaries, Operation};

use axum::http::StatusCode;
use patterm_history::{History, SummaryMask};
use patterm_protocol::auto_summaries::{
    AutoSummaryDto, AutoSummarySettings, AutoSummarySettingsPatch, AutoSummaryStatus,
    SummaryProvider, SummaryProviderStatus,
};
use patterm_protocol::changes::ChangeTopic;
use patterm_protocol::harnesses::HarnessId;
use serde_json::{Value, json};
use sqlx::{SqliteConnection, SqliteExecutor};

use crate::app::App;
use crate::database::Database;
use crate::error::{AppError, AppResult};
use crate::events::{self, DataChanged};
use crate::settings::{self, Setting};

impl Setting for AutoSummarySettings {
    const KEY: &'static str = "auto_summaries.v1";
    const CHANGES: &'static [ChangeTopic] = &[ChangeTopic::Settings];
}

/// The setting as stored. A value that no longer reads, or no longer
/// passes the checks, reads as the defaults, as the TypeScript schema's
/// parse did.
pub async fn settings(db: &Database) -> AppResult<AutoSummarySettings> {
    Ok(decode(settings::read_raw(db, AutoSummarySettings::KEY).await?))
}

fn decode(stored: Option<String>) -> AutoSummarySettings {
    stored
        .and_then(|json| serde_json::from_str::<AutoSummarySettings>(&json).ok())
        .and_then(|settings| settings.validated().ok())
        .unwrap_or_default()
}

/// The setting, each provider's availability, and what this server's
/// summariser is doing.
pub async fn status(app: &App) -> AppResult<AutoSummaryStatus> {
    let settings = settings(&app.db).await?;
    let mut providers = Vec::new();
    for provider in SummaryProvider::ALL {
        providers.push(availability(app.db.read(), provider).await?);
    }
    let (in_flight, last_error, last_error_at) = app.auto_summaries.runtime();
    Ok(AutoSummaryStatus {
        settings,
        providers,
        in_flight,
        last_error,
        last_error_at,
    })
}

pub(super) fn provider_reason(provider: SummaryProvider) -> String {
    format!(
        "{} was not discovered. Install it and sign in with its native CLI.",
        provider.label()
    )
}

/// Whether discovery found a provider's CLI, read on `executor`.
async fn availability<'e, E: SqliteExecutor<'e>>(
    executor: E,
    provider: SummaryProvider,
) -> AppResult<SummaryProviderStatus> {
    let available = crate::harnesses::executable_on(executor, harness(provider))
        .await?
        .is_some();
    Ok(SummaryProviderStatus {
        provider,
        available,
        reason: (!available).then(|| provider_reason(provider)),
    })
}

pub(crate) fn harness(provider: SummaryProvider) -> HarnessId {
    match provider {
        SummaryProvider::Claude => HarnessId::Claude,
        SummaryProvider::Codex => HarnessId::Codex,
        SummaryProvider::Opencode => HarnessId::OpenCode,
    }
}

/// Changes the fields `patch` names and keeps the rest as stored now, so
/// two saves can't undo each other's fields. Turning summaries on needs the
/// provider's CLI; turning titles off clears the titles summaries gave. The
/// setting, the availability check and the title clear share one writer
/// transaction, and clients hear of each only once it commits.
pub async fn update(
    app: &App,
    patch: AutoSummarySettingsPatch,
) -> AppResult<AutoSummarySettings> {
    let mut tx = app.db.begin().await?;
    let mut refusal = None;
    let (before, after) = settings::modify_within(&mut tx, |before: &AutoSummarySettings| {
        merged(before, patch).unwrap_or_else(|message| {
            refusal = Some(message);
            before.clone()
        })
    })
    .await?;
    if let Some(message) = refusal {
        return Err(refused(message));
    }
    if after.enabled
        && let Some(reason) = availability(&mut *tx, after.provider).await?.reason
    {
        return Err(refused(reason));
    }
    let titles_cleared = !after.titles
        && sqlx::query("update sessions set auto_title = null where auto_title is not null")
            .execute(&mut *tx)
            .await?
            .rows_affected()
            > 0;
    tx.commit().await?;
    let saved = after;
    app.auto_summaries.settings_changed();
    settings::announce_change(app, &before, &saved).await;
    if titles_cleared {
        events::dispatch(
            app,
            DataChanged {
                topics: vec![ChangeTopic::Workbench],
            },
        )
        .await;
    }
    Ok(saved)
}

/// The owner wrote to an Integrated agent: enrol it, and wake the
/// scheduler if this server runs one. A prompt or goal that waits for a
/// turn still counts, as in the TypeScript service.
pub async fn user_input(app: &App, process_id: &str) -> AppResult<()> {
    let row: Option<(String, String)> = sqlx::query_as(
        "select id, kind from processes where (id = ? or pty_process_id = ?)
           and parent_process_id is null and status = 'running'",
    )
    .bind(process_id)
    .bind(process_id)
    .fetch_optional(app.db.read())
    .await?;
    let Some((process_id, kind)) = row else {
        return Ok(());
    };
    if kind == "agent" {
        sqlx::query("insert or ignore into auto_summary_enrollments values (?)")
            .bind(&process_id)
            .execute(app.db.write())
            .await?;
    }
    app.auto_summaries.touch(&process_id);
    Ok(())
}

/// Tests the summariser with the fields a settings save would apply.
pub async fn test(app: &App, patch: AutoSummarySettingsPatch) -> AppResult<Value> {
    let settings = merged(&settings(&app.db).await?, patch).map_err(refused)?;
    app.auto_summaries.test(&app.db, settings).await?;
    Ok(json!({ "ok": true }))
}

/// Inspects, rebuilds, pauses or resumes one session's recap.
pub async fn control(
    app: &App,
    session_id: &str,
    operation: &str,
    project_id: &str,
) -> AppResult<Value> {
    let operation = Operation::parse(operation)
        .ok_or_else(|| refused("Unknown summary operation.".to_owned()))?;
    app.auto_summaries
        .control(app, session_id, operation, project_id)
        .await
}

/// The stored setting with `patch` applied, or why it can't be saved. A
/// stored value that no longer passes the checks merges onto the defaults.
fn merged(
    before: &AutoSummarySettings,
    patch: AutoSummarySettingsPatch,
) -> Result<AutoSummarySettings, String> {
    let base = before.clone().validated().unwrap_or_default();
    base.merge(patch).validated()
}

pub(super) fn refused(message: impl Into<String>) -> AppError {
    AppError::http(StatusCode::UNPROCESSABLE_ENTITY, message)
}

/// The validated setting and its save epoch, captured before a provider call
/// so a later save can be detected even when the value is unchanged.
pub async fn settings_with_stamp(app: &App) -> AppResult<(AutoSummarySettings, Option<String>)> {
    let stamp = app.auto_summaries.settings_stamp();
    Ok((settings(&app.db).await?, Some(stamp)))
}

/// Admits one prepared result inside a whole history job: fresh history
/// revalidation, then one APP writer transaction for the eligibility, stale
/// CAS, cursor, recap and visible fields. The caller has already dropped its
/// history and APP readers; no provider work runs here.
pub(crate) async fn admit(
    app: &App,
    history: &History,
    admission: &history::SummaryAdmission,
) -> AppResult<Value> {
    let unchanged = || json!({ "admitted": false, "visibleChanged": false, "titled": false });
    let Some(result) = admission.take_result() else {
        return Ok(unchanged());
    };
    if admission.cancellation.is_cancelled() {
        return Ok(unchanged());
    }
    let current_settings = settings(&app.db).await?;
    if !same_settings(app, &current_settings, admission) || admission.cancellation.is_cancelled() {
        return Ok(unchanged());
    }

    // Fresh history first, then release the WAL snapshot before APP writes.
    let facts = &admission.facts;
    let summary = history::AutoSummaryHistory::new(history);
    let identity = patterm_history::SummaryIdentity {
        project_id: &facts.project_id,
        provider: &facts.source.provider,
        session_id: &facts.session_id,
        resume_id: facts.resume_id.as_deref(),
    };
    let coverage = {
        let mut snapshot = summary.snapshot().await?;
        match snapshot
            .revalidate_consumed(
                &facts.project_id,
                &identity,
                &facts.source,
                &facts.cursor,
                &facts.origin,
            )
            .await?
        {
            Some((_, coverage)) => coverage,
            None => return Ok(unchanged()),
        }
    };
    if admission.cancellation.is_cancelled() {
        return Ok(unchanged());
    }

    let now = crate::time::now_iso();
    let mut tx = app.db.begin().await?;
    // Settings can be saved again while the job waits. Re-read inside the
    // writer so the comparison is against the row this commit keeps.
    let settings = decode(settings::read_raw_in(&mut tx, AutoSummarySettings::KEY).await?);
    if !same_settings(app, &settings, admission) || admission.cancellation.is_cancelled() {
        return Ok(unchanged());
    }
    if !eligible(&mut tx, admission).await? || admission.cancellation.is_cancelled() {
        return Ok(unchanged());
    }

    // The operation's fresh mask, on the writer transaction that commits
    // beside it. No provider call is in flight and no lock spans one.
    let known = app.secrets.known_values_in(&mut tx).await?;
    let mask = SummaryMask::new(&known);
    let visible = visible_summary(&result.summary, &mask);
    if visible.is_empty() {
        return Err(empty_summary());
    }
    let Some(mut memory) = result.memory else {
        return Err(no_recap());
    };
    history::shape_memory(&mut memory, &mask);
    let recap = serde_json::to_string(&memory)
        .map_err(|_| AppError::msg("Summary memory could not be stored."))?;
    let status = result
        .status
        .as_deref()
        .and_then(|text| mask.visible_line(text, 120));
    let title = result
        .title
        .as_deref()
        .and_then(|text| mask.visible_line(text, 80));
    // The update's WHERE is the stale/paused/revision CAS; no extra read.
    let stored = sqlx::query(
        "update auto_summary_memory set position = ?, byte_offset = ?, prefix_hash = ?,
          message_hash = ?, recap = ?, revision = revision + 1, updated_at = ?,
          rebuild_end = case when ? >= rebuild_end and ? = 0 then null else rebuild_end end
         where project_id = ? and provider = ? and native_id = ? and revision = ?
          and stale = 0 and paused = 0",
    )
    .bind(facts.cursor.position)
    .bind(facts.cursor.byte_offset)
    .bind(&facts.cursor.prefix_hash)
    .bind(&facts.cursor.message_hash)
    .bind(&recap)
    .bind(&now)
    .bind(facts.cursor.position)
    .bind(facts.cursor.byte_offset)
    .bind(&facts.project_id)
    .bind(&facts.source.provider)
    .bind(&facts.source.native_id)
    .bind(facts.revision)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    if stored == 0 {
        return Ok(unchanged());
    }
    let (admitted, visible_changed, titled) = if matches!(coverage, history::Coverage::CatchingUp) {
        (true, false, false)
    } else {
        sqlx::query(
            "update processes set auto_summary = ?, auto_status = ?, auto_summary_at = ?,
              auto_summary_provider = ?, auto_summary_model = ?, auto_summary_coverage = ?
             where id = ?",
        )
        .bind(&visible)
        .bind(status.as_deref())
        .bind(&now)
        .bind(settings.provider.as_str())
        .bind(settings.models.of(settings.provider))
        .bind(coverage.as_str())
        .bind(&facts.process_id)
        .execute(&mut *tx)
        .await?;
        let titled = if settings.titles {
            match title.as_deref() {
                Some(title) => {
                    sqlx::query(
                        "update sessions set auto_title = ?
                         where id = ? and auto_title is not ?",
                    )
                    .bind(title)
                    .bind(&facts.session_id)
                    .bind(title)
                    .execute(&mut *tx)
                    .await?
                    .rows_affected()
                        > 0
                }
                None => false,
            }
        } else {
            false
        };
        (true, true, titled)
    };
    if !admission.cancellation.claim_commit() {
        return Ok(unchanged());
    }
    tx.commit().await?;

    if admitted {
        // The commit already happened.
        events::dispatch(
            app,
            DataChanged {
                topics: vec![ChangeTopic::Workbench],
            },
        )
        .await;
        if titled {
            events::dispatch(
                app,
                DataChanged {
                    topics: vec![ChangeTopic::History],
                },
            )
            .await;
        }
    }
    Ok(json!({
        "admitted": admitted,
        "visibleChanged": visible_changed,
        "titled": titled
    }))
}

fn no_recap() -> AppError {
    AppError::msg("Summary returned no internal recap.")
}

fn empty_summary() -> AppError {
    AppError::msg("Summary result was empty.")
}

fn same_settings(
    app: &App,
    settings: &AutoSummarySettings,
    admission: &history::SummaryAdmission,
) -> bool {
    let stamp = app.auto_summaries.settings_stamp();
    settings.enabled
        && *settings == admission.facts.settings
        && admission.facts.settings_stamp.as_deref() == Some(stamp.as_str())
}

/// The exact thread scope from the TypeScript eligible query, plus the
/// enrollment and newer-session checks its thread sweep applies: only an
/// enrolled agent counts, and a newer session for the same project, harness
/// and native resume ID supersedes this one even in another process.
async fn eligible(
    tx: &mut SqliteConnection,
    admission: &history::SummaryAdmission,
) -> AppResult<bool> {
    let facts = &admission.facts;
    let found: Option<i64> = sqlx::query_scalar(
        "select 1 from processes p join sessions s on s.process_id = p.id
         where p.id = ? and p.project_id = ? and s.project_id = p.project_id
           and p.kind = 'agent'
           and p.parent_process_id is null and p.status != 'closed'
           and p.activity not in ('permission', 'question')
           and exists (select 1 from auto_summary_enrollments e where e.process_id = p.id)
           and s.id = ? and s.resume_id is ? and s.harness = ?
           and s.id = (select id from sessions where process_id = p.id
                        order by started_at desc, rowid desc limit 1)
           and not exists (
             select 1 from sessions newer
             where s.resume_id is not null and newer.resume_id = s.resume_id
               and newer.project_id = s.project_id and newer.harness = s.harness
               and (newer.started_at > s.started_at
                 or (newer.started_at = s.started_at and newer.rowid > s.rowid)))",
    )
    .bind(&facts.process_id)
    .bind(&facts.project_id)
    .bind(&facts.session_id)
    .bind(facts.resume_id.as_deref())
    .bind(&facts.source.provider)
    .fetch_optional(tx)
    .await?;
    Ok(found.is_some())
}

/// Masks and bounds the visible summary once, then keeps its trimmed last 100 lines.
fn visible_summary(text: &str, mask: &SummaryMask) -> String {
    let shaped = mask.shape(text, 600);
    let lines: Vec<&str> = shaped.split('\n').collect();
    let tail = if lines.len() > 100 {
        lines[lines.len() - 100..].join("\n")
    } else {
        shaped
    };
    tail.trim().to_owned()
}

/// A session's recap from its process's columns, when it has one.
pub fn recap(
    text: Option<String>,
    at: Option<String>,
    provider: Option<String>,
    model: Option<String>,
    coverage: Option<String>,
    status: Option<String>,
) -> Option<AutoSummaryDto> {
    Some(AutoSummaryDto {
        text: text?,
        generated_at: at?,
        provider: provider?,
        model: model?,
        coverage,
        status,
    })
}
