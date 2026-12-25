//! Remote Codex `exec-server` probing/bootstrapping and scoped loopback
//! WebSocket bridge for sandboxed Codex sessions.

use std::fmt;
use std::time::Duration;

use anyhow::{Result, bail};
use rand::RngCore as _;
use serde::{Deserialize, Serialize};

use crate::source::shell_quote;
use crate::sprites::{ExecStdioBridge, SpritesClient};

/// Default Codex `environment/add` connection timeout (milliseconds).
pub const DEFAULT_CODEX_CONNECT_TIMEOUT_MS: u64 = 20_000;

/// Default pinned Codex CLI version bootstrapped if missing inside a Sprite.
pub const DEFAULT_PINNED_CODEX_VERSION: &str = "0.118.0";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteCodexInfo {
    pub binary_path: String,
    pub version: String,
    pub bootstrapped: bool,
}

/// Ensures a Codex CLI binary supporting `exec-server --listen stdio` is
/// available inside the Sprite. Never assumes Codex is preinstalled: if missing
/// (or lacking `exec-server`), bootstraps `pinned_version` for the Sprite's
/// architecture without transferring any credentials.
pub async fn ensure_remote_codex(
    client: &SpritesClient,
    sprite_name: &str,
    pinned_version: &str,
    override_remote_bin: Option<&str>,
) -> Result<RemoteCodexInfo> {
    if pinned_version.is_empty()
        || !pinned_version
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'+'))
    {
        bail!("invalid pinned Codex version '{pinned_version}'");
    }

    let explicit_check = match override_remote_bin {
        Some(bin) => format!("CANDIDATE={}", shell_quote(bin)),
        None => "CANDIDATE=\"\"".to_owned(),
    };
    let script = format!(
        "set -eu\n\
         PINNED={pinned}\n\
         {explicit_check}\n\
         probe_bin() {{\n\
           b=\"$1\"\n\
           [ -n \"$b\" ] || return 1\n\
           [ -x \"$b\" ] || return 1\n\
           \"$b\" exec-server --help >/dev/null 2>&1 || return 1\n\
           ver=\"$(\"$b\" --version 2>/dev/null | head -n 1 || true)\"\n\
           [ -n \"$ver\" ] || return 1\n\
           printf '%s\\n%s\\n' \"$b\" \"$ver\"\n\
           return 0\n\
         }}\n\
         if [ -n \"$CANDIDATE\" ]; then\n\
           if out=\"$(probe_bin \"$CANDIDATE\")\"; then\n\
             printf 'existing\\n%s\\n' \"$out\"\n\
             exit 0\n\
           fi\n\
           echo \"configured remote codex binary is not compatible: $CANDIDATE\" >&2\n\
           exit 1\n\
         fi\n\
         for p in \"$(command -v codex 2>/dev/null || true)\" \"$HOME/.local/bin/codex\" \"$HOME/.local/codex-npm/node_modules/.bin/codex\" \"/usr/local/bin/codex\"; do\n\
           if out=\"$(probe_bin \"$p\")\"; then\n\
             printf 'existing\\n%s\\n' \"$out\"\n\
             exit 0\n\
           fi\n\
         done\n\
         mkdir -p \"$HOME/.local/bin\"\n\
         arch=\"$(uname -m)\"\n\
         case \"$arch\" in\n\
           x86_64|amd64) target=\"x86_64-unknown-linux-musl\" ;;\n\
           aarch64|arm64) target=\"aarch64-unknown-linux-musl\" ;;\n\
           *) echo \"unsupported remote architecture: $arch\" >&2; exit 1 ;;\n\
         esac\n\
         tmp=\"$(mktemp -d)\"\n\
         trap 'rm -rf \"$tmp\"' EXIT\n\
         tarball=\"codex-$target.tar.gz\"\n\
         url=\"https://github.com/openai/codex/releases/download/rust-v$PINNED/$tarball\"\n\
         if command -v curl >/dev/null 2>&1 && curl -fsSL \"$url\" -o \"$tmp/$tarball\"; then\n\
           tar -xzf \"$tmp/$tarball\" -C \"$tmp\"\n\
           bin=\"$(find \"$tmp\" -maxdepth 2 -type f \\( -name \"codex-$target\" -o -name codex \\) | head -n 1)\"\n\
           if [ -n \"$bin\" ]; then\n\
             install -m 0755 \"$bin\" \"$HOME/.local/bin/codex\"\n\
             if out=\"$(probe_bin \"$HOME/.local/bin/codex\")\"; then\n\
               printf 'bootstrapped\\n%s\\n' \"$out\"\n\
               exit 0\n\
             fi\n\
           fi\n\
         fi\n\
         if command -v npm >/dev/null 2>&1; then\n\
           npm install --no-audit --no-fund --prefix \"$HOME/.local/codex-npm\" \"@openai/codex@$PINNED\" >&2\n\
           npm_bin=\"$HOME/.local/codex-npm/node_modules/.bin/codex\"\n\
           if out=\"$(probe_bin \"$npm_bin\")\"; then\n\
             printf 'bootstrapped\\n%s\\n' \"$out\"\n\
             exit 0\n\
           fi\n\
         fi\n\
         echo \"failed to locate or bootstrap pinned codex $PINNED\" >&2\n\
         exit 1\n",
        pinned = shell_quote(pinned_version),
    );

    let out = client
        .exec(
            sprite_name,
            &["sh".to_owned()],
            None,
            &[],
            Some(script.as_bytes()),
            Duration::from_secs(180),
        )
        .await?;
    if out.exit_code != 0 {
        bail!(
            "remote Codex probe/bootstrap failed (exit {}): {}",
            out.exit_code,
            out.stderr_lossy().trim()
        );
    }
    let stdout = out.stdout_lossy();
    let lines: Vec<&str> = stdout
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    if lines.len() < 3 {
        bail!("unexpected remote Codex probe output: '{stdout}'");
    }
    Ok(RemoteCodexInfo {
        bootstrapped: lines[0] == "bootstrapped",
        binary_path: lines[1].to_owned(),
        version: lines[2].to_owned(),
    })
}

