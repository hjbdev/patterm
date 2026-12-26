//! How the native desktop app starts: which server it opens, the one window it keeps, and the
//! flags that only print.

use std::ffi::OsString;
use std::io::ErrorKind;
use std::path::PathBuf;
use std::sync::OnceLock;

use reqwest::Url;
use rune::{App, AppSpec, Cx, El, Key, KeyEvent, Tx, col, text};
use serde::Deserialize;

use crate::components::forms::primary_button;
use crate::ds::{self, ty};
use crate::state::settings::notifications::desktop as notifications;

/// The server a default install runs on this machine (`PATTERM_PORT`).
const LOCAL_SERVER: &str = "http://127.0.0.1:8787";
const SERVER_ENV: &str = "PATTERM_SERVER_URL";
const APP_ID: &str = "patterm";
const INSTANCE_ID: &str = "com.patterm.Patterm";

static SERVER: OnceLock<String> = OnceLock::new();
static PROBLEM: OnceLock<String> = OnceLock::new();

/// The server chosen by [`prepare`]. Demo and snapshot runs never choose one, so they show the
/// local server without reading the person's settings.
pub(crate) fn server_url() -> String {
    SERVER.get().cloned().unwrap_or_else(|| LOCAL_SERVER.to_owned())
}

/// Handles flags that only print. Returns true when the process should exit.
pub(crate) fn print_info() -> bool {
    match std::env::args_os().nth(1).as_ref().and_then(|arg| arg.to_str()) {
        Some("--version" | "-V") => {
            println!("{}", installed_version().as_deref().unwrap_or("unknown"));
        }
        Some("--help" | "-h") => println!(
            "Usage: patterm-ui [--version | --check-notifications]\n\n\
             Opens the Patterm desktop window. --check-notifications shows a notification\n\
             and says whether the system took it.\n\n\
             The server comes from {SERVER_ENV}, then server_url in\n\
             $XDG_CONFIG_HOME/patterm-shell/config.json, then {LOCAL_SERVER}."
        ),
        Some("--check-notifications") => match notifications::check() {
            Ok(()) => println!("The system shows Patterm's notifications."),
            Err(why) => {
                eprintln!("patterm-ui: no notification was shown: {why}");
                std::process::exit(1);
            }
        },
        _ => return false,
    }
    true
}

/// Whether the server runs on this machine, so an update it installs is this app's too.
pub(crate) fn server_is_local() -> bool {
    let url = Url::parse(&server_url());
    let host = url.as_ref().ok().and_then(Url::host_str).unwrap_or_default();
    host.eq_ignore_ascii_case("localhost")
        || host
            .trim_matches(['[', ']'])
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
}

/// Restarts the window from the release now installed. A release runs from
/// `<home>/versions/<version>`, and the installer points `<home>/current` at the new one, so
/// this binary's own path under `current` is the updated window. Linux reports the resolved
/// path, so Rune's own relaunch would start this release again; macOS starts the app bundle the
/// installer replaced, which Rune's relaunch already does.
pub(crate) fn restart(tx: &mut Tx) {
    // Windows reports the path this was started by, usually already under `current`.
    let this = || cfg!(windows).then(std::env::current_exe)?.ok();
    let Some(updated) = updated_exe().or_else(this) else {
        tx.relaunch();
        return;
    };
    // `RUNE_RELAUNCH_AFTER` is how `Tx::relaunch` tells the new process to wait for this one to
    // exit before it claims the single window. No arguments go along: the only one a window
    // starts with is the link of a click it has already followed.
    let started = std::process::Command::new(&updated)
        .env("RUNE_RELAUNCH_AFTER", std::process::id().to_string())
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
    match started {
        Ok(_) => tx.quit(),
        Err(why) => {
            eprintln!("patterm-ui: couldn't start {}: {why}", updated.display());
            tx.relaunch();
        }
    }
}

/// This binary in the release `<home>/current` points at, when that isn't this one.
fn updated_exe() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?.canonicalize().ok()?;
    let release = exe.ancestors().nth(3)?;
    let versions = release.parent()?;
    if versions.file_name()? != "versions" {
        return None;
    }
    // Windows resolves paths to `\\?\C:\…`. The updated window registers its path for
    // notification clicks, and Windows opens no link with one in that form.
    let home = versions.parent()?.to_str()?.trim_start_matches(r"\\?\");
    let updated = PathBuf::from(home).join("current").join(exe.strip_prefix(release).ok()?);
    (updated.canonicalize().ok()? != exe).then_some(updated)
}

