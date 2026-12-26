//! Strict remote-only MCP stdio shim binary (`patterm-sandbox-mcp`) spawned
//! by host-side Claude Code for Sprites sandbox sessions.
//!
//! Usage:
//!   patterm-sandbox-mcp --socket <0600-unix-sock> [--read-only]
//!   patterm-sandbox-mcp --version

use std::path::PathBuf;

const VERSION: &str = "patterm-sandbox-mcp 0.1.0";

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--version" || a == "-V") {
        println!("{VERSION}");
        return;
    }

    let mut socket: Option<PathBuf> = None;
    let mut read_only = false;
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--socket" => {
                socket = iter.next().map(PathBuf::from);
            }
            "--read-only" => {
                read_only = true;
            }
            "--help" | "-h" => {
                eprintln!("usage: patterm-sandbox-mcp --socket <path> [--read-only]");
                return;
            }
            other => {
                if let Some(val) = other.strip_prefix("--socket=") {
                    socket = Some(PathBuf::from(val));
                } else {
                    eprintln!("unknown argument: {other}");
                    eprintln!("usage: patterm-sandbox-mcp --socket <path> [--read-only]");
                    std::process::exit(2);
                }
            }
        }
    }

    let Some(socket_path) = socket.filter(|p| !p.as_os_str().is_empty()) else {
        eprintln!("usage: patterm-sandbox-mcp --socket <path> [--read-only]");
        std::process::exit(2);
    };

    if let Err(err) = patterm_sandbox::claude_mcp::run_mcp_stdio(&socket_path, read_only).await {
        eprintln!("patterm-sandbox-mcp error: {err:#}");
        std::process::exit(1);
    }
}
