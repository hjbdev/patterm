//! `GET /api/settings/semantic-search` and its install and cancel routes.
//! These are owner-local: semantic search and its model stay on this host,
//! so the routes are registered outside the relay group.

use std::sync::Arc;

use axum::http::StatusCode;
use laravel::http::Json;
use laravel::routing::Router;
use patterm_history::semantic::{
    EmbeddingCounts, MODEL_BYTES, MODEL_CARD_URL, MODEL_DIMENSIONS, MODEL_LABEL, MODEL_LICENSE,
    MODEL_QUANTIZATION,
};
use patterm_protocol::semantic::{
    SemanticIndexCounts, SemanticIndexState, SemanticIndexStatus, SemanticModelInstall,
    SemanticModelRequest, SemanticModelStatus, SemanticRemoveRequest, SemanticSearchStatus,
    SemanticSearchUpdate,
};

use super::ApiJson;
use crate::history::model_installer::{InstallState, Installer};
use crate::history::semantic::{IndexState, SemanticSearchSettings};
use crate::history::{HistoryService, Running};

pub fn routes(route: &mut Router) {
    route.get("/settings/semantic-search", show);
    route.put("/settings/semantic-search", update);
    route.post("/settings/semantic-search/install", install);
    route.post("/settings/semantic-search/cancel", cancel);
    route.post("/settings/semantic-search/rebuild", rebuild);
    route.post("/settings/semantic-search/remove", remove);
}

async fn running() -> laravel::Result<Arc<Running>> {
    laravel::resolve::<HistoryService>().await?.get()
}

async fn show() -> laravel::Result<Json<SemanticSearchStatus>> {
    let running = running().await?;
    Ok(Json(status(&running).await?))
}

/// Starts the download only because the owner asked. The installer owns the
/// work in a Laravel task, so the response does not wait for it.
async fn install(
    ApiJson(_): ApiJson<SemanticModelRequest>,
) -> laravel::Result<Json<SemanticSearchStatus>> {
    let running = running().await?;
    let _ = running.semantic.installer().start();
    Ok(Json(status(&running).await?))
}

async fn cancel(
    ApiJson(_): ApiJson<SemanticModelRequest>,
) -> laravel::Result<Json<SemanticSearchStatus>> {
    let running = running().await?;
    running.semantic.installer().cancel();
    Ok(Json(status(&running).await?))
}

async fn rebuild(
    ApiJson(_): ApiJson<SemanticModelRequest>,
) -> laravel::Result<Json<SemanticSearchStatus>> {
    let running = running().await?;
    running
        .semantic
        .rebuild()
        .await
        .map_err(|error| laravel::abort_with(StatusCode::UNPROCESSABLE_ENTITY, error))?;
    Ok(Json(status(&running).await?))
}

async fn remove(
    ApiJson(input): ApiJson<SemanticRemoveRequest>,
) -> laravel::Result<Json<SemanticSearchStatus>> {
    if !input.confirmed {
        return Err(laravel::abort_with(
            StatusCode::UNPROCESSABLE_ENTITY,
            "confirmed must be true",
        ));
    }
    let running = running().await?;
    running
        .semantic
        .remove()
        .await
        .map_err(laravel::Error::msg)?;
    Ok(Json(status(&running).await?))
}

/// Turns semantic search on only with a verified model; turning it off is
/// always allowed. The existing settings writer announces the change after
/// its write, and the running worker is woken without downloading anything.
async fn update(
    ApiJson(input): ApiJson<SemanticSearchUpdate>,
) -> laravel::Result<Json<SemanticSearchStatus>> {
    let running = running().await?;
    if input.enabled && !running.semantic.installer().installed() {
        return Err(laravel::abort_with(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Install the embedding model before turning on semantic search",
        ));
    }
    crate::settings::update(SemanticSearchSettings {
        enabled: input.enabled,
    })
    .await?;
    running.semantic.wake();
    Ok(Json(status(&running).await?))
}

async fn status(running: &Running) -> laravel::Result<SemanticSearchStatus> {
    let enabled = crate::settings::read::<SemanticSearchSettings>()
        .await?
        .enabled;
    let (index, error) = running.semantic.index_state();
    let counts = running.semantic.counts().await;
    Ok(SemanticSearchStatus {
        enabled,
        model: model_status(running.semantic.installer()),
        index: SemanticIndexStatus {
            state: index.into(),
            counts: counts.map(index_counts),
            error,
        },
        threads: running.semantic.threads(),
    })
}

fn model_status(installer: &Installer) -> SemanticModelStatus {
    let install = install_status(installer.installed(), installer.state());
    SemanticModelStatus {
        label: MODEL_LABEL.to_owned(),
        quantization: MODEL_QUANTIZATION.to_owned(),
        bytes: MODEL_BYTES,
        license: MODEL_LICENSE.to_owned(),
        model_card_url: MODEL_CARD_URL.to_owned(),
        dimensions: MODEL_DIMENSIONS,
        install,
    }
}

/// A verified file wins over a stale progress state, as after a TypeScript
/// install this process has not downloaded. A cached `Installed` is not
/// trusted once the disk check says otherwise; live progress and errors are
/// reported as they are.
fn install_status(installed: bool, state: InstallState) -> SemanticModelInstall {
    if installed {
        return SemanticModelInstall::Installed;
    }
    match state {
        InstallState::Installed => SemanticModelInstall::Absent,
        other => other.into(),
    }
}

impl From<InstallState> for SemanticModelInstall {
    fn from(state: InstallState) -> Self {
        match state {
            InstallState::Absent => Self::Absent,
            InstallState::Downloading {
                received_bytes,
                total_bytes,
            } => Self::Downloading {
                received_bytes,
                total_bytes,
            },
            InstallState::Verifying => Self::Verifying,
            InstallState::Installed => Self::Installed,
            InstallState::Error { error } => Self::Error { error },
        }
    }
}

impl From<IndexState> for SemanticIndexState {
    fn from(state: IndexState) -> Self {
        match state {
            IndexState::Off => Self::Off,
            IndexState::Loading => Self::Loading,
            IndexState::Indexing => Self::Indexing,
            IndexState::Waiting => Self::Waiting,
            IndexState::Idle => Self::Idle,
            IndexState::Error => Self::Error,
        }
    }
}

fn index_counts(counts: EmbeddingCounts) -> SemanticIndexCounts {
    SemanticIndexCounts {
        conversations: counts.conversations,
        indexed: counts.indexed,
        pending: counts.pending,
        failed: counts.failed,
        passages: counts.passages,
        last_error: counts.last_error,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stale_installed_state_without_a_model_reads_as_absent() {
        assert!(matches!(
            install_status(false, InstallState::Installed),
            SemanticModelInstall::Absent
        ));
        assert!(matches!(
            install_status(
                false,
                InstallState::Downloading {
                    received_bytes: 3,
                    total_bytes: 5,
                }
            ),
            SemanticModelInstall::Downloading {
                received_bytes: 3,
                total_bytes: 5,
            }
        ));
        assert!(matches!(
            install_status(false, InstallState::Verifying),
            SemanticModelInstall::Verifying
        ));
        assert!(matches!(
            install_status(
                false,
                InstallState::Error {
                    error: "bad".to_owned(),
                }
            ),
            SemanticModelInstall::Error { .. }
        ));
        // A verified file wins over an error left by an earlier attempt.
        assert!(matches!(
            install_status(
                true,
                InstallState::Error {
                    error: "old".to_owned(),
                }
            ),
            SemanticModelInstall::Installed
        ));
    }
}
