//! Text embeddings from a GGUF model via `llama-cpp-4`, statically linked on
//! the CPU.

use std::mem::ManuallyDrop;
use std::num::NonZeroU32;
use std::path::Path;
use std::sync::{Arc, OnceLock};

use llama_cpp_4::context::LlamaContext;
use llama_cpp_4::context::params::{LlamaContextParams, LlamaFlashAttnType};
use llama_cpp_4::llama_backend::LlamaBackend;
use llama_cpp_4::llama_batch::LlamaBatch;
use llama_cpp_4::model::params::{LlamaLoadMode, LlamaModelParams};
use llama_cpp_4::model::{AddBos, LlamaModel, Special};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("the embedding model at {0} could not load")]
    Load(String),
    #[error("an embedding context could not be created")]
    Context,
    #[error("an embedding context needs more than {MIN_CONTEXT} tokens")]
    ContextTooShort,
    #[error("the text is too long to embed")]
    TooLong,
    #[error("llama.cpp could not embed the text")]
    Embed,
}

static BACKEND: OnceLock<Result<LlamaBackend, ()>> = OnceLock::new();

fn backend() -> Result<&'static LlamaBackend, ()> {
    BACKEND
        .get_or_init(|| {
            let mut backend = LlamaBackend::init().map_err(|_| ())?;
            backend.void_logs();
            Ok(backend)
        })
        .as_ref()
        .map_err(|&()| ())
}

/// A loaded model. Contexts share it.
pub struct Model {
    inner: LlamaModel,
    size: usize,
}

impl Model {
    pub fn load(path: &Path) -> Result<Arc<Self>, Error> {
        let load = || Error::Load(path.display().to_string());
        let backend = backend().map_err(|()| load())?;
        let params = LlamaModelParams::default()
            .with_n_gpu_layers(0)
            .with_load_mode(LlamaLoadMode::Mmap);
        let inner = LlamaModel::load_from_file(backend, path, &params).map_err(|_| load())?;
        let size = usize::try_from(inner.n_embd_out()).unwrap_or(0);
        if size == 0 {
            return Err(load());
        }
        Ok(Arc::new(Self { inner, size }))
    }

    /// Floats in each embedding.
    pub fn embedding_size(&self) -> usize {
        self.size
    }
}

/// An inference context of a fixed token length. One embedding runs at a
/// time, so it is `Send` but not `Sync`.
pub struct Context {
    ctx: ManuallyDrop<LlamaContext<'static>>,
    model: Arc<Model>,
    length: u16,
}

// SAFETY: A `LlamaContext` is used exclusively through `&mut self` (one
// embedding at a time) and keeps its `Arc<Model>` alive until after drop.
unsafe impl Send for Context {}

/// Reserve this many tokens of a context's length for BOS/EOS and slack.
const MIN_CONTEXT: u16 = 4;

impl Context {
    pub fn new(model: &Arc<Model>, length: u16, threads: u16) -> Result<Self, Error> {
        if length <= MIN_CONTEXT {
            return Err(Error::ContextTooShort);
        }
        let backend = backend().map_err(|()| Error::Context)?;
        let n_ctx = NonZeroU32::new(u32::from(length)).ok_or(Error::Context)?;
        // The batch is one token longer than the context, as node-llama-cpp
        // sizes it for sliding-window models.
        let n_batch = u32::from(length) + 1;
        let n_threads = i32::from(threads);
        let params = LlamaContextParams::default()
            .with_n_ctx(Some(n_ctx))
            .with_n_batch(n_batch)
            .with_n_ubatch(n_batch)
            .with_n_threads(n_threads)
            .with_n_threads_batch(n_threads)
            .with_embeddings(true)
            .with_flash_attn_type(LlamaFlashAttnType::Auto)
            .with_no_perf(true)
            .with_swa_full(false)
            .with_kv_unified(false);

        let model = model.clone();
        // SAFETY: `model` is stored behind an `Arc` in `Self` at a stable heap
        // address, and `Drop` drops `self.ctx` before `self.model` is dropped.
        let model_ref: &'static LlamaModel = unsafe { &*std::ptr::from_ref(&model.inner) };
        let ctx = model_ref
            .new_context(backend, params)
            .map_err(|_| Error::Context)?;

        Ok(Self {
            ctx: ManuallyDrop::new(ctx),
            model,
            length,
        })
    }

    /// The model's pooled, unnormalised vector for `text`, cut to the
    /// context's length, or `None` when the text has no tokens.
    pub fn embed(&mut self, text: &str) -> Result<Option<Vec<f32>>, Error> {
        if i32::try_from(text.len()).is_err() {
            return Err(Error::TooLong);
        }

        let mut tokens = self
            .model
            .inner
            .str_to_token_with_special(text, AddBos::Never, Special::Plaintext)
            .map_err(|_| Error::Embed)?;
        if tokens.is_empty() {
            return Ok(None);
        }

        let max_tokens = usize::from(self.length - MIN_CONTEXT);
        tokens.truncate(max_tokens);

        let bos = self.model.inner.token_bos();
        if self.model.inner.add_bos_token() && bos.0 >= 0 && tokens.first() != Some(&bos) {
            tokens.insert(0, bos);
        }
        let eos = self.model.inner.token_eos();
        if self.model.inner.add_eos_token() && eos.0 >= 0 && tokens.last() != Some(&eos) {
            tokens.push(eos);
        }

        self.ctx
            .clear_kv_cache_seq(Some(0), Some(0), None)
            .map_err(|_| Error::Embed)?;

        let mut batch = LlamaBatch::new(tokens.len(), 1);
        batch
            .add_sequence(&tokens, 0, false)
            .map_err(|_| Error::Embed)?;
        self.ctx.decode(&mut batch).map_err(|_| Error::Embed)?;

        let embedding = self.ctx.embeddings_seq_ith(0).map_err(|_| Error::Embed)?;
        Ok(Some(embedding.to_vec()))
    }
}

impl Drop for Context {
    fn drop(&mut self) {
        // SAFETY: `self.ctx` is dropped exactly once here, before `self.model`.
        unsafe { ManuallyDrop::drop(&mut self.ctx) };
    }
}
