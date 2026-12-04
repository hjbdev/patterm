//! `patterm-server install-service --output-dir DIR`: renders the systemd
//! user unit and environment file for a Rust server install into a scratch
//! directory. It does not enable, start or install anything.
//!
//! Live installation, passwords, Remote access, lingering, Tailscale and
//! uninstall stay with the rest of M8. A release keeps versions in
//! `<home>/versions/<version>` and names the current one through
//! `<home>/current`; when the running binary is inside that layout the unit
//! names `current`, so an update only swaps the symlink. The data directory
//! is always separate from the release tree.
//!
//! Hosts are not units here. The server starts each `patterm-host` role as
//! its own transient systemd unit from `<data>/hosts`, so restarting the
//! server leaves them running.

use std::collections::HashSet;
use std::ffi::OsStr;
use std::io::{self, Write as _};
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::{Path, PathBuf};

use url::Url;

const USAGE: &str = "usage: patterm-server install-service --output-dir DIR [--app-root DIR] [--data-dir DIR] [--port PORT] [--public-origin ORIGIN]\n\
     \x20      Renders a systemd user unit and its environment file into DIR; it does not install, enable or start them.";

#[derive(Debug, thiserror::Error)]
pub enum ServiceError {
    #[error("{0}")]
    Invalid(String),
    #[error("writing the service files failed: {0}")]
    Io(#[from] io::Error),
}

#[derive(Clone, Debug)]
pub struct Options {
    pub output_dir: PathBuf,
    /// The install root the unit names, with `<root>/target/release` beside
    /// the renderer's `dist/renderer`.
    pub app_root: PathBuf,
    pub data_dir: PathBuf,
    pub port: u16,
    pub public_origin: String,
}

#[derive(Clone, Debug)]
pub struct Environment {
    pub home: String,
    pub shell: String,
    pub path: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rendered {
    pub unit: String,
    pub config: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Written {
    pub unit: PathBuf,
    pub config: PathBuf,
}

impl Environment {
    pub fn from_process() -> Result<Self, ServiceError> {
        let home = std::env::home_dir().ok_or_else(|| {
            ServiceError::Invalid("set HOME so the service has a home directory".to_owned())
        })?;
        let home = home
            .to_str()
            .ok_or_else(|| ServiceError::Invalid("HOME is not valid UTF-8".to_owned()))?
            .to_owned();
        let shell = std::env::var("SHELL")
            .ok()
            .filter(|shell| !shell.is_empty())
            .unwrap_or_else(|| "/bin/bash".to_owned());
        let path = std::env::var("PATH").unwrap_or_default();
        let mut seen = HashSet::new();
        let mut paths: Vec<String> = path
            .split(':')
            .filter(|entry| entry.starts_with('/') && seen.insert((*entry).to_owned()))
            .map(str::to_owned)
            .collect();
        if paths.is_empty() {
            paths = ["/usr/local/bin", "/usr/bin", "/bin"]
                .into_iter()
                .map(str::to_owned)
                .collect();
        }
        Ok(Self {
            home,
            shell,
            path: paths.join(":"),
        })
    }
}

pub fn install(args: Vec<String>) -> Result<(), ServiceError> {
    let mut output = None;
    let mut app_root = None;
    let mut data_dir = None;
    let mut port = None;
    let mut origin = None;
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--output-dir" => {
                output = Some(PathBuf::from(value(&args, &mut index, "--output-dir")?))
            }
            "--app-root" => app_root = Some(PathBuf::from(value(&args, &mut index, "--app-root")?)),
            "--data-dir" => data_dir = Some(PathBuf::from(value(&args, &mut index, "--data-dir")?)),
            "--port" => {
                let text = value(&args, &mut index, "--port")?;
                let parsed = text.parse::<u16>().map_err(|_| {
                    ServiceError::Invalid("PATTERM_PORT must be between 1 and 65535".to_owned())
                })?;
                if parsed == 0 {
                    return Err(ServiceError::Invalid(
                        "PATTERM_PORT must be between 1 and 65535".to_owned(),
                    ));
                }
                port = Some(parsed);
            }
            "--public-origin" => {
                origin = Some(value(&args, &mut index, "--public-origin")?);
            }
            "-h" | "--help" => {
                println!("{USAGE}");
                return Ok(());
            }
            other => {
                return Err(ServiceError::Invalid(format!(
                    "unknown option `{other}`\n{USAGE}"
                )));
            }
        }
        index += 1;
    }
    let Some(output_dir) = output else {
        return Err(ServiceError::Invalid(
            "live service installation is not ported yet; pass --output-dir to render the unit and configuration into a scratch directory"
                .to_owned(),
        ));
    };
    let app_root = app_root.map_or_else(default_app_root, Ok)?;
    let data_dir = match data_dir {
        Some(data) => data,
        None => crate::config::ServerConfig::data_dir_from_process()
            .map_err(|error| ServiceError::Invalid(error.to_string()))?,
    };
    let port = port.unwrap_or(8787);
    let options = Options {
        output_dir,
        app_root,
        data_dir,
        port,
        public_origin: origin.unwrap_or_else(|| format!("http://127.0.0.1:{port}")),
    };
    let written = write(&options, &Environment::from_process()?)?;
    println!(
        "Rendered: {}\nConfiguration: {}\nNo live configuration, service, or Tailscale settings were changed. Review the files, then install them when live installation is ported.",
        written.unit.display(),
        written.config.display()
    );
    Ok(())
}

