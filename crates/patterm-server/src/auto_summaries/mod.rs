//! Automatic summaries (TypeScript `AutoSummaryService`): a harness CLI
//! recaps each agent's conversation and names agents nobody has named.
//!
//! This holds the `auto_summaries.v1` setting and the recap the workbench
//! shows. Recaps live on `processes` (`auto_summary`, `auto_status` and
//! friends), titles on `sessions.auto_title`.

pub mod history;
pub mod service;

pub use service::{AutoSummaries, Operation};

use laravel::db;
use laravel::db::AnyTransaction;
use patterm_history::{History, SummaryMask};
use patterm_protocol::auto_summaries::{
    AutoSummaryDto, AutoSummarySettings, AutoSummarySettingsPatch, AutoSummaryStatus,
    SummaryProvider, SummaryProviderStatus,
};
use patterm_protocol::changes::ChangeTopic;
use patterm_protocol::harnesses::HarnessId;
use serde_json::{Value, json};

use crate::database::{APP, APP_READ};
use crate::events::DataChanged;
use crate::settings::Setting;

impl Setting for AutoSummarySettings {
    const KEY: &'static str = "auto_summaries.v1";
    const CHANGES: &'static [ChangeTopic] = &[ChangeTopic::Settings];
}

/// Monotonic per-setting save stamp, bumped by every successful save, even
/// one that keeps the same value. It is small, auto-summary-specific state in
/// the settings table, not a schema or generic settings change.
const SAVE_STAMP: &str = "auto_summaries.revision.v1";

/// The setting as stored. A value that no longer reads, or no longer
/// passes the checks, reads as the defaults, as the TypeScript schema's
/// parse did.
pub async fn settings() -> laravel::Result<AutoSummarySettings> {
    Ok(decode(
        crate::settings::read_raw(AutoSummarySettings::KEY).await?,
    ))
}

fn decode(stored: Option<String>) -> AutoSummarySettings {
    stored
        .and_then(|json| serde_json::from_str::<AutoSummarySettings>(&json).ok())
        .and_then(|settings| settings.validated().ok())
        .unwrap_or_default()
}

/// The setting, each provider's availability, and what this server's
/// summariser is doing.
pub async fn status() -> laravel::Result<AutoSummaryStatus> {
    let settings = settings().await?;
    let mut providers = Vec::new();
    for provider in SummaryProvider::ALL {
        providers.push(availability(APP_READ, provider).await?);
    }
    let (in_flight, last_error, last_error_at) = match laravel::resolve::<AutoSummaries>().await {
        Ok(summaries) => summaries.runtime(),
        Err(_) => (0, None, None),
    };
    Ok(AutoSummaryStatus {
        settings,
        providers,
        in_flight,
        last_error,
        last_error_at,
    })
}

