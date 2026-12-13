## Patterm 0.8.0

This is the last planned feature release with the Vue interface. The next
interface, Rune, will be available separately for prerelease testing.

### Switching threads

Reopening a thread can now show a short preview while the latest messages
arrive. On Linux, returning to a streaming response can transfer just the
new text. Earlier messages load on demand. The browser keeps previews in
the current tab for up to ten minutes. To clear them and turn off read-ahead,
choose Never under Settings → Conversations → Prefetch conversations.

Restarting agents preserves their place in the sidebar. Switching threads
also avoids a focus error when the old composer closes.

### Share a recording

Drop, paste or choose an MP4, MOV or WebM file up to 100 MiB in a conversation
or bot chat. The agent receives a path to the file and can inspect it with
its own tools. Files sent to paired hosts still have a 10 MiB limit.

### Refresh MCP tools

Use Test in Settings after upgrading an MCP server. Running agents can see
the refreshed tools and calls already in progress can finish. A disconnected
client no longer brings down the TypeScript socket server.

### Upgrading on Linux

If you already run 0.7.0, use the normal update procedure. The following
migration instructions apply only to installations still on the TypeScript
server.

Quit Patterm after finishing active work, then run the installer attached to
this release for the switch from the TypeScript server:

```sh
curl -fsSL https://github.com/hjbdev/patterm/releases/download/v0.8.0/install.sh | bash -s -- --migrate
```

- The importer stages and verifies the Rust data before swapping it into place.
  Allow room for staging alongside the existing data directory. Large histories
  can take a while. If your source uses an Electron-wrapped `secrets.key`,
  export the plain key using the [key export helper][key-export] and pass it
  with `--secrets-key FILE` during migration.
- Keep the original data directory, which the installer saves as a sibling
  ending in `.ts-backup-*`, until you've checked the new install. If you need
  to roll back, stop Patterm and restore that directory, the matching
  TypeScript service configuration and the previous release before starting
  the old server. The installer saves the previous service unit and
  environment file with `.ts-backup` suffixes when they exist.
- The Rust server uses paired-host protocol v3. Upgrade both Linux hosts to
  restore their link. Experimental macOS and Windows builds in this release
  still use the TypeScript backend and peer protocol v2.
- On the Rust server, use a one-shot `automation_create` with an `at` trigger
  in place of `timer_set` for elapsed-time reminders. Process activity
  and report timers are still available.

### Platform support

Linux x64 and arm64 are supported. The desktop shell uses system WebKitGTK.
The background service installer and Tailscale setup are Linux-only.

The macOS (Apple Silicon and Intel) and Windows (x64) desktop builds remain
experimental. The macOS apps are ad-hoc signed. Use `install-macos.sh` or
`install.ps1` for those platforms.

See the [changelog][changelog] for the full list of changes.

[changelog]: https://github.com/hjbdev/patterm/blob/v0.8.0/CHANGELOG.md
[key-export]: https://github.com/hjbdev/patterm/blob/v0.8.0/scripts/release/export-secrets-key.cjs
