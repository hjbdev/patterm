//! Remote access: what the server does at startup for its Remote access
//! setting, and Patterm's own route in Tailscale Serve.
//!
//! The plan is worked out without changing anything. Anything that can't be
//! applied falls back to this machine only, with a warning, so the server
//! still starts. Only `serve` applies the Tailscale route, once it listens;
//! tests give [`Tailscale`] a fake runner, so they never touch real routes.
//! Funnel is never turned on: a route is refused while it is.

use std::future::Future;
use std::net::IpAddr;
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use patterm_protocol::remote::{RemoteAccess, RemoteAccessMode, RunningAccess, TailscaleView};
use serde::Deserialize;

use crate::config::{ServerConfig, hostname};

type Runner = Arc<
    dyn Fn(Vec<String>) -> Pin<Box<dyn Future<Output = Result<String, String>> + Send>>
        + Send
        + Sync,
>;

const TAILSCALE_TIMEOUT: Duration = Duration::from_secs(15);

/// The `tailscale` CLI.
#[derive(Clone)]
pub struct Tailscale {
    run: Runner,
}

impl Default for Tailscale {
    fn default() -> Self {
        Self::with_runner(|args| async move { run_cli(args).await })
    }
}

impl std::fmt::Debug for Tailscale {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("Tailscale")
    }
}

/// The machine's tailnet name, and the login it belongs to: unset on tagged
/// machines.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TailscaleState {
    pub hostname: String,
    pub owner_login: Option<String>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum RouteChange {
    Added,
    Present,
}

impl Tailscale {
    /// A CLI run by `run`, which receives the arguments and returns stdout or
    /// an error message.
    pub fn with_runner<F, Fut>(run: F) -> Self
    where
        F: Fn(Vec<String>) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<String, String>> + Send + 'static,
    {
        Self {
            run: Arc::new(move |args| Box::pin(run(args))),
        }
    }

    async fn run(&self, args: &[&str]) -> Result<String, String> {
        (self.run)(args.iter().map(|arg| (*arg).to_owned()).collect()).await
    }

    pub async fn state(&self) -> Result<TailscaleState, String> {
        #[derive(Deserialize)]
        #[serde(rename_all = "PascalCase")]
        struct Status {
            backend_state: Option<String>,
            #[serde(rename = "Self")]
            me: Option<Peer>,
            user: Option<std::collections::HashMap<String, User>>,
        }
        #[derive(Deserialize)]
        #[serde(rename_all = "PascalCase")]
        struct Peer {
            #[serde(rename = "DNSName")]
            dns_name: Option<String>,
            #[serde(rename = "UserID")]
            user_id: Option<serde_json::Value>,
        }
        #[derive(Deserialize)]
        #[serde(rename_all = "PascalCase")]
        struct User {
            login_name: Option<String>,
        }
        let output = self.run(&["status", "--json"]).await?;
        let status: Status =
            serde_json::from_str(&output).map_err(|error| format!("tailscale status: {error}"))?;
        let me = status
            .me
            .filter(|_| status.backend_state.as_deref() == Some("Running"));
        let Some(dns_name) = me.as_ref().and_then(|me| me.dns_name.as_deref()) else {
            return Err("Tailscale is not connected. Run tailscale up first.".into());
        };
        let hostname = dns_name.trim_end_matches('.').to_owned();
        if !is_tailnet_name(&hostname) {
            return Err("Tailscale did not return a ts.net hostname.".into());
        }
        let user_id = me.and_then(|me| me.user_id).map(|id| match id {
            serde_json::Value::String(id) => id,
            other => other.to_string(),
        });
        let owner_login = user_id
            .and_then(|id| status.user.as_ref()?.get(&id)?.login_name.clone())
            .filter(|login| !login.is_empty() && !login.starts_with("tagged-devices"));
        Ok(TailscaleState {
            hostname,
            owner_login,
        })
    }

    /// Adds Patterm's route, or does nothing if it is already there. Refuses
    /// if Funnel is on for the hostname or another app already serves its
    /// root.
    pub async fn ensure_route(&self, hostname: &str, port: u16) -> Result<RouteChange, String> {
        let route = route(&self.config().await?, hostname);
        if route.funnel {
            return Err(
                "Tailscale Funnel is on for this machine. Turn it off before serving Patterm."
                    .into(),
            );
        }
        let target = format!("http://127.0.0.1:{port}");
        if route.proxy.as_deref() == Some(target.as_str()) {
            return Ok(RouteChange::Present);
        }
        if route.proxy.is_some() || route.other_handler {
            return Err(format!(
                "Tailscale already serves something else at https://{hostname}/. Patterm will not replace it; check tailscale serve status."
            ));
        }
        self.run(&["serve", "--bg", "--https=443", "--set-path=/", &target])
            .await?;
        Ok(RouteChange::Added)
    }

