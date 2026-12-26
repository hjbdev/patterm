//! Message payload compression and the `history_text` SQL function.
//!
//! Payloads are zstd frames made with a trained dictionary, stored as BLOBs.
//! Values shorter than [`RAW_BELOW`] bytes, or that would not shrink, stay
//! plain TEXT, so the two storage classes never collide and a cheap equality
//! test against a short literal needs no decompression.

use std::collections::HashMap;
use std::ffi::{c_int, c_void};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use libsqlite3_sys as ffi;
use sqlx::SqliteConnection;
use zstd::dict::{DecoderDictionary, EncoderDictionary};
use zstd::zstd_safe::{CCtx, DCtx};

use crate::Error;

/// Values shorter than this are stored as plain text.
pub(crate) const RAW_BELOW: usize = 64;
/// Bytes of trained dictionary, the size M0.9 measured.
pub(crate) const DICTIONARY_BYTES: usize = 112 * 1024;
/// The most of one value to train on, a size zstd trains on quickly.
const SAMPLE_BYTES: usize = 64 << 10;
const LEVEL: i32 = 3;
/// SQLite's default SQLITE_MAX_LENGTH; anything larger cannot be a value.
const MAX_FRAME: u64 = 1_000_000_000;

/// A stored payload: plain text or a compressed frame.
#[derive(Debug)]
pub(crate) enum Stored {
    Text(String),
    Frame(Vec<u8>),
}

/// Decoders for every dictionary in the database, shared by all connections.
/// The writer adds a dictionary only after its row commits, so an ID in the
/// cache always matches the stored bytes.
#[derive(Default)]
pub(crate) struct Dictionaries(RwLock<HashMap<i64, Arc<DecoderDictionary<'static>>>>);

impl Dictionaries {
    pub(crate) fn insert(&self, id: i64, bytes: &[u8]) {
        let decoder = Arc::new(DecoderDictionary::copy(bytes));
        self.0
            .write()
            .unwrap_or_else(|poison| poison.into_inner())
            .insert(id, decoder);
    }

    fn get(&self, id: i64) -> Option<Arc<DecoderDictionary<'static>>> {
        self.0
            .read()
            .unwrap_or_else(|poison| poison.into_inner())
            .get(&id)
            .cloned()
    }
}

/// The dictionary new rows are written with.
pub(crate) struct Encoder {
    pub(crate) id: i64,
    dictionary: EncoderDictionary<'static>,
    context: CCtx<'static>,
}

impl Encoder {
    pub(crate) fn new(id: i64, bytes: &[u8]) -> Self {
        Self {
            id,
            dictionary: EncoderDictionary::copy(bytes, LEVEL),
            context: CCtx::create(),
        }
    }

    pub(crate) fn encode(&mut self, value: String) -> Result<Stored, Error> {
        if value.len() < RAW_BELOW {
            return Ok(Stored::Text(value));
        }
        let mut frame = Vec::with_capacity(zstd::zstd_safe::compress_bound(value.len()));
        self.context
            .compress_using_cdict(&mut frame, value.as_bytes(), self.dictionary.as_cdict())
            .map_err(|code| Error::Compression(zstd::zstd_safe::get_error_name(code)))?;
        Ok(if frame.len() < value.len() {
            Stored::Frame(frame)
        } else {
            Stored::Text(value)
        })
    }
}

/// Trains a dictionary on the values long enough to compress, or returns
/// `None` when zstd refuses them, as it does when there are too few. Payloads
/// are then stored as text.
pub(crate) fn train(mut samples: Vec<Vec<u8>>) -> Option<Vec<u8>> {
    samples.retain(|sample| sample.len() >= RAW_BELOW);
    for sample in &mut samples {
        sample.truncate(SAMPLE_BYTES);
    }
    zstd::dict::from_samples(&samples, DICTIONARY_BYTES)
        .inspect_err(|error| tracing::warn!(%error, "no history dictionary trained"))
        .ok()
}

struct TextFunction {
    dictionaries: Arc<Dictionaries>,
    // One context per connection. SQLite never runs two calls of a
    // connection's function at once; the lock is uncontended.
    context: Mutex<DCtx<'static>>,
}

