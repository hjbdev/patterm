## Patterm 0.9.0-beta.10

This prerelease is mostly about Rune staying usable when things go wrong, and
conversations that are easier to read. Update the server and every Rune client
together, including paired hosts.

**Before you update:** semantic history search is gone. The first start deletes
its downloaded model and search index, and older versions can't open the history
database afterwards. Your conversations stay. Keep a matching backup if you
might go back.

### Conversations

- Opening a conversation keeps what you last saw in place and loads newer
  messages in below it.
- Patterm's own tools show by name, such as "Spawn Agent, 2 Message Agent".
- Messages from other agents are hidden. Turn them back on in **Settings →
  Conversations → Agent messages**.
- Timer and digest callbacks look like the muted tool summary.
- Pinch to zoom images on a phone.

### Connections

- Rune stays interactive while it reconnects, and reconnects much sooner after
  a drop or a network change.
- Your own terminal or agent no longer asks you to take control after a drop.
- A slow or stalled paired host no longer holds up everything else, and is tried
  again about every 10 seconds.
- The installed service keeps retrying when it can't start, instead of staying
  down after five failures.

### Also new

- Automations has its own page in Rune, with run history and a simpler form.
- The command palette searches what was said in every conversation, and History
  searches linked hosts too.
- Terminal programs that use the mouse now get clicks and drags, and links in
  terminals open.
- Answer an agent's request for a key or login in Rune.
- Agents that finish with a worktree now delete its folder. Patterm refuses if
  work would be lost, and the branch always stays.

The [changelog](https://github.com/hjbdev/patterm/blob/v0.9.0-beta.10/CHANGELOG.md)
lists every fix.

### Android

`patterm-0.9.0-beta.10-android-arm64.apk` is signed with the same release key as
beta.4 to beta.9, so it installs over any of them and keeps your data. If you still
have a development build (version code 15 or earlier), uninstall it first. That
clears the saved server, sign-in, previews and settings on the device, and
doesn't affect your server. See
[`ui/android/README.md`](https://github.com/hjbdev/patterm/blob/v0.9.0-beta.10/ui/android/README.md).

### Install

Install this prerelease on a Linux test installation. For an existing Rust
installation, enable **Settings → About → Include pre-releases** in the browser
or use the command below. Finish active work and keep a matching backup before
changing versions. Run the command from a terminal outside Patterm, such as an
SSH session, because it restarts Patterm's service.

```sh
curl -fsSL https://github.com/hjbdev/patterm/releases/download/v0.9.0-beta.10/install.sh | bash -s -- --version 0.9.0-beta.10 --update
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

The [workflow audit](https://github.com/hjbdev/patterm/blob/v0.9.0-beta.10/ui/parity/FEATURES.md)
lists the checks and remaining differences.
