//! Patterm's client API: the request and response types the server and its
//! clients share. `ts-rs` writes their TypeScript bindings to
//! `resources/js/api/generated/` when this crate's tests run.

mod bounded;
pub mod changes;
pub mod directories;
pub mod error;
pub mod palette;
pub mod processes;
pub mod projects;
pub mod session;
pub mod settings;
pub mod socket;
pub mod terminals;
pub mod workbench;

pub use bounded::Bounded;
