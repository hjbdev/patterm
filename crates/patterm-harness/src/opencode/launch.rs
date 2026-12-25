//! Creating or resuming a native session, and the daemon-wide work around
//! it: the version check, replacing a stale service, and model discovery.

use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::Duration;

use hyper::Method;
pub(super) use patterm_platform::fs::Stamp;
use regex::Regex;
use serde_json::{Value, json};

use super::controls::split_model;
use super::transport::{Cli, component};
use super::{OpenCodeDaemon, OpenCodeError, Shared, text};
use crate::lock;

// The native API caps each durable instruction entry at 8 KiB.
const INSTRUCTION_BYTES: usize = 8 * 1024;
const CLI_VERSIONS: usize = 32;

static SEMVER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\bv?(\d+\.\d+\.\d+(?:[-+.][0-9A-Za-z.-]+)?)\b")
        .expect("the pattern is a literal the version test compiles")
});

/// Everything the caller decides about a launch. The bridge and MCP servers
/// come from [`super::DaemonConfig::mcp`].
#[derive(Debug, Clone)]
pub struct OpenCodeLaunch {
    pub executable: PathBuf,
    pub cwd: PathBuf,
    /// A session to resume instead of create. It must be in `cwd`.
    pub resume_id: Option<String>,
    /// A name the user chose. An explicit title stops OpenCode generating
    /// one, so nothing else belongs here.
    pub name: Option<String>,
    /// Patterm's context, kept as a durable instructions entry.
    pub context: String,
    /// `provider/id`.
    pub model: Option<String>,
    pub reasoning: Option<String>,
    /// Reconnect the user's MCP servers even when their configs are
    /// unchanged, as after the user fixed one.
    pub reconnect_mcp: bool,
    /// When true, apply a session-scoped `*: ask` ruleset so OpenCode routes
    /// permission requests through Patterm Auto mode without editing config.
    pub auto_approval_managed: bool,
}

/// Session-scoped OpenCode `Permission.Ruleset` applied on `POST /api/session`
/// and `PATCH /api/session/:id`. Child subagent sessions inherit the parent's
/// ruleset automatically.
pub(crate) fn managed_permissions(enabled: bool) -> Value {
    if enabled {
        json!([{ "action": "*", "resource": "*", "effect": "ask" }])
    } else {
        json!([])
    }
}

/// Identifies one build of a CLI executable, so its version is asked once.
/// None for a command name resolved through PATH, which is not cached.
fn stamp_of(executable: &Path) -> Option<Stamp> {
    patterm_platform::fs::path_stamp(executable).ok()
}

struct Versions {
    cli: Option<String>,
    server: Option<String>,
    matched: bool,
}

impl OpenCodeDaemon {
    /// Installs Patterm's bridge and starts the user's MCP servers in the launch
    /// directory, then creates or resumes the native session and leaves
    /// Patterm's context in it. Returns OpenCode's session id.
    ///
    /// Like the native TUI, a launch replaces a server left on an older
    /// version by a CLI update, but only while no turn is running on it.
    pub async fn launch(&self, launch: &OpenCodeLaunch) -> Result<String, OpenCodeError> {
        self.shared
            .in_directory(&launch.cwd, self.shared.prepare(launch))
            .await
    }

    /// Stops what a launch started when attaching it failed afterwards.
    pub async fn cleanup_launch(
        &self,
        launch: &OpenCodeLaunch,
        session_id: &str,
    ) -> Result<(), OpenCodeError> {
        let cli = Cli {
            executable: launch.executable.clone(),
            cwd: launch.cwd.clone(),
        };
        let route = format!("/api/session/{}/interrupt", component(session_id));
        self.shared
            .api(&cli, Method::POST, &route, None)
            .await
            .map(drop)
    }

    /// Replaces the shared daemon and returns the version it then runs.
    /// This interrupts every running turn on the daemon, including sessions
    /// outside Patterm, so it is the user's call. Patterm's event stream
    /// reconnects, and the next launch reinstalls the bridge.
    pub async fn restart_service(&self, executable: &Path) -> Result<String, OpenCodeError> {
        let _exclusive = self.shared.replacing.lock().await;
        self.shared.replace_service(executable).await
    }

    /// The directory a native session records. `session_move` changes it,
    /// so it can differ from the directory Patterm launched in. It needs no
    /// attached session, so an ended agent's is read too.
    pub async fn session_directory(
        &self,
        executable: &Path,
        cwd: &Path,
        session_id: &str,
    ) -> Result<Option<PathBuf>, OpenCodeError> {
        let cli = Cli {
            executable: executable.to_owned(),
            cwd: cwd.to_owned(),
        };
        let route = format!("/api/session/{}", component(session_id));
        let session = self.shared.get(&cli, &route).await?;
        Ok(text(&session["data"]["location"], "directory").map(PathBuf::from))
    }

