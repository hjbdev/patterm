//! This host's identity and its paired hosts: the hosts it dials, with the
//! credentials they issued (sealed by the vault), and the hosts that dial
//! it, whose credentials are kept only as hashes. The TypeScript
//! `HostService`, with its messages.
//!
//! Writes that pair, re-pair or unpair a host run under the link fence
//! ([`super::Peers::fence`]), which their callers take.

use std::sync::Mutex;

use axum::http::StatusCode;
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as BASE64URL;
use laravel::db;
use laravel::time::Timestamp;
use patterm_protocol::hosts::{HostIdentity, PairingCode, PeerDirection};
use sha2::{Digest as _, Sha256};
use subtle::ConstantTimeEq as _;

use crate::database::{APP, APP_READ};
use crate::secrets::Secrets;
use crate::time::now_iso;

pub const HOST_NAME_RULE: &str = "Host names use 1–32 lowercase letters, digits, and hyphens, and start and end with a letter or digit.";

const CODE_ALPHABET: &[u8] = b"ABCDEFGHJKMNPQRSTUVWXYZ23456789";
const CODE_LENGTH: usize = 8;
const CODE_LIFETIME_MS: i64 = 10 * 60_000;
const CODE_ATTEMPTS: u32 = 5;

/// A paired host. Pairing is two-way, but the link has a direction: this
/// host dials an outbound peer, and an inbound peer dials this host. A host
/// paired both ways is dialled.
#[derive(Clone, Debug)]
pub struct Peer {
    pub host_id: String,
    pub name: String,
    pub direction: PeerDirection,
    pub url: Option<String>,
    pub grant_id: Option<String>,
    pub show_agents: bool,
    pub created_at: String,
    pub last_connected_at: Option<String>,
    pub last_error: Option<String>,
}

/// The inbound peer a presented credential belongs to.
#[derive(Clone, Debug)]
pub struct Grant {
    pub grant_id: String,
    pub host_id: String,
    pub name: String,
}

/// Where an outbound peer is reached, and the credential it issued.
pub struct DialTarget {
    pub url: String,
    pub credential: String,
    /// The sealed column as stored, which re-pairing replaces, for the
    /// revocation fence.
    pub sealed: Vec<u8>,
}

impl std::fmt::Debug for DialTarget {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DialTarget")
            .field("url", &self.url)
            .finish_non_exhaustive()
    }
}

/// Names prefix remote addresses such as `workstation:process_7`, so they
/// are short, lower-case and never hold a colon.
pub fn valid_host_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    let edge = |byte: &u8| byte.is_ascii_lowercase() || byte.is_ascii_digit();
    (1..=32).contains(&bytes.len())
        && bytes.first().is_some_and(edge)
        && bytes.last().is_some_and(edge)
        && bytes.iter().all(|byte| edge(byte) || *byte == b'-')
}

/// `host_<uuid>`, as TypeScript's `/^host_[0-9a-f-]{36}$/` checked it.
pub fn valid_host_id(host_id: &str) -> bool {
    host_id.strip_prefix("host_").is_some_and(|uuid| {
        uuid.len() == 36
            && uuid
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte) || byte == b'-')
    })
}

pub fn normalise_host_name(value: &str) -> laravel::Result<String> {
    let name = crate::secrets::js_trim(value).to_lowercase();
    if valid_host_name(&name) {
        Ok(name)
    } else {
        Err(invalid(HOST_NAME_RULE))
    }
}

/// The machine's name as a host name, or `host`.
pub fn default_host_name(hostname: &str) -> String {
    let first = hostname
        .split('.')
        .next()
        .unwrap_or_default()
        .to_lowercase();
    let mut name = String::new();
    let mut dash = false;
    for character in first.chars() {
        if character.is_ascii_lowercase() || character.is_ascii_digit() || character == '-' {
            name.push(character);
            dash = false;
        } else if !dash {
            name.push('-');
            dash = true;
        }
    }
    let name: String = name.trim_matches('-').chars().take(32).collect();
    let name = name.trim_end_matches('-').to_owned();
    if valid_host_name(&name) {
        name
    } else {
        "host".to_owned()
    }
}

/// Users type the code another host shows; case, spaces and the separator
/// don't matter.
pub fn normalise_pairing_code(value: &str) -> String {
    value
        .to_uppercase()
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .collect()
}

