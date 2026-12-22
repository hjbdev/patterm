//! The release installer: how each platform starts and follows it outside the
//! service, which it stops and starts again.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

#[cfg(any(windows, target_os = "macos"))]
pub use job::{start, watch};
#[cfg(not(any(windows, target_os = "macos")))]
pub use systemd::{start, watch};

use super::{ReleaseInstall, StagedRelease};

const WATCH_INTERVAL: Duration = Duration::from_secs(2);
/// Server variables the Linux installer reads, passed to its transient unit.
const SERVER_INSTALLER_ENV: [&str; 5] = [
    "PATTERM_HOME",
    "XDG_DATA_HOME",
    "XDG_CONFIG_HOME",
    "PATTERM_PORT",
    "PATTERM_RELEASE_URL",
];

/// What the server runs, and how to follow it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstallerPlan {
    pub command: String,
    pub args: Vec<String>,
    pub log: String,
    pub unit: String,
    /// The installer, which the release package must contain.
    pub installer: PathBuf,
}

pub enum Watched {
    Finished,
    /// This process can no longer tell, as when the installer stopped it.
    Lost,
}

/// A platform whose release installs update themselves.
struct Installer {
    /// In the package's `scripts` directory.
    script: &'static str,
    /// How the owner updates by hand.
    by_hand: &'static str,
    service: &'static str,
    plan: fn(&Request<'_>) -> InstallerPlan,
}

/// What an installer is asked to do.
struct Request<'a> {
    install: &'a ReleaseInstall,
    staged: &'a StagedRelease,
    env: &'a dyn Fn(&str) -> Option<String>,
    unit: &'a str,
    home: PathBuf,
    installer: PathBuf,
}

const LINUX: Installer = Installer {
    script: "install-release.sh",
    by_hand: "install.sh --update",
    service: "patterm service",
    plan: systemd_plan,
};

const MACOS: Installer = Installer {
    script: "install-release.sh",
    by_hand: "install-rust-macos.sh --update",
    service: "Patterm service",
    plan: macos_plan,
};

const WINDOWS: Installer = Installer {
    script: "install-release.ps1",
    by_hand: "install-rust.ps1 -Update",
    service: "Patterm service",
    plan: windows_plan,
};

impl Installer {
    /// The installer for this install, where its package keeps it, and the
    /// directory its versions are in; or why it can't update itself.
    fn of(
        install: &ReleaseInstall,
        supervised: bool,
    ) -> Result<(&'static Self, PathBuf, PathBuf), String> {
        let installer = match install.platform {
            "linux" => &LINUX,
            "macos" => &MACOS,
            "windows" => &WINDOWS,
            _ => return Err("Update this server with its installer.".to_owned()),
        };
        if !supervised {
            return Err(format!(
                "This server is not running as the {}. Update it with {}.",
                installer.service, installer.by_hand
            ));
        }
        let home = versions_home(&install.root)
            .ok_or("This server was not installed by the release installer.")?;
        let script = install.root.join("scripts").join(installer.script);
        Ok((installer, script, home))
    }
}

/// `supervised` is whether a service the installer can restart runs this
/// server; `env` reads the variables passed on to the installer.
pub fn installer_plan(
    install: &ReleaseInstall,
    staged: &StagedRelease,
    supervised: bool,
    env: &dyn Fn(&str) -> Option<String>,
    unit: &str,
) -> Result<InstallerPlan, String> {
    let (kind, installer, home) = Installer::of(install, supervised)?;
    Ok((kind.plan)(&Request {
        install,
        staged,
        env,
        unit,
        home,
        installer,
    }))
}

