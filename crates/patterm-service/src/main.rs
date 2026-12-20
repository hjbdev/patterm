//! `patterm-service`: keeps the server running on Windows, as systemd does on
//! Linux.
//!
//! - `patterm-service run` is the service: it starts `patterm-server`, starts
//!   it again when it fails or asks for a restart, and ends it when stopped.
//! - `patterm-service start`, `stop` and `status` control it, like
//!   `systemctl --user`.
//! - `patterm-service job` runs the release installer outside the service,
//!   like `systemd-run`.
//!
//! The installer registers `run` to start when the user signs in. Settings
//! come from `patterm.env` beside the installed versions, which
//! `patterm-server install-service` writes.
//!
//! Hosts aren't part of the service: they leave its job, so stopping or
//! updating the server leaves terminals and agents running.

// No console window when Windows starts it at sign-in.
#![cfg_attr(windows, windows_subsystem = "windows")]

use std::process::ExitCode;

mod settings;
#[cfg(windows)]
mod windows;

#[cfg(windows)]
fn main() -> ExitCode {
    windows::main()
}

#[cfg(not(windows))]
fn main() -> ExitCode {
    eprintln!("patterm-service is for Windows; systemd runs Patterm's service here");
    ExitCode::FAILURE
}
