//! Session-scoped agent secrets. The values stay in the vault and leave
//! Patterm only for the uses the owner allowed: a child process's
//! environment ([`runner`]), the egress proxy's outbound requests
//! ([`proxy`]), or a field in the agent's browser (M7's browser service,
//! through [`browser_fill`]).
//!
//! This module dispatches [`SecretRequested`], [`SecretSettled`] and
//! [`SecretAgentMessage`]; `notifications::listeners` raises the "Needs a
//! secret" notification and writes the `[secrets] ..` messages into the
//! agent's conversation, as the TypeScript server did.

pub mod proxy;
pub mod runner;
pub mod socket;
pub mod vault;

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use axum::http::StatusCode;
use laravel::container::Inject;
use laravel::db;
use laravel::event::Event;
use laravel::time::Timestamp;
use patterm_protocol::changes::ChangeTopic;
use patterm_protocol::secrets::{
    InjectionPlace, SecretInjection, SecretKind, SecretStatus, SecretUse, SecretValues,
    SessionSecret,
};
use serde_json::Value;

use crate::database::{APP, APP_READ};
use crate::events::{DataChanged, SecretAgentMessage, SecretRequested, SecretSettled};
use vault::{Vault, VaultError};

/// A secret's name: what agents and commands call it.
pub const SECRET_NAME: &str = "^[a-z][a-z0-9_]{0,63}$";
/// How long a value lasts from when the owner entered it, in days. They
/// choose when entering it; a day unless they pick longer, such as for a bot.
pub const LIFETIME_DAYS: [u32; 5] = [1, 7, 30, 90, 365];
const DAY_MS: i64 = 24 * 60 * 60 * 1000;
/// Shorter values would mask ordinary words in transcripts.
const MASK_MIN_LENGTH: usize = 6;

/// Where the proxy puts a credential when the secret doesn't say.
pub fn default_injection() -> SecretInjection {
    SecretInjection {
        place: InjectionPlace::Header,
        name: "Authorization".to_owned(),
        prefix: "Bearer ".to_owned(),
    }
}

/// A running agent session, as secrets need it. `cwd` is its process's
/// folder, where `secret_run` and `secret_write` start.
#[derive(Clone, Debug, db::FromRow)]
pub struct LiveSession {
    pub id: String,
    pub project_id: String,
    pub process_id: Option<String>,
    pub cwd: Option<String>,
}

/// What an agent asks for.
pub struct SecretRequest {
    pub name: String,
    pub kind: SecretKind,
    pub purpose: String,
    pub hosts: Vec<String>,
    pub uses: Vec<SecretUse>,
    pub injection: Option<SecretInjection>,
}

/// What the owner enters. `values: None` keeps the stored ones.
pub struct SecretSave {
    pub name: String,
    pub kind: SecretKind,
    pub values: Option<SecretValues>,
    pub lifetime_days: u32,
    pub allowed_hosts: Vec<String>,
    pub uses: Vec<SecretUse>,
    pub injection: Option<SecretInjection>,
}

#[derive(Clone, Debug, db::FromRow)]
struct SecretRow {
    id: String,
    project_id: String,
    session_id: String,
    name: String,
    kind: String,
    purpose: String,
    status: String,
    allowed_hosts: String,
    uses: String,
    injection: Option<String>,
    ciphertext: Option<Vec<u8>>,
    expires_at: Option<String>,
    created_at: String,
    updated_at: String,
}

/// A secret's columns, for `concat!`.
macro_rules! columns {
    () => {
        "id, project_id, session_id, name, kind, purpose, status, allowed_hosts, uses, injection, ciphertext, expires_at, created_at, updated_at"
    };
}

/// The secrets service, one per server.
pub struct Secrets {
    vault: Arc<Vault>,
    proxy: OnceLock<proxy::Signer>,
    pub runner: runner::Runner,
    /// A reap of ended sessions' commands is due.
    reaping: AtomicBool,
}

impl Secrets {
    pub fn new(data_dir: &Path) -> Self {
        Self {
            vault: Arc::new(Vault::new(data_dir.join("secrets.key"))),
            proxy: OnceLock::new(),
            runner: runner::Runner::default(),
            reaping: AtomicBool::new(false),
        }
    }

    /// The vault shared by services that seal values at rest.
    pub fn vault(&self) -> Arc<Vault> {
        Arc::clone(&self.vault)
    }

    /// Whether the system keyring seals the vault key: never on the server.
    pub fn keyring_protected(&self) -> bool {
        false
    }

    /// Set once the proxy listens, so `proxy_url` can make URLs for it.
    pub fn set_proxy(&self, signer: proxy::Signer) {
        let _ = self.proxy.set(signer);
    }