/// Whether discovery found a provider's CLI, read on `connection`.
async fn availability(
    connection: &str,
    provider: SummaryProvider,
) -> laravel::Result<SummaryProviderStatus> {
    let available = crate::harnesses::executable_on(connection, harness(provider))
        .await?
        .is_some();
    Ok(SummaryProviderStatus {
        provider,
        available,
        reason: (!available).then(|| {
            format!(
                "{} was not discovered. Install it and sign in with its native CLI.",
                provider.label()
            )
        }),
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
pub async fn update(patch: AutoSummarySettingsPatch) -> laravel::Result<AutoSummarySettings> {
    let (before, saved, titles_cleared) = db::transaction(async |tx| {
        let mut refusal = None;
        let (before, after) = crate::settings::modify_within(|before: &AutoSummarySettings| {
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
            && let Some(reason) = availability(APP, after.provider).await?.reason
        {
            return Err(refused(reason));
        }
        let titles_cleared = !after.titles
            && db::connection(APP)?
                .query("update sessions set auto_title = null where auto_title is not null")
                .statement()
                .await?
                .rows_affected()
                > 0;
        // TypeScript invalidates in-flight results on every successful save,
        // including one that leaves the value identical.
        let current: Option<String> = tx
            .query("select value from settings where key = ?")
            .bind(SAVE_STAMP)
            .scalar()
            .await?;
        let next = match current {
            Some(value) => value
                .parse::<i64>()
                .ok()
                .and_then(|stamp| stamp.checked_add(1))
                .ok_or_else(stamp_invalid)?,
            None => 1,
        };
        crate::settings::write_raw_in(tx, SAVE_STAMP, &next.to_string()).await?;
        Ok((before, after, titles_cleared))
    })
    .await?;
    crate::settings::announce_change(&before, &saved).await?;
    if let Ok(summaries) = laravel::resolve::<AutoSummaries>().await {
        summaries.settings_changed();
    }
    if titles_cleared {
        DataChanged {
            topics: vec![ChangeTopic::Workbench],
        }
        .dispatch()
        .await?;
    }
    Ok(saved)
}

/// The owner wrote to an Integrated agent: enrol it, and wake the
/// scheduler if this server runs one. A prompt or goal that waits for a
/// turn still counts, as in the TypeScript service.
pub async fn user_input(process_id: &str) -> laravel::Result<()> {
    let row: Option<(String, String)> = db::connection(APP_READ)?
        .query(
            "select id, kind from processes where (id = ? or pty_process_id = ?)
               and parent_process_id is null and status = 'running'",
        )
        .bind(process_id)
        .bind(process_id)
        .select_one_as::<(String, String)>()
        .await?;
    let Some((process_id, kind)) = row else {
        return Ok(());
    };
    if kind == "agent" {
        db::connection(APP)?
            .query("insert or ignore into auto_summary_enrollments values (?)")
            .bind(&process_id)
            .statement()
            .await?;
    }
    if let Ok(summaries) = laravel::resolve::<AutoSummaries>().await {
        summaries.touch(&process_id);
    }
    Ok(())
}

/// Tests the summariser with the fields a settings save would apply.
pub async fn test(patch: AutoSummarySettingsPatch) -> laravel::Result<Value> {
    let settings = merged(&settings().await?, patch).map_err(refused)?;
    let summaries = laravel::resolve::<AutoSummaries>().await?;
    summaries.test(settings).await?;
    Ok(json!({ "ok": true }))
}

/// Inspects, rebuilds, pauses or resumes one session's recap.
pub async fn control(
    session_id: &str,
    operation: &str,
    project_id: &str,
) -> laravel::Result<Value> {
    let operation = Operation::parse(operation)
        .ok_or_else(|| refused("Unknown summary operation.".to_owned()))?;
    let summaries = laravel::resolve::<AutoSummaries>().await?;
    summaries.control(session_id, operation, project_id).await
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

fn refused(message: String) -> laravel::Error {
    laravel::abort_with(laravel::http::StatusCode::UNPROCESSABLE_ENTITY, message)
}

/// The validated setting and its save stamp, captured before a provider call
/// so a later save can be detected even when the value is unchanged.
pub async fn settings_with_stamp() -> laravel::Result<(AutoSummarySettings, Option<String>)> {
    let (stored, stamp) = stored_settings(APP_READ).await?;
    Ok((decode(stored), stamp))
}

/// Both rows in one statement, so a concurrent save cannot pair a value with
/// another save's stamp.
async fn stored_settings(connection: &str) -> laravel::Result<(Option<String>, Option<String>)> {
    Ok(db::connection(connection)?
        .query(
            "select (select value from settings where key = ?),
              (select value from settings where key = ?)",
        )
        .bind(AutoSummarySettings::KEY)
        .bind(SAVE_STAMP)
        .select_one_as::<(Option<String>, Option<String>)>()
        .await?
        .unwrap_or((None, None)))
}

async fn stored_settings_in(
    tx: &mut AnyTransaction<'_>,
) -> laravel::Result<(Option<String>, Option<String>)> {
    Ok(tx
        .query(
            "select (select value from settings where key = ?),
              (select value from settings where key = ?)",
        )
        .bind(AutoSummarySettings::KEY)
        .bind(SAVE_STAMP)
        .select_one_as::<(Option<String>, Option<String>)>()
        .await?
        .unwrap_or((None, None)))
}

/// Admits one prepared result inside a whole history job: fresh history
/// revalidation, then one APP writer transaction for the eligibility, stale
/// CAS, cursor, recap and visible fields. The caller has already dropped its
/// history and APP readers; no provider work runs here.
pub(crate) async fn admit(
    history: &History,
    admission: &history::SummaryAdmission,
) -> laravel::Result<Value> {
    let unchanged = || json!({ "admitted": false, "visibleChanged": false, "titled": false });
    let Some(result) = admission.take_result() else {
        return Ok(unchanged());
    };
    if admission.cancelled() {
        return Ok(unchanged());
    }
    let (stored, stamp) = stored_settings(APP_READ).await?;
    if !same_settings(&decode(stored), stamp.as_deref(), admission) || admission.cancelled() {
        return Ok(unchanged());
    }

    // Fresh history first, then release the WAL snapshot before APP writes.
    let summary = history::AutoSummaryHistory::new(history);
    let identity = patterm_history::SummaryIdentity {
        project_id: admission.project_id(),
        provider: admission.provider(),
        session_id: admission.session_id(),
        resume_id: admission.resume_id(),
    };
    let coverage = {
        let mut snapshot = summary.snapshot().await?;
        match snapshot
            .revalidate_consumed(
                admission.project_id(),
                &identity,
                admission.source(),
                admission.cursor(),
                admission.origin(),
            )
            .await?
        {
            Some((_, coverage)) => coverage,
            None => return Ok(unchanged()),
        }
    };
    if admission.cancelled() {
        return Ok(unchanged());
    }

    let secrets = laravel::resolve::<crate::secrets::Secrets>().await?;
    let now = crate::time::now_iso();
    let (admitted, visible_changed, titled) = db::transaction(async move |tx| {
        // Settings can be saved again while the job waits. Re-read inside the
        // writer so the comparison is against the row this commit keeps.
        let (stored, stamp) = stored_settings_in(tx).await?;
        let settings = decode(stored);
        if !same_settings(&settings, stamp.as_deref(), admission) || admission.cancelled() {
            return Ok((false, false, false));
        }
        if !eligible(tx, admission).await? || admission.cancelled() {
            return Ok((false, false, false));
        }

        // The operation's fresh mask, on the writer transaction that commits
        // beside it. No provider call is in flight and no lock spans one.
        let known = secrets.known_values_in(tx).await?;
        let mask = SummaryMask::new(&known);
        let mut result = result;
        let raw_summary = result.summary.clone();
        let raw_title = result.title.clone();
        let raw_status = result.status.clone();
        summary.shape_result(&mut result, &mask)?;
        let Some(memory) = result.memory.clone() else {
            return Err(no_recap());
        };
        let recap = serde_json::to_string(&memory)
            .map_err(|_| laravel::Error::msg("Summary memory could not be stored."))?;
        let visible = visible_summary(&raw_summary, &mask);
        if visible.is_empty() {
            return Err(empty_summary());
        }
        let status = raw_status
            .as_deref()
            .and_then(|text| mask.visible_line(text, 120));
        let title = raw_title
            .as_deref()
            .and_then(|text| mask.visible_line(text, 80));
        // The update's WHERE is the stale/paused/revision CAS; no extra read.
        let stored = tx
            .query(
                "update auto_summary_memory set position = ?, byte_offset = ?, prefix_hash = ?,
                  message_hash = ?, recap = ?, revision = revision + 1, updated_at = ?,
                  rebuild_end = case when ? >= rebuild_end and ? = 0 then null else rebuild_end end
                 where project_id = ? and provider = ? and native_id = ? and revision = ?
                  and stale = 0 and paused = 0",
            )
            .bind(admission.cursor().position)
            .bind(admission.cursor().byte_offset)
            .bind(&admission.cursor().prefix_hash)
            .bind(&admission.cursor().message_hash)
            .bind(&recap)
            .bind(&now)
            .bind(admission.cursor().position)
            .bind(admission.cursor().byte_offset)
            .bind(admission.project_id())
            .bind(admission.provider())
            .bind(&admission.source().native_id)
            .bind(admission.revision())
            .statement()
            .await?
            .rows_affected();
        if stored == 0 {
            return Ok((false, false, false));
        }
        if matches!(coverage, history::Coverage::CatchingUp) {
            if !admission.claim_commit() {
                return Err(cancelled());
            }
            return Ok((true, false, false));
        }
        tx.query(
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
        .bind(admission.process_id())
        .statement()
        .await?;
        let titled = if settings.titles {
            match title.as_deref() {
                Some(title) => {
                    tx.query(
                        "update sessions set auto_title = ?
                         where id = ? and auto_title is not ?",
                    )
                    .bind(title)
                    .bind(admission.session_id())
                    .bind(title)
                    .statement()
                    .await?
                    .rows_affected()
                        > 0
                }
                None => false,
            }
        } else {
            false
        };
        if !admission.claim_commit() {
            return Err(cancelled());
        }
        Ok((true, true, titled))
    })
    .await?;

    if admitted {
        // The commit already happened; a failed notification is a warning, not
        // a failed result.
        if (DataChanged {
            topics: vec![ChangeTopic::Workbench],
        })
        .dispatch()
        .await
        .is_err()
        {
            tracing::warn!("summary admission event failed");
        }
        if titled
            && (DataChanged {
                topics: vec![ChangeTopic::History],
            })
            .dispatch()
            .await
            .is_err()
        {
            tracing::warn!("summary title event failed");
        }
    }
    Ok(json!({
        "admitted": admitted,
        "visibleChanged": visible_changed,
        "titled": titled
    }))
}

fn stamp_invalid() -> laravel::Error {
    laravel::Error::msg("Summary settings save stamp is invalid.")
}

fn cancelled() -> laravel::Error {
    laravel::Error::msg("Summary cancelled.")
}

fn no_recap() -> laravel::Error {
    laravel::Error::msg("Summary returned no internal recap.")
}

fn empty_summary() -> laravel::Error {
    laravel::Error::msg("Summary result was empty.")
}

fn same_settings(
    settings: &AutoSummarySettings,
    stamp: Option<&str>,
    admission: &history::SummaryAdmission,
) -> bool {
    settings.enabled && settings == admission.settings() && admission.settings_stamp() == stamp
}

/// The exact thread scope from the TypeScript eligible query, plus the
/// enrollment and newer-session checks its thread sweep applies: only an
/// enrolled agent counts, and a newer session for the same project, harness
/// and native resume ID supersedes this one even in another process.
async fn eligible(
    tx: &mut AnyTransaction<'_>,
    admission: &history::SummaryAdmission,
) -> laravel::Result<bool> {
    let found: Option<i64> = tx
        .query(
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
        .bind(admission.process_id())
        .bind(admission.project_id())
        .bind(admission.session_id())
        .bind(admission.resume_id())
        .bind(admission.harness())
        .scalar()
        .await?;
    Ok(found.is_some())
}

/// The TypeScript visible summary shape: shape the original, keep its last
/// hundred lines, then apply one final bounded shape to the trimmed tail.
fn visible_summary(text: &str, mask: &SummaryMask) -> String {
    let shaped = mask.shape(text, 600);
    let lines: Vec<&str> = shaped.split('\n').collect();
    let tail = if lines.len() > 100 {
        lines[lines.len() - 100..].join("\n")
    } else {
        shaped
    };
    mask.shape(tail.trim(), 600)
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