/// The lower-case SHA-256 hex of a credential's exact UTF-8 bytes.
pub fn credential_hash(credential: &str) -> String {
    Sha256::digest(credential.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// The vault's additional data for a host's sealed credential.
fn credential_aad(host_id: &str) -> String {
    format!("paired_hosts/{host_id}/credential")
}

fn invalid(message: impl Into<String>) -> laravel::Error {
    laravel::abort_with(StatusCode::UNPROCESSABLE_ENTITY, message.into())
}

fn conflict(message: impl Into<String>) -> laravel::Error {
    laravel::abort_with(StatusCode::CONFLICT, message.into())
}

/// This host's identity, made on first read.
pub async fn identity() -> laravel::Result<HostIdentity> {
    if let Some(identity) = stored_identity(APP_READ).await? {
        return Ok(identity);
    }
    let stamp = now_iso();
    let hostname = std::fs::read_to_string("/proc/sys/kernel/hostname").unwrap_or_default();
    db::connection(APP)?
        .query(
            "insert or ignore into host_identity (singleton, host_id, name, created_at, updated_at)
             values (1, ?, ?, ?, ?)",
        )
        .bind(format!("host_{}", laravel::str::uuid()))
        .bind(default_host_name(hostname.trim()))
        .bind(&stamp)
        .bind(&stamp)
        .statement()
        .await?;
    writer_identity().await
}

async fn stored_identity(connection: &str) -> laravel::Result<Option<HostIdentity>> {
    #[derive(db::FromRow)]
    struct Row {
        host_id: String,
        name: String,
    }
    Ok(db::connection(connection)?
        .query("select host_id, name from host_identity where singleton = 1")
        .select_one_as::<Row>()
        .await?
        .map(|row| HostIdentity {
            host_id: row.host_id,
            name: row.name,
        }))
}

async fn writer_identity() -> laravel::Result<HostIdentity> {
    stored_identity(APP)
        .await?
        .ok_or_else(|| laravel::abort(StatusCode::INTERNAL_SERVER_ERROR))
}

pub async fn rename(value: &str) -> laravel::Result<Option<String>> {
    let name = normalise_host_name(value)?;
    identity().await?;
    db::transaction(async |_| {
        if peers_on(APP).await?.iter().any(|peer| peer.name == name) {
            return Err(conflict(format!("A paired host is already called {name}.")));
        }
        let changed = db::connection(APP)?
            .query("update host_identity set name = ?, updated_at = ? where singleton = 1 and name <> ?")
            .bind(&name)
            .bind(now_iso())
            .bind(&name)
            .statement()
            .await?
            .rows_affected();
        Ok((changed > 0).then_some(name))
    })
    .await
}

/// Paired hosts, one entry per host, by name.
pub async fn peers() -> laravel::Result<Vec<Peer>> {
    peers_on(APP_READ).await
}

async fn peers_on(connection: &str) -> laravel::Result<Vec<Peer>> {
    #[derive(db::FromRow)]
    struct Dialled {
        host_id: String,
        name: String,
        url: String,
        show_agents: i64,
        created_at: String,
        last_connected_at: Option<String>,
        last_error: Option<String>,
    }
    #[derive(db::FromRow)]
    struct GrantRow {
        id: String,
        host_id: String,
        name: String,
        show_agents: i64,
        created_at: String,
        last_used_at: Option<String>,
    }
    let connection = db::connection(connection)?;
    let grants = connection
        .query(
            "select id, host_id, name, show_agents, created_at, last_used_at from peer_grants
             where revoked_at is null",
        )
        .select_as::<GrantRow>()
        .await?;
    let dialled = connection
        .query(
            "select host_id, name, url, show_agents, created_at, last_connected_at, last_error
             from paired_hosts",
        )
        .select_as::<Dialled>()
        .await?;
    let mut peers: Vec<Peer> = dialled
        .into_iter()
        .map(|row| Peer {
            grant_id: grants
                .iter()
                .find(|grant| grant.host_id == row.host_id)
                .map(|grant| grant.id.clone()),
            host_id: row.host_id,
            name: row.name,
            direction: PeerDirection::Outbound,
            url: Some(row.url),
            show_agents: row.show_agents == 1,
            created_at: row.created_at,
            last_connected_at: row.last_connected_at,
            last_error: row.last_error,
        })
        .collect();
    for grant in grants {
        if peers.iter().any(|peer| peer.host_id == grant.host_id) {
            continue;
        }
        peers.push(Peer {
            host_id: grant.host_id,
            name: grant.name,
            direction: PeerDirection::Inbound,
            url: None,
            grant_id: Some(grant.id),
            show_agents: grant.show_agents == 1,
            created_at: grant.created_at,
            last_connected_at: grant.last_used_at,
            last_error: None,
        });
    }
    peers.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(peers)
}

pub async fn peer(host_id: &str) -> laravel::Result<Option<Peer>> {
    Ok(peers()
        .await?
        .into_iter()
        .find(|peer| peer.host_id == host_id))
}

/// The address and credential for dialling an outbound peer.
pub async fn dial_target(host_id: &str) -> laravel::Result<Option<DialTarget>> {
    #[derive(db::FromRow)]
    struct Row {
        url: String,
        credential: Vec<u8>,
    }
    let Some(row) = db::connection(APP_READ)?
        .query("select url, credential from paired_hosts where host_id = ?")
        .bind(host_id)
        .select_one_as::<Row>()
        .await?
    else {
        return Ok(None);
    };
    let secrets = laravel::resolve::<Secrets>().await?;
    let credential = secrets
        .vault()
        .open(&credential_aad(host_id), &row.credential)
        .map_err(|error| invalid(error.to_string()))?;
    Ok(Some(DialTarget {
        url: row.url,
        credential,
        sealed: row.credential,
    }))
}

/// The stored, sealed credential of an outbound peer, for the fence.
pub async fn sealed_credential(host_id: &str) -> laravel::Result<Option<Vec<u8>>> {
    db::connection(APP)?
        .query("select credential from paired_hosts where host_id = ?")
        .bind(host_id)
        .scalar::<Vec<u8>>()
        .await
}

/// Whether a grant is still the host's current one, for the fence.
pub async fn grant_current(grant_id: &str) -> laravel::Result<bool> {
    Ok(db::connection(APP)?
        .query("select 1 from peer_grants where id = ? and revoked_at is null")
        .bind(grant_id)
        .scalar::<i64>()
        .await?
        .is_some())
}

/// A peer's name, checked against this host's and the other peers'.
async fn checked_name(host_id: &str, value: &str, me: &HostIdentity) -> laravel::Result<String> {
    let name = normalise_host_name(value)?;
    if name == me.name {
        return Err(conflict(format!(
            "The other host is also called {name}. Rename one of them, then pair again."
        )));
    }
    if peers_on(APP)
        .await?
        .iter()
        .any(|peer| peer.name == name && peer.host_id != host_id)
    {
        return Err(conflict(format!(
            "A paired host is already called {name}. Rename one of them, then pair again."
        )));
    }
    Ok(name)
}

/// The other host's identity as a pair reply gave it.
pub struct Remote<'a> {
    pub host_id: &'a str,
    pub name: &'a str,
    pub url: &'a str,
    pub credential: &'a str,
}

/// Records a host this one now dials. Pairing it again replaces its
/// address and credential. Run under the fence.
pub async fn save_paired_host(remote: Remote<'_>) -> laravel::Result<()> {
    identity().await?;
    let secrets = laravel::resolve::<Secrets>().await?;
    let sealed = secrets
        .vault()
        .seal(&credential_aad(remote.host_id), remote.credential)
        .map_err(|error| invalid(error.to_string()))?;
    db::transaction(async |_| {
        let name = checked_pairing_host(remote.host_id, remote.name).await?;
        let stamp = now_iso();
        db::connection(APP)?
            .query(
                "insert into paired_hosts (host_id, name, url, credential, created_at, updated_at)
                 values (?, ?, ?, ?, ?, ?)
                 on conflict (host_id) do update set name = excluded.name, url = excluded.url,
                   credential = excluded.credential, updated_at = excluded.updated_at, last_error = null",
            )
            .bind(remote.host_id)
            .bind(&name)
            .bind(remote.url)
            .bind(sealed)
            .bind(&stamp)
            .bind(&stamp)
            .statement()
            .await?;
        Ok(())
    })
    .await
}

/// A peer renamed itself. Keeps the old name when the new one clashes.
pub async fn update_peer_name(host_id: &str, value: &str) -> laravel::Result<bool> {
    db::transaction(async |_| {
        let me = writer_identity().await?;
        let name = match checked_name(host_id, value, &me).await {
            Ok(name) => name,
            Err(error) if matches!(error.status(), StatusCode::CONFLICT | StatusCode::UNPROCESSABLE_ENTITY) => {
                return Ok(false);
            }
            Err(error) => return Err(error),
        };
        let connection = db::connection(APP)?;
        let dialled = connection
            .query("update paired_hosts set name = ?, updated_at = ? where host_id = ? and name <> ?")
            .bind(&name)
            .bind(now_iso())
            .bind(host_id)
            .bind(&name)
            .statement()
            .await?
            .rows_affected();
        let granted = connection
            .query(
                "update peer_grants set name = ? where host_id = ? and revoked_at is null and name <> ?",
            )
            .bind(&name)
            .bind(host_id)
            .bind(&name)
            .statement()
            .await?
            .rows_affected();
        Ok(dialled + granted > 0)
    })
    .await
}

pub async fn set_show_agents(host_id: &str, show: bool) -> laravel::Result<bool> {
    let value = i64::from(show);
    let connection = db::connection(APP)?;
    let dialled = connection
        .query("update paired_hosts set show_agents = ? where host_id = ?")
        .bind(value)
        .bind(host_id)
        .statement()
        .await?
        .rows_affected();
    let granted = connection
        .query("update peer_grants set show_agents = ? where host_id = ? and revoked_at is null")
        .bind(value)
        .bind(host_id)
        .statement()
        .await?
        .rows_affected();
    Ok(dialled + granted > 0)
}

/// A link came up (`None`), or an outbound dial failed with `error`, kept
/// as a diagnostic only.
pub async fn record_connection(host_id: &str, error: Option<&str>) -> laravel::Result<()> {
    let connection = db::connection(APP)?;
    match error {
        None => {
            let stamp = now_iso();
            connection
                .query(
                    "update paired_hosts set last_connected_at = ?, last_error = null where host_id = ?",
                )
                .bind(&stamp)
                .bind(host_id)
                .statement()
                .await?;
            connection
                .query(
                    "update peer_grants set last_used_at = ? where host_id = ? and revoked_at is null",
                )
                .bind(&stamp)
                .bind(host_id)
                .statement()
                .await?;
        }
        Some(error) => {
            let error: String = error.chars().take(500).collect();
            connection
                .query("update paired_hosts set last_error = ? where host_id = ?")
                .bind(error)
                .bind(host_id)
                .statement()
                .await?;
        }
    }
    Ok(())
}

/// Forgets a peer in both directions: this host stops dialling it, its
/// credential stops working here, and its project links go. Run under the
/// fence.
pub async fn remove_peer(host_id: &str) -> laravel::Result<bool> {
    let stamp = now_iso();
    db::transaction(async |_| {
        let connection = db::connection(APP)?;
        connection
            .query("delete from project_links where host_id = ?")
            .bind(host_id)
            .statement()
            .await?;
        let dialled = connection
            .query("delete from paired_hosts where host_id = ?")
            .bind(host_id)
            .statement()
            .await?
            .rows_affected();
        let granted = connection
            .query("update peer_grants set revoked_at = ? where host_id = ? and revoked_at is null")
            .bind(&stamp)
            .bind(host_id)
            .statement()
            .await?
            .rows_affected();
        Ok(dialled + granted > 0)
    })
    .await
}

/// Issues the host a new credential, replacing any earlier one. Run under
/// the fence, in the transaction that validated the name.
pub async fn issue_grant(host_id: &str, name: &str) -> laravel::Result<String> {
    let credential = format!("ptp_{}", BASE64URL.encode(rand::random::<[u8; 32]>()));
    let stamp = now_iso();
    let grant_id = format!("grant_{}", laravel::str::uuid());
    let hash = credential_hash(&credential);
    let connection = db::connection(APP)?;
    connection
        .query("update peer_grants set revoked_at = ? where host_id = ? and revoked_at is null")
        .bind(&stamp)
        .bind(host_id)
        .statement()
        .await?;
    connection
        .query(
            "insert into peer_grants (id, host_id, name, token_hash, created_at)
             values (?, ?, ?, ?, ?)",
        )
        .bind(&grant_id)
        .bind(host_id)
        .bind(name)
        .bind(&hash)
        .bind(&stamp)
        .statement()
        .await?;
    Ok(credential)
}

/// Checks a pairing request's host on the writer before saving its name.
pub async fn checked_pairing_host(host_id: &str, name: &str) -> laravel::Result<String> {
    let me = writer_identity().await?;
    if host_id == me.host_id {
        return Err(invalid("A host cannot pair with itself."));
    }
    checked_name(host_id, name, &me).await
}

/// The inbound peer a presented credential belongs to, or `None` when it
/// is unknown or revoked.
pub async fn verify_credential(credential: &str) -> laravel::Result<Option<Grant>> {
    if !credential.starts_with("ptp_") {
        return Ok(None);
    }
    #[derive(db::FromRow)]
    struct Row {
        id: String,
        host_id: String,
        name: String,
    }
    Ok(db::connection(APP_READ)?
        .query(
            "select id, host_id, name from peer_grants where token_hash = ? and revoked_at is null",
        )
        .bind(credential_hash(credential))
        .select_one_as::<Row>()
        .await?
        .map(|row| Grant {
            grant_id: row.id,
            host_id: row.host_id,
            name: row.name,
        }))
}

/// The one-time pairing code this host shows, held in memory only.
#[derive(Default)]
pub struct Codes {
    current: Mutex<Option<Code>>,
    shown: std::sync::atomic::AtomicU64,
}

struct Code {
    /// Tells this code from the ones shown before and after it.
    serial: u64,
    hash: [u8; 32],
    expires_at: i64,
    attempts: u32,
}

/// A code that matched, to spend once the request passes its other checks.
pub struct CheckedCode {
    serial: u64,
}

impl Codes {
    /// Shows a new code, replacing any earlier one.
    pub fn create(&self) -> PairingCode {
        use rand::Rng as _;
        let mut rng = rand::rng();
        let raw: String = (0..CODE_LENGTH)
            .map(|_| CODE_ALPHABET[rng.random_range(0..CODE_ALPHABET.len())] as char)
            .collect();
        let expires_at = Timestamp::now().as_millisecond() + CODE_LIFETIME_MS;
        let serial = self
            .shown
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            + 1;
        *self.lock() = Some(Code {
            serial,
            hash: Sha256::digest(raw.as_bytes()).into(),
            expires_at,
            attempts: 0,
        });
        PairingCode {
            code: format!("{}-{}", &raw[..4], &raw[4..]),
            expires_at: Timestamp::from_millisecond(expires_at)
                .map_or_else(|_| now_iso(), crate::time::iso),
        }
    }

    pub fn cancel(&self) {
        *self.lock() = None;
    }

    /// Checks `code` against the current one without spending it, so a
    /// request refused for another reason keeps it. Each wrong guess
    /// counts, and a few discard the code. [`Codes::consume`] spends it.
    pub fn check(&self, code: &str) -> laravel::Result<CheckedCode> {
        let mut current = self.lock();
        let Some(stored) = current
            .as_mut()
            .filter(|stored| stored.expires_at > Timestamp::now().as_millisecond())
        else {
            *current = None;
            return Err(invalid(
                "No pairing code is active on this host. Create a new code and try again.",
            ));
        };
        let given: [u8; 32] = Sha256::digest(normalise_pairing_code(code).as_bytes()).into();
        if !bool::from(stored.hash.ct_eq(&given)) {
            stored.attempts += 1;
            if stored.attempts >= CODE_ATTEMPTS {
                *current = None;
            }
            return Err(invalid("The pairing code is incorrect."));
        }
        Ok(CheckedCode {
            serial: stored.serial,
        })
    }

    /// Spends the code [`Codes::check`] matched, if it is still the one
    /// shown and hasn't expired. The owner may have cancelled it or shown
    /// a new one while the request was checked.
    pub fn consume(&self, checked: &CheckedCode) -> laravel::Result<()> {
        let mut current = self.lock();
        let live = current.as_ref().is_some_and(|stored| {
            stored.serial == checked.serial && stored.expires_at > Timestamp::now().as_millisecond()
        });
        if !live {
            return Err(invalid(
                "No pairing code is active on this host. Create a new code and try again.",
            ));
        }
        *current = None;
        Ok(())
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Option<Code>> {
        self.current
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}
