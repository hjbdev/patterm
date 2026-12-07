//! The embedding model and the vector format stored with its key.

use std::path::{Path, PathBuf};

/// llama.cpp's conversion of google/embeddinggemma-2, as the TypeScript
/// installer downloads it.
pub const MODEL_ID: &str = "embeddinggemma-2-q8_0";
pub const MODEL_FILE: &str = "embeddinggemma-2-Q8_0.gguf";
pub const MODEL_URL: &str = "https://huggingface.co/ggml-org/embeddinggemma-2-GGUF/resolve/bfcd298762cc34d0357ece5ebdd31791a3a374d8/embeddinggemma-2-Q8_0.gguf";
pub const MODEL_BYTES: u64 = 309_855_456;
pub const MODEL_SHA256: &str = "2188ac1deca4b77dffefd603c2776a9d76d9d74ec01841392982ebb840b09135";
pub const MODEL_SOURCE_REVISION: &str =
    "google/embeddinggemma-2@914f7f89142e33e77833254d9c9b90c3cef7303b";
pub const MODEL_LABEL: &str = "EmbeddingGemma 2";
pub const MODEL_QUANTIZATION: &str = "Q8_0";
pub const MODEL_LICENSE: &str = "Apache-2.0";
pub const MODEL_CARD_URL: &str = "https://ai.google.dev/gemma/docs/embeddinggemma/model_card_2";

/// Prompts from the model's sentence-transformers configuration. Passages use
/// the untitled document prompt so a renamed conversation keeps its vectors.
pub(crate) const QUERY_PROMPT: &str = "task: search result | query: ";
pub(crate) const DOCUMENT_PROMPT: &str = "title: none | text: ";

/// Matryoshka truncation of the model's 768 floats, re-normalised.
pub(crate) const DIMENSIONS: usize = 512;
/// The dimension the owner-facing status reports.
pub const MODEL_DIMENSIONS: usize = DIMENSIONS;

/// Names the model, prompts, dimensions and chunker the stored vectors came
/// from: the first 16 hex digits of SHA-256 over
/// `JSON.stringify([MODEL_SHA256, QUERY_PROMPT, DOCUMENT_PROMPT, 512, 1, 'mean-pool-l2'])`.
pub const MODEL_KEY: &str = "bee42637390f8f4c";

/// Where the installer puts the model in a data directory.
pub fn model_path(data_dir: &Path) -> PathBuf {
    data_dir
        .join("models")
        .join("embeddinggemma-2")
        .join(MODEL_FILE)
}

/// Truncates to [`DIMENSIONS`] and L2-normalises with a Float64 norm, or
/// `None` for a vector that is not finite or has no length.
pub(crate) fn prepare(raw: &[f32]) -> Option<Vec<f32>> {
    let raw = raw.get(..DIMENSIONS)?;
    if !raw.iter().all(|value| value.is_finite()) {
        return None;
    }
    let norm = raw
        .iter()
        .map(|value| f64::from(*value) * f64::from(*value))
        .sum::<f64>()
        .sqrt();
    if !norm.is_finite() || norm == 0.0 {
        return None;
    }
    Some(
        raw.iter()
            .map(|value| (f64::from(*value) / norm) as f32)
            .collect(),
    )
}

/// The stored layout: native-endian float32s with no header.
pub(crate) fn to_blob(vector: &[f32]) -> Vec<u8> {
    vector
        .iter()
        .flat_map(|value| value.to_ne_bytes())
        .collect()
}

pub(crate) fn from_blob(blob: &[u8]) -> Option<Vec<f32>> {
    if blob.len() != DIMENSIONS * 4 {
        return None;
    }
    Some(
        blob.as_chunks::<4>()
            .0
            .iter()
            .map(|bytes| f32::from_ne_bytes(*bytes))
            .collect(),
    )
}
