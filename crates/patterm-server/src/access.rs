//! The server's optional password and the key that signs browser sign-in cookies,
//! byte-compatible with the TypeScript server's `ServerAccess`.
//!
//! It lives in `server-access.json` in the data directory, outside the
//! database, so the service installer can set it while Patterm is stopped:
//! `{ version: 1, password: "scrypt$N$r$p$salt$hash" | null, secret }`.
//! The cookie is `patterm_session=<issuedAtMs>.<base64url(HMAC-SHA256(secret,
//! "session.<issuedAtMs>"))>`, where `secret`'s UTF-8 text is the HMAC key.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as BASE64URL;
use hmac::{Hmac, Mac as _};
use patterm_protocol::remote::{RemoteAccess, RemoteAccessMode};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use subtle::ConstantTimeEq as _;
use unicode_normalization::UnicodeNormalization as _;

pub const SERVER_ACCESS_FILE: &str = "server-access.json";
pub const SESSION_COOKIE: &str = "patterm_session";
const SESSION_DAYS: u64 = 365;
const MIN_PASSWORD_LENGTH: usize = 8;
pub const MAX_PASSWORD_LENGTH: usize = 1024;
/// About 100 ms per check, so guessing is slow even before the failure limit.
const SCRYPT_LOG_N: u8 = 15;
const SCRYPT_R: u32 = 8;
const SCRYPT_P: u32 = 1;
const SCRYPT_KEY_LENGTH: usize = 32;
/// Node's `maxmem` for the same parameters, which bounds a stored hash's cost.
const SCRYPT_MAX_MEMORY: u64 = 64 * 1024 * 1024;
const MAX_FAILURES_PER_MINUTE: usize = 10;

