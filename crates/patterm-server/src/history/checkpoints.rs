//! Turn-end checkpoints for imported history (TypeScript
//! `IntegratedHistoryCheckpoints`): when an Integrated turn leaves a busy
//! state, flush its provider so the turn reaches history without waiting for
//! the watcher's debounce. The flush only asks the watcher for an import;
//! reading and writing history stay off this path.

use laravel::db;
use laravel::event::Event;
use patterm_history::Provider;

use super::HistoryService;
use crate::database::APP_READ;
use crate::events::ActivityChanged;

const BUSY: [&str; 2] = ["working", "thinking"];

/// Listens to `ActivityChanged`. A turn that ends, stops for the user or
/// waits on a permission flushes the session's provider; a turn that is
/// still busy, or a process with no imported provider, does nothing.
pub async fn activity_changed(event: Event<ActivityChanged>) {
    let change = &*event;
    if !busy(&change.previous) || busy(&change.activity) {
        return;
    }
    let provider = match provider_for(&change.process_id).await {
        Ok(Some(provider)) => provider,
        Ok(None) => return,
        Err(error) => {
            tracing::warn!(process = %change.process_id, %error, "a turn's history provider could not be read");
            return;
        }
    };
    let service = match laravel::resolve::<HistoryService>().await {
        Ok(service) => service,
        Err(error) => {
            tracing::warn!(%error, "the history service is missing");
            return;
        }
    };
    match service.get() {
        Ok(running) => running.flush(provider),
        // History opens after the app database. A turn before it, or one
        // without history, is covered by the startup or watcher import.
        Err(error) => tracing::debug!(
            process = %change.process_id,
            %error,
            "history is not open; no turn checkpoint"
        ),
    }
}

fn busy(activity: &str) -> bool {
    BUSY.contains(&activity)
}

/// The imported provider of the session running `process_id`, as
/// TypeScript's listener read it from `sessions.harness`.
async fn provider_for(process_id: &str) -> laravel::Result<Option<Provider>> {
    let harness: Option<Option<String>> = db::connection(APP_READ)?
        .query("select harness from sessions where process_id = ? or id = ? limit 1")
        .bind(process_id)
        .bind(process_id)
        .scalar()
        .await?;
    Ok(harness.flatten().and_then(|harness| {
        serde_json::from_value::<Provider>(serde_json::Value::String(harness)).ok()
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn busy_states_match_the_typescript_listener() {
        for activity in BUSY {
            assert!(busy(activity));
        }
        for activity in ["idle", "error", "permission", "question", "unknown"] {
            assert!(!busy(activity), "{activity}");
        }
    }
}
