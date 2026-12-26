//! The user's MCP servers in each harness's own configuration (TypeScript
//! `McpDelivery`). Remote servers never carry upstream secrets here: Claude
//! and Codex reach a managed server through Patterm's HTTP proxy with a
//! header helper, and Antigravity and OpenCode through the stdio bridge.
//!
//! The launch assembles Patterm's own `patterm` entry; these entries join it.
//! [`Shim`] is Patterm's helper as that harness runs it. Its environment
//! holds only paths and, for OpenCode, the bridge token, which reaches
//! OpenCode through its API, never a process's arguments.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};

use patterm_mcp_client::{ServerConfig, Transport};
use patterm_protocol::harness_host::CodexHeadersHelper;
use serde_json::{Map, Value, json};

/// A public marker, never a credential. Supplying a bearer turns off Codex's
/// own OAuth lookup; the helper authenticates the proxy in its own header.
pub const CODEX_PROXY_ENV: (&str, &str) = ("PATTERM_MCP_PROXY", "patterm-managed");

/// Patterm's helper, reused in another mode.
#[derive(Clone, Debug)]
pub struct Shim {
    pub command: String,
    /// The helper's environment: the socket and the identity file's path,
    /// or OpenCode's bridge token.
    pub env: BTreeMap<String, String>,
}

#[derive(Clone, Copy)]
enum Mode {
    Bridge,
    Exec,
    ProxyHeaders,
}

impl Mode {
    fn flag(self) -> &'static str {
        match self {
            Self::Bridge => "--mcp-bridge",
            Self::Exec => "--mcp-exec",
            Self::ProxyHeaders => "--mcp-proxy-headers",
        }
    }
}

impl Shim {
    fn args(&self, mode: Mode, server_id: &str) -> Vec<String> {
        vec![mode.flag().to_owned(), server_id.to_owned()]
    }

    /// A header helper as Claude and Codex run it, through `sh -c`. Neither
    /// gives the helper the server's environment, so it sets its own.
    fn headers_helper(&self, server_id: &str) -> String {
        self.env
            .iter()
            .map(|(key, value)| format!("{key}={}", shell_quote(value)))
            .chain(
                std::iter::once(self.command.as_str())
                    .chain([Mode::ProxyHeaders.flag(), server_id])
                    .map(shell_quote),
            )
            .collect::<Vec<_>>()
            .join(" ")
    }
}

/// The proxy URL for one server.
fn proxied(proxy: &str, server_id: &str) -> String {
    super::proxy::route(proxy, server_id)
}

/// Claude's `mcpServers` entries, by name. With `http_native` off (for
/// Antigravity), remote servers with managed headers use the stdio bridge.
pub fn claude_servers(
    servers: &[ServerConfig],
    shim: &Shim,
    proxy: Option<&str>,
    http_native: bool,
) -> Map<String, Value> {
    servers
        .iter()
        .map(|server| {
            let entry = match &server.transport {
                // Claude reads these from a file, so a server's environment,
                // which may hold secrets, is fetched by `--mcp-exec` instead.
                Transport::Stdio { env, .. } if !env.is_empty() && http_native => json!({
                    "command": shim.command,
                    "args": shim.args(Mode::Exec, &server.id),
                    "env": shim.env,
                }),
                Transport::Stdio { command, args, env } => {
                    json!({ "command": command, "args": args, "env": env })
                }
                Transport::Http { url, .. } if http_native && !server.managed_headers() => {
                    json!({ "type": "http", "url": url })
                }
                Transport::Http { .. } => match proxy.filter(|_| http_native) {
                    Some(proxy) => json!({
                        "type": "http",
                        "url": proxied(proxy, &server.id),
                        "headersHelper": shim.headers_helper(&server.id),
                    }),
                    None => json!({
                        "command": shim.command,
                        "args": shim.args(Mode::Bridge, &server.id),
                        "env": shim.env,
                    }),
                },
            };
            (server.name.clone(), entry)
        })
        .collect()
}

