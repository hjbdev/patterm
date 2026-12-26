//! `patterm-server install-service --output-dir DIR`: renders the systemd
//! user unit and environment file for a Rust server install into a scratch
//! directory. It does not enable, start or install anything.
//!
//! Live installation and uninstall run via `install-rust.sh`, while Remote
//! access, passwords, lingering, and Tailscale actions live in server modules.
//! A release keeps versions in
//! `<home>/versions/<version>` and names the current one through
//! `<home>/current`; when the running binary is inside that layout the unit
//! names `current`, so an update only swaps the symlink. The data directory
//! is always separate from the release tree.
//!
//! On macOS and Windows it renders only the environment file, which
//! `patterm-service` reads. Windows gives the service the user's own HOME and
//! PATH.
//!
//! Hosts are not units here. The server starts each `patterm-host` role as
//! its own unit from `<data>/hosts`, so restarting the
//! server leaves them running.

use std::collections::{HashSet, VecDeque};
use std::ffi::OsStr;
use std::io;
use std::path::{Path, PathBuf};

use patterm_platform::supervision::SYSTEMD;
use url::Url;

const USAGE: &str = "usage: patterm-server install-service --output-dir DIR [--app-root DIR] [--data-dir DIR] [--port PORT] [--public-origin ORIGIN]\n\
     \x20      Renders a systemd user unit and its environment file into DIR; it does not install, enable or start them.";