    /// The running session `session_id`, for an agent's own call.
    pub async fn live_session(&self, session_id: &str) -> laravel::Result<LiveSession> {
        db::connection(APP_READ)?
            .query(
                "select s.id, s.project_id, s.process_id, p.cwd from sessions s
                 left join processes p on p.id = s.process_id
                 where s.id = ? and s.exited_at is null",
            )
            .bind(session_id)
            .select_one_as::<LiveSession>()
            .await?
            .ok_or_else(|| fail("Secrets belong to a running Patterm agent"))
    }

    /// The latest session of an agent process, preferring a running one,
    /// for the owner's calls.
    pub async fn session_for_process(&self, process_id: &str) -> laravel::Result<LiveSession> {
        db::connection(APP_READ)?
            .query(
                "select s.id, s.project_id, s.process_id, p.cwd from sessions s
                 left join processes p on p.id = s.process_id
                 where s.process_id = ? order by s.exited_at is null desc, s.started_at desc limit 1",
            )
            .bind(process_id)
            .select_one_as::<LiveSession>()
            .await?
            .ok_or_else(|| fail("That agent has no session"))
    }

    pub async fn list(&self, session_id: &str) -> laravel::Result<Vec<SessionSecret>> {
        let rows = db::connection(APP_READ)?
            .query(concat!(
                "select ",
                columns!(),
                " from session_secrets where session_id = ? order by created_at, rowid"
            ))
            .bind(session_id)
            .select_as::<SecretRow>()
            .await?;
        Ok(rows.iter().map(record).collect())
    }

    pub async fn get(&self, id: &str) -> laravel::Result<SessionSecret> {
        Ok(record(&row(id).await?))
    }

