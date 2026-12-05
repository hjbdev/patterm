//! Seals secret values with one AES-256-GCM data key kept beside, not in,
//! the database.
//!
//! The key file is the TypeScript server's `secrets.key`, read unchanged:
//! `{"version":1,"wrapped":false,"key":"<base64>"}`, mode 0600. It is only
//! protected by that mode, which keeps values out of database copies and
//! backups but not from anyone who can read the data directory. The
//! desktop app wrapped its key with the system keyring; the server has no
//! keyring and refuses a wrapped key, as the TypeScript server did.
//!
//! A sealed value is `iv (12) | tag (16) | ciphertext`, with the record ID as
//! the additional data, so a value copied onto another record fails to open.
//! The M8 importer carries sealed values as they are, so neither the layout
//! nor the IDs may change. `session_secrets` binds to the bare record ID, as
//! TypeScript did; everything sealed since binds to [`field`].

use std::io::Write as _;
use std::os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use aes_gcm::aead::{AeadInOut as _, KeyInit as _};
use aes_gcm::{Aes256Gcm, Nonce, Tag};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use serde::{Deserialize, Serialize};

const KEY_BYTES: usize = 32;
const IV_BYTES: usize = 12;
const TAG_BYTES: usize = 16;

/// What can go wrong. The messages are the TypeScript server's, which the
/// owner and agents read; none quotes a value.
#[derive(Debug, thiserror::Error)]
pub enum VaultError {
    #[error("Secret is unreadable")]
    Short,
    #[error("Secret is unreadable. Its key may have changed; enter the secret again.")]
    Unreadable,
    #[error("Secret key file is invalid")]
    InvalidKeyFile,
    #[error("The system keyring that protects secrets is unavailable")]
    KeyringUnavailable,
    #[error("the secret key file could not be read or written")]
    Io(#[from] std::io::Error),
}

#[derive(Deserialize, Serialize)]
struct KeyFile {
    version: u8,
    wrapped: bool,
    key: String,
}

/// The additional data for a sealed column: `<table>/<id>/<column>`
/// (CONVENTIONS, "Sealed values"). Table and column names never contain
/// `/`, so the first and last segments are unambiguous whatever the ID.
pub fn field(table: &str, id: &str, column: &str) -> String {
    format!("{table}/{id}/{column}")
}

/// Whether an existing key file is Electron-wrapped, without unwrapping or
/// returning its key. A missing file is `None`.
pub fn is_wrapped(path: &Path) -> Result<Option<bool>, VaultError> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    Ok(Some(parse_key_file(&text)?.wrapped))
}

/// Checks an exported plain key file without returning its key bytes.
pub fn check_plain_key_file(bytes: &[u8]) -> Result<(), VaultError> {
    let text = std::str::from_utf8(bytes).map_err(|_| VaultError::InvalidKeyFile)?;
    let file = parse_key_file(text)?;
    if file.wrapped {
        return Err(VaultError::InvalidKeyFile);
    }
    decode_plain_key(&file).map(|_| ())
}

pub struct Vault {
    path: PathBuf,
    key: Mutex<Option<[u8; KEY_BYTES]>>,
}

