//! The user's external MCP servers (`mcp_servers`): saving them as Settings
//! and the importer do, and which reach a launch or code mode. Every
//! enabled server reaches every harness; `harnesses` is kept only so the
//! importer copies rows unchanged.
//!
//! `env`, `headers` and `oauth_client_secret` are sealed by the vault for
//! `mcp_servers/<id>/<column>` (CONVENTIONS, "Sealed values"). [`Row`] holds
//! them opened; only [`save`] writes them, sealed before the query is built.
//! An empty map is stored as null, so a server without secrets needs no key.

use std::collections::BTreeMap;
use std::sync::{Arc, LazyLock};

use laravel::db;
use patterm_mcp_client::{Auth, Delivery, ServerConfig, Transport};
use patterm_protocol::mcp_servers::{
    McpAuth, McpDelivery, McpServerView, McpSignInState, McpToolPolicy, McpTransport,
    SaveMcpServer, SaveMcpTransport,
};
use regex::Regex;

use crate::database::{APP, APP_READ};
use crate::mcp::refused;
use crate::secrets::Secrets;
use crate::secrets::vault::Vault;

pub const TABLE: &str = "mcp_servers";
/// The sealed columns.
pub const SEALED: [&str; 3] = ["env", "headers", "oauth_client_secret"];

/// Every harness, as today's rows list them.
const HARNESSES: &str = r#"["claude","codex","opencode","agy"]"#;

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
#[derive(db::FromRow)]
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
) -> laravel::Result<Option<Vec<u8>>> {
    match value {
        None | Some("{}") => Ok(None),
        Some(text) => vault
            .seal_field(TABLE, id, column, text)
            .map(Some)
            .map_err(|error| laravel::Error::msg(error.to_string())),
    }
}