    /// An agent asks for a secret, or again for one still waiting. A ready
    /// one is returned as it is, with `created` false.
    pub async fn request(
        &self,
        session: &LiveSession,
        input: SecretRequest,
    ) -> laravel::Result<(SessionSecret, bool)> {
        // An expired secret goes before it is asked for again.
        if let Err(error) = self.expire().await {
            tracing::warn!(%error, "expiring secrets failed");
        }
        let at = crate::time::now_iso();
        let hosts = unique(
            input
                .hosts
                .iter()
                .map(|host| normalise_host(host))
                .collect::<Result<Vec<_>, _>>()?,
        );
        let uses = unique(input.uses);
        let hosts = json(&hosts)?;
        let uses = json(&uses)?;
        let injection = input.injection.as_ref().map(json).transpose()?;
        let kind = kind_name(input.kind);
        // The owner can answer between the read and the write. Each write
        // applies only to a row still waiting (or to no row), and a miss
        // reads again: a ready secret is returned as it is, and one the
        // owner declined meanwhile is asked for anew.
        let mut attempts = 0;
        let existing = loop {
            attempts += 1;
            if attempts > 3 {
                return Err(fail("That secret is changing; ask for it again"));
            }
            let existing = by_name(&session.id, &input.name).await?;
            if let Some(existing) = existing.as_ref().filter(|row| row.status == "ready") {
                return Ok((record(existing), false));
            }
            let written = match &existing {
            Some(existing) => {
                db::connection(APP)?
                    .query(
                        "update session_secrets set kind = ?, purpose = ?, allowed_hosts = ?, uses = ?,
                         injection = ?, updated_at = ? where id = ? and status = 'requested'",
                    )
                    .bind(kind)
                    .bind(&input.purpose)
                    .bind(&hosts)
                    .bind(&uses)
                    .bind(&injection)
                    .bind(&at)
                    .bind(&existing.id)
                    .statement()
                    .await?
                    .rows_affected()
            }
            None => {
                db::connection(APP)?
                    .query(
                        "insert into session_secrets (id, project_id, session_id, name, kind, purpose, status,
                         allowed_hosts, uses, injection, created_at, updated_at)
                         values (?, ?, ?, ?, ?, ?, 'requested', ?, ?, ?, ?, ?)
                         on conflict (session_id, name) do nothing",
                    )
                    .bind(format!("secret_{}", laravel::str::uuid()))
                    .bind(&session.project_id)
                    .bind(&session.id)
                    .bind(&input.name)
                    .bind(kind)
                    .bind(&input.purpose)
                    .bind(&hosts)
                    .bind(&uses)
                    .bind(&injection)
                    .bind(&at)
                    .bind(&at)
                    .statement()
                    .await?
                    .rows_affected()
            }
            };
            if written == 1 {
                break existing;
            }
        };
        let secret = record(
            &by_name(&session.id, &input.name)
                .await?
                .ok_or_else(|| fail("That secret no longer exists"))?,
        );
        if let Some(process_id) = &session.process_id {
            SecretRequested {
                process_id: process_id.clone(),
                secret: secret.clone(),
            }
            .dispatch()
            .await?;
        }
        self.changed().await?;
        Ok((secret, existing.is_none()))
    }

    /// The owner fills a request, edits a secret, or adds one unasked.
    /// Leaving values out keeps the stored ones.
    pub async fn save(
        &self,
        session: &LiveSession,
        id: Option<&str>,
        input: SecretSave,
    ) -> laravel::Result<SessionSecret> {
        if !name_pattern().is_match(&input.name) {
            return Err(fail("Names use lower-case letters, digits and underscores"));
        }
        let uses = unique(input.uses);
        let hosts = unique(
            input
                .allowed_hosts
                .iter()
                .map(|host| normalise_host(host))
                .collect::<Result<Vec<_>, _>>()?,
        );
        if uses.contains(&SecretUse::Proxy) && hosts.is_empty() {
            return Err(fail("The proxy needs at least one allowed host"));
        }
        if uses.contains(&SecretUse::Browser) && hosts.is_empty() {
            return Err(fail("Browser filling needs at least one allowed site"));
        }
        if uses.contains(&SecretUse::Proxy) && input.kind != SecretKind::ApiKey {
            return Err(fail("Only API keys go through the proxy"));
        }
        let previous = match id {
            Some(id) => Some(row(id).await?),
            None => None,
        };
        if previous
            .as_ref()
            .is_some_and(|previous| previous.session_id != session.id)
        {
            return Err(fail("That secret belongs to another session"));
        }
        let secret_id = previous.as_ref().map_or_else(
            || format!("secret_{}", laravel::str::uuid()),
            |previous| previous.id.clone(),
        );
        let mut ciphertext = previous.as_ref().and_then(|row| row.ciphertext.clone());
        let now = Timestamp::now().as_millisecond();
        // Editing how a secret is used keeps its expiry; only a new value restarts it.
        let mut expires_at = previous.as_ref().and_then(|row| row.expires_at.clone());
        if let Some(values) = &input.values {
            let values = check_values(input.kind, values)?;
            ciphertext = Some(
                self.vault
                    .seal(&secret_id, &values.to_string())
                    .map_err(vault_error)?,
            );
            if !LIFETIME_DAYS.contains(&input.lifetime_days) {
                return Err(fail(lifetime_message()));
            }
            expires_at = Some(iso(now + i64::from(input.lifetime_days) * DAY_MS));
        } else if ciphertext.is_none()
            || previous
                .as_ref()
                .is_some_and(|row| row.kind != kind_name(input.kind))
            || expired(expires_at.as_deref(), now)
        {
            return Err(fail("Enter the secret"));
        }
        let at = iso(now);
        let chosen = input.injection.clone().unwrap_or_else(default_injection);
        if uses.contains(&SecretUse::Proxy) && chosen.place == InjectionPlace::Header {
            let sealed = ciphertext.as_deref().unwrap_or_default();
            let values = self.open_values(&secret_id, sealed)?;
            let value = values.get("value").map(String::as_str).unwrap_or_default();
            if !valid_header(&chosen.name, &format!("{}{value}", chosen.prefix)) {
                return Err(fail(
                    "That value or prefix can't go in an HTTP header. Remove line breaks and control characters, or send it as a query parameter.",
                ));
            }
        }
        let injection = if uses.contains(&SecretUse::Proxy) {
            Some(json(&chosen)?)
        } else {
            None
        };
        let kind = kind_name(input.kind);
        let (hosts, uses) = (json(&hosts)?, json(&uses)?);
        if let Some(previous) = &previous {
            // The sweep or another answer can delete the row meanwhile, and
            // a kept value is only good while the row still holds it.
            let written = db::connection(APP)?
                .query(
                    "update session_secrets set name = ?, kind = ?, status = 'ready', allowed_hosts = ?, uses = ?,
                     injection = ?, ciphertext = ?, expires_at = ?, updated_at = ?
                     where id = ? and session_id = ? and status = ? and ciphertext is ?",
                )
                .bind(&input.name)
                .bind(kind)
                .bind(&hosts)
                .bind(&uses)
                .bind(&injection)
                .bind(&ciphertext)
                .bind(&expires_at)
                .bind(&at)
                .bind(&secret_id)
                .bind(&session.id)
                .bind(&previous.status)
                .bind(&previous.ciphertext)
                .statement()
                .await?
                .rows_affected();
            if written == 0 {
                row(&secret_id).await?;
                return Err(fail("That secret changed meanwhile; try again"));
            }
        } else {
            db::connection(APP)?
                .query(
                    "insert into session_secrets (id, project_id, session_id, name, kind, purpose, status,
                     allowed_hosts, uses, injection, ciphertext, expires_at, created_at, updated_at)
                     values (?, ?, ?, ?, ?, '', 'ready', ?, ?, ?, ?, ?, ?, ?)",
                )
                .bind(&secret_id)
                .bind(&session.project_id)
                .bind(&session.id)
                .bind(&input.name)
                .bind(kind)
                .bind(&hosts)
                .bind(&uses)
                .bind(&injection)
                .bind(&ciphertext)
                .bind(&expires_at)
                .bind(&at)
                .bind(&at)
                .statement()
                .await?;
        }
        let secret = self.get(&secret_id).await?;
        if let Some(process_id) = &session.process_id {
            SecretSettled {
                process_id: process_id.clone(),
                secret_id: secret_id.clone(),
            }
            .dispatch()
            .await?;
            let lead = match &previous {
                Some(previous) if previous.status == "requested" => {
                    format!("The user provided the secret \"{}\".", secret.name)
                }
                Some(_) => format!("The user updated the secret \"{}\".", secret.name),
                None => format!("The user gave you a secret, \"{}\".", secret.name),
            };
            message_agent(
                process_id,
                format!("[secrets] {lead} {}", usage(&secret).join(" ")),
            )
            .await;
        }
        self.changed().await?;
        Ok(secret)
    }

    /// Declining a request or forgetting a secret deletes it. `note` is
    /// passed on to the agent.
    pub async fn remove(&self, id: &str, note: Option<&str>) -> laravel::Result<()> {
        // The message depends on what was deleted, so the delete applies
        // only to the row as read; an answer in between reads again.
        let mut attempts = 0;
        let row = loop {
            attempts += 1;
            let row = row(id).await?;
            let deleted = db::connection(APP)?
                .query("delete from session_secrets where id = ? and status = ? and updated_at = ?")
                .bind(id)
                .bind(&row.status)
                .bind(&row.updated_at)
                .statement()
                .await?
                .rows_affected();
            if deleted == 1 {
                break row;
            }
            if attempts >= 3 {
                return Err(fail("That secret changed meanwhile; try again"));
            }
        };
        if let Some(process_id) = live_process(&row.session_id).await? {
            SecretSettled {
                process_id: process_id.clone(),
                secret_id: id.to_owned(),
            }
            .dispatch()
            .await?;
            let lead = if row.status == "requested" {
                format!(
                    "The user declined your request for the secret \"{}\".",
                    row.name
                )
            } else {
                format!(
                    "The user removed the secret \"{}\"; it no longer works.",
                    row.name
                )
            };
            let note = note
                .filter(|note| !note.is_empty())
                .map(|note| format!(" {note}"))
                .unwrap_or_default();
            message_agent(&process_id, format!("[secrets] {lead}{note}")).await;
        }
        self.changed().await
    }

    /// Deletes secrets past their expiry and tells their agents. `reveal`
    /// refuses an expired value before the sweep reaches it. Ready secrets
    /// without an expiry predate it, so they count as expired.
    pub async fn expire(&self) -> laravel::Result<()> {
        let now = crate::time::now_iso();
        let candidates: Vec<(String, String, String)> = db::connection(APP_READ)?
            .query(
                "select id, session_id, name from session_secrets
                 where status = 'ready' and (expires_at is null or expires_at <= ?)",
            )
            .bind(&now)
            .select_as::<(String, String, String)>()
            .await?;
        // Each delete checks the expiry again, so a value the owner renewed
        // meanwhile stays and its agent isn't told it expired.
        let mut gone = Vec::new();
        for (id, session_id, name) in candidates {
            let deleted = db::connection(APP)?
                .query(
                    "delete from session_secrets
                     where id = ? and status = 'ready' and (expires_at is null or expires_at <= ?)",
                )
                .bind(&id)
                .bind(&now)
                .statement()
                .await?
                .rows_affected();
            if deleted == 1 {
                gone.push((session_id, name));
            }
        }
        if gone.is_empty() {
            return Ok(());
        }
        self.changed().await?;
        for (session_id, name) in gone {
            if let Some(process_id) = live_process(&session_id).await? {
                message_agent(
                    &process_id,
                    format!(
                        "[secrets] The secret \"{name}\" expired and no longer works. Ask for it again with secret_request if you still need it."
                    ),
                )
                .await;
            }
        }
        Ok(())
    }

    /// One field of a ready secret, for a use the owner allowed.
    pub async fn reveal(
        &self,
        session_id: &str,
        name: &str,
        use_: SecretUse,
        field: Option<&str>,
    ) -> laravel::Result<(SessionSecret, String)> {
        let row = by_name(session_id, name).await?.ok_or_else(|| {
            fail(format!(
                "No secret named \"{name}\" in this session. Ask for it with secret_request."
            ))
        })?;
        let secret = record(&row);
        let Some(ciphertext) = row
            .ciphertext
            .as_deref()
            .filter(|_| secret.status == SecretStatus::Ready)
        else {
            return Err(fail(format!(
                "The secret \"{name}\" is waiting for the user"
            )));
        };
        if expired(row.expires_at.as_deref(), Timestamp::now().as_millisecond()) {
            return Err(fail(format!(
                "The secret \"{name}\" has expired. Ask for it again with secret_request."
            )));
        }
        if !secret.uses.contains(&use_) {
            return Err(fail(format!(
                "The user did not allow \"{name}\" {}",
                use_label(use_)
            )));
        }
        let fields = fields_of(secret.kind);
        let chosen = field.unwrap_or(fields[fields.len() - 1]);
        if !fields.contains(&chosen) {
            return Err(fail(format!(
                "\"{name}\" has no {chosen}; its fields are {}",
                fields.join(" and ")
            )));
        }
        let mut values = self.open_values(&row.id, ciphertext)?;
        let value = values.remove(chosen).unwrap_or_default();
        Ok((secret, value))
    }

    /// A value for a command's environment or a file, by `name` or
    /// `name.field`.
    pub async fn command_value(
        &self,
        session_id: &str,
        reference: &str,
    ) -> laravel::Result<String> {
        let mut parts = reference.split('.');
        let name = parts.next().unwrap_or_default();
        let field = parts.next();
        Ok(self
            .reveal(session_id, name, SecretUse::Env, field)
            .await?
            .1)
    }

    /// A fresh proxy URL, by `name` or `name@host`. It goes only into a
    /// command's environment, never to a conversation, where other agents
    /// could read it.
    pub async fn proxy_url(&self, session_id: &str, reference: &str) -> laravel::Result<String> {
        let mut parts = reference.split('@');
        let name = parts.next().unwrap_or_default();
        let requested = parts.next();
        let (secret, _) = self
            .reveal(session_id, name, SecretUse::Proxy, None)
            .await?;
        let allowed = &secret.allowed_hosts;
        let host = match requested {
            Some(requested) => Some(normalise_host(requested)?),
            None => match allowed.as_slice() {
                [only] if !only.starts_with("*.") => Some(only.clone()),
                _ => None,
            },
        };
        let Some(host) = host else {
            return Err(fail(format!(
                "\"{name}\" allows {}; name one as {name}@<host>",
                allowed.join(", ")
            )));
        };
        if host.starts_with("*.") || !host_allowed(allowed, &host) {
            return Err(fail(format!(
                "The user allowed \"{name}\" only for {}",
                allowed.join(", ")
            )));
        }
        let signer = self
            .proxy
            .get()
            .ok_or_else(|| fail("The secrets proxy is starting"))?;
        Ok(signer.url(&secret.id, &host))
    }

    /// The proxy's view: a ready secret of a live session that allows it.
    pub async fn proxy_credential(&self, id: &str) -> laravel::Result<(SessionSecret, String)> {
        let found: Option<(String, String)> = db::connection(APP_READ)?
            .query(
                "select s.session_id, s.name from session_secrets s join sessions x on x.id = s.session_id
                 where s.id = ? and x.exited_at is null",
            )
            .bind(id)
            .select_one_as::<(String, String)>()
            .await?;
        let (session_id, name) =
            found.ok_or_else(|| fail("This secret is gone or its agent has stopped"))?;
        self.reveal(&session_id, &name, SecretUse::Proxy, None)
            .await
    }

    /// Every stored value, so transcripts and summaries can mask them. The
    /// history importer reads these fresh for each job: a read that overlaps
    /// a save must not publish an older snapshot for later imports.
    pub async fn known_values(&self) -> laravel::Result<Vec<String>> {
        let rows: Vec<(String, Vec<u8>)> = db::connection(APP_READ)?
            .query(
                "select id, ciphertext from session_secrets where status = 'ready' and ciphertext is not null",
            )
            .select_as::<(String, Vec<u8>)>()
            .await?;
        Ok(known_values_from(&self.vault, rows))
    }

    /// The same ready values, read inside an open APP writer transaction so
    /// admission masks against the vault state it commits beside.
    pub(crate) async fn known_values_in(
        &self,
        tx: &mut laravel::db::AnyTransaction<'_>,
    ) -> laravel::Result<Vec<String>> {
        let rows: Vec<(String, Vec<u8>)> = tx
            .query(
                "select id, ciphertext from session_secrets where status = 'ready' and ciphertext is not null",
            )
            .select_as::<(String, Vec<u8>)>()
            .await?;
        Ok(known_values_from(&self.vault, rows))
    }

    async fn changed(&self) -> laravel::Result<()> {
        DataChanged {
            topics: vec![ChangeTopic::Secrets],
        }
        .dispatch()
        .await
    }

    fn open_values(
        &self,
        record_id: &str,
        sealed: &[u8],
    ) -> laravel::Result<BTreeMap<String, String>> {
        open_values(&self.vault, record_id, sealed)
    }
}

