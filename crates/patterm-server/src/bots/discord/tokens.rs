//! Each bot's Discord token, sealed by the vault. There is one owner of the
//! sealing format and the importer's `discord-tokens.json` transform, so a
//! value written at runtime and one carried from the TypeScript server open
//! the same way.
//!
//! The token never leaves the server: status says only whether one is
//! saved, and nothing logs or returns it.

use std::collections::{BTreeMap, HashSet};
use std::path::Path;

use laravel::db;
use laravel::http::StatusCode;

use crate::database::{APP, APP_READ};
use crate::secrets::vault::{Vault, VaultError};

/// The table and column a token is sealed for.
pub const TABLE: &str = "bot_discord_tokens";
pub const COLUMN: &str = "token";

/// Discord bot tokens are letters, digits, `_`, `.` and `-`.
pub fn valid(token: &str) -> bool {
    (50..=100).contains(&token.len())
        && token
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.' | b'-'))
}

/// Seals one bot's token, bound to its row and column.
pub fn seal(vault: &Vault, bot_id: &str, token: &str) -> Result<Vec<u8>, VaultError> {
    vault.seal_field(TABLE, bot_id, COLUMN, token)
}

fn open(vault: &Vault, bot_id: &str, sealed: &[u8]) -> Result<String, VaultError> {
    vault.open_field(TABLE, bot_id, COLUMN, sealed)
}

/// The token saved for `bot_id`, or none. An unreadable value is an error;
/// its row still exists, so status reports it as saved.
pub async fn get(vault: &Vault, bot_id: &str) -> laravel::Result<Option<String>> {
    let sealed = db::connection(APP_READ)?
        .query("select token from bot_discord_tokens where bot_id = ?")
        .bind(bot_id)
        .scalar::<Vec<u8>>()
        .await?;
    sealed
        .map(|sealed| open(vault, bot_id, &sealed).map_err(vault_error))
        .transpose()
}

/// Whether a token is saved, readable or not.
pub async fn has(bot_id: &str) -> laravel::Result<bool> {
    Ok(db::connection(APP_READ)?
        .query("select 1 from bot_discord_tokens where bot_id = ?")
        .bind(bot_id)
        .scalar::<i64>()
        .await?
        .is_some())
}

/// Whether the saved token for `bot_id` is still `token`, read in the
/// caller's writer transaction. A rotation between a handler's read and its
/// write makes this false, so an old connection cannot repopulate reply
/// targets for its replacement.
pub async fn current_in(
    tx: &mut laravel::db::AnyTransaction<'_>,
    vault: &Vault,
    bot_id: &str,
    token: &str,
) -> laravel::Result<bool> {
    let sealed = tx
        .query("select token from bot_discord_tokens where bot_id = ?")
        .bind(bot_id)
        .scalar::<Vec<u8>>()
        .await?;
    Ok(sealed
        .and_then(|sealed| open(vault, bot_id, &sealed).ok())
        .is_some_and(|current| current == token))
}

/// Saves or removes a token and clears the old application's reply targets in
/// one transaction, so a reply can never cross a rotation.
pub async fn rotate(
    vault: &Vault,
    bot_id: &str,
    token: Option<&str>,
    state_key: &str,
) -> laravel::Result<()> {
    let sealed = token
        .map(|token| seal(vault, bot_id, token).map_err(vault_error))
        .transpose()?;
    db::connection(APP)?
        .transaction(async |tx| {
            if let Some(sealed) = sealed {
                tx.query(
                    "insert into bot_discord_tokens (bot_id, token, updated_at) values (?, ?, ?)
                     on conflict(bot_id) do update set token = excluded.token, updated_at = excluded.updated_at",
                )
                .bind(bot_id)
                .bind(sealed)
                .bind(crate::time::now_iso())
                .statement()
                .await?;
            } else {
                tx.query("delete from bot_discord_tokens where bot_id = ?")
                    .bind(bot_id)
                    .statement()
                    .await?;
            }
            tx.query("delete from settings where key = ?")
                .bind(state_key)
                .statement()
                .await?;
            Ok(())
        })
        .await
}

