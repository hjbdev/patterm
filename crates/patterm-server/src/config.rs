//! The server's own settings, read once from `PATTERM_*` variables at startup.
//!
//! Laravel's configuration is not read from the process: [`crate::configure`]
//! gives it a fixed environment, so a stray `.env` or `APP_DEBUG` in the
//! service's environment changes nothing.

use std::net::{IpAddr, Ipv4Addr};
use std::path::{Path, PathBuf};

use axum::http::Uri;

const DEFAULT_PORT: u16 = 8787;

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("PATTERM_PORT must be between 1 and 65535")]
    Port,
    #[error("PATTERM_PUBLIC_ORIGIN must be an HTTP(S) origin without a path")]
    Origin,
    #[error("{0} must be valid UTF-8")]
    NotUnicode(&'static str),
    #[error("set PATTERM_DATA_DIR or HOME")]
    NoDataDirectory,
    #[error("PATTERM_RENDERER_DIR is unset and the server's own path is unknown")]
    NoRendererDirectory(#[source] std::io::Error),
    #[error("the server's own path is unknown, so patterm-host can't be found")]
    NoHostBinary(#[source] std::io::Error),
}

#[derive(Clone, Debug)]
pub struct ServerConfig {
    pub data_dir: PathBuf,
    pub port: u16,
    /// The address browsers use, such as a Tailscale Serve name, besides the
    /// loopback ones.
    pub public_origin: String,
    /// The tailnet login allowed through the public origin, if any.
    pub owner_login: Option<String>,
    /// The Vue client's build.
    pub renderer_dir: PathBuf,
    /// Addresses to listen on. Loopback always comes first.
    pub listen: Vec<IpAddr>,
    /// `patterm-host`, installed beside the server.
    pub host_binary: PathBuf,
    /// `patterm-mcp`, the helper agents reach Patterm's tools through,
    /// installed beside the server.
    pub mcp_binary: PathBuf,
    /// Whether `PATTERM_PUBLIC_ORIGIN` set the origin, as on servers set up
    /// before the Remote access setting.
    pub origin_from_env: bool,
    /// Whether a supervisor (systemd) restarts the server when it exits to
    /// restart, so a Remote access change can apply itself.
    pub supervised: bool,
    /// The install: a release package, which updates itself, or a source
    /// checkout, which doesn't.
    pub app_root: PathBuf,
    /// How long an idle agent browser runs (`PATTERM_BROWSER_IDLE_MS`; zero
    /// keeps it), or the default.
    pub browser_idle_retire: Option<std::time::Duration>,
    /// Whether this is the installed service's data directory (the
    /// default). Only that server manages Tailscale Serve: rehearsals, dev
    /// and test servers on another directory never touch the machine's
    /// routes.
    pub service_data_dir: bool,
    /// Whose agent CLI history imports.
    pub history_home: crate::history::HistoryHome,
}

impl ServerConfig {
    /// The installed service's data directory, the default.
    fn default_data_dir() -> Option<PathBuf> {
        std::env::home_dir().map(|home| home.join(".local/share/patterm-server"))
    }

    /// The data directory: `PATTERM_DATA_DIR`, else the default.
    pub fn data_dir_from_process() -> Result<PathBuf, ConfigError> {
        Ok(match var("PATTERM_DATA_DIR")? {
            Some(dir) => absolute(Path::new(&dir)),
            None => Self::default_data_dir().ok_or(ConfigError::NoDataDirectory)?,
        })
    }

    pub fn from_process() -> Result<Self, ConfigError> {
        let data_dir = Self::data_dir_from_process()?;
        let service_data_dir = Self::default_data_dir().is_some_and(|default| default == data_dir);
        let port = match var("PATTERM_PORT")? {
            Some(port) => port
                .parse::<u16>()
                .ok()
                .filter(|port| *port != 0)
                .ok_or(ConfigError::Port)?,
            None => DEFAULT_PORT,
        };
        let env_origin = var("PATTERM_PUBLIC_ORIGIN")?;
        let origin_from_env = env_origin.is_some();
        let public_origin = match env_origin {
            Some(origin) => checked_origin(origin)?,
            None => format!("http://127.0.0.1:{port}"),
        };
        let app_root = match var("PATTERM_APP_ROOT")? {
            Some(dir) => absolute(Path::new(&dir)),
            None => install_root()?,
        };
        let renderer_dir = match var("PATTERM_RENDERER_DIR")? {
            Some(dir) => absolute(Path::new(&dir)),
            None => app_root.join("dist/renderer"),
        };
        Ok(Self {
            data_dir,
            port,
            public_origin,
            owner_login: var("PATTERM_OWNER_LOGIN")?.filter(|login| !login.is_empty()),
            renderer_dir,
            listen: vec![IpAddr::V4(Ipv4Addr::LOCALHOST)],
            host_binary: std::env::current_exe()
                .map_err(ConfigError::NoHostBinary)?
                .with_file_name("patterm-host"),
            mcp_binary: std::env::current_exe()
                .map_err(ConfigError::NoHostBinary)?
                .with_file_name("patterm-mcp"),
            origin_from_env,
            supervised: var("INVOCATION_ID")?.is_some(),
            app_root,
            browser_idle_retire: var("PATTERM_BROWSER_IDLE_MS")?
                .and_then(|ms| ms.parse::<u64>().ok())
                .map(std::time::Duration::from_millis),
            service_data_dir,
            history_home: crate::history::HistoryHome::Owner,
        })
    }

    /// Takes the Remote access plan: its origin, owner and extra addresses.
    pub fn apply(&mut self, plan: &crate::remote::Plan) {
        self.public_origin.clone_from(&plan.origin);
        self.owner_login.clone_from(&plan.owner_login);
        self.listen.extend(plan.listen.iter().copied());
    }

    /// Origins a browser may send: the public one, and the loopback ones a
    /// browser on this machine uses.
    pub fn allowed_origins(&self) -> [String; 3] {
        [
            self.public_origin.clone(),
            format!("http://127.0.0.1:{}", self.port),
            format!("http://localhost:{}", self.port),
        ]
    }

    /// The public origin's `host[:port]`.
    pub fn public_host(&self) -> &str {
        host_of(&self.public_origin)
    }

    /// Whether browsers reach the server as a Tailscale name.
    pub fn tailnet(&self) -> bool {
        hostname(self.public_host()).ends_with(".ts.net")
    }

    /// Cookies over HTTPS are marked `Secure`.
    pub fn secure(&self) -> bool {
        self.public_origin.starts_with("https://")
    }

    /// The socket agents' `patterm-mcp` helpers connect to.
    pub fn mcp_socket(&self) -> PathBuf {
        self.data_dir.join("mcp.sock")
    }

    /// Each agent session's private files: its MCP identity and configs.
    pub fn agents_dir(&self) -> PathBuf {
        self.data_dir.join("agents")
    }

    /// Images agents' transcripts show, stored by hash.
    pub fn transcript_images(&self) -> PathBuf {
        self.data_dir.join("transcript-images")
    }

    pub fn app_database(&self) -> PathBuf {
        self.data_dir.join("app.db")
    }
}

/// The `host[:port]` part of an origin.
pub fn host_of(origin: &str) -> &str {
    origin.split_once("://").map_or(origin, |(_, host)| host)
}

/// A `host[:port]` without its port.
pub fn hostname(host: &str) -> &str {
    if host.starts_with('[') {
        return host.split_once(']').map_or(host, |(name, _)| &name[1..]);
    }
    host.rsplit_once(':').map_or(host, |(name, _)| name)
}

fn var(name: &'static str) -> Result<Option<String>, ConfigError> {
    match std::env::var(name) {
        Ok(value) => Ok(Some(value)),
        Err(std::env::VarError::NotPresent) => Ok(None),
        Err(std::env::VarError::NotUnicode(_)) => Err(ConfigError::NotUnicode(name)),
    }
}

fn absolute(path: &Path) -> PathBuf {
    std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf())
}

/// An origin as a browser writes it: a lower-case scheme and host, no path,
/// query or credentials.
fn checked_origin(origin: String) -> Result<String, ConfigError> {
    let uri: Uri = origin.parse().map_err(|_| ConfigError::Origin)?;
    let scheme_ok = matches!(uri.scheme_str(), Some("http" | "https"));
    let authority_ok = uri
        .authority()
        .is_some_and(|authority| !authority.as_str().contains('@'));
    let plain = !origin.ends_with('/') && origin == origin.to_ascii_lowercase();
    if scheme_ok && authority_ok && plain && uri.path() == "/" && uri.query().is_none() {
        Ok(origin)
    } else {
        Err(ConfigError::Origin)
    }
}

/// The checkout or install root: the binary runs from `<root>/target/<profile>/`.
fn install_root() -> Result<PathBuf, ConfigError> {
    let exe = std::env::current_exe().map_err(ConfigError::NoRendererDirectory)?;
    exe.ancestors()
        .nth(3)
        .map(Path::to_path_buf)
        .ok_or_else(|| {
            ConfigError::NoRendererDirectory(std::io::Error::other(
                "the binary is not in target/<profile>/",
            ))
        })
}