/// The masking policy shared by the live secret store and the importer: open
/// every stored value, keep the string fields long enough to be a credential,
/// and deduplicate in first-seen order. An unreadable secret can't leak either.
pub(crate) fn known_values_from(
    vault: &Vault,
    rows: impl IntoIterator<Item = (String, Vec<u8>)>,
) -> Vec<String> {
    let mut values: Vec<String> = Vec::new();
    for (id, ciphertext) in rows {
        let Ok(opened) = open_values(vault, &id, &ciphertext) else {
            continue;
        };
        for value in opened.into_values() {
            if value.encode_utf16().count() >= MASK_MIN_LENGTH && !values.contains(&value) {
                values.push(value);
            }
        }
    }
    values
}

fn open_values(
    vault: &Vault,
    record_id: &str,
    sealed: &[u8],
) -> laravel::Result<BTreeMap<String, String>> {
    let text = vault.open(record_id, sealed).map_err(vault_error)?;
    let parsed: BTreeMap<String, Value> =
        serde_json::from_str(&text).map_err(|_| vault_error(VaultError::Unreadable))?;
    Ok(parsed
        .into_iter()
        .filter_map(|(key, value)| Some((key, value.as_str()?.to_owned())))
        .collect())
}

/// Expires secrets every minute, starting now. A secret expires on time
/// anyway: `reveal` refuses it before the sweep deletes it.
pub async fn sweep(secrets: Inject<Secrets>) {
    let mut every = tokio::time::interval(Duration::from_secs(60));
    loop {
        every.tick().await;
        if let Err(error) = secrets.expire().await {
            tracing::warn!(%error, "expiring secrets failed");
        }
    }
}

