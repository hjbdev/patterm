//! `patterm-host <role> --socket PATH --host-id GENERATION`: one supervised
//! host. The server runs each role of each build generation as its own
//! unit, so restarting the server leaves PTYs and agents running.
//!
//! Every role speaks the same wire format on its socket: JSON-line requests
//! `{id, method, params}` in, length-prefixed frames out (`u32` little-endian
//! length, one type byte, payload), with control responses as type `0x01`.
//! The handshake names the role; each role adds its own methods and event
//! frames.

use std::collections::HashMap;
use std::path::Path;

use anyhow::{Context as _, Result, bail};
use patterm_platform::supervision;

mod harness;

const USAGE: &str = "usage: patterm-host terminal|harness --socket PATH --host-id GENERATION";

fn main() -> Result<()> {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    let [role, socket_flag, socket, id_flag, host_id] = args.as_slice() else {
        bail!(USAGE);
    };
    if socket_flag != "--socket" || id_flag != "--host-id" {
        bail!(USAGE);
    }
    // Read first: the environment file replaces every variable.
    let unit = supervision::assigned();
    load_environment()?;
    // The terminal role has no shutdown of its own: its terminals end with
    // the unit.
    let _unit = unit.join().context("joining the host's unit")?;
    match role.as_str() {
        "terminal" => {
            patterm_terminal::adopt_descendants()?;
            patterm_terminal::run_socket_host(Path::new(socket), host_id)
        }
        "harness" => {
            tracing_subscriber::fmt()
                .with_writer(std::io::stderr)
                .with_ansi(false)
                .init();
            harness::run(Path::new(socket), host_id)
        }
        other => bail!("unknown host role `{other}`; {USAGE}"),
    }
}

/// Takes the environment the server resolved for its children from the
/// private file it names. Values stay out of the command line, where `ps`
/// shows them, and out of the unit's properties.
fn load_environment() -> Result<()> {
    let Some(file) = std::env::var_os("PATTERM_HOST_ENV_FILE") else {
        return Ok(());
    };
    let text = std::fs::read_to_string(&file).context("reading the host environment file")?;
    std::fs::remove_file(&file).context("removing the host environment file")?;
    let environment: HashMap<String, String> =
        serde_json::from_str(&text).context("the host environment file is not a JSON object")?;
    let inherited = std::env::vars_os().map(|(key, _)| key).collect::<Vec<_>>();
    // SAFETY: nothing else runs yet; the host starts its threads after this.
    unsafe {
        for key in inherited {
            std::env::remove_var(key);
        }
        for (key, value) in environment {
            std::env::set_var(key, value);
        }
    }
    Ok(())
}