    /// Removes Patterm's route if it is there and points at this server.
    pub async fn remove_route(&self, hostname: &str, port: u16) -> Result<bool, String> {
        let target = format!("http://127.0.0.1:{port}");
        if route(&self.config().await?, hostname).proxy.as_deref() != Some(target.as_str()) {
            return Ok(false);
        }
        self.run(&["serve", "--https=443", "--set-path=/", "off"])
            .await?;
        Ok(true)
    }

    async fn config(&self) -> Result<ServeConfig, String> {
        let output = self.run(&["serve", "status", "--json"]).await?;
        let output = output.trim();
        if output.is_empty() {
            return Ok(ServeConfig::default());
        }
        serde_json::from_str(output).map_err(|error| format!("tailscale serve status: {error}"))
    }
}

async fn run_cli(args: Vec<String>) -> Result<String, String> {
    let failed = |detail: String| format!("tailscale {} failed: {}", args.join(" "), detail.trim());
    let output = tokio::time::timeout(
        TAILSCALE_TIMEOUT,
        tokio::process::Command::new("tailscale")
            .args(&args)
            .stdin(std::process::Stdio::null())
            .kill_on_drop(true)
            .output(),
    )
    .await
    .map_err(|_| failed("timed out".into()))?
    .map_err(|error| failed(error.to_string()))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
        return Err(failed(if stderr.trim().is_empty() {
            output.status.to_string()
        } else {
            stderr
        }));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

fn is_tailnet_name(name: &str) -> bool {
    let Some(rest) = name.strip_suffix(".ts.net") else {
        return false;
    };
    let labels: Vec<&str> = rest.split('.').collect();
    labels.len() >= 2
        && labels.iter().all(|label| {
            !label.is_empty()
                && label
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
        })
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct ServeConfig {
    #[serde(rename = "TCP")]
    tcp: Option<std::collections::HashMap<String, TcpListener>>,
    web: Option<std::collections::HashMap<String, WebServer>>,
    allow_funnel: Option<std::collections::HashMap<String, bool>>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct TcpListener {
    #[serde(rename = "HTTPS")]
    https: Option<bool>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct WebServer {
    handlers: Option<std::collections::HashMap<String, serde_json::Value>>,
}

struct Route {
    proxy: Option<String>,
    other_handler: bool,
    funnel: bool,
}

fn route(config: &ServeConfig, hostname: &str) -> Route {
    let endpoint = format!("{hostname}:443");
    let handler = config
        .web
        .as_ref()
        .and_then(|web| web.get(&endpoint)?.handlers.as_ref()?.get("/"));
    let proxy = handler
        .and_then(|handler| handler.get("Proxy")?.as_str())
        .map(str::to_owned);
    let listener = config.tcp.as_ref().and_then(|tcp| tcp.get("443"));
    Route {
        // A static path or text handler at the root, or a plain TCP forward
        // on port 443, belongs to someone else.
        other_handler: (handler.is_some() && proxy.is_none())
            || listener.is_some_and(|listener| listener.https != Some(true)),
        proxy,
        funnel: config
            .allow_funnel
            .as_ref()
            .and_then(|funnel| funnel.get(&endpoint))
            .copied()
            .unwrap_or(false),
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RouteAction {
    Ensure,
    Remove,
}

const NOT_THE_SERVICE: &str = "this server isn't using the installed service's data \
     directory, so Patterm doesn't manage Tailscale Serve from it";

/// What the server does at startup for its Remote access setting.
#[derive(Clone, Debug)]
pub struct Plan {
    pub mode: RemoteAccessMode,
    /// The browser origin the server answers as, besides its loopback ones.
    pub origin: String,
    /// Addresses to listen on besides 127.0.0.1.
    pub listen: Vec<IpAddr>,
    pub owner_login: Option<String>,
    /// Patterm's Tailscale Serve route to add or remove once the server
    /// listens.
    pub route: Option<(RouteAction, String)>,
    pub warnings: Vec<String>,
}

/// Works out the plan. `config` holds what the process environment set:
/// servers set up before the setting keep `PATTERM_PUBLIC_ORIGIN` and
/// `PATTERM_OWNER_LOGIN`.
pub async fn plan(
    access: Option<&RemoteAccess>,
    password_set: bool,
    config: &ServerConfig,
    tailscale: &Tailscale,
    addresses: &[IpAddr],
) -> Plan {
    let env_origin = config
        .origin_from_env
        .then_some(config.public_origin.as_str());
    let local = env_origin
        .filter(|origin| {
            matches!(
                hostname(crate::config::host_of(origin)),
                "localhost" | "127.0.0.1" | "::1"
            )
        })
        .map_or_else(
            || crate::config::canonical_origin(&format!("http://127.0.0.1:{}", config.port)),
            str::to_owned,
        );
    let legacy_tailnet =
        env_origin.filter(|origin| hostname(crate::config::host_of(origin)).ends_with(".ts.net"));
    let mode = access.map_or(
        if legacy_tailnet.is_some() {
            RemoteAccessMode::Tailscale
        } else {
            RemoteAccessMode::Local
        },
        |access| access.mode,
    );
    // Only the installed service's server touches Tailscale; on any other
    // data directory not even `tailscale status` runs, so every route is
    // left alone and a Tailscale setting falls back to this machine.
    let state = if config.service_data_dir {
        tailscale.state().await
    } else {
        // A Tailscale setting falls back below with this as its warning,
        // which the server logs once at startup.
        Err(NOT_THE_SERVICE.to_owned())
    };
    // Only a server whose setting was chosen here manages its route; one set
    // up before the setting keeps its own Serve configuration.
    let removal = || match (&state, access) {
        (Ok(state), Some(_)) => Some((RouteAction::Remove, state.hostname.clone())),
        _ => None,
    };
    let local_plan = |warnings: Vec<String>| Plan {
        mode: RemoteAccessMode::Local,
        origin: local.clone(),
        listen: Vec::new(),
        owner_login: None,
        route: removal(),
        warnings,
    };
    match (mode, access) {
        (RemoteAccessMode::Tailscale, None) => Plan {
            mode,
            origin: legacy_tailnet.unwrap_or_default().to_owned(),
            listen: Vec::new(),
            owner_login: config.owner_login.clone(),
            route: None,
            warnings: Vec::new(),
        },
        (RemoteAccessMode::Tailscale, Some(access)) => match &state {
            Ok(state) => Plan {
                mode,
                origin: format!("https://{}", state.hostname),
                listen: Vec::new(),
                owner_login: access.owner_login.clone(),
                route: Some((RouteAction::Ensure, state.hostname.clone())),
                warnings: Vec::new(),
            },
            Err(error) => local_plan(vec![format!("Tailscale access is off: {error}")]),
        },
        (RemoteAccessMode::Network, access) => {
            let bind = access
                .and_then(|access| access.bind.clone())
                .unwrap_or_default();
            let address = bind
                .parse::<IpAddr>()
                .ok()
                .filter(|address| addresses.contains(address));
            match address {
                _ if !password_set => local_plan(vec![
                    "Network access is off because no password is set.".into(),
                ]),
                Some(address) => Plan {
                    mode,
                    origin: match address {
                        IpAddr::V4(_) => format!("http://{address}:{}", config.port),
                        IpAddr::V6(_) => format!("http://[{address}]:{}", config.port),
                    },
                    listen: vec![address],
                    owner_login: None,
                    route: removal(),
                    warnings: Vec::new(),
                },
                None => local_plan(vec![format!(
                    "Network access is off because this machine no longer has the address {bind}."
                )]),
            }
        }
        (RemoteAccessMode::Local, _) => local_plan(Vec::new()),
    }
}

/// Adds or removes Patterm's Serve route. A failure becomes a warning; the
/// server keeps running and Settings › Remote access shows it.
pub async fn apply_route(plan: &Plan, port: u16, tailscale: &Tailscale) -> Option<String> {
    let (action, hostname) = plan.route.as_ref()?;
    let result = match action {
        RouteAction::Ensure => tailscale.ensure_route(hostname, port).await.map(|_| ()),
        RouteAction::Remove => tailscale.remove_route(hostname, port).await.map(|_| ()),
    };
    result
        .err()
        .map(|error| format!("Tailscale Serve was not changed: {error}"))
}

/// Addresses another machine could reach this one on, for network mode:
/// neither loopback nor IPv6 link-local.
pub fn machine_addresses() -> Vec<IpAddr> {
    let Ok(interfaces) = nix::ifaddrs::getifaddrs() else {
        return Vec::new();
    };
    let mut addresses: Vec<IpAddr> = interfaces
        .filter_map(|interface| {
            let address = interface.address?;
            address
                .as_sockaddr_in()
                .map(|v4| IpAddr::V4(v4.ip()))
                .or_else(|| address.as_sockaddr_in6().map(|v6| IpAddr::V6(v6.ip())))
        })
        .filter(|address| match address {
            IpAddr::V4(v4) => !v4.is_loopback(),
            IpAddr::V6(v6) => !v6.is_loopback() && !v6.is_unicast_link_local(),
        })
        .collect();
    addresses.dedup();
    addresses
}

/// What the server started with, and warnings since.
#[derive(Debug)]
pub struct RemoteStatus {
    running: Mutex<RunningAccess>,
}

impl RemoteStatus {
    #[must_use]
    pub fn new(mode: RemoteAccessMode, origin: String, warnings: Vec<String>) -> Self {
        Self {
            running: Mutex::new(RunningAccess {
                mode,
                origin,
                warnings,
            }),
        }
    }

    pub fn running(&self) -> RunningAccess {
        self.running
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    pub fn warn(&self, warning: String) {
        tracing::warn!("{warning}");
        self.running
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .warnings
            .push(warning);
    }
}

pub fn view(state: Result<TailscaleState, String>) -> TailscaleView {
    match state {
        Ok(state) => TailscaleView::Connected {
            hostname: state.hostname,
            owner_login: state.owner_login,
        },
        Err(error) => TailscaleView::Unavailable { error },
    }
}