/// A stopped or closed agent's secret commands end with it, once the change
/// settles: within a second of a workbench change.
pub async fn reap_on_change(event: Event<DataChanged>, secrets: Inject<Secrets>) {
    if !event.topics.contains(&ChangeTopic::Workbench)
        || secrets.runner.sessions().is_empty()
        || secrets.reaping.swap(true, Ordering::AcqRel)
    {
        return;
    }
    laravel::task::spawn(async move {
        tokio::time::sleep(Duration::from_secs(1)).await;
        secrets.reaping.store(false, Ordering::Release);
        if let Err(error) = secrets.reap().await {
            tracing::warn!(%error, "ending stopped agents' secret commands failed");
        }
    });
}

impl Secrets {
    /// Ends the commands of sessions that are no longer running.
    pub async fn reap(&self) -> laravel::Result<()> {
        let mut live = Vec::new();
        for session in self.runner.sessions() {
            let running: Option<i64> = db::connection(APP_READ)?
                .query("select 1 from sessions where id = ? and exited_at is null")
                .bind(&session)
                .scalar()
                .await?;
            if running.is_some() {
                live.push(session);
            }
        }
        self.runner
            .stop(|session| live.iter().any(|id| id == session));
        Ok(())
    }
}

/// How the agent uses a ready secret, given in its messages and listings.
pub fn usage(secret: &SessionSecret) -> Vec<String> {
    if secret.status != SecretStatus::Ready {
        return vec![
            "The user has not filled it in yet; you will get a message when they do.".to_owned(),
        ];
    }
    let mut lines = Vec::new();
    if let Some(expires_at) = &secret.expires_at {
        lines.push(format!("It works until {expires_at}, then expires."));
    }
    let env = secret.name.to_uppercase();
    let name = &secret.name;
    if secret.uses.contains(&SecretUse::Proxy) {
        let reference = match secret.allowed_hosts.as_slice() {
            [only] if !only.starts_with("*.") => name.clone(),
            _ => format!("{name}@<host>"),
        };
        lines.push(format!(
            "Call {} through Patterm's proxy, which adds the credential: secret_run with urls {{\"{env}_URL\": \"{reference}\"}} gives the command {env}_URL, a local address that stands in for https://<host>/. Use it as the API's base URL and leave out your own authentication.",
            secret.allowed_hosts.join(", ")
        ));
    }
    if secret.uses.contains(&SecretUse::Env) {
        lines.push(if secret.kind == SecretKind::Login {
            format!(
                "Run a command with it: secret_run with env {{\"{env}_USER\": \"{name}.username\", \"{env}_PASSWORD\": \"{name}.password\"}}."
            )
        } else {
            format!(
                "Run a command with it: secret_run with env {{\"{env}\": \"{name}\"}}, or write it to a git-excluded file with secret_write. Output that contains it is masked."
            )
        });
    }
    if secret.uses.contains(&SecretUse::Browser) {
        lines.push(format!(
            "Fill it into a page on {} with browser_fill_secret.",
            secret.allowed_hosts.join(", ")
        ));
    }
    lines
}

