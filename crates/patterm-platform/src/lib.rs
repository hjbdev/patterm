//! What Patterm needs from the operating system, with one behaviour on Linux,
//! macOS and Windows: files only this user can read, local IPC, process groups that
//! end together, and who owns a loopback connection.
//!
//! Callers never branch on the platform for these. Where the systems
//! can't behave alike, the function says how they differ.

pub mod command;
pub mod environment;
pub mod fs;
pub mod ipc;
#[cfg(target_os = "macos")]
mod macos;
pub mod net;
pub mod path;
pub mod process;
pub mod supervision;
#[cfg(windows)]
mod windows;

#[cfg(target_os = "macos")]
pub use macos::host;
#[cfg(windows)]
pub use windows::host;
