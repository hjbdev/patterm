fn main() -> anyhow::Result<()> {
    patterm_terminal::adopt_descendants()?;
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    if args.is_empty() {
        return patterm_terminal::run_stdio();
    }
    // PATH is a socket file on Unix and a \\.\pipe\ name on Windows.
    if args.len() == 4 && args[0] == "--socket" && args[2] == "--host-id" {
        return patterm_terminal::run_socket_host(std::path::Path::new(&args[1]), &args[3]);
    }
    anyhow::bail!("usage: patterm-terminal-core [--socket PATH --host-id GENERATION]");
}