/// Hostnames, optionally `*.` wildcards or with a port. No schemes or paths.
pub fn normalise_host(raw: &str) -> laravel::Result<String> {
    static HOST: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(
            r"^(\*\.)?[a-z0-9]([a-z0-9-]*[a-z0-9])?(\.[a-z0-9]([a-z0-9-]*[a-z0-9])?)*(:\d{1,5})?$",
        )
        .expect("host pattern")
    });
    let lower = js_trim(raw).to_lowercase();
    let host = lower.strip_suffix('.').unwrap_or(&lower);
    if !HOST.is_match(host) {
        return Err(fail(format!("Not a hostname: {raw}")));
    }
    Ok(host.to_owned())
}

/// Whether `host` (with or without a port) is one `allowed` names. An entry
/// without a port allows any port on that host.
pub fn host_allowed(allowed: &[String], host: &str) -> bool {
    static PORT: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r":\d+$").expect("port pattern"));
    let target = host.to_lowercase();
    let bare = PORT.replace(&target, "");
    allowed.iter().any(|entry| {
        let candidate: &str = if entry.contains(':') { &target } else { &bare };
        match entry.strip_prefix('*') {
            Some(suffix) if entry.starts_with("*.") => candidate.ends_with(suffix),
            _ => candidate == entry,
        }
    })
}