async fn vault() -> laravel::Result<Arc<Vault>> {
    Ok(laravel::resolve::<Secrets>().await?.vault())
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
pub async fn list() -> laravel::Result<Vec<Row>> {
    let vault = vault().await?;
    Ok(db::connection(APP_READ)?
        .query(select!("order by name collate nocase"))
        .select_as::<Stored>()
        .await?
        .into_iter()
        .map(|stored| stored.open(&vault))
        .collect())
}

pub async fn find(id: &str) -> laravel::Result<Option<Row>> {
    find_on(APP_READ, id).await
}

/// On `connection`: a write transaction reads its own rows on `APP`.
async fn find_on(connection: &str, id: &str) -> laravel::Result<Option<Row>> {
    let vault = vault().await?;
    Ok(db::connection(connection)?
        .query(select!("where id = ?"))
        .bind(id)
        .select_one_as::<Stored>()
        .await?
        .map(|stored| stored.open(&vault)))
}

pub async fn get(id: &str) -> laravel::Result<Row> {
    get_on(APP_READ, id).await
}

async fn get_on(connection: &str, id: &str) -> laravel::Result<Row> {
    find_on(connection, id)
        .await?
        .ok_or_else(|| refused(format!("Unknown MCP server: {id}")))
}

pub async fn find_by_name(name: &str) -> laravel::Result<Option<Row>> {
    find_by_name_on(APP_READ, name).await
}

async fn find_by_name_on(connection: &str, name: &str) -> laravel::Result<Option<Row>> {
    let vault = vault().await?;
    Ok(db::connection(connection)?
        .query(select!("where name = ? collate nocase"))
        .bind(name)
        .select_one_as::<Stored>()
        .await?
        .map(|stored| stored.open(&vault)))
}

/// Enabled servers a harness gets natively at launch. Harnesses that use
/// Patterm's code mode get only `direct` ones; the rest reach them through
/// `execute`.
pub async fn for_launch(harness: &str) -> laravel::Result<Vec<ServerConfig>> {
    let code_mode = crate::mcp::code_mode::CODE_MODE_HARNESSES.contains(&harness);
    Ok(list()
        .await?
        .iter()
        .map(Row::config)
        .filter(|server| server.enabled && (!code_mode || server.delivery == Delivery::Direct))
        .collect())
}

/// Enabled servers code mode offers as namespaces.
pub async fn for_code_mode() -> laravel::Result<Vec<ServerConfig>> {
    Ok(list()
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

fn text(value: &str, max: usize, what: &str) -> laravel::Result<()> {
    if value.chars().count() > max {
        return Err(refused(format!("{what} is longer than {max} characters")));
    }
    if value.contains('\0') {
        return Err(refused(format!("{what} must not contain NUL characters")));
    }
    Ok(())
}

/// An optional field that, when given, isn't blank.
fn optional(
    value: Option<String>,
    max: usize,
    trim: bool,
    what: &str,
) -> laravel::Result<Option<String>> {
    let Some(value) = value else { return Ok(None) };
    let value = if trim { value.trim().to_owned() } else { value };
    if value.is_empty() {
        return Err(refused(format!("{what} must not be empty")));
    }
    text(&value, max, what)?;
    Ok(Some(value))
}

fn check(input: SaveMcpServer) -> laravel::Result<Checked> {
    let name = input.name.trim().to_owned();
    if !NAME.is_match(&name) {
        return Err(refused("Use 1–64 letters, digits, hyphens, or underscores"));
    }
    if name.eq_ignore_ascii_case(crate::mcp::permissions::PATTERM_SERVER) {
        return Err(refused(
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
                return Err(refused("Command is required"));
            }
            if args.len() > 100 {
                return Err(refused("Use at most 100 arguments"));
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
                return Err(refused("Use an http or https URL"));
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

fn check_map(map: &BTreeMap<String, String>, names: &Regex, message: &str) -> laravel::Result<()> {
    for (name, value) in map {
        if !names.is_match(name) {
            return Err(refused(message));
        }
        text(value, 8192, name)?;
    }
    Ok(())
}

/// Adds a server or edits the one `id` names. A different endpoint, client
/// or sign-in mode needs a new sign-in, so it drops the saved credentials.
/// Returns the row and whether credentials were dropped.
pub async fn save(input: SaveMcpServer) -> laravel::Result<(Row, bool)> {
    if input
        .id
        .as_ref()
        .is_some_and(|id| id.is_empty() || id.len() > 200)
    {
        return Err(refused("Invalid MCP server ID"));
    }
    let id = input.id.clone();
    let checked = check(input)?;
    let vault = vault().await?;
    db::transaction(async |_| {
        let connection = db::connection(APP)?;
        let existing = match &id {
            Some(id) => Some(get_on(APP, id).await?),
            None => None,
        };
        if let Some(clash) = find_by_name_on(APP, &checked.name).await?
            && existing
                .as_ref()
                .is_none_or(|existing| existing.id != clash.id)
        {
            return Err(refused(format!(
                "An MCP server named {} already exists",
                checked.name
            )));
        }
        let now = crate::time::now_iso();
        let id = existing.as_ref().map_or_else(
            || format!("mcpsrv_{}", laravel::str::uuid()),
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
               oauth_scopes = ?11, harnesses = ?12, enabled = ?13, delivery = ?14, updated_at = ?15
             where id = ?16"
        } else {
            "insert into mcp_servers (name, transport, command, args, env, url, headers, auth,
               oauth_client_id, oauth_client_secret, oauth_scopes, harnesses, enabled, delivery,
               updated_at, id, created_at)
             values (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?15)"
        };
        connection
            .query(query)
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
            .bind(HARNESSES)
            .bind(i64::from(checked.enabled))
            .bind(checked.delivery)
            .bind(&now)
            .bind(&id)
            .statement()
            .await?;
        let reset = existing.as_ref().is_some_and(|existing| {
            existing.transport != checked.transport
                || (existing.http()
                    && (existing.url != checked.url
                        || existing.oauth_client_id != checked.oauth_client_id
                        || existing.auth != checked.auth))
        });
        if reset {
            connection
                .query("delete from mcp_server_credentials where server_id = ?")
                .bind(&id)
                .statement()
                .await?;
        }
        Ok((get_on(APP, &id).await?, reset))
    })
    .await
}

/// Deletes a server with its credentials and saved tool policies.
pub async fn delete(id: &str) -> laravel::Result<bool> {
    db::transaction(async |_| {
        let connection = db::connection(APP)?;
        connection
            .query("delete from mcp_tool_permissions where server_key = ?")
            .bind(id)
            .statement()
            .await?;
        let deleted = connection
            .query("delete from mcp_servers where id = ?")
            .bind(id)
            .statement()
            .await?
            .rows_affected();
        Ok(deleted > 0)
    })
    .await
}

/// Saved tool policies, by server key (a server ID, or `patterm`).
pub async fn tool_policies(server_key: &str) -> laravel::Result<BTreeMap<String, McpToolPolicy>> {
    #[derive(db::FromRow)]
    struct Saved {
        tool_name: String,
        policy: String,
    }
    let rows = db::connection(APP_READ)?
        .query("select tool_name, policy from mcp_tool_permissions where server_key = ?")
        .bind(server_key)
        .select_as::<Saved>()
        .await?;
    Ok(rows
        .into_iter()
        .filter_map(|row| policy(&row.policy).map(|policy| (row.tool_name, policy)))
        .collect())
}

/// How many policies each server key has saved.
pub async fn policy_counts() -> laravel::Result<BTreeMap<String, u32>> {
    #[derive(db::FromRow)]
    struct Count {
        server_key: String,
        count: i64,
    }
    let rows = db::connection(APP_READ)?
        .query("select server_key, count(*) as count from mcp_tool_permissions group by server_key")
        .select_as::<Count>()
        .await?;
    Ok(rows
        .into_iter()
        .map(|row| (row.server_key, u32::try_from(row.count).unwrap_or(u32::MAX)))
        .collect())
}

pub async fn tool_policy(server_key: &str, tool: &str) -> laravel::Result<Option<McpToolPolicy>> {
    let saved: Option<String> = db::connection(APP_READ)?
        .query("select policy from mcp_tool_permissions where server_key = ? and tool_name = ?")
        .bind(server_key)
        .bind(tool)
        .scalar()
        .await?;
    Ok(saved.as_deref().and_then(policy))
}

/// Saves a tool's policy, or clears it back to the default.
pub async fn set_tool_policy(
    server_key: &str,
    tool: &str,
    policy: Option<McpToolPolicy>,
) -> laravel::Result<()> {
    let connection = db::connection(APP)?;
    match policy {
        None => {
            connection
                .query("delete from mcp_tool_permissions where server_key = ? and tool_name = ?")
                .bind(server_key)
                .bind(tool)
                .statement()
                .await?;
        }
        Some(policy) => {
            connection
                .query(
                    "insert into mcp_tool_permissions (server_key, tool_name, policy, updated_at)
                     values (?, ?, ?, ?)
                     on conflict(server_key, tool_name) do update
                       set policy = excluded.policy, updated_at = excluded.updated_at",
                )
                .bind(server_key)
                .bind(tool)
                .bind(policy_text(policy))
                .bind(crate::time::now_iso())
                .statement()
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
