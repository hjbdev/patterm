//! claude sessions in the harness host.

use patterm_harness::wire;

use super::sessions::{Context, Live};

pub(super) async fn start(
    _launch: wire::ClaudeLaunch,
    _context: Context,
) -> Result<std::sync::Arc<dyn Live>, String> {
    Err("not yet".into())
}