/// Why this install can't run its installer, if it can't. Only a Rust release
/// that carries both the installer and the server verifier may update itself.
pub fn installer_unavailable(install: &ReleaseInstall, supervised: bool) -> Option<String> {
    let (kind, script, _) = match Installer::of(install, supervised) {
        Ok(found) => found,
        Err(reason) => return Some(reason),
    };
    if !script.is_file() {
        return Some(format!(
            "This release package has no {}; update it with {}.",
            kind.script, kind.by_hand
        ));
    }
    let server = patterm_platform::command::file_name("patterm-server");
    if !install.root.join("target/release").join(server).is_file() {
        return Some(format!(
            "This release package cannot verify an update. Update it with {}.",
            kind.by_hand
        ));
    }
    None
}

/// Release installers keep each version in `<home>/versions/<version>`.
fn versions_home(root: &Path) -> Option<PathBuf> {
    let parent = root.parent()?;
    (parent.file_name()? == "versions").then(|| parent.parent().map(Path::to_path_buf))?
}

/// Its own transient unit, outside the service's control group. The unit
/// outlives a failure, so its result can be read, and is unloaded once it
/// succeeds.
fn systemd_plan(request: &Request<'_>) -> InstallerPlan {
    let Request {
        staged,
        env,
        unit,
        home,
        installer,
        ..
    } = request;
    let mut variables: BTreeMap<&str, String> = SERVER_INSTALLER_ENV
        .iter()
        .filter_map(|name| Some((*name, env(name).filter(|value| !value.is_empty())?)))
        .collect();
    variables.insert("PATTERM_HOME", home.to_string_lossy().into_owned());
    let mut args = vec![
        "--user".to_owned(),
        "--quiet".to_owned(),
        format!("--unit={unit}"),
    ];
    args.extend(
        SERVER_INSTALLER_ENV
            .iter()
            .filter_map(|name| Some(format!("--setenv={name}={}", variables.get(name)?))),
    );
    args.extend([
        installer.to_string_lossy().into_owned(),
        "--version".to_owned(),
        staged.version.clone(),
        "--update".to_owned(),
        "--sha256".to_owned(),
        staged.sha256.clone(),
        "--package".to_owned(),
        staged.package.to_string_lossy().into_owned(),
        "--manifest".to_owned(),
        staged.manifest.to_string_lossy().into_owned(),
        "--signature".to_owned(),
        staged.signature.to_string_lossy().into_owned(),
    ]);
    InstallerPlan {
        command: "systemd-run".to_owned(),
        args,
        log: format!("journalctl --user -u {unit}"),
        unit: (*unit).to_owned(),
        installer: installer.clone(),
    }
}

fn text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

fn macos_plan(request: &Request<'_>) -> InstallerPlan {
    let staged = request.staged;
    job_plan(
        request,
        "patterm-service",
        &[
            "/bin/bash",
            &text(&request.installer),
            "--update",
            "--home",
            &text(&request.home),
            "--version",
            &staged.version,
            "--sha256",
            &staged.sha256,
            "--package",
            &text(&staged.package),
            "--manifest",
            &text(&staged.manifest),
            "--signature",
            &text(&staged.signature),
        ],
    )
}

fn windows_plan(request: &Request<'_>) -> InstallerPlan {
    let staged = request.staged;
    job_plan(
        request,
        "patterm-service.exe",
        &[
            "powershell.exe",
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-File",
            &text(&request.installer),
            "-Update",
            "-InstallRoot",
            &text(&request.home),
            "-Version",
            &staged.version,
            "-Sha256",
            &staged.sha256,
            "-Package",
            &text(&staged.package),
            "-Manifest",
            &text(&staged.manifest),
            "-Signature",
            &text(&staged.signature),
        ],
    )
}

/// `patterm-service job` is the unit, and leaves its result in a file.
fn job_plan(request: &Request<'_>, service: &str, program: &[&str]) -> InstallerPlan {
    let Request {
        install,
        staged,
        unit,
        home,
        installer,
        ..
    } = request;
    // Outside the staging directory, which the installer removes.
    let logs = staged
        .package
        .parent()
        .and_then(Path::parent)
        .unwrap_or(home)
        .join("logs");
    let log = text(&logs.join("update.log"));
    let result = text(&logs.join(format!("{unit}.result")));
    let args = [
        "job", "--unit", unit, "--log", &log, "--result", &result, "--",
    ]
    .iter()
    .chain(program)
    .map(|argument| (*argument).to_owned())
    .collect();
    InstallerPlan {
        command: text(&install.root.join("target/release").join(service)),
        args,
        log,
        unit: (*unit).to_owned(),
        installer: installer.clone(),
    }
}

