//! Text embeddings from a GGUF model with a vendored, statically linked
//! llama.cpp, on the CPU.
//!
//! The vendored tree is llama.cpp tag v0.7.0 (757cad021b357f417065ddbc41a6e8f87c1f8136),
//! pruned to what the CPU build needs. Its files are unmodified.

use std::ffi::{CString, c_char, c_float};
use std::path::Path;
use std::ptr::NonNull;
use std::sync::{Arc, Once};

#[repr(C)]
struct RawModel {
    _private: [u8; 0],
}

#[repr(C)]
struct RawContext {
    _private: [u8; 0],
}

unsafe extern "C" {
    fn patterm_llama_init();
    fn patterm_llama_load(path: *const c_char) -> *mut RawModel;
    fn patterm_llama_context(model: *mut RawModel, length: i32, threads: i32) -> *mut RawContext;
    fn patterm_llama_embed(
        model: *mut RawModel,
        context: *mut RawContext,
        text: *const c_char,
        bytes: i32,
        limit: i32,
        out: *mut c_float,
    ) -> i32;
    fn llama_model_n_embd_out(model: *const RawModel) -> i32;
    fn llama_model_free(model: *mut RawModel);
    fn llama_free(context: *mut RawContext);
}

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

static INIT: Once = Once::new();

/// A loaded model. Contexts share it.
pub struct Model {
    raw: NonNull<RawModel>,
    size: usize,
}

// llama.cpp only reads a model after loading it, from any thread.
unsafe impl Send for Model {}
unsafe impl Sync for Model {}

impl Model {
    pub fn load(path: &Path) -> Result<Arc<Self>, Error> {
        INIT.call_once(|| unsafe { patterm_llama_init() });
        let load = || Error::Load(path.display().to_string());
        let c_path = CString::new(path.as_os_str().as_encoded_bytes()).map_err(|_| load())?;
        let raw = NonNull::new(unsafe { patterm_llama_load(c_path.as_ptr()) }).ok_or_else(load)?;
        let size = unsafe { llama_model_n_embd_out(raw.as_ptr()) };
        let model = Self {
            raw,
            size: usize::try_from(size).unwrap_or(0),
        };
        if model.size == 0 {
            return Err(load());
        }
        Ok(Arc::new(model))
    }

    /// Floats in each embedding.
    pub fn embedding_size(&self) -> usize {
        self.size
    }
}

impl Drop for Model {
    fn drop(&mut self) {
        unsafe { llama_model_free(self.raw.as_ptr()) }
    }
}

/// An inference context of a fixed token length. One embedding runs at a
/// time, so it is `Send` but not `Sync`.
pub struct Context {
    raw: NonNull<RawContext>,
    model: Arc<Model>,
    length: i32,
}

unsafe impl Send for Context {}

/// The bridge reserves this many tokens of a context's length.
const MIN_CONTEXT: u16 = 4;

impl Context {
    pub fn new(model: &Arc<Model>, length: u16, threads: u16) -> Result<Self, Error> {
        if length <= MIN_CONTEXT {
            return Err(Error::ContextTooShort);
        }
        let length = i32::from(length);
        let raw = unsafe { patterm_llama_context(model.raw.as_ptr(), length, i32::from(threads)) };
        Ok(Self {
            raw: NonNull::new(raw).ok_or(Error::Context)?,
            model: model.clone(),
            length,
        })
    }

    /// The model's pooled, unnormalised vector for `text`, cut to the
    /// context's length, or `None` when the text has no tokens.
    pub fn embed(&mut self, text: &str) -> Result<Option<Vec<f32>>, Error> {
        let bytes = i32::try_from(text.len()).map_err(|_| Error::TooLong)?;
        let mut out = vec![0.0; self.model.size];
        let status = unsafe {
            patterm_llama_embed(
                self.model.raw.as_ptr(),
                self.raw.as_ptr(),
                text.as_ptr().cast(),
                bytes,
                self.length,
                out.as_mut_ptr(),
            )
        };
        match status {
            1 => Ok(Some(out)),
            0 => Ok(None),
            _ => Err(Error::Embed),
        }
    }
}

impl Drop for Context {
    fn drop(&mut self) {
        unsafe { llama_free(self.raw.as_ptr()) }
    }
}