/// Whether Node would send `value` as header `name`: a token name, and a
/// value of tabs and printable Latin-1 characters.
pub fn valid_header(name: &str, value: &str) -> bool {
    !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "!#$%&'*+-.^_`|~".contains(c))
        && value
            .chars()
            .all(|c| c == '\t' || (' '..='~').contains(&c) || ('\u{80}'..='\u{ff}').contains(&c))
}

/// A header value's bytes as Node writes them: one Latin-1 byte per
/// character. Callers check [`valid_header`] first.
pub fn latin1(value: &str) -> Vec<u8> {
    value
        .chars()
        .map(|c| u8::try_from(u32::from(c)).unwrap_or(b'?'))
        .collect()
}

pub fn fields_of(kind: SecretKind) -> &'static [&'static str] {
    match kind {
        SecretKind::Login => &["username", "password"],
        SecretKind::ApiKey => &["value"],
    }
}

pub fn name_pattern() -> &'static regex::Regex {
    static NAME: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(SECRET_NAME).expect("name pattern"));
    &NAME
}

pub fn lifetime_message() -> String {
    let days: Vec<String> = LIFETIME_DAYS.iter().map(u32::to_string).collect();
    format!("A secret lasts {} days", days.join(", "))
}

/// Trims as JavaScript's `String.prototype.trim` does: whitespace and line
/// terminators, including the byte-order mark.
pub fn js_trim(text: &str) -> &str {
    text.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}')
}

/// The browser service's seam (M7): what `browser_fill_secret` hands the
/// browser service, which arrives later in M7 and registers the tool. The
/// browser checks the page's host with [`BrowserFill::allowed`] and reads
/// the value with [`BrowserFill::value`] only as it types, since the page's
/// own scripts can stall its checks past the secret's expiry.
pub struct BrowserFill {
    session_id: String,
    field: Option<String>,
    pub secret: SessionSecret,
}

/// Checks a `browser_fill_secret` call now, so a bad one fails fast, and
/// again when [`BrowserFill::value`] reads the value.
pub async fn browser_fill(
    secrets: &Secrets,
    session: &LiveSession,
    secret: &str,
    field: Option<&str>,
) -> laravel::Result<BrowserFill> {
    let (record, _) = secrets
        .reveal(&session.id, secret, SecretUse::Browser, field)
        .await?;
    Ok(BrowserFill {
        session_id: session.id.clone(),
        field: field.map(str::to_owned),
        secret: record,
    })
}

impl BrowserFill {
    /// Whether a page on `page_host` may receive the value.
    pub fn allowed(&self, page_host: &str) -> bool {
        host_allowed(&self.secret.allowed_hosts, page_host)
    }

    /// The value for a page on `page_host`, checked against the secret as
    /// it is now: the owner may have changed its value or its sites since
    /// [`browser_fill`] read it.
    pub async fn value(&self, secrets: &Secrets, page_host: &str) -> laravel::Result<String> {
        let (current, value) = secrets
            .reveal(
                &self.session_id,
                &self.secret.name,
                SecretUse::Browser,
                self.field.as_deref(),
            )
            .await?;
        if !host_allowed(&current.allowed_hosts, page_host) {
            return Err(fail(format!(
                "The user allowed this secret only on other sites, not {page_host}"
            )));
        }
        Ok(value)
    }

    /// The tool's reply message once the value is typed.
    pub fn filled(&self, selector: &str) -> String {
        let field = self.field.as_deref().unwrap_or(match self.secret.kind {
            SecretKind::Login => "password",
            SecretKind::ApiKey => "value",
        });
        format!(
            "Filled {field} of \"{}\" into {selector}.",
            self.secret.name
        )
    }
}

