//! The user's external MCP servers (`mcp_servers`): saving them as Settings
//! and the importer do, and which reach a launch or code mode.
//!
//! `env`, `headers` and `oauth_client_secret` are sealed by the vault for
//! `mcp_servers/<id>/<column>` (CONVENTIONS, "Sealed values"). [`Row`] holds
//! them opened; only [`save`] writes them, sealed before the query is built.
//! An empty map is stored as null, so a server without secrets needs no key.

use std::collections::BTreeMap;
use std::sync::LazyLock;

use patterm_mcp_client::{Auth, Delivery, ServerConfig, Transport};
use patterm_protocol::mcp_servers::{
    McpAuth, McpDelivery, McpServerView, McpSignInState, McpToolPolicy, McpTransport,
    SaveMcpServer, SaveMcpTransport,
};
use regex::Regex;
use sqlx::SqliteConnection;

use crate::app::App;
use crate::database::Database;
use crate::error::{AppError, AppResult};
use crate::secrets::vault::Vault;

pub const TABLE: &str = "mcp_servers";
/// The sealed columns.
pub const SEALED: [&str; 3] = ["env", "headers", "oauth_client_secret"];

static NAME: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z0-9_-]{1,64}$").expect("valid"));
static VARIABLE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z_][A-Za-z0-9_]*$").expect("valid"));
static HEADER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[!#$%&'*+.^_`|~0-9A-Za-z-]+$").expect("valid"));

/// One `mcp_servers` row, its secrets opened. Its `Debug` leaves them out.
#[derive(Clone)]
pub struct Row {
    pub id: String,
    pub name: String,
    pub transport: String,
    pub command: Option<String>,
    pub args: String,
    pub env: String,
    pub url: Option<String>,
    pub headers: String,
    pub auth: String,
    pub oauth_client_id: Option<String>,
    pub oauth_client_secret: Option<String>,
    pub oauth_scopes: Option<String>,
    pub enabled: i64,
    pub delivery: String,
    pub created_at: String,
    pub updated_at: String,
}

impl std::fmt::Debug for Row {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Row")
            .field("id", &self.id)
            .field("name", &self.name)
            .field("transport", &self.transport)
            .finish_non_exhaustive()
    }
}

/// The row as stored, its secrets sealed.
#[derive(sqlx::FromRow)]
struct Stored {
    id: String,
    name: String,
    transport: String,
    command: Option<String>,
    args: String,
    env: Option<Vec<u8>>,
    url: Option<String>,
    headers: Option<Vec<u8>>,
    auth: String,
    oauth_client_id: Option<String>,
    oauth_client_secret: Option<Vec<u8>>,
    oauth_scopes: Option<String>,
    enabled: i64,
    delivery: String,
    created_at: String,
    updated_at: String,
}

impl Stored {
    fn open(self, vault: &Vault) -> Row {
        let open = |column: &str, sealed: Option<Vec<u8>>| {
            let sealed = sealed?;
            vault
                .open_field(TABLE, &self.id, column, &sealed)
                .inspect_err(|error| {
                    tracing::warn!(server_id = %self.id, column, %error, "could not open an MCP server's secret");
                })
                .ok()
        };
        let env = open("env", self.env.clone()).unwrap_or_else(|| "{}".into());
        let headers = open("headers", self.headers.clone()).unwrap_or_else(|| "{}".into());
        let oauth_client_secret = open("oauth_client_secret", self.oauth_client_secret.clone());
        Row {
            id: self.id,
            name: self.name,
            transport: self.transport,
            command: self.command,
            args: self.args,
            env,
            url: self.url,
            headers,
            auth: self.auth,
            oauth_client_id: self.oauth_client_id,
            oauth_client_secret,
            oauth_scopes: self.oauth_scopes,
            enabled: self.enabled,
            delivery: self.delivery,
            created_at: self.created_at,
            updated_at: self.updated_at,
        }
    }
}

/// Seals a column for `id`; an empty map or no value is stored as null.
pub fn seal(
    vault: &Vault,
    id: &str,
    column: &str,
    value: Option<&str>,
) -> AppResult<Option<Vec<u8>>> {
    match value {
        None | Some("{}") => Ok(None),
        Some(text) => vault
            .seal_field(TABLE, id, column, text)
            .map(Some)
            .map_err(|error| AppError::msg(error.to_string())),
    }
}

