//! Automatic summaries (TypeScript `AutoSummaryService`): a harness CLI
//! recaps each agent's conversation and names agents nobody has named.
//!
//! This holds the `auto_summaries.v1` setting and the recap the workbench
//! shows. Recaps live on `processes` (`auto_summary`, `auto_status` and
//! friends), titles on `sessions.auto_title`.
//!
//! Two writes belong to code that hasn't landed and go through seams here:
//! summary token usage ([`record_usage`]), whose `auto_summary_usage` table
//! usage owns, and copying generated titles into history ([`titles_changed`]).

pub mod history;

use laravel::db;
use patterm_protocol::auto_summaries::{
    AutoSummaryDto, AutoSummarySettings, AutoSummarySettingsPatch, AutoSummaryStatus,
    SummaryProvider, SummaryProviderStatus,
};
use patterm_protocol::changes::ChangeTopic;
use patterm_protocol::harnesses::HarnessId;

use crate::database::{APP, APP_READ};
use crate::events::DataChanged;
use crate::settings::Setting;

impl Setting for AutoSummarySettings {
    const KEY: &'static str = "auto_summaries.v1";
    const CHANGES: &'static [ChangeTopic] = &[ChangeTopic::Settings];
}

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

/// The setting, each provider's availability, and what the summariser is
/// doing. Nothing summarises yet, so nothing is in flight.
pub async fn status() -> laravel::Result<AutoSummaryStatus> {
    let settings = settings().await?;
    let mut providers = Vec::new();
    for provider in SummaryProvider::ALL {
        providers.push(availability(APP_READ, provider).await?);
    }
    Ok(AutoSummaryStatus {
        settings,
        providers,
        in_flight: 0,
        last_error: None,
        last_error_at: None,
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

fn harness(provider: SummaryProvider) -> HarnessId {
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
    let (before, saved, titles_cleared) = db::transaction(async |_| {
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
        Ok((before, after, titles_cleared))
    })
    .await?;
    crate::settings::announce_change(&before, &saved).await?;
    if titles_cleared {
        titles_changed();
        DataChanged {
            topics: vec![ChangeTopic::Workbench],
        }
        .dispatch()
        .await?;
    }
    Ok(saved)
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

/// Records a summary call's token usage (TypeScript
/// `AutoSummaryUsageService.record`). A seam: `auto_summary_usage` belongs
/// to usage, which isn't on integration yet, so this records nothing until
/// usage wires it.
#[allow(dead_code, clippy::unused_async)]
pub async fn record_usage(
    _provider: SummaryProvider,
    _model: &str,
    _output: &str,
    _project_id: Option<&str>,
) -> laravel::Result<()> {
    Ok(())
}

/// Generated titles changed, so history's copy is stale (TypeScript
/// `historyImportQueue.syncTitles`). A seam: the history title sync isn't on
/// integration yet, so this does nothing until it lands.
pub fn titles_changed() {}
