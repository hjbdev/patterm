//! Semantic history search: EmbeddingGemma 2 vectors for message passages,
//! kept in step with history by the queue the message triggers fill, and
//! fused with keyword search.

mod embedder;
mod index;
mod model;
mod passages;
mod search;

pub use embedder::{Embedder, SEMANTIC_TIMEOUT};
pub use index::{EmbeddingCounts, IndexStep};
pub use model::{
    MODEL_BYTES, MODEL_CARD_URL, MODEL_DIMENSIONS, MODEL_FILE, MODEL_ID, MODEL_KEY, MODEL_LABEL,
    MODEL_LICENSE, MODEL_QUANTIZATION, MODEL_SHA256, MODEL_SOURCE_REVISION, MODEL_URL, model_path,
};
pub use search::{
    HybridConversations, HybridMessageHit, HybridMessages, MIN_SIMILARITY, MatchKind, PassageHit,
    PassageIndex, PassageScope, SemanticQuery,
};