fn value(args: &[String], index: &mut usize, flag: &str) -> Result<String, ServiceError> {
    *index += 1;
    args.get(*index)
        .cloned()
        .ok_or_else(|| ServiceError::Invalid(format!("{flag} needs a value")))
}

/// The install root of this binary, named through `current` when it is a
/// release in `<home>/versions/<version>`.
pub fn default_app_root() -> Result<PathBuf, ServiceError> {
    let exe = std::env::current_exe()?;
    let root = exe.ancestors().nth(3).ok_or_else(|| {
        ServiceError::Invalid(
            "the server is not in <root>/target/<profile>; pass --app-root".to_owned(),
        )
    })?;
    Ok(stable_root(root))
}

fn stable_root(root: &Path) -> PathBuf {
    let Some(versions) = root.parent() else {
        return root.to_path_buf();
    };
    if versions.file_name() != Some(OsStr::new("versions")) {
        return root.to_path_buf();
    }
    let Some(home) = versions.parent() else {
        return root.to_path_buf();
    };
    let current = home.join("current");
    match (std::fs::canonicalize(&current), std::fs::canonicalize(root)) {
        (Ok(named), Ok(root)) if named == root => current,
        _ => root.to_path_buf(),
    }
}

pub fn render(options: &Options, environment: &Environment) -> Result<Rendered, ServiceError> {
    validate(options)?;
    let app_root = unit_path(&options.app_root, "the application root")?;
    let env_file = unit_path(
        &options.output_dir.join("patterm.env"),
        "the environment file",
    )?;
    let server = exec_argument(&options.app_root.join("target/release/patterm-server"))?;
    let unit = include_str!("../../../deploy/patterm-server.service")
        .replace("@APP_ROOT@", &app_root)
        .replace("@ENV_FILE@", &env_file)
        .replace("@SERVER@", &server);
    let data_dir = options
        .data_dir
        .to_str()
        .ok_or_else(|| ServiceError::Invalid("the data directory is not valid UTF-8".to_owned()))?;
    let port = options.port.to_string();
    let pairs = [
        ("HOME", environment.home.as_str()),
        ("SHELL", environment.shell.as_str()),
        ("PATH", environment.path.as_str()),
        ("PATTERM_DATA_DIR", data_dir),
        ("PATTERM_PORT", port.as_str()),
        ("PATTERM_PUBLIC_ORIGIN", options.public_origin.as_str()),
    ];
    let mut config = String::new();
    for (name, value) in pairs {
        config.push_str(name);
        config.push('=');
        config.push_str(&environment_value(value, name)?);
        config.push('\n');
    }
    Ok(Rendered { unit, config })
}

pub fn write(options: &Options, environment: &Environment) -> Result<Written, ServiceError> {
    let rendered = render(options, environment)?;
    std::fs::create_dir_all(&options.output_dir)?;
    let unit = options.output_dir.join("patterm.service");
    let config = options.output_dir.join("patterm.env");
    write_private(&config, rendered.config.as_bytes())?;
    write_private(&unit, rendered.unit.as_bytes())?;
    Ok(Written { unit, config })
}

fn validate(options: &Options) -> Result<(), ServiceError> {
    absolute(&options.output_dir, "the output directory")?;
    absolute(&options.app_root, "the application root")?;
    absolute(&options.data_dir, "the data directory")?;
    if options.port == 0 {
        return Err(ServiceError::Invalid(
            "PATTERM_PORT must be between 1 and 65535".to_owned(),
        ));
    }
    check_origin(&options.public_origin)?;
    check_data_dir(&options.app_root, &options.data_dir)
}

fn absolute(path: &Path, name: &str) -> Result<(), ServiceError> {
    if path.is_absolute() {
        Ok(())
    } else {
        Err(ServiceError::Invalid(format!(
            "{name} must be an absolute path"
        )))
    }
}

