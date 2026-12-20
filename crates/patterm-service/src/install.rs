//! The release install this program is part of, its settings and its log.

use std::fs::{File, OpenOptions};
use std::path::{Path, PathBuf};

use anyhow::Context as _;
use patterm_platform::host::Unit;

use crate::settings;

/// A log past this is moved aside when the server next starts.
const MAX_LOG: u64 = 16 * 1024 * 1024;

/// `<home>/versions/<version>/target/release/patterm-service` and what goes
/// with it.
pub struct Install {
    pub home: PathBuf,
    pub root: PathBuf,
    pub service: PathBuf,
}

impl Install {
    /// This program's own install, by its real path: `current` may name
    /// another version by the time an agent uses a path below it.
    pub fn find() -> anyhow::Result<Self> {
        let service = patterm_platform::fs::canonicalize(std::env::current_exe()?)?;
        let root = service
            .ancestors()
            .nth(3)
            .context("patterm-service isn't in <root>/target/<profile>")?
            .to_owned();
        let home = root
            .parent()
            .filter(|versions| versions.file_name().is_some_and(|name| name == "versions"))
            .and_then(Path::parent)
            .context("patterm-service runs only from a release install")?
            .to_owned();
        Ok(Self {
            home,
            root,
            service,
        })
    }

    /// One service per install directory. Windows shares unit names between
    /// every user of the machine, so the directory is part of it.
    pub fn unit(&self) -> Unit {
        let home = patterm_platform::path::key(&self.home.to_string_lossy());
        // FNV-1a: the name must stay the same between versions of Patterm.
        let hash = home.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
        });
        Unit::new(if cfg!(windows) {
            format!("patterm-{hash:016x}.service")
        } else {
            format!("cloud.bayliss.patterm.{hash:016x}")
        })
    }

    pub fn settings(&self) -> anyhow::Result<Vec<(String, String)>> {
        let file = self.home.join("patterm.env");
        std::fs::read_to_string(&file)
            .map(|text| settings::parse(&text))
            .with_context(|| format!("reading {}", file.display()))
    }
}

/// `<data>/logs/server.log`: what the journal holds on Linux.
pub fn open_log(settings: &[(String, String)]) -> anyhow::Result<File> {
    let data = settings
        .iter()
        .find(|(name, _)| name == "PATTERM_DATA_DIR")
        .map(|(_, value)| PathBuf::from(value))
        .context("patterm.env has no PATTERM_DATA_DIR")?;
    let directory = data.join("logs");
    patterm_platform::fs::create_private_dir(&data)?;
    patterm_platform::fs::create_private_dir(&directory)?;
    let path = directory.join("server.log");
    if std::fs::metadata(&path).is_ok_and(|log| log.len() > MAX_LOG) {
        let _ = std::fs::rename(&path, directory.join("server.previous.log"));
    }
    Ok(OpenOptions::new().create(true).append(true).open(path)?)
}