/// Antigravity's ACP `mcpServers`: stdio only, so remote servers use the
/// bridge.
pub fn agy_servers(servers: &[ServerConfig], shim: &Shim) -> Vec<Value> {
    claude_servers(servers, shim, None, false)
        .into_iter()
        .map(|(name, entry)| {
            let env: Vec<Value> = entry["env"]
                .as_object()
                .into_iter()
                .flatten()
                .map(|(name, value)| json!({ "name": name, "value": value }))
                .collect();
            json!({ "name": name, "command": entry["command"], "args": entry["args"], "env": env })
        })
        .collect()
}

/// OpenCode's configs, by name. It takes unmanaged remote servers natively
/// and bridges the rest.
pub fn opencode_servers(servers: &[ServerConfig], shim: &Shim) -> Vec<(String, Value)> {
    servers
        .iter()
        .map(|server| {
            let config = match &server.transport {
                Transport::Stdio { command, args, env } => json!({
                    "type": "local",
                    "command": std::iter::once(command).chain(args).collect::<Vec<_>>(),
                    "environment": env,
                    "disabled": false,
                }),
                Transport::Http { url, .. } if !server.managed_headers() => {
                    json!({ "type": "remote", "url": url, "disabled": false })
                }
                Transport::Http { .. } => json!({
                    "type": "local",
                    "command": std::iter::once(shim.command.clone())
                        .chain(shim.args(Mode::Bridge, &server.id))
                        .collect::<Vec<_>>(),
                    "environment": shim.env,
                    "disabled": false,
                }),
            };
            (server.name.clone(), config)
        })
        .collect()
}

/// Names and transports in Codex's own `config.toml` layers, read only.
#[derive(Debug, Default)]
pub struct CodexNative {
    transports: HashMap<String, BTreeSet<&'static str>>,
    names: BTreeSet<String>,
}

impl CodexNative {
    /// The system, user and project layers, as Codex merges them.
    pub fn read(codex_home: &Path, cwd: Option<&Path>) -> Self {
        let mut native = Self::default();
        let mut seen = BTreeSet::new();
        let mut files = if cfg!(windows) {
            let data = std::env::var_os("ProgramData")
                .map_or_else(|| PathBuf::from(r"C:\ProgramData"), PathBuf::from);
            vec![
                data.join("OpenAI").join("Codex").join("config.toml"),
                codex_home.join("managed_config.toml"),
            ]
        } else {
            let system = Path::new("/etc/codex");
            vec![
                system.join("config.toml"),
                system.join("managed_config.toml"),
            ]
        };
        files.push(codex_home.join("config.toml"));
        if let Some(cwd) = cwd {
            let mut project: Vec<PathBuf> = cwd
                .ancestors()
                .map(|directory| directory.join(".codex").join("config.toml"))
                .collect();
            project.reverse();
            files.extend(project);
        }
        for file in files {
            if seen.insert(file.clone()) {
                native.ingest(&file);
            }
        }
        native
    }

    fn ingest(&mut self, file: &Path) {
        let Ok(text) = std::fs::read_to_string(file) else {
            return;
        };
        let Ok(parsed) = text.parse::<toml::Table>() else {
            return;
        };
        let Some(servers) = parsed.get("mcp_servers").and_then(toml::Value::as_table) else {
            return;
        };
        for (name, entry) in servers {
            self.names.insert(name.clone());
            let Some(entry) = entry.as_table() else {
                continue;
            };
            let given = |key: &str| {
                entry
                    .get(key)
                    .and_then(toml::Value::as_str)
                    .is_some_and(|value| !value.trim().is_empty())
            };
            let found: Vec<&'static str> = [("url", "http"), ("command", "stdio")]
                .into_iter()
                .filter(|(key, _)| given(key))
                .map(|(_, transport)| transport)
                .collect();
            if !found.is_empty() {
                self.transports
                    .entry(name.clone())
                    .or_default()
                    .extend(found);
            }
        }
    }
}