fn check_values(kind: SecretKind, values: &SecretValues) -> laravel::Result<Value> {
    // Environments and files can't hold NUL characters.
    let has_nul = match values {
        SecretValues::Value(one) => one.value.contains('\0'),
        SecretValues::Login(login) => {
            login.username.contains('\0') || login.password.contains('\0')
        }
    };
    if has_nul {
        return Err(fail("Secrets can't contain NUL characters"));
    }
    match (kind, values) {
        (SecretKind::Login, SecretValues::Login(login)) if !login.password.is_empty() => {
            Ok(serde_json::json!({ "username": login.username, "password": login.password }))
        }
        (SecretKind::Login, _) => Err(fail("Enter the username and password")),
        (SecretKind::ApiKey, SecretValues::Value(one)) if !one.value.is_empty() => {
            Ok(serde_json::json!({ "value": one.value }))
        }
        (SecretKind::ApiKey, _) => Err(fail("Enter the secret")),
    }
}

/// Sends `[secrets] ..` text to an agent, through `notifications::listeners`.
async fn message_agent(process_id: &str, text: String) {
    let sent = SecretAgentMessage {
        process_id: process_id.to_owned(),
        text,
    }
    .dispatch()
    .await;
    if let Err(error) = sent {
        tracing::warn!(%error, "telling an agent about its secret failed");
    }
}

async fn live_process(session_id: &str) -> laravel::Result<Option<String>> {
    Ok(db::connection(APP_READ)?
        .query("select process_id from sessions where id = ? and exited_at is null")
        .bind(session_id)
        .scalar::<Option<String>>()
        .await?
        .flatten())
}

async fn row(id: &str) -> laravel::Result<SecretRow> {
    db::connection(APP_READ)?
        .query(concat!(
            "select ",
            columns!(),
            " from session_secrets where id = ?"
        ))
        .bind(id)
        .select_one_as::<SecretRow>()
        .await?
        .ok_or_else(|| fail("That secret no longer exists"))
}

async fn by_name(session_id: &str, name: &str) -> laravel::Result<Option<SecretRow>> {
    db::connection(APP_READ)?
        .query(concat!(
            "select ",
            columns!(),
            " from session_secrets where session_id = ? and name = ?"
        ))
        .bind(session_id)
        .bind(name)
        .select_one_as::<SecretRow>()
        .await
}

fn record(row: &SecretRow) -> SessionSecret {
    SessionSecret {
        id: row.id.clone(),
        project_id: row.project_id.clone(),
        session_id: row.session_id.clone(),
        name: row.name.clone(),
        kind: if row.kind == "login" {
            SecretKind::Login
        } else {
            SecretKind::ApiKey
        },
        purpose: row.purpose.clone(),
        status: if row.status == "ready" {
            SecretStatus::Ready
        } else {
            SecretStatus::Requested
        },
        allowed_hosts: serde_json::from_str(&row.allowed_hosts).unwrap_or_default(),
        uses: serde_json::from_str(&row.uses).unwrap_or_default(),
        injection: row
            .injection
            .as_deref()
            .and_then(|injection| serde_json::from_str(injection).ok()),
        expires_at: row.expires_at.clone(),
        created_at: row.created_at.clone(),
        updated_at: row.updated_at.clone(),
    }
}

fn kind_name(kind: SecretKind) -> &'static str {
    match kind {
        SecretKind::ApiKey => "api_key",
        SecretKind::Login => "login",
    }
}

fn use_label(use_: SecretUse) -> &'static str {
    match use_ {
        SecretUse::Env => "in commands",
        SecretUse::Proxy => "through the proxy",
        SecretUse::Browser => "in the browser",
    }
}

fn expired(expires_at: Option<&str>, now: i64) -> bool {
    expires_at
        .and_then(|at| at.parse::<Timestamp>().ok())
        .is_none_or(|at| at.as_millisecond() <= now)
}

fn iso(ms: i64) -> String {
    Timestamp::from_millisecond(ms).map_or_else(|_| crate::time::now_iso(), crate::time::iso)
}

fn unique<T: PartialEq>(values: impl IntoIterator<Item = T>) -> Vec<T> {
    let mut kept = Vec::new();
    for value in values {
        if !kept.contains(&value) {
            kept.push(value);
        }
    }
    kept
}

fn json<T: serde::Serialize + ?Sized>(value: &T) -> laravel::Result<String> {
    Ok(serde_json::to_string(value)?)
}

fn vault_error(error: VaultError) -> laravel::Error {
    match error {
        VaultError::Io(error) => error.into(),
        other => fail(other.to_string()),
    }
}

/// A refusal the caller sees as it is.
pub fn fail(message: impl Into<String>) -> laravel::Error {
    laravel::abort_with(StatusCode::UNPROCESSABLE_ENTITY, message.into())
}
