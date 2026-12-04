//! The model on the CPU, with one context for indexing and one for queries,
//! so a search does not wait behind a backfill batch.

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::time::Instant;

use patterm_llama::{Context, Model};

use super::model::{DOCUMENT_PROMPT, QUERY_PROMPT, prepare};
use crate::Result;

const DOCUMENT_CONTEXT_TOKENS: u16 = 1_024;
const QUERY_CONTEXT_TOKENS: u16 = 512;
/// Hybrid search embeds the query and scores passages within this, or
/// returns keyword results alone.
pub const SEMANTIC_TIMEOUT: Duration = Duration::from_secs(4);

pub struct Embedder {
    documents: Mutex<Context>,
    queries: Mutex<Context>,
}

impl Embedder {
    /// Loads the model from `path`. Blocks for the load, which reads a few
    /// hundred megabytes.
    pub fn load(path: &Path, threads: u16) -> Result<Arc<Self>> {
        let model = Model::load(path)?;
        Ok(Arc::new(Self {
            documents: Mutex::new(Context::new(&model, DOCUMENT_CONTEXT_TOKENS, threads)?),
            queries: Mutex::new(Context::new(&model, QUERY_CONTEXT_TOKENS, threads)?),
        }))
    }

    /// One vector per passage, or `None` for a passage the model could not
    /// embed.
    pub(crate) async fn embed_passages(
        self: &Arc<Self>,
        passages: Vec<String>,
    ) -> Result<Vec<Option<Vec<f32>>>> {
        let embedder = self.clone();
        blocking(move || {
            let mut context = lock(&embedder.documents);
            passages
                .iter()
                .map(|text| embed(&mut context, &format!("{DOCUMENT_PROMPT}{text}")))
                .collect()
        })
        .await
    }

    pub async fn embed_query(self: &Arc<Self>, query: &str) -> Result<Option<Vec<f32>>> {
        let embedder = self.clone();
        let text = format!("{QUERY_PROMPT}{query}");
        blocking(move || embed(&mut lock(&embedder.queries), &text)).await
    }

    /// The query's vector for hybrid search, or `None` when the model can't
    /// give one by `deadline`, which the passage search shares; see
    /// [`SEMANTIC_TIMEOUT`]. Never fails: keyword search is the fallback.
    pub async fn query_vector(
        self: &Arc<Self>,
        query: &str,
        deadline: Instant,
    ) -> Option<Vec<f32>> {
        match tokio::time::timeout_at(deadline, self.embed_query(query)).await {
            Ok(Ok(vector)) => vector,
            Ok(Err(error)) => {
                tracing::debug!(%error, "query embedding failed");
                None
            }
            Err(_) => {
                tracing::debug!("query embedding timed out");
                None
            }
        }
    }
}

fn embed(context: &mut Context, text: &str) -> Result<Option<Vec<f32>>> {
    Ok(context.embed(text)?.and_then(|raw| prepare(&raw)))
}

fn lock(context: &Mutex<Context>) -> std::sync::MutexGuard<'_, Context> {
    context
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

pub(super) async fn blocking<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> T {
    tokio::task::spawn_blocking(work)
        .await
        .unwrap_or_else(|error| std::panic::resume_unwind(error.into_panic()))
}