macro_rules! select {
    ($rest:literal) => {
        concat!(
            "select id, name, transport, command, args, env, url, headers, auth, oauth_client_id,
               oauth_client_secret, oauth_scopes, enabled, delivery, created_at, updated_at
             from mcp_servers ",
            $rest
        )
    };
}

impl Row {
    fn http(&self) -> bool {
        self.transport == "http"
    }

    pub fn signs_in(&self) -> bool {
        self.http() && self.auth == "oauth"
    }

    fn delivery(&self) -> Delivery {
        if self.delivery == "direct" {
            Delivery::Direct
        } else {
            Delivery::Codemode
        }
    }

    /// As the MCP client takes it. Unreadable JSON reads as empty, as it
    /// did in TypeScript.
    pub fn config(&self) -> ServerConfig {
        let transport = if self.http() {
            Transport::Http {
                url: self.url.clone().unwrap_or_default(),
                headers: json_or_default(&self.headers),
                auth: if self.auth == "oauth" {
                    Auth::Oauth {
                        client_id: self.oauth_client_id.clone(),
                        client_secret: self.oauth_client_secret.clone(),
                        scopes: self.oauth_scopes.clone(),
                    }
                } else {
                    Auth::None
                },
            }
        } else {
            Transport::Stdio {
                command: self.command.clone().unwrap_or_default(),
                args: json_or_default(&self.args),
                env: json_or_default(&self.env),
            }
        };
        ServerConfig {
            id: self.id.clone(),
            name: self.name.clone(),
            transport,
            enabled: self.enabled == 1,
            delivery: self.delivery(),
        }
    }

    pub fn view(&self, sign_in: Option<McpSignInState>, override_count: u32) -> McpServerView {
        let transport = if self.http() {
            McpTransport::Http {
                url: self.url.clone().unwrap_or_default(),
                headers: json_or_default(&self.headers),
                auth: if self.auth == "oauth" {
                    McpAuth::Oauth
                } else {
                    McpAuth::None
                },
                oauth_client_id: self.oauth_client_id.clone(),
                oauth_client_secret: self.oauth_client_secret.clone(),
                oauth_scopes: self.oauth_scopes.clone(),
            }
        } else {
            McpTransport::Stdio {
                command: self.command.clone().unwrap_or_default(),
                args: json_or_default(&self.args),
                env: json_or_default(&self.env),
            }
        };
        McpServerView {
            id: self.id.clone(),
            name: self.name.clone(),
            enabled: self.enabled == 1,
            delivery: match self.delivery() {
                Delivery::Direct => McpDelivery::Direct,
                Delivery::Codemode => McpDelivery::Codemode,
            },
            transport,
            override_count,
            created_at: self.created_at.clone(),
            updated_at: self.updated_at.clone(),
            sign_in: if self.signs_in() { sign_in } else { None },
        }
    }
}

fn json_or_default<T: serde::de::DeserializeOwned + Default>(text: &str) -> T {
    serde_json::from_str(text).unwrap_or_default()
}

/// Every server, by name.
pub async fn list(app: &App) -> AppResult<Vec<Row>> {
    let vault = app.secrets.vault();
    Ok(
        sqlx::query_as::<_, Stored>(select!("order by name collate nocase"))
            .fetch_all(app.db.read())
            .await?
            .into_iter()
            .map(|stored| stored.open(&vault))
            .collect(),
    )
}

pub async fn find(app: &App, id: &str) -> AppResult<Option<Row>> {
    let vault = app.secrets.vault();
    let mut conn = app.db.read().acquire().await?;
    find_in(&mut conn, &vault, id).await
}

async fn find_in(conn: &mut SqliteConnection, vault: &Vault, id: &str) -> AppResult<Option<Row>> {
    Ok(sqlx::query_as::<_, Stored>(select!("where id = ?"))
        .bind(id)
        .fetch_optional(&mut *conn)
        .await?
        .map(|stored| stored.open(vault)))
}

pub async fn get(app: &App, id: &str) -> AppResult<Row> {
    let vault = app.secrets.vault();
    let mut conn = app.db.read().acquire().await?;
    get_in(&mut conn, &vault, id).await
}

