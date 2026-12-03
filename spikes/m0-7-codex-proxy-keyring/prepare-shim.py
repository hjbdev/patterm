"""Generate a spike-only build of the actual native shim."""
from pathlib import Path

here = Path(__file__).resolve().parent
source = (here / "../../crates/patterm-terminal/src/bin/patterm_mcp.rs").read_text()
old = '''        let identity = env::var("PATTERM_MCP_IDENTITY")
            .ok()
            .filter(|s| !s.is_empty());'''
new = '''        let identity = env::var_os("PATTERM_MCP_IDENTITY_FILE").map(|path| {
            use std::os::unix::fs::PermissionsExt;
            let file = std::fs::File::open(path).expect("open identity file");
            let metadata = file.metadata().expect("stat identity file");
            assert!(metadata.is_file() && metadata.permissions().mode() & 0o777 == 0o600,
                    "identity file must be a regular 0600 file");
            let mut identity = String::new();
            io::Read::read_to_string(&mut io::Read::take(file, 8193), &mut identity)
                .expect("read identity file");
            assert!(!identity.is_empty() && identity.len() <= 8192, "invalid identity length");
            identity
        });'''
assert source.count(old) == 1
(here / "runtime").mkdir(exist_ok=True, mode=0o700)
(here / "runtime/file_shim.rs").write_text(source.replace(old, new))
