//! Per-host Experimental › Sandboxes settings and write-only Sprites token storage.
//!
//! The Sprites API token is sealed in `sandbox_provider_tokens` using
//! `Vault::seal_field` and NEVER returned by any API endpoint, included in
//! snapshots, or written to logs.

use axum::http::StatusCode;
use patterm_protocol::changes::ChangeTopic;
use patterm_protocol::sandboxes::{
    DEFAULT_MAX_CONCURRENT_SANDBOXES, MAX_CONCURRENT_SANDBOXES_LIMIT, MIN_CONCURRENT_SANDBOXES,
    PROVIDER_LABEL, SUPPORTED_HARNESSES, SandboxProvider, SandboxSettings, SandboxSettingsView,
    SandboxTokenUpdate, SessionPlacement,
};

use super::store;
use crate::app::App;
use crate::database::Database;
use crate::error::{AppError, AppResult};
use crate::secrets::vault::{Vault, VaultError};
use crate::settings::{self, Setting};
use crate::time::now_iso;

pub const TOKEN_TABLE: &str = "sandbox_provider_tokens";
pub const TOKEN_COLUMN: &str = "token";
const SPRITES_PROVIDER: &str = "sprites";

impl Setting for SandboxSettings {
    const KEY: &'static str = "sandboxes.settings.v1";
    const CHANGES: &'static [ChangeTopic] = &[ChangeTopic::Settings, ChangeTopic::Sandboxes];
}

#[derive(Clone, Debug)]
pub struct TokenStatus {
    pub configured: bool,
    pub readable: bool,
    pub updated_at: Option<String>,
}

/// Reads the per-host sandbox settings (off by default).
pub async fn read(db: &Database) -> AppResult<SandboxSettings> {
    settings::read::<SandboxSettings>(db).await
}

/// Inspects whether a Sprites token is stored and readable without returning it.
pub async fn token_status(db: &Database, vault: &Vault) -> AppResult<TokenStatus> {
    #[derive(sqlx::FromRow)]
    struct Row {
        token: Vec<u8>,
        updated_at: String,
    }
    let row = sqlx::query_as::<_, Row>(
        "select token, updated_at from sandbox_provider_tokens where provider = ?",
    )
    .bind(SPRITES_PROVIDER)
    .fetch_optional(db.read())
    .await?;
    let Some(row) = row else {
        return Ok(TokenStatus {
            configured: false,
            readable: false,
            updated_at: None,
        });
    };
    let readable = vault
        .open_field(TOKEN_TABLE, SPRITES_PROVIDER, TOKEN_COLUMN, &row.token)
        .is_ok();
    Ok(TokenStatus {
        configured: true,
        readable,
        updated_at: Some(row.updated_at),
    })
}

/// Opens the sealed Sprites token for server-side provider calls only.
/// Never log or expose the returned string.
pub async fn read_token(db: &Database, vault: &Vault) -> AppResult<Option<String>> {
    let sealed = sqlx::query_scalar::<_, Vec<u8>>(
        "select token from sandbox_provider_tokens where provider = ?",
    )
    .bind(SPRITES_PROVIDER)
    .fetch_optional(db.read())
    .await?;
    let Some(sealed) = sealed else {
        return Ok(None);
    };
    let plaintext = vault
        .open_field(TOKEN_TABLE, SPRITES_PROVIDER, TOKEN_COLUMN, &sealed)
        .map_err(vault_error)?;
    Ok(Some(plaintext))
}

/// Builds the owner-facing per-host `SandboxSettingsView`.
pub async fn view(app: &App) -> AppResult<SandboxSettingsView> {
    let current = read(&app.db).await?;
    let vault = app.secrets.vault();
    let token = token_status(&app.db, &vault).await?;
    let supported = patterm_sandbox::SANDBOX_HOST_SUPPORTED;
    let unsupported_reason = (!supported)
        .then(|| format!("{PROVIDER_LABEL} sandboxes are not supported on this platform yet."));
    let active_count = store::active_count(&app.db).await?;
    let existing_sandboxes_count = store::existing_unverified_count(&app.db).await?;
    let can_launch_new = supported && current.enabled && token.configured && token.readable;
    let effective_default_placement =
        if can_launch_new && current.default_placement == SessionPlacement::Sandbox {
            SessionPlacement::Sandbox
        } else {
            SessionPlacement::Local
        };
    Ok(SandboxSettingsView {
        supported,
        unsupported_reason,
        settings: current,
        provider_label: SandboxProvider::Sprites.label().to_owned(),
        token_configured: token.configured,
        token_readable: token.readable,
        token_updated_at: token.updated_at,
        supported_harnesses: SUPPORTED_HARNESSES.to_vec(),
        default_max_concurrent: u32::from(DEFAULT_MAX_CONCURRENT_SANDBOXES),
        max_concurrent_min: u32::from(MIN_CONCURRENT_SANDBOXES),
        max_concurrent_max: u32::from(MAX_CONCURRENT_SANDBOXES_LIMIT),
        active_count,
        can_launch_new,
        effective_default_placement,
        existing_sandboxes_count,
    })
}