/// Session-scoped loopback bridge connecting host `codex app-server` to a
/// remote Sprite's `codex exec-server --listen stdio` using a fresh 32-byte
/// random bearer capability token.
pub struct CodexSandboxBridge {
    inner: ExecStdioBridge,
    capability_token: String,
    environment_id: String,
    remote_dir: String,
}

impl fmt::Debug for CodexSandboxBridge {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CodexSandboxBridge")
            .field("ws_url", &self.inner.ws_url())
            .field("environment_id", &self.environment_id)
            .field("remote_dir", &self.remote_dir)
            .field("connected", &self.inner.is_connected())
            .field("capability_token", &"<redacted>")
            .finish()
    }
}

impl CodexSandboxBridge {
    pub async fn start(
        client: &SpritesClient,
        sprite_name: &str,
        remote_codex: &RemoteCodexInfo,
        remote_dir: &str,
        environment_id: impl Into<String>,
    ) -> Result<Self> {
        let environment_id = environment_id.into();
        if environment_id.trim().is_empty() {
            bail!("Codex environment_id must be non-empty");
        }
        let mut token_bytes = [0u8; 32];
        rand::rng().fill_bytes(&mut token_bytes);
        let capability_token = hex::encode(token_bytes);

        let inner = client
            .open_codex_exec_bridge(
                sprite_name,
                &remote_codex.binary_path,
                remote_dir,
                &capability_token,
            )
            .await?;

        Ok(Self {
            inner,
            capability_token,
            environment_id,
            remote_dir: remote_dir.to_owned(),
        })
    }

    pub fn ws_url(&self) -> String {
        self.inner.ws_url()
    }

    pub fn capability_token(&self) -> &str {
        &self.capability_token
    }

    pub fn environment_id(&self) -> &str {
        &self.environment_id
    }

    pub fn remote_dir(&self) -> &str {
        &self.remote_dir
    }

    pub fn is_connected(&self) -> bool {
        self.inner.is_connected()
    }

    pub async fn wait_disconnected(&self) {
        self.inner.wait_disconnected().await;
    }

    pub fn stderr_tail(&self) -> String {
        self.inner.stderr_tail()
    }

    pub async fn close(self) {
        self.inner.close().await;
    }
}
