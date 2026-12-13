//! Backwards-compatible re-export shim over [`crate::ds`].
//!
//! New code should import tokens, icons, and `patterm_kit()` from `crate::ds`.

pub use crate::components::{context_chip, status_dot};
pub use crate::ds::icons;
pub use crate::ds::{Colors, c, patterm_kit, patterm_markdown_style};