async fn get_in(conn: &mut SqliteConnection, vault: &Vault, id: &str) -> AppResult<Row> {
    find_in(conn, vault, id)
        .await?
        .ok_or_else(|| AppError::refused(format!("Unknown MCP server: {id}")))
}

pub async fn find_by_name(app: &App, name: &str) -> AppResult<Option<Row>> {
    let vault = app.secrets.vault();
    let mut conn = app.db.read().acquire().await?;
    find_by_name_in(&mut conn, &vault, name).await
}

async fn find_by_name_in(
    conn: &mut SqliteConnection,
    vault: &Vault,
    name: &str,
) -> AppResult<Option<Row>> {
    Ok(
        sqlx::query_as::<_, Stored>(select!("where name = ? collate nocase"))
            .bind(name)
            .fetch_optional(&mut *conn)
            .await?
            .map(|stored| stored.open(vault)),
    )
}

/// Enabled servers a harness gets natively at launch. Harnesses that use
/// Patterm's code mode get only `direct` ones; the rest reach them through
/// `execute`.
pub async fn for_launch(app: &App, harness: &str) -> AppResult<Vec<ServerConfig>> {
    let code_mode = crate::mcp::code_mode::CODE_MODE_HARNESSES.contains(&harness);
    Ok(list(app)
        .await?
        .iter()
        .map(Row::config)
        .filter(|server| server.enabled && (!code_mode || server.delivery == Delivery::Direct))
        .collect())
}

/// Enabled servers code mode offers as namespaces.
pub async fn for_code_mode(app: &App) -> AppResult<Vec<ServerConfig>> {
    Ok(list(app)
        .await?
        .iter()
        .map(Row::config)
        .filter(|server| server.enabled && server.delivery == Delivery::Codemode)
        .collect())
}

/// What a save writes, checked as TypeScript's zod schema did.
struct Checked {
    name: String,
    transport: &'static str,
    command: Option<String>,
    args: String,
    env: String,
    url: Option<String>,
    headers: String,
    auth: &'static str,
    oauth_client_id: Option<String>,
    oauth_client_secret: Option<String>,
    oauth_scopes: Option<String>,
    enabled: bool,
    delivery: &'static str,
}

fn text(value: &str, max: usize, what: &str) -> AppResult<()> {
    if value.chars().count() > max {
        return Err(AppError::refused(format!("{what} is longer than {max} characters")));
    }
    if value.contains('\0') {
        return Err(AppError::refused(format!("{what} must not contain NUL characters")));
    }
    Ok(())
}

/// An optional field that, when given, isn't blank.
fn optional(
    value: Option<String>,
    max: usize,
    trim: bool,
    what: &str,
) -> AppResult<Option<String>> {
    let Some(value) = value else { return Ok(None) };
    let value = if trim { value.trim().to_owned() } else { value };
    if value.is_empty() {
        return Err(AppError::refused(format!("{what} must not be empty")));
    }
    text(&value, max, what)?;
    Ok(Some(value))
}

fn check(input: SaveMcpServer) -> AppResult<Checked> {
    let name = input.name.trim().to_owned();
    if !NAME.is_match(&name) {
        return Err(AppError::refused("Use 1–64 letters, digits, hyphens, or underscores"));
    }
    if name.eq_ignore_ascii_case(crate::mcp::permissions::PATTERM_SERVER) {
        return Err(AppError::refused(
            "The name patterm is reserved for Patterm's own server",
        ));
    }
    let delivery = match input.delivery {
        McpDelivery::Codemode => "codemode",
        McpDelivery::Direct => "direct",
    };
    let mut checked = Checked {
        name,
        transport: "stdio",
        command: None,
        args: "[]".into(),
        env: "{}".into(),
        url: None,
        headers: "{}".into(),
        auth: "none",
        oauth_client_id: None,
        oauth_client_secret: None,
        oauth_scopes: None,
        enabled: input.enabled,
        delivery,
    };
    match input.transport {
        SaveMcpTransport::Stdio { command, args, env } => {
            text(&command, 4096, "Command")?;
            if command.trim().is_empty() {
                return Err(AppError::refused("Command is required"));
            }
            if args.len() > 100 {
                return Err(AppError::refused("Use at most 100 arguments"));
            }
            for arg in &args {
                text(arg, 4096, "An argument")?;
            }
            check_map(
                &env,
                &VARIABLE,
                "Environment variable names use letters, digits, and underscores",
            )?;
            checked.command = Some(command);
            checked.args = serde_json::to_string(&args)?;
            checked.env = serde_json::to_string(&env)?;
        }
        SaveMcpTransport::Http {
            url,
            headers,
            auth,
            oauth_client_id,
            oauth_client_secret,
            oauth_scopes,
        } => {
            let url = url.trim().to_owned();
            if !url::Url::parse(&url)
                .is_ok_and(|parsed| matches!(parsed.scheme(), "http" | "https"))
            {
                return Err(AppError::refused("Use an http or https URL"));
            }
            check_map(&headers, &HEADER, "Invalid header name")?;
            checked.transport = "http";
            checked.url = Some(url);
            checked.headers = serde_json::to_string(&headers)?;
            checked.auth = match auth {
                McpAuth::None => "none",
                McpAuth::Oauth => "oauth",
            };
            checked.oauth_client_id = optional(oauth_client_id, 512, true, "Client ID")?;
            checked.oauth_client_secret =
                optional(oauth_client_secret, 1024, false, "Client secret")?;
            checked.oauth_scopes = optional(oauth_scopes, 1024, true, "Scopes")?;
        }
    }
    Ok(checked)
}

