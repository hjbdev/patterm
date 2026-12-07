//! The owner's side: reading an agent's secrets, and answering them. Saving
//! and removing message the agent, so they run over the socket as the
//! agent's controller (`patterm:secrets:save`, `patterm:secrets:remove`).

use patterm_protocol::secrets::{
    RemoveSecret, RemovedSecret, SaveSecret, SavedSecret, SecretInjection, SecretValues,
    SessionSecrets,
};

use super::{LIFETIME_DAYS, SecretSave, fail, lifetime_message, name_pattern};
use crate::app::App;
use crate::error::AppResult;
use crate::socket::{Access, Caller, Lane, Operations};
use crate::util::js_trim;

pub fn register(operations: &mut Operations) {
    operations
        .add(
            "patterm:secrets:save",
            Lane::Ordered,
            Access::Controller,
            async |caller: Caller, input: SaveSecret| save(&caller.app, input).await,
        )
        .add(
            "patterm:secrets:remove",
            Lane::Ordered,
            Access::Controller,
            async |caller: Caller, input: RemoveSecret| remove(&caller.app, input).await,
        );
}

/// An agent process's secrets, without values.
pub async fn session_list(app: &App, process_id: &str) -> AppResult<SessionSecrets> {
    check_id("process_id", process_id)?;
    let session = app.secrets.session_for_process(&app.db, process_id).await?;
    Ok(SessionSecrets {
        secrets: app.secrets.list(&app.db, &session.id).await?,
        keyring_protected: app.secrets.keyring_protected(),
    })
}

pub async fn save(app: &App, input: SaveSecret) -> AppResult<SavedSecret> {
    check_id("process_id", &input.process_id)?;
    if let Some(secret_id) = &input.secret_id {
        check_id("secret_id", secret_id)?;
    }
    if !name_pattern().is_match(&input.name) {
        return Err(fail(
            "name: Use lower-case letters, digits and underscores, starting with a letter",
        ));
    }
    if !LIFETIME_DAYS.contains(&input.lifetime_days) {
        return Err(fail(format!("lifetime_days: {}", lifetime_message())));
    }
    let allowed_hosts = hosts(&input.allowed_hosts)?;
    if input.uses.len() > 3 {
        return Err(fail("uses: at most 3"));
    }
    let injection = input.injection.map(injection).transpose()?;
    if let Some(values) = &input.values {
        check_values(values)?;
    }
    let session = app
        .secrets
        .session_for_process(&app.db, &input.process_id)
        .await?;
    let secret = app
        .secrets
        .save(
            app,
            &session,
            input.secret_id.as_deref(),
            SecretSave {
                name: input.name,
                kind: input.kind,
                values: input.values,
                lifetime_days: input.lifetime_days,
                allowed_hosts,
                uses: input.uses,
                injection,
            },
        )
        .await?;
    Ok(SavedSecret { ok: true, secret })
}

pub async fn remove(app: &App, input: RemoveSecret) -> AppResult<RemovedSecret> {
    check_id("process_id", &input.process_id)?;
    check_id("secret_id", &input.secret_id)?;
    let note = input.note.as_deref().map(js_trim);
    if note.is_some_and(|note| note.encode_utf16().count() > 500) {
        return Err(fail("note: at most 500 characters"));
    }
    let session = app
        .secrets
        .session_for_process(&app.db, &input.process_id)
        .await?;
    if app.secrets.get(&app.db, &input.secret_id).await?.session_id != session.id {
        return Err(fail("That secret belongs to another session"));
    }
    app.secrets.remove(app, &input.secret_id, note).await?;
    Ok(RemovedSecret { ok: true })
}

fn check_id(field: &str, id: &str) -> AppResult<()> {
    let length = id.encode_utf16().count();
    if (1..=200).contains(&length) {
        Ok(())
    } else {
        Err(fail(format!("{field}: between 1 and 200 characters")))
    }
}

/// Hosts as the TypeScript schema took them: trimmed, 1–253 characters,
/// at most 20.
pub fn hosts(hosts: &[String]) -> AppResult<Vec<String>> {
    if hosts.len() > 20 {
        return Err(fail("hosts: at most 20"));
    }
    hosts
        .iter()
        .map(|host| {
            let host = js_trim(host);
            let length = host.encode_utf16().count();
            if (1..=253).contains(&length) {
                Ok(host.to_owned())
            } else {
                Err(fail("hosts: each between 1 and 253 characters"))
            }
        })
        .collect()
}

/// A placement as the TypeScript schema took it: a trimmed header or
/// parameter name, and a prefix of at most 100 characters.
pub fn injection(mut injection: SecretInjection) -> AppResult<SecretInjection> {
    static NAME: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new("^[A-Za-z0-9_-]{1,100}$").expect("injection name pattern")
    });
    injection.name = js_trim(&injection.name).to_owned();
    if !NAME.is_match(&injection.name) {
        return Err(fail("injection.name: Not a header or parameter name"));
    }
    if injection.prefix.encode_utf16().count() > 100 {
        return Err(fail("injection.prefix: at most 100 characters"));
    }
    Ok(injection)
}

fn check_values(values: &SecretValues) -> AppResult<()> {
    let too_long = |text: &str, max: usize| text.encode_utf16().count() > max;
    match values {
        SecretValues::Value(one) if one.value.is_empty() || too_long(&one.value, 64 * 1024) => {
            Err(fail("values.value: between 1 and 65536 characters"))
        }
        SecretValues::Login(login) if too_long(&login.username, 1000) => {
            Err(fail("values.username: at most 1000 characters"))
        }
        SecretValues::Login(login)
            if login.password.is_empty() || too_long(&login.password, 64 * 1024) =>
        {
            Err(fail("values.password: between 1 and 65536 characters"))
        }
        _ => Ok(()),
    }
}