/// Codex's `-c` overrides. They reach `ps` and Patterm's process records,
/// so nothing here is secret: a local server with environment runs through
/// `--mcp-exec`, which fetches it from Patterm, and reads the socket and
/// identity file's path from app-server's environment, which `env_vars`
/// names. An HTTP server's header helper gets neither: Codex runs it with
/// only `HOME` and `PATH`, so its command names the socket here and the
/// host adds the identity file, which it picks, as [`CodexHeadersHelper`].
/// `enabled = true` wins over a same-named native entry that is turned
/// off. A native entry with the other transport would merge `command` and
/// `url` field by field, so Patterm's server goes under `patterm_<name>`.
/// Without the proxy, HTTP servers are left out, so Codex still starts.
pub fn codex_overrides(
    servers: &[ServerConfig],
    shim: &Shim,
    proxy: Option<&str>,
    socket: &str,
    native: &CodexNative,
) -> (Vec<String>, Vec<CodexHeadersHelper>) {
    // `--mcp-exec` inherits app-server's environment, which holds the socket
    // and the identity file the host wrote; only their names are passed.
    let inherited: Vec<String> = shim.env.keys().cloned().collect();
    let mut helpers = Vec::new();
    let mut used: BTreeSet<String> = std::iter::once("patterm".to_owned())
        .chain(servers.iter().map(|server| server.name.clone()))
        .chain(native.names.iter().cloned())
        .collect();
    let mut overrides = Vec::new();
    for server in servers {
        let transport = match server.transport {
            Transport::Stdio { .. } => "stdio",
            Transport::Http { .. } => "http",
        };
        let collides = native
            .transports
            .get(&server.name)
            .is_some_and(|found| found.iter().any(|other| *other != transport));
        let name = if collides {
            unique_name(&server.name, &mut used)
        } else {
            server.name.clone()
        };
        let key = format!("mcp_servers.{name}");
        match &server.transport {
            Transport::Http { .. } => {
                let Some(proxy) = proxy else {
                    tracing::warn!(
                        server = server.name,
                        "Codex starts without an MCP server: Patterm's MCP proxy isn't running"
                    );
                    continue;
                };
                overrides.extend([
                    format!("{key}.url={}", toml_string(&proxied(proxy, &server.id))),
                    format!("{key}.enabled=true"),
                    format!(
                        "{key}.bearer_token_env_var={}",
                        toml_string(CODEX_PROXY_ENV.0)
                    ),
                ]);
                helpers.push(CodexHeadersHelper {
                    command: [shim.command.clone()]
                        .into_iter()
                        .chain(shim.args(Mode::ProxyHeaders, &server.id))
                        .chain(["--socket".to_owned(), socket.to_owned()])
                        .collect(),
                    key,
                });
            }
            Transport::Stdio { command, args, env } if env.is_empty() => overrides.extend([
                format!("{key}.command={}", toml_string(command)),
                format!("{key}.args={}", toml_array(args)),
                format!("{key}.enabled=true"),
            ]),
            Transport::Stdio { .. } => overrides.extend([
                format!("{key}.command={}", toml_string(&shim.command)),
                format!(
                    "{key}.args={}",
                    toml_array(&shim.args(Mode::Exec, &server.id))
                ),
                format!("{key}.env_vars={}", toml_array(&inherited)),
                format!("{key}.enabled=true"),
            ]),
        }
    }
    (overrides, helpers)
}

fn unique_name(name: &str, used: &mut BTreeSet<String>) -> String {
    let mut candidate = format!("patterm_{name}");
    let mut index = 2;
    while used.contains(&candidate) {
        candidate = format!("patterm_{name}_{index}");
        index += 1;
    }
    used.insert(candidate.clone());
    candidate
}

/// TOML basic strings take JSON's escapes for every character JSON escapes.
fn toml_string(value: &str) -> String {
    Value::String(value.to_owned()).to_string()
}

fn toml_array(values: &[String]) -> String {
    format!(
        "[{}]",
        values
            .iter()
            .map(|value| toml_string(value))
            .collect::<Vec<_>>()
            .join(", ")
    )
}