    /// The models OpenCode can run, as it lists them. Discovery only needs
    /// the CLI; the caller owns caching.
    pub async fn list_models(&self, executable: &Path) -> Result<Value, OpenCodeError> {
        self.shared
            .get(&self.shared.home(executable), "/api/model")
            .await
    }

    pub async fn list_providers(&self, executable: &Path) -> Result<Value, OpenCodeError> {
        self.shared
            .get(&self.shared.home(executable), "/api/provider")
            .await
    }

    /// Stateless text generation over the running daemon. None when no
    /// daemon is registered or reachable, or it has no such route. The
    /// caller can report unavailability without exposing the prompt in CLI
    /// arguments. Dropping the future cancels the request.
    pub async fn generate(
        &self,
        provider_id: &str,
        model_id: &str,
        prompt: &str,
    ) -> Result<Option<String>, OpenCodeError> {
        let payload = json!({
            "model": { "providerID": provider_id, "id": model_id },
            "prompt": prompt,
        });
        self.shared.generate(payload).await
    }
}

impl Shared {
    fn home(&self, executable: &Path) -> Cli {
        Cli {
            executable: executable.to_owned(),
            cwd: self.config.home.clone(),
        }
    }

    async fn prepare(&self, launch: &OpenCodeLaunch) -> Result<String, OpenCodeError> {
        let cli = Cli {
            executable: launch.executable.clone(),
            cwd: launch.cwd.clone(),
        };
        let context = json!({ "value": launch.context });
        if context["value"].to_string().len() > INSTRUCTION_BYTES {
            return Err(OpenCodeError::refused(
                "Patterm context exceeds the OpenCode instruction limit",
            ));
        }
        let model = match &launch.model {
            None => None,
            Some(model) => {
                let (provider, id) = split_model(model).ok_or_else(|| {
                    OpenCodeError::refused(format!(
                        "OpenCode model must be provider/model, got '{model}'"
                    ))
                })?;
                let mut model = json!({ "providerID": provider, "id": id });
                if let Some(variant) = launch
                    .reasoning
                    .as_deref()
                    .filter(|variant| !variant.is_empty())
                {
                    model["variant"] = variant.into();
                }
                Some(model)
            }
        };
        if let Some(session) = &launch.resume_id
            && lock(&self.state).sessions.contains_key(session)
        {
            return Err(OpenCodeError::refused(
                "OpenCode session is already attached to Patterm",
            ));
        }
        if !self.versions(&cli).await?.matched {
            self.replace_stale_service(&cli).await?;
        }

        // Every session write stays behind a successful bridge installation,
        // so a failed bridge never creates an orphan session or changes an
        // existing session's model or instructions.
        let install = (self.config.mcp)();
        let instructions = |session: &str, key: &str| {
            format!(
                "/api/experimental/session/{}/instructions/entries/{key}",
                component(session)
            )
        };
        if let Some(session) = &launch.resume_id {
            let route = format!("/api/session/{}", component(session));
            let (installed, existing) = tokio::join!(
                self.start_mcp(&cli, install, launch.reconnect_mcp),
                self.get(&cli, &route),
            );
            installed?;
            let directory = &existing?["data"]["location"];
            if text(directory, "directory").map(Path::new) != Some(&launch.cwd) {
                return Err(OpenCodeError::refused(
                    "OpenCode session directory does not match the Patterm launch directory",
                ));
            }
            // Older versions left saved notes in the session, which OpenCode
            // keeps giving the model. Deleting an absent entry succeeds.
            for key in ["patterm-memory", "patterm-memory-changes"] {
                self.api(&cli, Method::DELETE, &instructions(session, key), None)
                    .await?;
            }
            let (entry, selection) = (instructions(session, "patterm"), format!("{route}/model"));
            let instructed = self.api(&cli, Method::PUT, &entry, Some(context));
            match model {
                Some(model) => {
                    let body = json!({ "model": model });
                    let (selected, instructed) = tokio::join!(
                        self.api(&cli, Method::POST, &selection, Some(body)),
                        instructed,
                    );
                    selected?;
                    instructed?;
                }
                None => drop(instructed.await?),
            }
            if launch.auto_approval_managed {
                self.api(
                    &cli,
                    Method::PATCH,
                    &route,
                    Some(json!({ "permissions": managed_permissions(true) })),
                )
                .await?;
            }
            return Ok(session.clone());
        }

        self.start_mcp(&cli, install, launch.reconnect_mcp).await?;
        let mut body = json!({ "location": { "directory": launch.cwd.to_string_lossy() } });
        if let Some(name) = launch.name.as_deref().filter(|name| !name.is_empty()) {
            body["title"] = name.into();
        }
        if let Some(model) = model {
            body["model"] = model;
        }
        if launch.auto_approval_managed {
            body["permissions"] = managed_permissions(true);
        }
        let created = self
            .api(&cli, Method::POST, "/api/session", Some(body))
            .await?;
        let session = created["data"]["id"]
            .as_str()
            .filter(|id| id.starts_with("ses"))
            .ok_or_else(|| OpenCodeError::refused("OpenCode did not return a session ID"))?;
        self.api(
            &cli,
            Method::PUT,
            &instructions(session, "patterm"),
            Some(context),
        )
        .await?;
        Ok(session.to_owned())
    }

