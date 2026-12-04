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

use laravel::db;
use patterm_protocol::auto_summaries::{
    AutoSummaryDto, AutoSummarySettings, AutoSummarySettingsPatch, AutoSummaryStatus,
    SummaryProvider, SummaryProviderStatus,
};
use patterm_protocol::changes::ChangeTopic;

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
    let reader = db::connection(APP_READ)?;
    let mut providers = Vec::new();
    for provider in SummaryProvider::ALL {
        let path: Option<String> = reader
            .query(DISCOVERED)
            .bind(provider.as_str())
            .scalar()
            .await?;
        providers.push(availability(provider, path));
    }
    Ok(AutoSummaryStatus {
        settings,
        providers,
        in_flight: 0,
        last_error: None,
        last_error_at: None,
    })
}

/// The executable the last discovery found for a provider.
const DISCOVERED: &str = "select executable_path from harness_installations
     where harness = ? and status = 'available' and trim(executable_path) != ''
     order by last_checked_at desc limit 1";

fn availability(provider: SummaryProvider, path: Option<String>) -> SummaryProviderStatus {
    let available = path.is_some();
    SummaryProviderStatus {
        provider,
        available,
        reason: (!available).then(|| {
            format!(
                "{} was not discovered. Install it and sign in with its native CLI.",
                provider.label()
            )
        }),
    }
}

/// Changes the fields `patch` names and keeps the rest as stored now,
/// through [`settings::modify`](crate::settings::modify), so two saves can't
/// undo each other's fields. Turning summaries on needs the provider's CLI;
/// turning titles off clears the titles summaries gave.
///
/// Availability is read before the merge, from the reader: it is discovery's
/// state, not this setting's, and a CLI can vanish just after any check, so
/// the runner checks again when it starts one.
pub async fn update(patch: AutoSummarySettingsPatch) -> laravel::Result<AutoSummarySettings> {
    let reader = db::connection(APP_READ)?;
    let mut discovered = Vec::new();
    for provider in SummaryProvider::ALL {
        let path: Option<String> = reader
            .query(DISCOVERED)
            .bind(provider.as_str())
            .scalar()
            .await?;
        discovered.push(availability(provider, path));
    }
    let mut refusal = None;
    let (_, saved) = crate::settings::modify(|before: &AutoSummarySettings| {
        match merged(before, patch, &discovered) {
            Ok(after) => after,
            Err(message) => {
                refusal = Some(message);
                before.clone()
            }
        }
    })
    .await?;
    if let Some(message) = refusal {
        return Err(refused(message));
    }
    if !saved.titles {
        let cleared = db::connection(APP)?
            .query("update sessions set auto_title = null where auto_title is not null")
            .statement()
            .await?
            .rows_affected();
        if cleared > 0 {
            titles_changed();
            DataChanged {
                topics: vec![ChangeTopic::Workbench],
            }
            .dispatch()
            .await?;
        }
    }
    Ok(saved)
}

/// The stored setting with `patch` applied, or why it can't be saved. A
/// stored value that no longer passes the checks merges onto the defaults.
fn merged(
    before: &AutoSummarySettings,
    patch: AutoSummarySettingsPatch,
    discovered: &[SummaryProviderStatus],
) -> Result<AutoSummarySettings, String> {
    let base = before.clone().validated().unwrap_or_default();
    let after = base.merge(patch).validated()?;
    if after.enabled
        && let Some(reason) = discovered
            .iter()
            .find(|status| status.provider == after.provider)
            .and_then(|status| status.reason.clone())
    {
        return Err(reason);
    }
    Ok(after)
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
