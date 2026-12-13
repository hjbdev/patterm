## Patterm 0.9.0-beta.1

This prerelease adds an opt-in Rune browser interface to the Linux server.
Vue still opens by default. Windows and macOS packages continue to use Vue.

### Try Rune

1. Install the prerelease on a Linux test installation. For an existing Rust
   installation, enable **Settings → About → Include pre-releases** or use the installer command below.
   Finish active work and keep a matching backup before changing versions.
2. Open Patterm in a browser and visit `/experimental/` on the same origin.
   The first load downloads a WebAssembly bundle.
3. Return to `/` to use Vue again. Both interfaces use the same account,
   projects and live sessions. Changes made in either interface are real.

```sh
curl -fsSL https://github.com/hjbdev/patterm/releases/download/v0.9.0-beta.1/install.sh | bash -s -- --version 0.9.0-beta.1 --update
```

Switching interfaces does not downgrade the server. If you need the stable
server again, restore its matching backup before running it. For installations
still on the TypeScript server, follow the [stable migration instructions](https://github.com/hjbdev/patterm/blob/v0.8.0/scripts/release/notes.md#upgrading-on-linux) first.

### What to try

Switch between active threads, review an approval, open earlier messages,
inspect stored images, manage projects or use the terminal drawer. Try the
mobile waiting queue and the model preset editor.

Terminal search covers visible cells. Use Vue for the full scrollback search,
video playback, HTML figures and one-off launch overrides. Rune voice controls
are for local browser calls. Browser permission and a secure context are
required. Live calls have not been verified in this release pass.

The [workflow audit](https://github.com/hjbdev/patterm/blob/v0.9.0-beta.1/ui/parity/FEATURES.md)
lists the checks and remaining differences.
