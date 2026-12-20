//! `patterm-service`: keeps the server running on macOS and Windows, as systemd
//! does on Linux.
//!
//! - `patterm-service run` is the service. On Windows it starts
//!   `patterm-server`, starts it again when it fails or asks for a restart, and
//!   ends it when stopped. On macOS launchd does that, and this only sets up
//!   the server and becomes it.
//! - `patterm-service start`, `stop` and `status` control it, like
//!   `systemctl --user`.
//! - `patterm-service job` runs the release installer outside the service,
//!   like `systemd-run`.
//!
//! The service starts when the user signs in: `start` sees to that on macOS,
//! and the installer on Windows. Settings come from `patterm.env` beside the
//! installed versions, which `patterm-server install-service` writes.
//!
//! Hosts aren't part of the service, so stopping or updating the server leaves
//! terminals and agents running.

// No console window when Windows starts it at sign-in.
#![cfg_attr(windows, windows_subsystem = "windows")]

use std::process::ExitCode;

#[cfg(any(windows, target_os = "macos"))]
mod cli;
#[cfg(any(windows, target_os = "macos"))]
mod install;
#[cfg(target_os = "macos")]
#[path = "macos.rs"]
mod platform;
#[cfg(windows)]
#[path = "windows.rs"]
mod platform;
mod settings;

#[cfg(any(windows, target_os = "macos"))]
fn main() -> ExitCode {
    cli::main()
}

#[cfg(not(any(windows, target_os = "macos")))]
fn main() -> ExitCode {
    eprintln!("systemd runs Patterm's service here, not patterm-service");
    ExitCode::FAILURE
}