fn check_origin(value: &str) -> Result<(), ServiceError> {
    let parsed = Url::parse(value).map_err(|_| {
        ServiceError::Invalid(
            "PATTERM_PUBLIC_ORIGIN must be an HTTP(S) origin without a path".to_owned(),
        )
    })?;
    let plain = !parsed.username().is_empty()
        || parsed.password().is_some()
        || value != parsed.origin().ascii_serialization();
    if !matches!(parsed.scheme(), "http" | "https") || parsed.host().is_none() || plain {
        return Err(ServiceError::Invalid(
            "PATTERM_PUBLIC_ORIGIN must be an HTTP(S) origin without a path".to_owned(),
        ));
    }
    Ok(())
}

/// Data lives across releases, never inside one or beside them.
fn check_data_dir(app_root: &Path, data: &Path) -> Result<(), ServiceError> {
    let real_root = std::fs::canonicalize(app_root).unwrap_or_else(|_| app_root.to_path_buf());
    let mut roots = vec![app_root.to_path_buf(), real_root.clone()];
    if let Some(versions) = real_root.parent()
        && versions.file_name() == Some(OsStr::new("versions"))
        && let Some(home) = versions.parent()
    {
        roots.push(home.to_path_buf());
    }
    if roots
        .iter()
        .any(|root| data == root || data.starts_with(root))
    {
        return Err(ServiceError::Invalid(
            "PATTERM_DATA_DIR must be outside the application installation so updates cannot replace its databases or terminal hosts"
                .to_owned(),
        ));
    }
    Ok(())
}

fn unit_path(path: &Path, name: &str) -> Result<String, ServiceError> {
    let value = path
        .to_str()
        .ok_or_else(|| ServiceError::Invalid(format!("{name} is not valid UTF-8")))?;
    single_line(value, name)?;
    if !path.is_absolute() || value.trim() != value || value.ends_with('\\') {
        return Err(ServiceError::Invalid(format!(
            "{name} must be an absolute path without surrounding whitespace or a trailing backslash"
        )));
    }
    Ok(value.replace('%', "%%"))
}

fn exec_argument(path: &Path) -> Result<String, ServiceError> {
    let value = path
        .to_str()
        .ok_or_else(|| ServiceError::Invalid("the server binary is not valid UTF-8".to_owned()))?;
    single_line(value, "the server binary")?;
    if !path.is_absolute() {
        return Err(ServiceError::Invalid(
            "the server binary must be an absolute path".to_owned(),
        ));
    }
    Ok(format!(
        "\"{}\"",
        value
            .replace('\\', "\\\\")
            .replace('"', "\\\"")
            .replace('%', "%%")
            .replace('$', "$$")
    ))
}

fn environment_value(value: &str, name: &str) -> Result<String, ServiceError> {
    single_line(value, name)?;
    Ok(format!(
        "\"{}\"",
        value
            .replace('\\', "\\\\")
            .replace('"', "\\\"")
            .replace('$', "\\$")
            .replace('`', "\\`")
    ))
}

fn single_line(value: &str, name: &str) -> Result<(), ServiceError> {
    if value.is_empty() || value.chars().any(|character| character.is_control()) {
        return Err(ServiceError::Invalid(format!(
            "{name} must be a non-empty single line"
        )));
    }
    Ok(())
}