fn check_map(map: &BTreeMap<String, String>, names: &Regex, message: &str) -> AppResult<()> {
    for (name, value) in map {
        if !names.is_match(name) {
            return Err(AppError::refused(message));
        }
        text(value, 8192, name)?;
    }
    Ok(())
}

/// Adds a server or edits the one `id` names. A different endpoint, client
/// or sign-in mode needs a new sign-in, so it drops the saved credentials.
/// Returns the row and whether credentials were dropped.
pub async fn save(app: &App, input: SaveMcpServer) -> AppResult<(Row, bool)> {
    if input
        .id
        .as_ref()
        .is_some_and(|id| id.is_empty() || id.len() > 200)
    {
        return Err(AppError::refused("Invalid MCP server ID"));
    }
    let id = input.id.clone();
    let checked = check(input)?;
    let vault = app.secrets.vault();
    let mut tx = app.db.begin().await?;
    let existing = match &id {
        Some(id) => Some(get_in(&mut tx, &vault, id).await?),
        None => None,
    };
    if let Some(clash) = find_by_name_in(&mut tx, &vault, &checked.name).await?
        && existing
            .as_ref()
            .is_none_or(|existing| existing.id != clash.id)
    {
        return Err(AppError::refused(format!(
            "An MCP server named {} already exists",
            checked.name
        )));
    }
    let now = crate::time::now_iso();
    let id = existing.as_ref().map_or_else(
        || format!("mcpsrv_{}", uuid::Uuid::new_v4()),
        |row| row.id.clone(),
    );
    let env = seal(&vault, &id, "env", Some(&checked.env))?;
    let headers = seal(&vault, &id, "headers", Some(&checked.headers))?;
    let client_secret = seal(
        &vault,
        &id,
        "oauth_client_secret",
        checked.oauth_client_secret.as_deref(),
    )?;
    let query = if existing.is_some() {
        "update mcp_servers set name = ?1, transport = ?2, command = ?3, args = ?4, env = ?5,
           url = ?6, headers = ?7, auth = ?8, oauth_client_id = ?9, oauth_client_secret = ?10,
           oauth_scopes = ?11, enabled = ?12, delivery = ?13, updated_at = ?14
         where id = ?15"
    } else {
        "insert into mcp_servers (name, transport, command, args, env, url, headers, auth,
           oauth_client_id, oauth_client_secret, oauth_scopes, enabled, delivery,
           updated_at, id, created_at)
         values (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?14)"
    };
    sqlx::query(query)
        .bind(&checked.name)
        .bind(checked.transport)
        .bind(&checked.command)
        .bind(&checked.args)
        .bind(env)
        .bind(&checked.url)
        .bind(headers)
        .bind(checked.auth)
        .bind(&checked.oauth_client_id)
        .bind(client_secret)
        .bind(&checked.oauth_scopes)
        .bind(i64::from(checked.enabled))
        .bind(checked.delivery)
        .bind(&now)
        .bind(&id)
        .execute(&mut *tx)
        .await?;
    let reset = existing.as_ref().is_some_and(|existing| {
        existing.transport != checked.transport
            || (existing.http()
                && (existing.url != checked.url
                    || existing.oauth_client_id != checked.oauth_client_id
                    || existing.auth != checked.auth))
    });
    if reset {
        sqlx::query("delete from mcp_server_credentials where server_id = ?")
            .bind(&id)
            .execute(&mut *tx)
            .await?;
    }
    let row = get_in(&mut tx, &vault, &id).await?;
    tx.commit().await?;
    Ok((row, reset))
}

