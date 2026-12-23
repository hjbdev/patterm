## Patterm 0.9.0-beta.13

This prerelease brings tiling to Rune: keep terminals and panels open beside a
conversation, several at once. It also fixes a crash when pairing hosts from the
browser. Update the server and every Rune client together, including paired
hosts. There is no beta.12: its Android build failed, so it was never published.

Updating from beta.10 or earlier removes saved memory: agents, bots and voice
calls can no longer read or save memory notes. Copy any you still need into your
project's own files, and delete any routine that reviews memory.

Updating from beta.9 or earlier also deletes the semantic history search index,
and older versions can't open the history database afterwards. Your
conversations stay. Keep a matching backup if you might go back.

### Tiling in Rune

- Pin todos, scratchpads, worktrees, links, servers, subagents, secrets, the
  browser or a terminal beside a conversation, from its chip, the terminal
  drawer or `+`, or by dragging it into place.
- Drag tiles to rearrange them or group them as tabs, and drag the gaps to
  resize.
- Alt with H, J, K, L or an arrow moves between tiles. Add Shift to move a tile
  or Ctrl to resize it. Alt+F is full screen, Alt+G groups and Alt+Q unpins.
- Each agent keeps its own layout on the device you set it up on. The Android app
  keeps them only until it closes.

### Fixes in Rune

- **Show pairing code** in Settings › Hosts no longer crashes the browser client.
- Words dictated with a phone keyboard can be sent straight away, and are kept
  when you leave the conversation.
- Calls to Patterm's own tools open to a readable message and reply.
- After you update from Settings › About, each window and browser tab offers to
  move to the new version. This starts with the next update after this one.

### Rust server on Windows and macOS

The Rust server now runs on Windows and macOS, but it isn't in this prerelease's
downloads yet. The Windows and macOS packages here still contain the TypeScript
version.

The [changelog](https://github.com/hjbdev/patterm/blob/v0.9.0-beta.13/CHANGELOG.md)
lists every change.

### Android

`patterm-0.9.0-beta.13-android-arm64.apk` is signed with the same release key as
beta.4 to beta.11, so it installs over any of them and keeps your data. If you still
have a development build (version code 15 or earlier), uninstall it first. That
clears the saved server, sign-in, previews and settings on the device, and
doesn't affect your server. See
[`ui/android/README.md`](https://github.com/hjbdev/patterm/blob/v0.9.0-beta.13/ui/android/README.md).

### Install

Install this prerelease on a Linux test installation. For an existing Rust
installation, enable **Settings → About → Include pre-releases** in the browser
or use the command below. Finish active work and keep a matching backup before
changing versions. Run the command from a terminal outside Patterm, such as an
SSH session, because it restarts Patterm's service.

```sh
curl -fsSL https://github.com/hjbdev/patterm/releases/download/v0.9.0-beta.13/install.sh | bash -s -- --version 0.9.0-beta.13 --update
```

To try Rune in the browser, open `/experimental/` on the same origin. Return to
`/` for Vue. Every interface acts on your real projects and sessions.

If you need the stable server again, restore its matching backup before running
it. For installations still on the TypeScript server, follow the
[stable migration instructions](https://github.com/hjbdev/patterm/blob/v0.8.0/scripts/release/notes.md#upgrading-on-linux) first.

### Known limits

The Linux app still lacks voice calls and an unread badge on its icon.
Terminal search in Rune covers visible cells. Use Vue for full
scrollback search, video playback, HTML figures and one-off launch overrides.

The [workflow audit](https://github.com/hjbdev/patterm/blob/v0.9.0-beta.13/ui/parity/FEATURES.md)
lists the checks and remaining differences.