#[cfg(any(windows, target_os = "macos"))]
mod job {
    use std::path::Path;

    use super::{InstallerPlan, WATCH_INTERVAL, Watched};

    /// `patterm-service job` joins its unit before this returns.
    pub async fn start(plan: &InstallerPlan) -> Result<(), String> {
        let plan = plan.clone();
        tokio::task::spawn_blocking(move || {
            if let Some(logs) = Path::new(&plan.log).parent() {
                patterm_platform::fs::create_private_dir(logs)?;
            }
            let mut command = std::process::Command::new(&plan.command);
            command.args(&plan.args);
            patterm_platform::host::Unit::new(&plan.unit).start(&mut command, None)
        })
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| error.to_string())
    }

    /// As on Linux, from the result file `patterm-service job` leaves.
    pub async fn watch(unit: &str, log: &str) -> Result<Watched, String> {
        let result = Path::new(log).with_file_name(format!("{unit}.result"));
        loop {
            tokio::time::sleep(WATCH_INTERVAL).await;
            match patterm_platform::host::Unit::new(unit).is_active() {
                Ok(true) => continue,
                Ok(false) => {}
                Err(_) => return Ok(Watched::Lost),
            }
            let Ok(code) = std::fs::read_to_string(&result) else {
                return Ok(Watched::Lost);
            };
            let _ = std::fs::remove_file(&result);
            return match code.trim() {
                "0" => Ok(Watched::Finished),
                code => Err(format!("the installer ended with {code}; see {log}")),
            };
        }
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
mod systemd {
    use super::{InstallerPlan, WATCH_INTERVAL, Watched};

    pub async fn start(plan: &InstallerPlan) -> Result<(), String> {
        let status = tokio::process::Command::new(&plan.command)
            .args(&plan.args)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .await
            .map_err(|error| error.to_string())?;
        if status.success() {
            return Ok(());
        }
        Err(format!(
            "systemd-run exited with {}",
            status
                .code()
                .map_or_else(|| "a signal".to_owned(), |code| code.to_string())
        ))
    }

    /// Follows the installer's unit until it ends. The installer stops this
    /// service when it succeeds, which also ends the watch: a check that cannot
    /// run reports the installer as lost, never as failed.
    pub async fn watch(unit: &str, log: &str) -> Result<Watched, String> {
        loop {
            tokio::time::sleep(WATCH_INTERVAL).await;
            let Ok(output) = tokio::process::Command::new("systemctl")
                .args([
                    "--user",
                    "show",
                    "--property=LoadState,ActiveState,Result",
                    unit,
                ])
                .stdin(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .output()
                .await
            else {
                return Ok(Watched::Lost);
            };
            if !output.status.success() {
                return Ok(Watched::Lost);
            }
            let stdout = String::from_utf8_lossy(&output.stdout);
            let property = |name: &str| {
                stdout
                    .lines()
                    .find_map(|line| line.strip_prefix(name)?.strip_prefix('='))
                    .unwrap_or_default()
                    .to_owned()
            };
            if property("LoadState") == "not-found" {
                return Ok(Watched::Finished);
            }
            let active = property("ActiveState");
            if ["active", "activating", "deactivating", "reloading"].contains(&active.as_str()) {
                continue;
            }
            let result = property("Result");
            if result == "success" {
                return Ok(Watched::Finished);
            }
            return Err(format!(
                "the installer ended with {}; see {log}",
                if result.is_empty() { active } else { result }
            ));
        }
    }
}
