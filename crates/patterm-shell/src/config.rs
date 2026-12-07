use std::fs::DirBuilder;
use std::io::ErrorKind;
use std::os::unix::fs::DirBuilderExt;
use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use gtk::glib;
use serde::Deserialize;
use url::Url;

/// The server a default install runs on this machine (`PATTERM_PORT`).
const LOCAL_SERVER: &str = "http://127.0.0.1:8787/";

pub struct Config {
    pub server_url: Url,
    /// WebKit's cookies and storage, including the sign-in cookie.
    pub data_dir: PathBuf,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    server_url: Option<String>,
}

impl Config {
    /// Reads `$XDG_CONFIG_HOME/patterm-shell/config.json`, such as
    /// `{"server_url": "https://patterm.example.com/"}`. Without the file the
    /// shell opens the local server.
    pub fn load() -> Result<Self> {
        let path = glib::user_config_dir().join("patterm-shell/config.json");
        let file: File = match std::fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .with_context(|| format!("{} is not valid", path.display()))?,
            Err(error) if error.kind() == ErrorKind::NotFound => File::default(),
            Err(error) => {
                return Err(error).with_context(|| format!("could not read {}", path.display()));
            }
        };
        let server_url = Url::parse(file.server_url.as_deref().unwrap_or(LOCAL_SERVER))
            .context("server_url is not a URL")?;
        if !matches!(server_url.scheme(), "http" | "https") {
            bail!("server_url must be an http or https URL");
        }

        let data_dir = glib::user_data_dir().join("patterm-shell");
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&data_dir)
            .with_context(|| format!("could not create {}", data_dir.display()))?;
        Ok(Self {
            server_url,
            data_dir,
        })
    }
}