/// Deletes a server with its credentials and saved tool policies.
pub async fn delete(db: &Database, id: &str) -> AppResult<bool> {
    let mut tx = db.begin().await?;
    sqlx::query("delete from mcp_tool_permissions where server_key = ?")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    let deleted = sqlx::query("delete from mcp_servers where id = ?")
        .bind(id)
        .execute(&mut *tx)
        .await?
        .rows_affected();
    tx.commit().await?;
    Ok(deleted > 0)
}

/// Saved tool policies, by server key (a server ID, or `patterm`).
pub async fn tool_policies(
    db: &Database,
    server_key: &str,
) -> AppResult<BTreeMap<String, McpToolPolicy>> {
    #[derive(sqlx::FromRow)]
    struct Saved {
        tool_name: String,
        policy: String,
    }
    let rows = sqlx::query_as::<_, Saved>(
        "select tool_name, policy from mcp_tool_permissions where server_key = ?",
    )
    .bind(server_key)
    .fetch_all(db.read())
    .await?;
    Ok(rows
        .into_iter()
        .filter_map(|row| policy(&row.policy).map(|policy| (row.tool_name, policy)))
        .collect())
}

/// How many policies each server key has saved.
pub async fn policy_counts(db: &Database) -> AppResult<BTreeMap<String, u32>> {
    #[derive(sqlx::FromRow)]
    struct Count {
        server_key: String,
        count: i64,
    }
    let rows = sqlx::query_as::<_, Count>(
        "select server_key, count(*) as count from mcp_tool_permissions group by server_key",
    )
    .fetch_all(db.read())
    .await?;
    Ok(rows
        .into_iter()
        .map(|row| (row.server_key, u32::try_from(row.count).unwrap_or(u32::MAX)))
        .collect())
}

pub async fn tool_policy(
    db: &Database,
    server_key: &str,
    tool: &str,
) -> AppResult<Option<McpToolPolicy>> {
    let saved: Option<String> = sqlx::query_scalar(
        "select policy from mcp_tool_permissions where server_key = ? and tool_name = ?",
    )
    .bind(server_key)
    .bind(tool)
    .fetch_optional(db.read())
    .await?;
    Ok(saved.as_deref().and_then(policy))
}

/// Saves a tool's policy, or clears it back to the default.
pub async fn set_tool_policy(
    db: &Database,
    server_key: &str,
    tool: &str,
    policy: Option<McpToolPolicy>,
) -> AppResult<()> {
    match policy {
        None => {
            sqlx::query("delete from mcp_tool_permissions where server_key = ? and tool_name = ?")
                .bind(server_key)
                .bind(tool)
                .execute(db.write())
                .await?;
        }
        Some(policy) => {
            sqlx::query(
                "insert into mcp_tool_permissions (server_key, tool_name, policy, updated_at)
                 values (?, ?, ?, ?)
                 on conflict(server_key, tool_name) do update
                   set policy = excluded.policy, updated_at = excluded.updated_at",
            )
            .bind(server_key)
            .bind(tool)
            .bind(policy_text(policy))
            .bind(crate::time::now_iso())
            .execute(db.write())
            .await?;
        }
    }
    Ok(())
}

pub fn policy(text: &str) -> Option<McpToolPolicy> {
    match text {
        "allow" => Some(McpToolPolicy::Allow),
        "ask" => Some(McpToolPolicy::Ask),
        "deny" => Some(McpToolPolicy::Deny),
        _ => None,
    }
}

pub fn policy_text(policy: McpToolPolicy) -> &'static str {
    match policy {
        McpToolPolicy::Allow => "allow",
        McpToolPolicy::Ask => "ask",
        McpToolPolicy::Deny => "deny",
    }
}