fn shell_quote(value: &str) -> String {
    let plain = !value.is_empty()
        && value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "_@%+=:,./-".contains(c));
    if plain {
        value.to_owned()
    } else {
        format!("'{}'", value.replace('\'', r"'\''"))
    }
}

/// Codex couldn't start `name`: when it is one of the user's servers that
/// Patterm delivered (as `name`, `patterm_<name>` or `patterm_<name>_<n>`),
/// the owner hears why, once per server. Codex's own servers are the
/// user's to manage in Codex. A `replay` of a failure the agent already
/// reported raises nothing when it has had that server's notice before.
pub async fn codex_failed(
    app: &crate::app::App,
    process_id: &str,
    name: &str,
    error: &str,
    replay: bool,
) -> crate::error::AppResult<()> {
    let servers = super::servers::for_launch(app, "codex").await?;
    let delivered_as = |server: &ServerConfig| {
        let ours = format!("patterm_{}", server.name);
        name == server.name
            || name == ours
            || name
                .strip_prefix(&format!("{ours}_"))
                .is_some_and(|index| !index.is_empty() && index.chars().all(|c| c.is_ascii_digit()))
    };
    let Some(server) = servers
        .iter()
        .find(|server| server.name == name)
        .or_else(|| servers.iter().find(|server| delivered_as(server)))
    else {
        return Ok(());
    };
    let dedupe_key = format!("mcp-startup:{}", server.name);
    if replay {
        let had: Option<i64> = sqlx::query_scalar(
            "select 1 from notifications where process_id = ? and dedupe_key = ? limit 1",
        )
        .bind(process_id)
        .bind(&dedupe_key)
        .fetch_optional(app.db.read())
        .await?;
        if had.is_some() {
            return Ok(());
        }
    }
    let (title, body) = codex_startup_notice(server, error);
    crate::notifications::raise(
        app,
        crate::notifications::Raise {
            process_id: Some(process_id),
            title: Some(&title),
            body: Some(&body),
            dedupe: crate::notifications::Dedupe::Key(dedupe_key),
            ..crate::notifications::Raise::new(
                patterm_protocol::notifications::NotificationSource::Runtime,
                patterm_protocol::notifications::NotificationKind::Failure,
            )
        },
    )
    .await?;
    Ok(())
}

/// What Patterm tells the user when Codex couldn't start one of these.
/// Patterm owns their sign-in, so Codex's own login advice never applies.
pub fn codex_startup_notice(server: &ServerConfig, error: &str) -> (String, String) {
    let reason = if error.is_empty() {
        "Codex could not start this MCP server."
    } else {
        error
    };
    static AUTH: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"(?i)oauth|authenticat|not logged in|refresh|sign.?in").expect("valid")
    });
    let auth = matches!(server.transport, Transport::Http { .. }) && AUTH.is_match(error);
    let body = if auth {
        format!(
            "Test {} in Patterm's MCP server settings and sign in there if needed, then restart the agent.",
            server.name
        )
    } else {
        format!("{reason}\n\nThe agent runs without its tools until it restarts.")
    };
    (format!("{} did not start in Codex", server.name), body)
}

/// The helper's variables, as `patterm-mcp` reads them.
const SOCKET: &str = "PATTERM_MCP_SOCKET";
const IDENTITY_FILE: &str = "PATTERM_MCP_IDENTITY_FILE";

/// What one harness's launch adds for the user's servers, beside Patterm's
/// own `patterm` entry.
#[derive(Debug)]
pub enum LaunchEntries {
    /// Merged into the `--mcp-config` file's `mcpServers`.
    Claude(Map<String, Value>),
    /// Appended to ACP's `mcpServers`.
    Agy(Vec<Value>),
    /// Appended to the `-c` overrides; `env` joins app-server's
    /// environment.
    Codex {
        overrides: Vec<String>,
        env: Vec<(String, String)>,
        headers_helpers: Vec<CodexHeadersHelper>,
    },
    /// `OpenCodeLaunch.mcp_servers`. The host adds the bridge token to
    /// entries that run the helper.
    OpenCode(Vec<(String, Value)>),
}