/// Registers `history_text(value, dict_id)`, and `history_quiet_reply` when
/// quiet replies are configured, on one connection.
pub(crate) async fn register(
    connection: &mut SqliteConnection,
    dictionaries: Arc<Dictionaries>,
    quiet_replies: Option<PathBuf>,
) -> Result<(), sqlx::Error> {
    let mut handle = connection.lock_handle().await?;
    let db = handle.as_raw_handle().as_ptr();
    let text = Box::new(TextFunction {
        dictionaries,
        context: Mutex::new(DCtx::create()),
    });
    // SAFETY: the handle is locked, the name is NUL-terminated, and SQLite
    // owns the boxed state until it calls the destructor.
    let status = unsafe {
        ffi::sqlite3_create_function_v2(
            db,
            c"history_text".as_ptr(),
            2,
            ffi::SQLITE_UTF8 | ffi::SQLITE_DETERMINISTIC | ffi::SQLITE_INNOCUOUS,
            Box::into_raw(text).cast(),
            Some(history_text),
            None,
            None,
            Some(drop_boxed::<TextFunction>),
        )
    };
    check(status, "history_text")?;
    let deadline = Box::into_raw(Box::new(AtomicU64::new(0)));
    // SAFETY: as above; the progress handler borrows the deadline, which
    // SQLite frees as client data only when the connection closes.
    let status = unsafe {
        ffi::sqlite3_set_clientdata(
            db,
            DEADLINE.as_ptr(),
            deadline.cast(),
            Some(drop_boxed::<AtomicU64>),
        )
    };
    check(status, "deadline")?;
    // SAFETY: the deadline outlives the handler, as above.
    unsafe {
        ffi::sqlite3_progress_handler(db, PROGRESS_STEPS, Some(past_deadline), deadline.cast())
    };
    if let Some(directory) = quiet_replies {
        // Reads the filesystem, so neither deterministic nor allowed in the schema.
        // SAFETY: as above.
        let status = unsafe {
            ffi::sqlite3_create_function_v2(
                db,
                c"history_quiet_reply".as_ptr(),
                2,
                ffi::SQLITE_UTF8 | ffi::SQLITE_DIRECTONLY,
                Box::into_raw(Box::new(directory)).cast(),
                Some(history_quiet_reply),
                None,
                None,
                Some(drop_boxed::<PathBuf>),
            )
        };
        check(status, "history_quiet_reply")?;
    }
    Ok(())
}

fn check(status: c_int, name: &str) -> Result<(), sqlx::Error> {
    if status == ffi::SQLITE_OK {
        Ok(())
    } else {
        Err(sqlx::Error::Protocol(format!(
            "registering {name} failed with SQLite code {status}"
        )))
    }
}

/// The connection's client data holding its deadline.
const DEADLINE: &std::ffi::CStr = c"patterm_deadline";
/// Virtual machine steps between deadline checks.
const PROGRESS_STEPS: c_int = 10_000;

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_millis() as u64)
}

/// Interrupts the running statement once the connection's deadline, in
/// milliseconds since the epoch, has passed. Zero means none.
unsafe extern "C" fn past_deadline(deadline: *mut c_void) -> c_int {
    // SAFETY: the pointer is the connection's live deadline.
    let at = unsafe { &*deadline.cast::<AtomicU64>() }.load(Ordering::Relaxed);
    c_int::from(at != 0 && now_ms() > at)
}

/// Interrupts the connection's statements once `limit` has passed, or
/// never with `None`. Statements interrupted fail with `SQLITE_INTERRUPT`.
pub(crate) async fn set_deadline(
    connection: &mut SqliteConnection,
    limit: Option<Duration>,
) -> Result<(), sqlx::Error> {
    let at = limit.map_or(0, |limit| now_ms() + limit.as_millis() as u64);
    let mut handle = connection.lock_handle().await?;
    // SAFETY: the handle is locked; the client data, when set, is the
    // deadline `register` installed and lives as long as the connection.
    let deadline =
        unsafe { ffi::sqlite3_get_clientdata(handle.as_raw_handle().as_ptr(), DEADLINE.as_ptr()) };
    if !deadline.is_null() {
        // SAFETY: as above.
        unsafe { &*deadline.cast::<AtomicU64>() }.store(at, Ordering::Relaxed);
    }
    Ok(())
}

unsafe extern "C" fn drop_boxed<T>(state: *mut c_void) {
    // SAFETY: SQLite passes back the pointer from Box::into_raw, once.
    drop(unsafe { Box::from_raw(state.cast::<T>()) });
}

/// Arguments of a scalar function call.
unsafe fn arguments<'a>(
    argc: c_int,
    argv: *mut *mut ffi::sqlite3_value,
) -> &'a [*mut ffi::sqlite3_value] {
    // SAFETY: SQLite passes argc valid values.
    unsafe { std::slice::from_raw_parts(argv, usize::try_from(argc).unwrap_or(0)) }
}

