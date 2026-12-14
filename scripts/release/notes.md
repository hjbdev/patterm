## Patterm 0.9.0-beta.3

The third Rune prerelease brings connected hosts into Rune. You can now pick a
paired host on the Automations, Usage and MCP servers pages and work with its
data there, as in Vue. It also fixes a run of Linux desktop annoyances and
makes release updates on Linux much harder to get wrong. Vue still opens by
default, and Windows and macOS packages continue to use Vue.

### What's new since beta.2

- **Connected hosts.** Automations, Usage and Settings › MCP servers have
  Vue's host picker. Choose a paired host that shares its agents to list,
  edit and delete its automations, read its run reports and usage, and manage
  its MCP servers. Run now runs a host's automation on that host, from its
  own page only. Changes go only to the host the page or dialog was opened
  for, and nothing is sent while it's offline.
- **Sidebar.** Drag the desktop sidebar's edge to resize it again, or use the
  arrow keys, Home and End. Double-click resets it, and dragging well past
  the minimum folds it to the rail.
- **Agents.** A stopped agent keeps its live subagents nested under it and
  shows a muted stopped mark. You can open a local agent's browser before
  the agent has started; Chrome only starts when you open a page there.
- **Composer.** The working comet runs at one steady speed all the way
  round the border, and holds still under reduced motion.

### Linux desktop app

- Links open even without a GIO default browser, falling back to
  `xdg-open`. When nothing can open a link, the app offers to copy it.
- Pasting an image on its own, such as a screenshot, into a Rune composer
  attaches it. Images over 10 MB are refused with a notice.
- Rune pages are no longer held near 60 fps by WebKitGTK, so they can follow
  faster displays where WebKitGTK allows it.
- Scrolling behaves like a desktop app, without phone-style coasting or edge
  bounce.
- `patterm --version` prints the version instead of opening the app.

### Safer Linux updates

The release installer now reads `patterm.service` to find the running build,
and checks the new server can use your `app.db` before it stops anything. It
refuses data that a newer build or the TypeScript server migrated. A Rust
build installed from a checkout moves into the release layout with
`--update`, keeping its data, port and origin. Updates keep every line of
`patterm.env` they don't manage and the service's own `HOME`, `SHELL` and
`PATH`. The old build stays in place, its unit and settings are saved as
`*.pre-release-backup`, and the installer puts them back itself if the update
fails before the new server starts. It also refuses to run from inside
`patterm.service`, so run it from an SSH session or another terminal outside
Patterm.

### Android

Tagged releases can now build and sign an Android ARM64 APK. This release
has no APK because release signing isn't configured yet. The Rune Android
client can still be built from source; see
[`ui/android/README.md`](https://github.com/hjbdev/patterm/blob/v0.9.0-beta.3/ui/android/README.md).
When signed APKs arrive, they'll use a dedicated release key, so a development
build will need uninstalling first.

### Try Rune

1. Install the prerelease on a Linux test installation. For an existing Rust
   installation, enable **Settings → About → Include pre-releases** or use the
   installer command below. Finish active work and keep a matching backup
   before changing versions.
2. Open Patterm in a browser and visit `/experimental/` on the same origin.
   The first load downloads a WebAssembly bundle.
3. Return to `/` to use Vue again. Both interfaces use the same account,
   projects and live sessions. Changes made in either interface are real.

```sh
curl -fsSL https://github.com/hjbdev/patterm/releases/download/v0.9.0-beta.3/install.sh | bash -s -- --version 0.9.0-beta.3 --update
```

Switching interfaces does not downgrade the server. If you need the stable
server again, restore its matching backup before running it. For installations
still on the TypeScript server, follow the [stable migration instructions](https://github.com/hjbdev/patterm/blob/v0.8.0/scripts/release/notes.md#upgrading-on-linux) first.

### Known limits

Terminal search covers visible cells. Use Vue for the full scrollback search,
video playback, HTML figures and one-off launch overrides. Rune voice controls
are for local browser calls and need browser permission and a secure context.
Live calls, the managed browser and connected-host pages have not been checked
against real agents or paired hosts in this release pass, and the
high-refresh change has not been checked on a physical high-refresh display.

The [workflow audit](https://github.com/hjbdev/patterm/blob/v0.9.0-beta.3/ui/parity/FEATURES.md)
lists the checks and remaining differences.
