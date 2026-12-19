//! What to call a harness named by a record. Code holding a [`HarnessId`] asks it directly.

use patterm_protocol::harnesses::HarnessId;

fn known(id: &str) -> Option<HarnessId> {
    // Older history records use Antigravity's full name.
    if id == "antigravity" {
        return Some(HarnessId::Agy);
    }
    HarnessId::parse(id)
}

/// "Claude Code", or "Agent" for a harness this version doesn't know.
pub fn harness_label(id: &str) -> &'static str {
    known(id).map_or("Agent", HarnessId::label)
}

/// [`harness_label`] for tight spaces and phrases such as "a new Claude agent".
pub fn short_harness_label(id: &str) -> &'static str {
    known(id).map_or("Agent", HarnessId::short_label)
}