const DEFAULT_SHELL: &str = if cfg!(target_os = "macos") {
    "/bin/zsh"
} else {
    "/bin/bash"
};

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
            .unwrap_or_else(|| DEFAULT_SHELL.to_owned());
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
    let port = match port {
        Some(port) => port,
        None => environment_port()?,
    };
    let origin = origin
        .or_else(|| {
            std::env::var("PATTERM_PUBLIC_ORIGIN")
                .ok()
                .filter(|value| !value.is_empty())
        })
        .unwrap_or_else(|| format!("http://127.0.0.1:{port}"));
    let options = Options {
        output_dir,
        app_root,
        data_dir,
        port,
        public_origin: origin,
    };
    let written = write(&options, &Environment::from_process()?)?;
    if SYSTEMD {
        println!("Rendered: {}", written.unit.display());
    }
    println!(
        "Configuration: {}\nNo live configuration, service, or Tailscale settings were changed. Review the files, then install them when live installation is ported.",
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

fn environment_port() -> Result<u16, ServiceError> {
    let value = match std::env::var("PATTERM_PORT") {
        Ok(value) => value,
        Err(std::env::VarError::NotPresent) => return Ok(8787),
        Err(std::env::VarError::NotUnicode(_)) => {
            return Err(ServiceError::Invalid(
                "PATTERM_PORT is not valid UTF-8".to_owned(),
            ));
        }
    };
    value
        .parse::<u16>()
        .ok()
        .filter(|port| *port != 0)
        .ok_or_else(|| ServiceError::Invalid("PATTERM_PORT must be between 1 and 65535".to_owned()))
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
    match (
        patterm_platform::fs::canonicalize(&current),
        patterm_platform::fs::canonicalize(root),
    ) {
        (Ok(named), Ok(root)) if named == root => current,
        _ => root.to_path_buf(),
    }
}

pub fn render(options: &Options, environment: &Environment) -> Result<Rendered, ServiceError> {
    validate(options)?;
    let root = stable_root(&options.app_root);
    check_data_dir(&root, &options.data_dir)?;
    let app_root = directive_path(&root, "the application root", false)?;
    let env_file = directive_path(
        &options.output_dir.join("patterm.env"),
        "the environment file",
        true,
    )?;
    let server = exec_path(&root.join("target/release/patterm-server"))?;
    let unit = fill(
        include_str!("../../../deploy/patterm-server.service"),
        &[
            ("@APP_ROOT@", app_root.as_str()),
            ("@ENV_FILE@", env_file.as_str()),
            ("@SERVER@", server.as_str()),
        ],
    );
    let data_dir = options
        .data_dir
        .to_str()
        .ok_or_else(|| ServiceError::Invalid("the data directory is not valid UTF-8".to_owned()))?;
    let port = options.port.to_string();
    let origin = crate::config::canonical_origin(&options.public_origin);
    let pairs = [
        ("HOME", environment.home.as_str()),
        ("SHELL", environment.shell.as_str()),
        ("PATH", environment.path.as_str()),
        ("PATTERM_DATA_DIR", data_dir),
        ("PATTERM_PORT", port.as_str()),
        ("PATTERM_PUBLIC_ORIGIN", origin.as_str()),
    ];
    let mut config = String::new();
    for (name, value) in pairs {
        if cfg!(windows) && !name.starts_with("PATTERM_") {
            // Sign-in gives the Windows service the rest.
            continue;
        }
        config.push_str(name);
        config.push('=');
        config.push_str(&environment_value(value, name)?);
        config.push('\n');
    }
    Ok(Rendered { unit, config })
}

/// Fills template tokens once, so text in a value is never read as another
/// token.
fn fill(template: &str, values: &[(&str, &str)]) -> String {
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(index) = rest.find('@') {
        out.push_str(&rest[..index]);
        rest = &rest[index..];
        if let Some(entry) = values.iter().find(|entry| rest.starts_with(entry.0)) {
            out.push_str(entry.1);
            rest = &rest[entry.0.len()..];
        } else {
            out.push('@');
            rest = &rest[1..];
        }
    }
    out.push_str(rest);
    out
}

pub fn write(options: &Options, environment: &Environment) -> Result<Written, ServiceError> {
    let rendered = render(options, environment)?;
    std::fs::create_dir_all(&options.output_dir)?;
    let unit = options.output_dir.join("patterm.service");
    let config = options.output_dir.join("patterm.env");
    write_private(&config, rendered.config.as_bytes())?;
    if SYSTEMD {
        write_private(&unit, rendered.unit.as_bytes())?;
    }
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
    check_origin(&options.public_origin, options.port)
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

fn check_origin(value: &str, port: u16) -> Result<(), ServiceError> {
    let origin = crate::config::checked_origin(value.to_owned())
        .map_err(|error| ServiceError::Invalid(error.to_string()))?;
    let parsed = Url::parse(&origin).map_err(|error| ServiceError::Invalid(error.to_string()))?;
    let local = match parsed.host() {
        Some(url::Host::Domain("localhost")) => true,
        Some(url::Host::Ipv4(address)) => address.is_loopback(),
        Some(url::Host::Ipv6(address)) => address.is_loopback(),
        _ => false,
    };
    if local && parsed.port_or_known_default() != Some(port) {
        return Err(ServiceError::Invalid(
            "The localhost origin port must match PATTERM_PORT".to_owned(),
        ));
    }
    Ok(())
}

/// Data lives across releases, never inside one or beside them. Resolve
/// `..` and every existing ancestor, including a link whose target does not
/// exist yet, before comparing.
fn check_data_dir(app_root: &Path, data: &Path) -> Result<(), ServiceError> {
    let data = resolve_path(data);
    let root = resolve_path(app_root);
    let mut roots = vec![root.clone(), crate::paths::normalise(app_root)];
    if let Some(versions) = root.parent()
        && versions.file_name() == Some(OsStr::new("versions"))
        && let Some(home) = versions.parent()
    {
        roots.push(home.to_path_buf());
    }
    if roots
        .iter()
        .any(|root| data.as_path() == root.as_path() || data.starts_with(root))
    {
        return Err(ServiceError::Invalid(
            "PATTERM_DATA_DIR must be outside the application installation so updates cannot replace its databases or terminal hosts"
                .to_owned(),
        ));
    }
    Ok(())
}

/// Resolve an absolute path component by component in filesystem order.
/// `..` is applied to the path resolved so far, after any symlink target was
/// substituted, including a target that itself contains `..`. A missing
/// terminal suffix stays as named; the deepest existing prefix is
/// canonicalised at the end.
fn resolve_path(path: &Path) -> PathBuf {
    let mut parts: VecDeque<_> = path
        .components()
        .map(|component| component.as_os_str().to_owned())
        .collect();
    let mut current = PathBuf::new();
    let mut followed = 0;
    while let Some(name) = parts.pop_front() {
        if name == OsStr::new("/") {
            current.push(Path::new("/"));
            continue;
        }
        if name == OsStr::new(".") {
            continue;
        }
        if name == OsStr::new("..") {
            current.pop();
            continue;
        }
        let candidate = current.join(&name);
        let Ok(metadata) = std::fs::symlink_metadata(&candidate) else {
            current = candidate;
            continue;
        };
        if !metadata.file_type().is_symlink() {
            current = candidate;
            continue;
        }
        followed += 1;
        if followed > 64 {
            return path.to_path_buf();
        }
        let Ok(target) = std::fs::read_link(&candidate) else {
            current = candidate;
            continue;
        };
        let mut target_parts: VecDeque<_> = target
            .components()
            .map(|component| component.as_os_str().to_owned())
            .collect();
        if target.is_absolute() {
            current = PathBuf::new();
        }
        target_parts.extend(parts);
        parts = target_parts;
    }
    patterm_platform::fs::canonicalize(&current).unwrap_or(current)
}

fn directive_path(path: &Path, name: &str, glob: bool) -> Result<String, ServiceError> {
    let value = path
        .to_str()
        .ok_or_else(|| ServiceError::Invalid(format!("{name} is not valid UTF-8")))?;
    single_line(value, name)?;
    if !path.is_absolute() || value.trim() != value || value.ends_with('\\') {
        return Err(ServiceError::Invalid(format!(
            "{name} must be an absolute path without surrounding whitespace or a trailing backslash"
        )));
    }
    let mut value = value.to_owned();
    if glob {
        // EnvironmentFile is expanded as a glob by systemd, so a literal
        // `[`, `]`, `*` or `?` in the path must not select a sibling.
        value = value
            .replace('\\', "\\\\")
            .replace('[', "\\[")
            .replace(']', "\\]")
            .replace('*', "\\*")
            .replace('?', "\\?");
    }
    Ok(value.replace('%', "%%"))
}

/// The first ExecStart token is argv[0], not a shell word: `$` is literal
/// there, while `%` is still a systemd specifier.
fn exec_path(path: &Path) -> Result<String, ServiceError> {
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
    crate::util::write_private_atomic(path, contents).map_err(Into::into)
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
                "ExecStart=\"/tmp/project with %%n and $HOME/target/release/patterm-server\"\n"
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
    fn tokens_fill_once_and_environment_file_escapes_globs() {
        let rendered = render(
            &options(
                PathBuf::from("/tmp/preview [old] * ?"),
                PathBuf::from("/tmp/project @ENV_FILE@ @SERVER@"),
                PathBuf::from("/tmp/data"),
            ),
            &environment(),
        )
        .expect("the unit renders");
        assert!(
            rendered
                .unit
                .contains("WorkingDirectory=/tmp/project @ENV_FILE@ @SERVER@\n"),
            "{}",
            rendered.unit
        );
        assert!(
            rendered
                .unit
                .contains("EnvironmentFile=/tmp/preview \\[old\\] \\* \\?/patterm.env\n"),
            "{}",
            rendered.unit
        );
        assert!(
            rendered.unit.contains(
                "ExecStart=\"/tmp/project @ENV_FILE@ @SERVER@/target/release/patterm-server\"\n"
            ),
            "{}",
            rendered.unit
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
    fn data_aliases_into_the_install_are_refused() {
        let directory = tempfile::tempdir().expect("a temporary directory");
        let version = directory.path().join("patterm/versions/1.2.0");
        std::fs::create_dir_all(&version).expect("the version directory");
        let link = directory.path().join("state-link");
        symlink(version.join("state"), &link).expect("the state link");
        let error = render(
            &options(directory.path().join("preview"), version.clone(), link),
            &environment(),
        )
        .expect_err("a symlink alias is refused");
        assert!(
            error.to_string().contains("outside the application"),
            "{error}"
        );
        let alias = directory
            .path()
            .join("other/../patterm/versions/1.2.0/state");
        let error = render(
            &options(directory.path().join("preview"), version.clone(), alias),
            &environment(),
        )
        .expect_err("a dot-dot alias is refused");
        assert!(
            error.to_string().contains("outside the application"),
            "{error}"
        );
        let nested = directory.path().join("nested-link");
        symlink(version.join("nested"), &nested).expect("the nested link");
        let through = directory.path().join("nested-link/../child");
        let error = render(
            &options(directory.path().join("preview"), version, through),
            &environment(),
        )
        .expect_err("a link followed by dot-dot is refused");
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
        let explicit = render(
            &options(
                directory.path().join("explicit"),
                version.clone(),
                directory.path().join("data"),
            ),
            &environment(),
        )
        .expect("an explicit release renders through current");
        assert!(
            explicit.unit.contains(&format!(
                "WorkingDirectory={}\n",
                home.join("current").display()
            )),
            "{}",
            explicit.unit
        );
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
        let mode = |path: &Path| std::fs::metadata(path).expect("the file").mode() & 0o777;
        assert_eq!(mode(&written.config), 0o600);
        assert_eq!(written.unit.exists(), SYSTEMD);
        if SYSTEMD {
            assert_eq!(mode(&written.unit), 0o600);
            assert!(
                std::fs::read_to_string(&written.unit)
                    .expect("the unit")
                    .contains("Restart=on-failure")
            );
        }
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
        options.public_origin = "http://127.0.0.1:9876".to_owned();
        assert!(
            render(&options, &environment()).is_err(),
            "a local origin must name the listening port"
        );
        options.port = 80;
        options.public_origin = "http://127.0.0.1:80".to_owned();
        let rendered = render(&options, &environment()).expect("port 80 renders");
        assert!(
            rendered
                .config
                .contains("PATTERM_PUBLIC_ORIGIN=\"http://127.0.0.1\"\n"),
            "{}",
            rendered.config
        );
        options.public_origin = "http://localhost".to_owned();
        assert!(render(&options, &environment()).is_ok());
        options.public_origin = "http://127.0.0.1:8787".to_owned();
        options.port = 0;
        assert!(render(&options, &environment()).is_err());
    }
}