/// Drops tokens of bots that no longer exist, as the TypeScript store did.
pub async fn retain(keep: &HashSet<String>) -> laravel::Result<()> {
    if keep.is_empty() {
        db::connection(APP)?
            .query("delete from bot_discord_tokens")
            .statement()
            .await?;
        return Ok(());
    }
    let mut ids: Vec<&str> = keep.iter().map(String::as_str).collect();
    ids.sort_unstable();
    let placeholders = vec!["?"; ids.len()].join(", ");
    let mut query = db::connection(APP)?.query(laravel::db::sqlx::AssertSqlSafe(format!(
        "delete from bot_discord_tokens where bot_id not in ({placeholders})"
    )));
    for id in ids {
        query = query.bind(id.to_owned());
    }
    query.statement().await?;
    Ok(())
}

/// Reads the TypeScript `{bot_id: token}` file for the importer. An empty
/// token is refused rather than silently dropped; no value enters an error
/// message.
pub fn read_file(path: &Path) -> anyhow::Result<BTreeMap<String, String>> {
    use anyhow::Context as _;
    let metadata = match std::fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(BTreeMap::new()),
        Err(error) => return Err(error).with_context(|| "reading discord-tokens.json"),
    };
    if !metadata.file_type().is_file() {
        anyhow::bail!("discord-tokens.json must be a regular file, not a symlink or directory");
    }
    let text = std::fs::read_to_string(path).with_context(|| "reading discord-tokens.json")?;
    let tokens: BTreeMap<String, String> =
        serde_json::from_str(&text).context("discord-tokens.json isn't a bot-to-token object")?;
    for (bot_id, token) in &tokens {
        if token.is_empty() {
            anyhow::bail!("discord-tokens.json has an empty token for {bot_id}");
        }
    }
    Ok(tokens)
}

fn vault_error(error: VaultError) -> laravel::Error {
    match error {
        VaultError::Io(error) => error.into(),
        other => laravel::abort_with(StatusCode::INTERNAL_SERVER_ERROR, other.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_shapes_match_discords() {
        assert!(valid(&"a".repeat(50)));
        assert!(valid(&format!(
            "{}.{}-_{}",
            "a".repeat(20),
            "b".repeat(20),
            "c".repeat(10)
        )));
        assert!(!valid(&"a".repeat(49)));
        assert!(!valid(&"a".repeat(101)));
        assert!(!valid(&format!("{} ", "a".repeat(49))));
        assert!(!valid("not a discord token"));
    }

    #[test]
    fn the_import_file_refuses_an_empty_token_without_quoting_it() {
        let dir = tempfile::tempdir().expect("temporary directory");
        let path = dir.path().join("discord-tokens.json");
        std::fs::write(&path, r#"{"bot_1":""}"#).expect("token file");
        let error = read_file(&path).expect_err("an empty token is refused");
        assert!(error.to_string().contains("bot_1"));
        assert!(!error.to_string().contains('"'));
    }

    #[test]
    fn the_import_file_must_be_a_regular_file() {
        let dir = tempfile::tempdir().expect("temporary directory");
        let real = dir.path().join("real.json");
        std::fs::write(&real, r#"{"bot_1":"token"}"#).expect("real file");
        let link = dir.path().join("discord-tokens.json");
        std::os::unix::fs::symlink(&real, &link).expect("symlink");
        assert!(
            read_file(&link).is_err(),
            "a symlink is refused, even to a file"
        );
        std::fs::remove_file(&real).expect("remove real file");
        assert!(read_file(&link).is_err(), "a dangling symlink is refused");
    }

    #[test]
    fn a_sealed_token_opens_only_for_its_bot() {
        let dir = tempfile::tempdir().expect("temporary directory");
        let vault = Vault::new(dir.path().join("secrets.key"));
        let token = "a".repeat(50);
        let sealed = seal(&vault, "bot_1", &token).expect("seal");
        assert_eq!(open(&vault, "bot_1", &sealed).expect("open"), token);
        assert!(open(&vault, "bot_2", &sealed).is_err());
    }
}
