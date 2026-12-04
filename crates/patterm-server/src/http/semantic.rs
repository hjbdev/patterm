//! `GET /api/settings/semantic-search` and its install and cancel routes.
//! These are owner-local: semantic search and its model stay on this host,
//! so the routes are registered outside the relay group.

use std::sync::Arc;

use laravel::http::Json;
use laravel::routing::Router;
use patterm_history::semantic::{
    EmbeddingCounts, MODEL_BYTES, MODEL_CARD_URL, MODEL_DIMENSIONS, MODEL_LABEL, MODEL_LICENSE,
    MODEL_QUANTIZATION,
};
use patterm_protocol::semantic::{
    SemanticIndexCounts, SemanticIndexState, SemanticIndexStatus, SemanticModelInstall,
    SemanticModelRequest, SemanticModelStatus, SemanticSearchStatus,
};

use super::ApiJson;
use crate::history::model_installer::{InstallState, Installer};
use crate::history::semantic::{IndexState, SemanticSearchSettings};
use crate::history::{HistoryService, Running};

pub fn routes(route: &mut Router) {
    route.get("/settings/semantic-search", show);
    route.post("/settings/semantic-search/install", install);
    route.post("/settings/semantic-search/cancel", cancel);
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
    running.semantic.installer().start(|| {});
    Ok(Json(status(&running).await?))
}

async fn cancel(
    ApiJson(_): ApiJson<SemanticModelRequest>,
) -> laravel::Result<Json<SemanticSearchStatus>> {
    let running = running().await?;
    running.semantic.installer().cancel();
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
    // A verified file wins over a stale progress state, as after a TypeScript
    // install this process has not downloaded.
    let install = if installer.installed() {
        SemanticModelInstall::Installed
    } else {
        installer.state().into()
    };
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