    async fn cli_version(&self, cli: &Cli) -> Result<Option<String>, OpenCodeError> {
        let stamp = stamp_of(&cli.executable);
        if let Some(stamp) = &stamp
            && let Some((held, version)) = lock(&self.state).cli_versions.get(&cli.executable)
            && held == stamp
        {
            return Ok(version.clone());
        }
        let output = self.run_cli(cli, &["--version".to_owned()]).await?;
        let version = first_semver(&output);
        if let Some(stamp) = stamp {
            let mut state = lock(&self.state);
            if state.cli_versions.len() >= CLI_VERSIONS {
                state.cli_versions.clear();
            }
            state
                .cli_versions
                .insert(cli.executable.clone(), (stamp, version.clone()));
        }
        Ok(version)
    }

    async fn versions(&self, cli: &Cli) -> Result<Versions, OpenCodeError> {
        let (version, identity) = tokio::join!(self.cli_version(cli), self.get(cli, "/api/info"));
        let (cli, identity) = (version?, identity?);
        let server = identity["version"].as_str().map(str::to_owned);
        Ok(Versions {
            matched: cli.is_some() && identity["healthy"] != false && server == cli,
            cli,
            server,
        })
    }

    // A restart interrupts every running turn, including sessions outside
    // Patterm, so with one running the launch fails and the user decides.
    // The versions are read again once it is this launch's turn, because an
    // earlier launch may have replaced the server already.
    async fn replace_stale_service(&self, cli: &Cli) -> Result<(), OpenCodeError> {
        let _exclusive = self.replacing.lock().await;
        let versions = self.versions(cli).await?;
        if versions.matched {
            return Ok(());
        }
        // A listing that cannot be read does not show the server is idle.
        let active = self.get(cli, "/api/session/active").await?;
        let running = active["data"].as_object().map(serde_json::Map::len);
        if running != Some(0) {
            return Err(OpenCodeError::VersionMismatch {
                cli: versions.cli,
                server: versions.server,
                running,
            });
        }
        self.replace_service(&cli.executable).await.map(drop)
    }

    async fn replace_service(&self, executable: &Path) -> Result<String, OpenCodeError> {
        let cli = self.home(executable);
        self.run_cli(&cli, &["service".to_owned(), "restart".to_owned()])
            .await?;
        let mut versions = None;
        for attempt in 0..=20 {
            if attempt > 0 {
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
            self.forget(None).await;
            versions = self.versions(&cli).await.ok();
            if versions.as_ref().is_some_and(|versions| versions.matched) {
                break;
            }
        }
        match versions {
            Some(Versions {
                cli: Some(version),
                matched: true,
                ..
            }) => Ok(version),
            versions => Err(OpenCodeError::refused(format!(
                "OpenCode server still reports {} after restarting; check `opencode service status`",
                versions
                    .and_then(|versions| versions.server)
                    .as_deref()
                    .unwrap_or("an unknown version")
            ))),
        }
    }
}

fn first_semver(output: &str) -> Option<String> {
    Some(SEMVER.captures(output)?.get(1)?.as_str().to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_cli_version_is_the_first_semver_it_prints() {
        assert_eq!(first_semver("opencode v2.3.2\n").as_deref(), Some("2.3.2"));
        assert_eq!(
            first_semver("2.4.0-beta.1 (built 1.0.0)").as_deref(),
            Some("2.4.0-beta.1")
        );
        assert_eq!(first_semver("unknown"), None);
    }
}