fn write_private(path: &Path, contents: &[u8]) -> Result<(), ServiceError> {
    let mut temporary = path.as_os_str().to_owned();
    temporary.push(format!(".{}.tmp", std::process::id()));
    let temporary = PathBuf::from(temporary);
    let written = (|| {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&temporary)?;
        file.write_all(contents)?;
        file.sync_all()?;
        std::fs::rename(&temporary, path)
    })();
    if written.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    written.map_err(Into::into)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{MetadataExt as _, symlink};

    fn environment() -> Environment {
        Environment {
            home: "/tmp/home".to_owned(),
            shell: "/bin/bash".to_owned(),
            path: "/usr/local/bin:/usr/bin:/bin".to_owned(),
        }
    }

    fn options(output_dir: PathBuf, app_root: PathBuf, data_dir: PathBuf) -> Options {
        Options {
            output_dir,
            app_root,
            data_dir,
            port: 8787,
            public_origin: "http://127.0.0.1:8787".to_owned(),
        }
    }

    #[test]
    fn the_unit_keeps_spaces_and_systemd_escapes_paths() {
        let rendered = render(
            &options(
                PathBuf::from("/tmp/out with %n"),
                PathBuf::from("/tmp/project with %n and $HOME"),
                PathBuf::from("/tmp/data with spaces"),
            ),
            &environment(),
        )
        .expect("the unit renders");
        assert!(
            rendered
                .unit
                .contains("WorkingDirectory=/tmp/project with %%n and $HOME\n"),
            "{}",
            rendered.unit
        );
        assert!(
            rendered
                .unit
                .contains("EnvironmentFile=/tmp/out with %%n/patterm.env\n"),
            "{}",
            rendered.unit
        );
        assert!(
            rendered.unit.contains(
                "ExecStart=\"/tmp/project with %%n and $$HOME/target/release/patterm-server\"\n"
            ),
            "{}",
            rendered.unit
        );
        assert!(
            rendered
                .config
                .contains("PATTERM_DATA_DIR=\"/tmp/data with spaces\"\n"),
            "{}",
            rendered.config
        );
        assert!(
            rendered
                .config
                .contains("PATTERM_PUBLIC_ORIGIN=\"http://127.0.0.1:8787\"\n"),
            "{}",
            rendered.config
        );
    }

    #[test]
    fn the_config_quotes_values_without_expanding_them() {
        let rendered = render(
            &options(
                PathBuf::from("/tmp/out"),
                PathBuf::from("/tmp/project"),
                PathBuf::from("/tmp/\"quoted\" %n $HOME `command` \\ data"),
            ),
            &environment(),
        )
        .expect("the config renders");
        assert!(
            rendered.config.contains(
                "PATTERM_DATA_DIR=\"/tmp/\\\"quoted\\\" %n \\$HOME \\`command\\` \\\\ data\"\n"
            ),
            "{}",
            rendered.config
        );
    }

    #[test]
    fn data_inside_the_install_is_refused() {
        let error = render(
            &options(
                PathBuf::from("/tmp/out"),
                PathBuf::from("/tmp/project"),
                PathBuf::from("/tmp/project/data"),
            ),
            &environment(),
        )
        .expect_err("an error");
        assert!(
            error.to_string().contains("outside the application"),
            "{error}"
        );
    }

    #[test]
    fn a_release_keeps_data_outside_its_versions() {
        let directory = tempfile::tempdir().expect("a temporary directory");
        let home = directory.path().join("patterm");
        let version = home.join("versions/1.2.0");
        std::fs::create_dir_all(&version).expect("the version directory");
        symlink("versions/1.2.0", home.join("current")).expect("the current symlink");
        assert_eq!(stable_root(&version), home.join("current"));
        let error = render(
            &options(
                directory.path().join("preview"),
                home.join("current"),
                home.join("data"),
            ),
            &environment(),
        )
        .expect_err("an error");
        assert!(
            error.to_string().contains("outside the application"),
            "{error}"
        );
        let rendered = render(
            &options(
                directory.path().join("preview"),
                home.join("current"),
                directory.path().join("data"),
            ),
            &environment(),
        )
        .expect("data outside the release renders");
        assert!(
            rendered.unit.contains(&format!(
                "WorkingDirectory={}\n",
                home.join("current").display()
            )),
            "{}",
            rendered.unit
        );
        assert!(
            rendered.config.contains(&format!(
                "PATTERM_DATA_DIR=\"{}\"\n",
                directory.path().join("data").display()
            )),
            "{}",
            rendered.config
        );
    }

    #[test]
    fn rendering_writes_private_files_in_the_requested_directory() {
        let directory = tempfile::tempdir().expect("a temporary directory");
        let output = directory.path().join("preview with space");
        let written = write(
            &options(
                output.clone(),
                directory.path().join("project"),
                directory.path().join("data"),
            ),
            &environment(),
        )
        .expect("the files are written");
        assert_eq!(written.unit, output.join("patterm.service"));
        assert_eq!(written.config, output.join("patterm.env"));
        for path in [&written.unit, &written.config] {
            assert_eq!(
                std::fs::metadata(path).expect("the file").mode() & 0o777,
                0o600
            );
        }
        assert!(
            std::fs::read_to_string(&written.unit)
                .expect("the unit")
                .contains("Restart=on-failure")
        );
    }

    #[test]
    fn origins_and_ports_are_checked() {
        let mut options = options(
            PathBuf::from("/tmp/out"),
            PathBuf::from("/tmp/project"),
            PathBuf::from("/tmp/data"),
        );
        for origin in [
            "",
            "https://example.com/path",
            "https://user:password@example.com",
            "ftp://example.com",
            "not a URL",
        ] {
            options.public_origin = origin.to_owned();
            assert!(render(&options, &environment()).is_err(), "{origin}");
        }
        options.public_origin = "https://patterm.example.com".to_owned();
        assert!(render(&options, &environment()).is_ok());
        options.public_origin = "http://127.0.0.1:8787".to_owned();
        options.port = 0;
        assert!(render(&options, &environment()).is_err());
    }
}