/// Updates the per-host sandbox settings. Disabling blocks new launches only.
pub async fn update(app: &App, next: SandboxSettings) -> AppResult<SandboxSettingsView> {
    settings::update(app, next).await?;
    view(app).await
}

/// Provisions, replaces, or clears the write-only Sprites token.
///
/// Guards against stranding existing or cleanup-unverified Sprites resources:
/// deleting a token or replacing an already-readable token while non-destroyed
/// or unverified sandboxes exist is refused with 409 unless `force` is true.
/// Replacing an unreadable token (e.g. after vault key loss) is permitted
/// without `force` so the owner can recover cleanup/resume access.
pub async fn update_token(app: &App, input: SandboxTokenUpdate) -> AppResult<SandboxSettingsView> {
    let vault = app.secrets.vault();
    let existing_token = token_status(&app.db, &vault).await?;
    let existing_sandboxes = store::existing_unverified_count(&app.db).await?;

    let cleaned = match input.token {
        Some(raw) => {
            let trimmed = raw.trim().to_owned();
            if trimmed.is_empty() {
                return Err(AppError::refused(format!(
                    "{PROVIDER_LABEL} token must not be empty; pass null to clear it"
                )));
            }
            if trimmed.len() > 4096 || trimmed.chars().any(|ch| ch.is_control()) {
                return Err(AppError::refused(format!(
                    "{PROVIDER_LABEL} token contains invalid characters or exceeds maximum length"
                )));
            }
            Some(trimmed)
        }
        None => None,
    };

    match &cleaned {
        None => {
            if existing_token.configured && existing_sandboxes > 0 && !input.force {
                return Err(AppError::http(
                    StatusCode::CONFLICT,
                    format!(
                        "{existing_sandboxes} active or unverified {PROVIDER_LABEL} sandbox(es) still exist on this host. Destroy them first so they are not stranded, or confirm removal with force=true."
                    ),
                ));
            }
        }
        Some(_) => {
            if existing_token.configured
                && existing_token.readable
                && existing_sandboxes > 0
                && !input.force
            {
                return Err(AppError::http(
                    StatusCode::CONFLICT,
                    format!(
                        "{existing_sandboxes} active or unverified {PROVIDER_LABEL} sandbox(es) still exist on this host. Replacing the {PROVIDER_LABEL} token may strand them if it belongs to a different account. Destroy them first, or confirm replacement with force=true."
                    ),
                ));
            }
        }
    }

    let sealed = cleaned
        .as_deref()
        .map(|plaintext| {
            vault
                .seal_field(TOKEN_TABLE, SPRITES_PROVIDER, TOKEN_COLUMN, plaintext)
                .map_err(vault_error)
        })
        .transpose()?;

    let mut tx = app.db.begin().await?;
    match sealed {
        Some(bytes) => {
            sqlx::query(
                "insert into sandbox_provider_tokens (provider, token, updated_at)
                 values (?, ?, ?)
                 on conflict(provider) do update set
                   token = excluded.token,
                   updated_at = excluded.updated_at",
            )
            .bind(SPRITES_PROVIDER)
            .bind(bytes)
            .bind(now_iso())
            .execute(&mut *tx)
            .await?;
        }
        None => {
            sqlx::query("delete from sandbox_provider_tokens where provider = ?")
                .bind(SPRITES_PROVIDER)
                .execute(&mut *tx)
                .await?;
        }
    }
    tx.commit().await?;

    settings::announce(app, &[ChangeTopic::Settings, ChangeTopic::Sandboxes]).await;
    view(app).await
}

fn vault_error(error: VaultError) -> AppError {
    match error {
        VaultError::Io(error) => error.into(),
        other => AppError::http(StatusCode::INTERNAL_SERVER_ERROR, other.to_string()),
    }
}
