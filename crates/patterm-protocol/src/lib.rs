//! Patterm's client API: the request and response types the server and its
//! clients share. Their TypeScript bindings are written to
//! `resources/js/api/generated/` when this crate's tests run (`bindings`).

pub mod agents;
pub mod auto_permissions;
pub mod auto_summaries;
pub mod automations;
#[cfg(test)]
mod bindings;
pub mod bots;
mod bounded;
pub mod browser;
pub mod changes;
pub mod context;
pub mod conversation;
pub mod diffs;
pub mod directories;
pub mod error;
pub mod feed;
pub mod figures;
pub mod harness_host;
pub mod harnesses;
pub mod history;
pub mod hosts;
pub mod mcp;
pub mod mcp_servers;
pub mod notifications;
pub mod onboarding;
pub mod palette;
pub mod processes;
pub mod projects;
pub mod push;
pub mod remote;
pub mod routines;
pub mod search;
pub mod secrets;
pub mod session;
pub mod settings;
pub mod snooze;
pub mod socket;
pub mod status_labels;
pub mod tab_layouts;
pub mod telemetry;
pub mod terminals;
pub mod timers;
pub mod tool_family;
pub mod updates;
pub mod uploads;
pub mod usage;
pub mod workbench;
pub mod worktrees;

pub use bounded::Bounded;