impl Vault {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            key: Mutex::new(None),
        }
    }

    /// Seals `plaintext` for the record `record_id`: `session_secrets`'
    /// scheme, which TypeScript-sealed values keep. Everything sealed since
    /// uses [`seal_field`](Self::seal_field).
    pub fn seal(&self, record_id: &str, plaintext: &str) -> Result<Vec<u8>, VaultError> {
        self.seal_with(record_id.as_bytes(), plaintext)
    }

    /// Opens a value sealed for `record_id` by [`seal`](Self::seal).
    pub fn open(&self, record_id: &str, sealed: &[u8]) -> Result<String, VaultError> {
        self.open_with(record_id.as_bytes(), sealed)
    }

    /// Seals one column of one row, bound to [`field`] so it opens nowhere
    /// else: not in another column, row or table.
    pub fn seal_field(
        &self,
        table: &str,
        id: &str,
        column: &str,
        plaintext: &str,
    ) -> Result<Vec<u8>, VaultError> {
        self.seal_with(field(table, id, column).as_bytes(), plaintext)
    }

    /// Opens a value [`seal_field`](Self::seal_field) sealed.
    pub fn open_field(
        &self,
        table: &str,
        id: &str,
        column: &str,
        sealed: &[u8],
    ) -> Result<String, VaultError> {
        self.open_with(field(table, id, column).as_bytes(), sealed)
    }

    fn seal_with(&self, aad: &[u8], plaintext: &str) -> Result<Vec<u8>, VaultError> {
        let cipher = self.cipher()?;
        let iv: [u8; IV_BYTES] = rand::random();
        let mut body = plaintext.as_bytes().to_vec();
        let tag = cipher
            .encrypt_inout_detached(&Nonce::from(iv), aad, body.as_mut_slice().into())
            // Only for inputs past GCM's limit of 64 GiB.
            .map_err(|_| VaultError::Unreadable)?;
        let mut sealed = Vec::with_capacity(IV_BYTES + TAG_BYTES + body.len());
        sealed.extend_from_slice(&iv);
        sealed.extend_from_slice(tag.as_slice());
        sealed.extend_from_slice(&body);
        Ok(sealed)
    }

    fn open_with(&self, aad: &[u8], sealed: &[u8]) -> Result<String, VaultError> {
        if sealed.len() < IV_BYTES + TAG_BYTES {
            return Err(VaultError::Short);
        }
        let cipher = self.cipher()?;
        let (iv, rest) = sealed.split_at(IV_BYTES);
        let (tag, body) = rest.split_at(TAG_BYTES);
        let nonce = Nonce::try_from(iv).map_err(|_| VaultError::Short)?;
        let tag = Tag::try_from(tag).map_err(|_| VaultError::Short)?;
        let mut body = body.to_vec();
        cipher
            .decrypt_inout_detached(&nonce, aad, body.as_mut_slice().into(), &tag)
            .map_err(|_| VaultError::Unreadable)?;
        // Node decodes invalid UTF-8 as U+FFFD; sealed text never has any.
        Ok(String::from_utf8(body)
            .unwrap_or_else(|error| String::from_utf8_lossy(error.as_bytes()).into_owned()))
    }

    fn cipher(&self) -> Result<Aes256Gcm, VaultError> {
        let key = self.data_key()?;
        Aes256Gcm::new_from_slice(&key).map_err(|_| VaultError::InvalidKeyFile)
    }

    fn data_key(&self) -> Result<[u8; KEY_BYTES], VaultError> {
        let mut cached = self
            .key
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(key) = *cached {
            return Ok(key);
        }
        let key = loop {
            if let Some(stored) = read(&self.path)? {
                break stored;
            }
            match create(&self.path) {
                Ok(key) => break key,
                // `create_new` loses a race to another writer instead of
                // replacing its key; read the winner's.
                Err(VaultError::Io(error)) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                }
                Err(error) => return Err(error),
            }
        };
        *cached = Some(key);
        Ok(key)
    }
}

fn read(path: &Path) -> Result<Option<[u8; KEY_BYTES]>, VaultError> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    decode_plain_key(&parse_key_file(&text)?).map(Some)
}

fn parse_key_file(text: &str) -> Result<KeyFile, VaultError> {
    let file: KeyFile = serde_json::from_str(text).map_err(|_| VaultError::InvalidKeyFile)?;
    if file.version != 1 {
        return Err(VaultError::InvalidKeyFile);
    }
    Ok(file)
}

fn decode_plain_key(file: &KeyFile) -> Result<[u8; KEY_BYTES], VaultError> {
    if file.wrapped {
        return Err(VaultError::KeyringUnavailable);
    }
    let raw = BASE64
        .decode(file.key.trim())
        .map_err(|_| VaultError::InvalidKeyFile)?;
    <[u8; KEY_BYTES]>::try_from(raw.as_slice()).map_err(|_| VaultError::InvalidKeyFile)
}

fn create(path: &Path) -> Result<[u8; KEY_BYTES], VaultError> {
    let key: [u8; KEY_BYTES] = rand::random();
    let file = KeyFile {
        version: 1,
        wrapped: false,
        key: BASE64.encode(key),
    };
    if let Some(folder) = path.parent() {
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(folder)?;
    }
    let mut out = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?;
    out.write_all(&serde_json::to_vec(&file).map_err(std::io::Error::other)?)?;
    out.sync_all()?;
    Ok(key)
}