#[derive(Debug, thiserror::Error)]
pub enum AccessError {
    #[error("Too many wrong passwords. Try again in a minute.")]
    TooManyAttempts,
    #[error("The current password is wrong")]
    WrongCurrentPassword,
    #[error("The password changed meanwhile. Reload and try again.")]
    ChangedMeanwhile,
    #[error("Use at least {MIN_PASSWORD_LENGTH} characters")]
    TooShort,
    #[error("Use at most {MAX_PASSWORD_LENGTH} characters")]
    TooLong,
    #[error(
        "Patterm is open to a network, which needs a password. Switch Remote access to this machine or Tailscale first."
    )]
    NetworkNeedsPassword,
    #[error("Choose an address to listen on")]
    NoBindAddress,
    #[error("Set a password before opening Patterm to a network")]
    NetworkWithoutPassword,
    #[error("hashing the password failed")]
    Hash,
    #[error("reading {path} failed")]
    Read {
        path: PathBuf,
        #[source]
        source: Box<dyn std::error::Error + Send + Sync>,
    },
    #[error("writing {path} failed")]
    Write {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Stored {
    version: u8,
    /// Required, as in the TypeScript server: an explicit `null` turns the
    /// password off, but a file without the field is refused rather than
    /// read as open.
    #[serde(deserialize_with = "present")]
    password: Option<String>,
    secret: String,
    /// The Remote access setting. Absent on servers set up before it
    /// existed; they keep `PATTERM_PUBLIC_ORIGIN` and `PATTERM_OWNER_LOGIN`.
    /// An invalid one is refused, as the TypeScript server refused it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    remote: Option<RemoteAccess>,
}

/// Reads an `Option` that must be in the file. Serde reads a missing
/// `Option` field as `None` unless the field has its own deserialiser.
fn present<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Option<String>, D::Error> {
    Option::deserialize(deserializer)
}

#[derive(Default)]
struct Attempts {
    failures: Vec<Instant>,
    checking: usize,
}

pub struct ServerAccess {
    file: PathBuf,
    /// Replaced, never changed in place, so a check can tell whether the state
    /// it read is still current.
    state: Mutex<Arc<Stored>>,
    attempts: Arc<Mutex<Attempts>>,
}

impl ServerAccess {
    /// Reads `server-access.json`, or starts without a password and with a new
    /// key, written once a password is set.
    pub fn load(data_dir: &Path) -> Result<Self, AccessError> {
        let file = data_dir.join(SERVER_ACCESS_FILE);
        let read_failed = |source: Box<dyn std::error::Error + Send + Sync>| AccessError::Read {
            path: file.clone(),
            source,
        };
        let state = match std::fs::read(&file) {
            Ok(contents) => {
                let stored: Stored =
                    serde_json::from_slice(&contents).map_err(|error| read_failed(error.into()))?;
                if stored.version != 1 || stored.secret.len() < 32 {
                    return Err(read_failed("unsupported version or short secret".into()));
                }
                stored
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Stored {
                version: 1,
                password: None,
                secret: new_secret(),
                remote: None,
            },
            Err(error) => return Err(read_failed(error.into())),
        };
        Ok(Self {
            file,
            state: Mutex::new(Arc::new(state)),
            attempts: Arc::default(),
        })
    }

    pub fn remote_access(&self) -> Option<RemoteAccess> {
        self.current().remote.clone()
    }

    /// Saves the Remote access setting, applied when the server next starts.
    /// Network mode needs a password, because anyone on that network could
    /// otherwise use Patterm. Only the mode's own field is kept.
    pub fn set_remote_access(&self, remote: RemoteAccess) -> Result<RemoteAccess, AccessError> {
        let mut guard = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let network = remote.mode == RemoteAccessMode::Network;
        if network && remote.bind.as_deref().is_none_or(str::is_empty) {
            return Err(AccessError::NoBindAddress);
        }
        if network && guard.password.is_none() {
            return Err(AccessError::NetworkWithoutPassword);
        }
        let remote = RemoteAccess {
            bind: remote.bind.filter(|_| network),
            owner_login: remote
                .owner_login
                .filter(|_| remote.mode == RemoteAccessMode::Tailscale),
            mode: remote.mode,
        };
        let next = Arc::new(Stored {
            remote: Some(remote.clone()),
            ..(**guard).clone()
        });
        write_atomically(&self.file, &next).map_err(|source| AccessError::Write {
            path: self.file.clone(),
            source,
        })?;
        *guard = next;
        Ok(remote)
    }

    pub fn password_set(&self) -> bool {
        self.current().password.is_some()
    }

    /// A stable, non-secret tag for the current password hash, used for
    /// WebSocket admission generation checks. `None` while no password is set.
    pub fn password_version(&self) -> Option<String> {
        self.current().password.as_deref().map(version_of)
    }

    /// Atomically checks the cookie header against the current `Stored` snapshot,
    /// returning `(allows, password_version)` so WebSocket admission cannot
    /// validate under one generation and capture the next.
    pub fn authenticate(&self, cookie_header: Option<&str>) -> (bool, Option<String>) {
        let state = self.current();
        let version = state.password.as_deref().map(version_of);
        (allows_in(&state, cookie_header), version)
    }

    /// True when no password is set, or the cookie header carries a valid
    /// HMAC-signed session.
    pub fn allows(&self, cookie_header: Option<&str>) -> bool {
        let state = self.current();
        allows_in(&state, cookie_header)
    }

    /// A cookie value on success; `None` for a wrong password or when no
    /// password is set.
    pub async fn sign_in(&self, password: String) -> Result<Option<String>, AccessError> {
        let state = self.current();
        if state.password.is_none() || !self.attempt(&state, password).await? {
            return Ok(None);
        }
        // A password change while this one was checked makes the check stale.
        Ok(Arc::ptr_eq(&state, &self.current()).then(|| session_token(&state.secret, now_ms())))
    }

    /// Sets, changes or removes the password. Changing or removing one needs
    /// the current password. Every change replaces the signing key (`secret`),
    /// immediately revoking every earlier cookie; the returned token keeps the
    /// caller signed in.
    pub async fn set_password(
        &self,
        next: Option<String>,
        current: Option<String>,
    ) -> Result<Option<String>, AccessError> {
        if let Some(next) = &next {
            validate_password(next)?;
        }
        let before = self.current();
        if before.password.is_some() {
            let Some(current) = current else {
                return Err(AccessError::WrongCurrentPassword);
            };
            if !self.attempt(&before, current).await? {
                return Err(AccessError::WrongCurrentPassword);
            }
        }
        let password = match next {
            Some(next) => Some(
                // scrypt takes about 100 ms, so it runs off the async workers.
                tokio::task::spawn_blocking(move || hash_password(&next))
                    .await
                    .ok()
                    .flatten()
                    .ok_or(AccessError::Hash)?,
            ),
            None => None,
        };
        if password.is_none()
            && before
                .remote
                .as_ref()
                .is_some_and(|remote| remote.mode == RemoteAccessMode::Network)
        {
            return Err(AccessError::NetworkNeedsPassword);
        }
        let mut guard = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if !Arc::ptr_eq(&before, &guard) {
            return Err(AccessError::ChangedMeanwhile);
        }
        let next = Arc::new(Stored {
            password,
            secret: new_secret(),
            ..(*before).clone()
        });
        write_atomically(&self.file, &next).map_err(|source| AccessError::Write {
            path: self.file.clone(),
            source,
        })?;
        *guard = Arc::clone(&next);
        Ok(next
            .password
            .as_ref()
            .map(|_| session_token(&next.secret, now_ms())))
    }

    fn current(&self) -> Arc<Stored> {
        Arc::clone(&self.state.lock().unwrap_or_else(PoisonError::into_inner))
    }

    /// Checks a password against one generation of the state. Checks in
    /// progress count towards the limit, so simultaneous guesses can't exceed it.
    async fn attempt(&self, state: &Stored, password: String) -> Result<bool, AccessError> {
        {
            let mut attempts = self.attempts.lock().unwrap_or_else(PoisonError::into_inner);
            attempts
                .failures
                .retain(|at| at.elapsed() < Duration::from_secs(60));
            if attempts.failures.len() + attempts.checking >= MAX_FAILURES_PER_MINUTE {
                return Err(AccessError::TooManyAttempts);
            }
            attempts.checking += 1;
        }
        // The outcome is recorded on the blocking pool, which finishes the
        // check even when the client disconnects and the request is dropped.
        let attempts = Arc::clone(&self.attempts);
        let encoded = state.password.clone();
        let check = tokio::task::spawn_blocking(move || {
            let ok = encoded.is_some_and(|encoded| {
                password.encode_utf16().count() <= MAX_PASSWORD_LENGTH
                    && verify_password(&password, &encoded)
            });
            let mut attempts = attempts.lock().unwrap_or_else(PoisonError::into_inner);
            attempts.checking -= 1;
            if !ok {
                attempts.failures.push(Instant::now());
            }
            ok
        });
        Ok(check.await.unwrap_or(false))
    }
}

pub fn session_cookie(token: &str, secure: bool) -> String {
    format!(
        "{SESSION_COOKIE}={token}; Path=/; Max-Age={}; HttpOnly; SameSite=Strict{}",
        SESSION_DAYS * 86_400,
        if secure { "; Secure" } else { "" }
    )
}

pub fn cleared_cookie(secure: bool) -> String {
    format!(
        "{SESSION_COOKIE}=; Path=/; Max-Age=0; HttpOnly; SameSite=Strict{}",
        if secure { "; Secure" } else { "" }
    )
}

/// JavaScript strings count UTF-16 code units, and so do these limits.
pub fn validate_password(password: &str) -> Result<(), AccessError> {
    let length = password.encode_utf16().count();
    if length < MIN_PASSWORD_LENGTH {
        return Err(AccessError::TooShort);
    }
    if length > MAX_PASSWORD_LENGTH {
        return Err(AccessError::TooLong);
    }
    Ok(())
}

/// `scrypt$N$r$p$salt$hash`, with base64url salt and hash.
pub fn hash_password(password: &str) -> Option<String> {
    let salt: [u8; 16] = rand::random();
    let hash = derive(password, &salt, 1 << SCRYPT_LOG_N, SCRYPT_R, SCRYPT_P)?;
    Some(format!(
        "scrypt${}${SCRYPT_R}${SCRYPT_P}${}${}",
        1u32 << SCRYPT_LOG_N,
        BASE64URL.encode(salt),
        BASE64URL.encode(hash)
    ))
}

pub fn verify_password(password: &str, encoded: &str) -> bool {
    let parts: Vec<&str> = encoded.split('$').collect();
    let ["scrypt", n, r, p, salt, hash] = parts.as_slice() else {
        return false;
    };
    let (Ok(n), Ok(r), Ok(p)) = (n.parse::<u32>(), r.parse::<u32>(), p.parse::<u32>()) else {
        return false;
    };
    let (Ok(salt), Ok(expected)) = (decode_base64url(salt), decode_base64url(hash)) else {
        return false;
    };
    let Some(derived) = derive(password, &salt, n, r, p) else {
        return false;
    };
    derived.len() == expected.len() && bool::from(derived.ct_eq(&expected))
}

fn derive(password: &str, salt: &[u8], n: u32, r: u32, p: u32) -> Option<Vec<u8>> {
    if !n.is_power_of_two() || 128 * u64::from(n) * u64::from(r) > SCRYPT_MAX_MEMORY {
        return None;
    }
    let log_n = u8::try_from(n.trailing_zeros()).ok()?;
    let params = scrypt::Params::new(log_n, r, p, SCRYPT_KEY_LENGTH).ok()?;
    let normalized: String = password.nfkc().collect();
    let mut key = vec![0; SCRYPT_KEY_LENGTH];
    scrypt::scrypt(normalized.as_bytes(), salt, &params, &mut key).ok()?;
    Some(key)
}

/// Node's base64url decoder accepts padding; the encoder never writes it.
fn decode_base64url(text: &str) -> Result<Vec<u8>, base64::DecodeError> {
    BASE64URL.decode(text.trim_end_matches('='))
}

fn sign(secret: &str, issued: &str) -> String {
    let mut mac = <Hmac<Sha256>>::new_from_slice(secret.as_bytes())
        .expect("HMAC takes a key of any length");
    mac.update(format!("session.{issued}").as_bytes());
    BASE64URL.encode(mac.finalize().into_bytes())
}

fn session_token(secret: &str, issued_at: u64) -> String {
    format!("{issued_at}.{}", sign(secret, &issued_at.to_string()))
}

fn allows_in(state: &Stored, cookie_header: Option<&str>) -> bool {
    if state.password.is_none() {
        return true;
    }
    let mut parts = read_cookie(cookie_header, SESSION_COOKIE)
        .unwrap_or_default()
        .split('.');
    let (Some(issued), Some(signature), None) = (parts.next(), parts.next(), parts.next()) else {
        return false;
    };
    if issued.is_empty() || !issued.bytes().all(|byte| byte.is_ascii_digit()) {
        return false;
    }
    let Ok(issued_at) = issued.parse::<u64>() else {
        return false;
    };
    let now = now_ms();
    if issued_at > now + 60_000 || now.saturating_sub(issued_at) > SESSION_DAYS * 86_400_000 {
        return false;
    }
    let expected = sign(&state.secret, issued);
    expected.len() == signature.len()
        && bool::from(expected.as_bytes().ct_eq(signature.as_bytes()))
}

fn new_secret() -> String {
    BASE64URL.encode(rand::random::<[u8; 32]>())
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| {
            u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX)
        })
}