unsafe fn blob<'a>(value: *mut ffi::sqlite3_value) -> &'a [u8] {
    // SAFETY: the pointer stays valid until the value changes, which it
    // cannot during the call; bytes is read after blob as SQLite requires.
    unsafe {
        let data = ffi::sqlite3_value_blob(value).cast::<u8>();
        let len = usize::try_from(ffi::sqlite3_value_bytes(value)).unwrap_or(0);
        if data.is_null() {
            &[]
        } else {
            std::slice::from_raw_parts(data, len)
        }
    }
}

unsafe fn result_error(context: *mut ffi::sqlite3_context, message: &str) {
    let len = c_int::try_from(message.len()).unwrap_or(c_int::MAX);
    // SAFETY: SQLite copies the message.
    unsafe { ffi::sqlite3_result_error(context, message.as_ptr().cast(), len) };
}

unsafe extern "C" fn history_text(
    context: *mut ffi::sqlite3_context,
    argc: c_int,
    argv: *mut *mut ffi::sqlite3_value,
) {
    // SAFETY: SQLite calls with its own context and argc values; user data is
    // the TextFunction registered with the function.
    let outcome = std::panic::catch_unwind(|| unsafe {
        let [value, dictionary] = arguments(argc, argv) else {
            return Err("history_text takes two arguments");
        };
        match ffi::sqlite3_value_type(*value) {
            ffi::SQLITE_BLOB => {}
            // Plain text and NULL are stored as they are.
            _ => {
                ffi::sqlite3_result_value(context, *value);
                return Ok(());
            }
        }
        let state = &*ffi::sqlite3_user_data(context).cast::<TextFunction>();
        let id = ffi::sqlite3_value_int64(*dictionary);
        let decoder = state
            .dictionaries
            .get(id)
            .ok_or("unknown history dictionary")?;
        let frame = blob(*value);
        let size = zstd::zstd_safe::get_frame_content_size(frame)
            .ok()
            .flatten()
            .filter(|size| *size <= MAX_FRAME)
            .ok_or("invalid history frame")?;
        let len = usize::try_from(size).map_err(|_| "invalid history frame")?;
        // Decompressed straight into memory SQLite frees, to avoid a copy.
        // It is zeroed first: a slice must not cover uninitialised bytes.
        let out = ffi::sqlite3_malloc64(size.max(1)).cast::<u8>();
        if out.is_null() {
            ffi::sqlite3_result_error_nomem(context);
            return Ok(());
        }
        std::ptr::write_bytes(out, 0, len);
        let decoded = state
            .context
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .decompress_using_ddict(
                std::slice::from_raw_parts_mut(out, len),
                frame,
                decoder.as_ddict(),
            );
        if decoded != Ok(len) {
            ffi::sqlite3_free(out.cast());
            return Err("corrupt history frame");
        }
        ffi::sqlite3_result_text64(
            context,
            out.cast(),
            size,
            Some(ffi::sqlite3_free),
            ffi::SQLITE_UTF8 as u8,
        );
        Ok(())
    });
    let message = match outcome {
        Ok(Ok(())) => return,
        Ok(Err(message)) => message,
        Err(_) => "history_text panicked",
    };
    // SAFETY: context is SQLite's.
    unsafe { result_error(context, message) };
}

/// Whether Patterm recorded a Claude reply as quiet: one empty file per
/// native message, `<directory>/<session>/<message>`.
pub(crate) fn is_quiet_reply(directory: &Path, session: &str, message: &str) -> bool {
    let safe = |part: &str| {
        (1..=128).contains(&part.len())
            && part
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    };
    safe(session) && safe(message) && directory.join(session).join(message).exists()
}

unsafe extern "C" fn history_quiet_reply(
    context: *mut ffi::sqlite3_context,
    argc: c_int,
    argv: *mut *mut ffi::sqlite3_value,
) {
    // SAFETY: as for history_text; user data is the registered PathBuf.
    let outcome = std::panic::catch_unwind(|| unsafe {
        let directory = &*ffi::sqlite3_user_data(context).cast::<PathBuf>();
        let text = |value: *mut ffi::sqlite3_value| {
            (ffi::sqlite3_value_type(value) == ffi::SQLITE_TEXT)
                .then(|| std::str::from_utf8(blob(value)).ok())
                .flatten()
        };
        let quiet = match arguments(argc, argv) {
            [session, message] => match (text(*session), text(*message)) {
                (Some(session), Some(message)) => is_quiet_reply(directory, session, message),
                _ => false,
            },
            _ => false,
        };
        ffi::sqlite3_result_int(context, c_int::from(quiet));
    });
    if outcome.is_err() {
        // SAFETY: context is SQLite's.
        unsafe { result_error(context, "history_quiet_reply panicked") };
    }
}
