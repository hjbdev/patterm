//! claude sessions in the harness host.

use patterm_protocol::harness_host;

use super::sessions::{Context, Live};

pub(super) async fn start(
    _launch: harness_host::ClaudeLaunch,
    _context: Context,
) -> Result<std::sync::Arc<dyn Live>, String> {
    Err("not yet".into())
}
