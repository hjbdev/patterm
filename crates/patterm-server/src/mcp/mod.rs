//! The tools agents call over MCP.
//!
//! Each agent's `patterm-mcp` helper connects to a local Unix socket and
//! presents its session's identity. The registry lists the tools that
//! caller may use and runs its calls; harnesses without their own code mode
//! reach the rest through `help` and `execute`.

pub mod availability;
pub mod callers;
pub mod code_mode;
pub mod external;
pub mod listing;
pub mod opencode;
pub mod permissions;
pub mod registry;
pub mod schema;
pub mod socket;
pub mod tools;

use std::sync::Arc;

pub use availability::Availability;
pub use callers::Caller;
pub use registry::{Effect, Registry, Tools, refused};
pub use socket::McpSocket;

/// One agent's call to a tool.
#[derive(Clone)]
pub struct Call {
    /// The agent session making it.
    pub caller: Arc<Caller>,
    /// Every tool, for tools that call or describe others.
    pub tools: Tools,
}

/// Registers every area's tools. Each milestone adds its own here.
pub fn register(registry: &mut Registry) {
    tools::harness::register(registry);
    tools::meta::register(registry);
    tools::project::register(registry);
    tools::assistant::register(registry);
    tools::focus::register(registry);
    tools::attention::register(registry);
    tools::notification_settings::register(registry);
    tools::worktrees::register(registry);
    tools::timers::register(registry);
    crate::context::operations::register(registry);
    tools::processes::register(registry);
    tools::conversation::register(registry);
    tools::requests::register(registry);
    tools::agents::register(registry);
    tools::bots::register(registry);
    tools::coordination::register(registry);
    tools::discord::register(registry);
    tools::memory::register(registry);
    tools::session::register(registry);
    tools::search::register(registry);
    tools::snooze::register(registry);
    tools::figures::register(registry);
    tools::secrets::register(registry);
    tools::browser::register(registry);
    tools::routines::register(registry);
    tools::hosts::register(registry);
    tools::history::register(registry);
    tools::usage::register(registry);
}