/// An installed binary sits three levels below its release's BUILD file.
fn installed_version() -> Option<String> {
    let exe = std::env::current_exe().ok()?.canonicalize().ok()?;
    let build = std::fs::read_to_string(exe.ancestors().nth(3)?.join("BUILD")).ok()?;
    build.lines().find_map(|line| line.strip_prefix("version=")).map(str::to_owned)
}

/// The server named at launch, if any.
fn named_server() -> Option<OsString> {
    std::env::var_os(SERVER_ENV)
        .filter(|value| value.to_str().is_none_or(|text| !text.trim().is_empty()))
}

/// Whether this is the everyday window. One for a server named at launch runs beside it.
pub(crate) fn shares_window() -> bool {
    named_server().is_none()
}

/// Chooses the server and claims the single window. Returns false when a running Patterm was
/// brought forward instead. Exits after showing the problem when the choice is invalid, so a
/// broken setting never connects to a different server.
pub(crate) fn prepare() -> bool {
    let server = match named_server() {
        Some(value) => value
            .to_str()
            .ok_or_else(|| "it is not valid text".to_owned())
            .and_then(server_root)
            .map_err(|why| format!("{SERVER_ENV} can't be used: {why}.")),
        None => configured_server(),
    };
    match server {
        Ok(server) => {
            let _ = SERVER.set(server);
        }
        Err(problem) => {
            eprintln!("patterm-ui: {problem}");
            let _ = PROBLEM.set(problem);
            show_problem();
            std::process::exit(1);
        }
    }
    !shares_window() || rune::single_instance(INSTANCE_ID)
}

/// The settings file the previous desktop window used, so an existing choice carries over.
#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    server_url: Option<String>,
}

fn configured_server() -> Result<String, String> {
    let path = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|dir| !dir.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::home_dir().map(|home| home.join(".config")))
        .ok_or("The settings folder can't be found because HOME is not set.")?
        .join("patterm-shell/config.json");
    let shown = path.display();
    let file: File = match std::fs::read(&path) {
        Ok(bytes) => {
            serde_json::from_slice(&bytes).map_err(|why| format!("{shown} is not valid: {why}."))?
        }
        Err(why) if why.kind() == ErrorKind::NotFound => File::default(),
        Err(why) => return Err(format!("{shown} could not be read: {why}.")),
    };
    match file.server_url {
        Some(url) => {
            server_root(&url).map_err(|why| format!("server_url in {shown} can't be used: {why}."))
        }
        None => Ok(LOCAL_SERVER.to_owned()),
    }
}

/// The server's origin, as its Origin check expects it. Any path, such as the `/experimental/`
/// page the previous window could open, belongs to the browser app and is dropped.
fn server_root(raw: &str) -> Result<String, String> {
    let url = Url::parse(raw).map_err(|why| format!("it is not a URL ({why})"))?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err("it must start with http:// or https://".to_owned());
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err("it must not contain a user name or password".to_owned());
    }
    Ok(url.origin().ascii_serialization())
}

fn show_problem() {
    name_window();
    App::new(AppSpec {
        title: "Patterm",
        size: (560.0, 320.0),
        min_size: Some((320.0, 240.0)),
        init: || (),
        view: problem_view,
        scenes: &[],
        fonts: rune_theme_opencode::FONTS,
        families: rune_theme_opencode::FAMILIES,
        setup: None,
        poll: None,
        on_key: Some(|_: &mut (), ev: &KeyEvent, tx: &mut Tx| {
            let close = ev.key == Key::Escape;
            if close {
                tx.quit();
            }
            close
        }),
    })
    // However the window closes, the launch failed.
    .on_quit(|_: &mut (), _: &mut Tx| std::process::exit(1))
    .run();
}

fn problem_view(_: &(), cx: &mut Cx<()>) -> El {
    let kit = ds::patterm_kit();
    let c = ds::c();
    cx.foreground(kit.c.text_base);
    col()
        .role("alert")
        .w_full()
        .h_full()
        .fill(c.frame)
        .center()
        .gap(12.0)
        .padding(24.0)
        .child(text("Patterm can’t open your server").font(ty::dialog_title()).color(c.primary))
        .child(text(PROBLEM.get().cloned().unwrap_or_default()).color(c.primary).wrap())
        .child(
            text("Nothing was connected. Fix the setting, then open Patterm again.")
                .color(c.text_muted)
                .wrap(),
        )
        .child(primary_button(
            "Close",
            false,
            |_: &mut ()| std::process::exit(1),
            kit,
        ))
}

/// Names the window for the desktop entry's `StartupWMClass`, and gives it the icon that
/// `scripts/release/package-windows-rust.mjs` puts in the Windows program.
pub(crate) fn name_window() {
    rune::set_app_id(APP_ID);
    #[cfg(windows)]
    rune::set_app_icon_resource(1);
}
