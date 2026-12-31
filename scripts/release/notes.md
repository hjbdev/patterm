## Patterm 0.10.0-beta.3

### HTML Figures, MCP Apps and bundled browser engine

Patterm now renders sandboxed HTML figures (`html_render`, `html_preview`, and versioned HTML templates) alongside official MCP Apps (`io.modelcontextprotocol/ui`, `2026-01-26`) inline inside Rune conversations across Web, Desktop and Android.

- **Desktop releases now bundle `patterm-browser-engine`**, a lazy out-of-process Chromium Embedded Framework (CEF) off-screen renderer. It starts only when you open a conversation with an HTML figure or MCP App and keeps every figure in an opaque-origin sandbox.
- **HTML figures are back** with `patterm.answer` replies, stored images and videos, Settings › Figures template previews and standalone `/figures/{sha256}` links.
- **MCP Apps from external code-mode MCP servers** capture `ui://` snapshots with per-app HTTP CSP, hide `app`-only tools from models, and proxy pinned `tools/call` and `resources/read` requests under your tool permissions.
- **Native PsychoScript figures (`figure_render`) are retired.** Historical cards remain visible in past transcripts with a muted note.

### Other changes

- External MCP event actions proposed by the assistant now go through the existing permission and Auto mode pipeline.
- Auto mode adds a Permissive preset, per-metric threshold sliders in Settings › Agents › Auto mode, and classifier probability breakdowns in Recent decisions.
- Rune composers replace the paperclip with `+` (Photos, Files, and Camera on mobile), mention chips open the target agent/bot/terminal, and queued messages survive browser refresh.
- Mac releases now require Apple silicon.

See the [changelog](https://github.com/hjbdev/patterm/blob/v0.10.0-beta.3/CHANGELOG.md) for the full list.

### Updating

Update the server, paired hosts and Rune clients together. If you’re on 0.9.0 or 0.9.1, back up your Patterm data first.

On Linux, macOS or Windows, turn on “Include pre-releases” in Settings › About, then update there. On Linux, you can also run this in a terminal outside Patterm:

```sh
curl -fsSL https://github.com/hjbdev/patterm/releases/download/v0.10.0-beta.3/install.sh | bash -s -- --version 0.10.0-beta.3 --update
```

On Android, install `patterm-0.10.0-beta.3-android-arm64.apk` over the existing app.

For versions before 0.9.0, read the [0.9.0 notes](https://github.com/hjbdev/patterm/releases/tag/v0.9.0) first.
