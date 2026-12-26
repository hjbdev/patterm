//! Unified Psychoscript & prompt automations scheduler.
//!
//! Replaces `timer_set` (`At`) and legacy periodic LLM routines with one
//! capability-checked automation system that runs zero-token Psychoscript checks
//! in `psychoscript` and wakes bots, live sessions, or fresh agents only when
//! warranted.

pub mod authorize;
pub mod code;
pub mod runner;
pub mod scan;
pub mod schedule;

pub use runner::{Automations, Creator, fail_unfinished_runs, migrate_legacy_routines};