pub fn read_cookie<'a>(header: Option<&'a str>, name: &str) -> Option<&'a str> {
    header?.split(';').find_map(|part| {
        let (key, value) = part.split_once('=')?;
        (!key.is_empty() && key.trim() == name).then(|| value.trim())
    })
}

fn version_of(encoded: &str) -> String {
    BASE64URL.encode(Sha256::digest(encoded.as_bytes()))
}

fn write_atomically(file: &Path, state: &Stored) -> std::io::Result<()> {
    use std::io::Write as _;
    use std::os::unix::fs::OpenOptionsExt as _;
    if let Some(parent) = file.parent() {
        crate::runtime_lock::create_private_dir(parent)?;
    }
    let mut temporary = file.as_os_str().to_owned();
    temporary.push(format!(".{}.tmp", std::process::id()));
    let temporary = PathBuf::from(temporary);
    let written = (|| {
        let mut out = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&temporary)?;
        let mut json = serde_json::to_vec_pretty(state)?;
        json.push(b'\n');
        out.write_all(&json)?;
        out.sync_all()?;
        std::fs::rename(&temporary, file)
    })();
    if written.is_err() {
        // Best effort; the error that matters is the write's.
        let _ = std::fs::remove_file(&temporary);
    }
    written
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_access(dir: &Path, password: Option<&str>) {
        let stored = Stored {
            version: 1,
            password: password.map(str::to_owned),
            secret: new_secret(),
            remote: None,
        };
        std::fs::write(
            dir.join(SERVER_ACCESS_FILE),
            serde_json::to_vec(&stored).expect("access JSON"),
        )
        .expect("server-access.json");
    }

    #[test]
    fn a_password_change_changes_the_session_version() {
        let data = tempfile::tempdir().expect("data directory");
        write_access(
            data.path(),
            Some(&hash_password("first password").expect("hash")),
        );
        let first = ServerAccess::load(data.path())
            .expect("first")
            .password_version()
            .expect("a password version");

        write_access(
            data.path(),
            Some(&hash_password("second password").expect("hash")),
        );
        let second = ServerAccess::load(data.path())
            .expect("second")
            .password_version()
            .expect("a password version");
        assert_ne!(
            first, second,
            "an external password change revokes sessions"
        );

        write_access(data.path(), None);
        assert_eq!(
            ServerAccess::load(data.path())
                .expect("passwordless")
                .password_version(),
            None
        );
    }
}
