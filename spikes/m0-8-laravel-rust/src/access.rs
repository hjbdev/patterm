//! Patterm's own sign-in, byte-compatible with app/Http/ServerAccess.ts:
//! `server-access.json` { version: 1, password: "scrypt$N$r$p$salt$hash" | null, secret },
//! cookie `patterm_session=<issuedAtMs>.<base64url(HMAC-SHA256(secret, "session.<issuedAtMs>"))>`.
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64;
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use subtle::ConstantTimeEq;
use unicode_normalization::UnicodeNormalization;

pub const SESSION_COOKIE: &str = "patterm_session";
const SESSION_DAYS: i64 = 365;

#[derive(Clone, Serialize, Deserialize)]
pub struct Stored {
    pub version: u8,
    pub password: Option<String>,
    pub secret: String,
}

pub struct ServerAccess {
    pub state: std::sync::RwLock<Stored>,
}

fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as i64
}

impl ServerAccess {
    pub fn load(path: &std::path::Path) -> anyhow::Result<Self> {
        let stored: Stored = serde_json::from_str(&std::fs::read_to_string(path)?)?;
        Ok(Self { state: std::sync::RwLock::new(stored) })
    }

    pub fn password_set(&self) -> bool {
        self.state.read().unwrap().password.is_some()
    }

    fn sign(secret: &str, issued: &str) -> String {
        // Node: createHmac('sha256', secret /* the base64url *string*, used as UTF-8 bytes */)
        let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).unwrap();
        mac.update(format!("session.{issued}").as_bytes());
        B64.encode(mac.finalize().into_bytes())
    }

    pub fn allows(&self, cookie_header: Option<&str>) -> bool {
        if !self.password_set() {
            return true;
        }
        let Some(token) = read_cookie(cookie_header, SESSION_COOKIE) else { return false };
        let Some((issued, signature)) = token.split_once('.') else { return false };
        if issued.is_empty() || !issued.bytes().all(|b| b.is_ascii_digit()) {
            return false;
        }
        let Ok(issued_at) = issued.parse::<i64>() else { return false };
        let now = now_ms();
        if issued_at > now + 60_000 || now - issued_at > SESSION_DAYS * 86_400_000 {
            return false;
        }
        let expected = Self::sign(&self.state.read().unwrap().secret, issued);
        expected.len() == signature.len() && bool::from(expected.as_bytes().ct_eq(signature.as_bytes()))
    }

    /// Returns the cookie value on success. scrypt runs on the blocking pool.
    pub async fn sign_in(&self, password: String) -> Option<String> {
        let state = self.state.read().unwrap().clone();
        let encoded = state.password.clone()?;
        let ok = tokio::task::spawn_blocking(move || verify_password(&password, &encoded)).await.ok()?;
        if !ok {
            return None;
        }
        let issued = now_ms().to_string();
        Some(format!("{issued}.{}", Self::sign(&state.secret, &issued)))
    }

    pub fn session_cookie(token: &str, secure: bool) -> String {
        format!(
            "{SESSION_COOKIE}={token}; Path=/; Max-Age={}; HttpOnly; SameSite=Strict{}",
            SESSION_DAYS * 86_400,
            if secure { "; Secure" } else { "" }
        )
    }
}

pub fn hash_password(password: &str) -> String {
    use rand::RngCore;
    let mut salt = [0u8; 16];
    rand::thread_rng().fill_bytes(&mut salt);
    let (n, r, p) = (1u32 << 15, 8u32, 1u32);
    let hash = derive(password, &salt, n, r, p).unwrap();
    format!("scrypt${n}${r}${p}${}${}", B64.encode(salt), B64.encode(hash))
}

pub fn verify_password(password: &str, encoded: &str) -> bool {
    let parts: Vec<&str> = encoded.split('$').collect();
    let [scheme, n, r, p, salt, hash] = parts.as_slice() else { return false };
    if *scheme != "scrypt" {
        return false;
    }
    let (Ok(n), Ok(r), Ok(p)) = (n.parse::<u32>(), r.parse::<u32>(), p.parse::<u32>()) else { return false };
    let (Ok(salt), Ok(expected)) = (B64.decode(salt), B64.decode(hash)) else { return false };
    let Some(derived) = derive(password, &salt, n, r, p) else { return false };
    derived.len() == expected.len() && bool::from(derived.ct_eq(&expected))
}

fn derive(password: &str, salt: &[u8], n: u32, r: u32, p: u32) -> Option<Vec<u8>> {
    if !n.is_power_of_two() {
        return None;
    }
    let params = scrypt::Params::new(n.trailing_zeros() as u8, r, p, 32).ok()?;
    let normalized: String = password.nfkc().collect();
    let mut out = vec![0u8; 32];
    scrypt::scrypt(normalized.as_bytes(), salt, &params, &mut out).ok()?;
    Some(out)
}

pub fn read_cookie<'a>(header: Option<&'a str>, name: &str) -> Option<&'a str> {
    for part in header?.split(';') {
        if let Some(index) = part.find('=') {
            if index > 0 && part[..index].trim() == name {
                return Some(part[index + 1..].trim());
            }
        }
    }
    None
}