/// The user's enabled servers in `harness`'s form. `binary` and `socket`
/// are the helper's; `cwd` finds Codex's project config.
///
/// `identity_file` is the session's, for Claude and Antigravity only. Codex
/// ignores it: its host points app-server's `PATTERM_MCP_IDENTITY_FILE` at
/// its own runtime-dir copy, which the helpers inherit by name, so it must
/// never reach Codex's overrides.
pub async fn launch_entries(
    app: &crate::app::App,
    harness: &str,
    binary: &Path,
    socket: &Path,
    identity_file: &Path,
    cwd: &Path,
) -> crate::error::AppResult<LaunchEntries> {
    let servers = super::servers::for_launch(app, harness).await?;
    let command = binary.to_string_lossy().into_owned();
    let socket = socket.to_string_lossy().into_owned();
    let session_shim = || Shim {
        command: command.clone(),
        env: BTreeMap::from([
            (SOCKET.to_owned(), socket.clone()),
            (
                IDENTITY_FILE.to_owned(),
                identity_file.to_string_lossy().into_owned(),
            ),
        ]),
    };
    Ok(match harness {
        "claude" => {
            let proxy = proxy_url(app);
            LaunchEntries::Claude(claude_servers(
                &servers,
                &session_shim(),
                proxy.as_deref(),
                true,
            ))
        }
        "agy" => LaunchEntries::Agy(agy_servers(&servers, &session_shim())),
        "codex" => {
            let proxy = proxy_url(app);
            let codex_home = std::env::var_os("CODEX_HOME")
                .filter(|home| !home.is_empty())
                .map(PathBuf::from)
                .or_else(|| std::env::home_dir().map(|home| home.join(".codex")))
                .unwrap_or_default();
            let native = CodexNative::read(&codex_home, Some(cwd));
            let shim = Shim {
                command: command.clone(),
                env: BTreeMap::from([
                    (SOCKET.to_owned(), String::new()),
                    (IDENTITY_FILE.to_owned(), String::new()),
                ]),
            };
            let (overrides, headers_helpers) =
                codex_overrides(&servers, &shim, proxy.as_deref(), &socket, &native);
            LaunchEntries::Codex {
                overrides,
                headers_helpers,
                env: vec![(CODEX_PROXY_ENV.0.to_owned(), CODEX_PROXY_ENV.1.to_owned())],
            }
        }
        "opencode" => LaunchEntries::OpenCode(opencode_servers(
            &servers,
            &Shim {
                command: command.clone(),
                env: BTreeMap::from([(SOCKET.to_owned(), socket.clone())]),
            },
        )),
        other => {
            return Err(crate::error::AppError::refused(format!(
                "unknown harness: {other}"
            )));
        }
    })
}

/// The proxy's base URL, when it's running.
fn proxy_url(app: &crate::app::App) -> Option<String> {
    let inner = app.external.get().ok()?;
    inner.proxy.as_ref().map(super::proxy::McpHttpProxy::url)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codex_starts_without_http_servers_when_the_proxy_is_down() {
        let server = |name: &str, transport| ServerConfig {
            id: format!("mcpsrv_{name}"),
            name: name.into(),
            enabled: true,
            transport,
            delivery: patterm_mcp_client::Delivery::Direct,
        };
        let servers = [
            server(
                "docs",
                Transport::Http {
                    url: "https://example.com/mcp".into(),
                    headers: BTreeMap::new(),
                    auth: patterm_mcp_client::Auth::None,
                },
            ),
            server(
                "files",
                Transport::Stdio {
                    command: "/files".into(),
                    args: Vec::new(),
                    env: BTreeMap::new(),
                },
            ),
        ];
        let shim = Shim {
            command: "/patterm".into(),
            env: BTreeMap::new(),
        };
        let (overrides, helpers) =
            codex_overrides(&servers, &shim, None, "/socket", &CodexNative::default());
        assert!(helpers.is_empty());
        assert!(!overrides.iter().any(|entry| entry.contains(".docs.")));
        assert!(overrides.contains(&r#"mcp_servers.files.command="/files""#.to_owned()));
    }
}
