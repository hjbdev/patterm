//! Patterm's client API: the request and response types the server and its
//! clients share. Their TypeScript bindings are written to
//! `resources/js/api/generated/` when this crate's tests run (`bindings`).

#[cfg(test)]
mod bindings;
mod bounded;
pub mod changes;
pub mod context;
pub mod diffs;
pub mod directories;
pub mod error;
pub mod history;
pub mod mcp;
pub mod palette;
pub mod processes;
pub mod projects;
pub mod search;
pub mod session;
pub mod settings;
pub mod socket;
pub mod status_labels;
pub mod telemetry;
pub mod terminals;
pub mod timers;
pub mod uploads;
pub mod usage;
pub mod workbench;
pub mod worktrees;

pub use bounded::Bounded;
