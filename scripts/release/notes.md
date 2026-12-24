## Patterm 0.9.0-beta.14

This prerelease brings Rune, the new interface, close to the current web client:
links and notifications open in it, it installs as an app, its terminals work
from a phone browser, and most of the missing actions are there. Update the
server and every Rune client together, including paired hosts.

Updating from beta.10 or earlier removes saved memory: agents, bots and voice
calls can no longer read or save memory notes. Copy any you still need into your
project's own files, and delete any routine that reviews memory.

Updating from beta.9 or earlier also deletes the semantic history search index,
and older versions can't open the history database afterwards. Your
conversations stay. Keep a matching backup if you might go back.

### New in Rune

- Links to agents, terminals, bots, todos, scratchpads, settings and other pages
  open in Rune. A push notification opens what it is about when Rune is already
  open.
- In the browser, Rune can be installed as an app, shows a page when you are
  offline, and counts unread notifications.
- Terminals take typing from phone and tablet browsers, accents and input
  methods, and files you drop or paste.
- Timers are in the command palette, with Pause, Resume, Cancel and Go to agent.
- Set an agent's status label from its menu, and edit attached links.
- Prompts waiting in OpenCode's queue show as Queued or Steering, and can be
  edited or sent again.
- Todos can be deleted, assigned, filtered by assignee and made to wait on each
  other. Scratchpads can be deleted and copied as Markdown.
- Group agents by status, and choose whether snoozed and bot-started agents show.
  Snoozed agents are now hidden unless you turn on Show snoozed.
- The web client's keyboard shortcuts work, and new installations get a Get
  started checklist.

### Fixes

- An automation that belongs to no project opens in its own conversation, so you
  can answer what it asks. It also runs if the assistant has never been opened.
- Pasting into an agent's browser from Rune works again.
- A prompt sent from Rune no longer disappears before the agent lists it.
- Reopening Rune after an agent has closed no longer shows an empty conversation.

### Windows and macOS

The Windows and macOS downloads are now the Rust server and Rune, as on Linux.
Agents and terminals keep running when you close the app, Patterm starts when you
sign in, and it updates itself from Settings › About. It is experimental: it has
been tested in CI, but not yet by hand with agent CLIs.

On macOS (Apple silicon or Intel):

```sh
curl -fsSL https://github.com/hjbdev/patterm/releases/latest/download/install-macos.sh | bash
```

On Windows 10 (1809 or later) or 11, in PowerShell:

```powershell
irm https://github.com/hjbdev/patterm/releases/latest/download/install.ps1 | iex
```

If you use the earlier Electron app:

- **Your projects, conversations and settings aren't carried over.** The new
  version starts empty. The old data stays on disk, untouched, in
  `~/Library/Application Support/patterm-desktop` or
  `%LOCALAPPDATA%\patterm-desktop`.
- It can't update itself to this version, and says the release has no package for
  it. Quit it, then run the command above.
- The old app stays too: as `Patterm (earlier version).app` in `~/Applications`,
  or in `%LOCALAPPDATA%\Patterm\versions`. Anything you pinned to the Dock or
  taskbar still opens it, so pin the new one.

The new app has no desktop notifications, unread badge or voice calls on Windows
and macOS yet. For notifications and voice, open `http://localhost:8787` in a
browser.

The [changelog](https://github.com/hjbdev/patterm/blob/v0.9.0-beta.14/CHANGELOG.md)
lists every change.

### Android

`patterm-0.9.0-beta.14-android-arm64.apk` is signed with the same release key as
beta.4 to beta.13, so it installs over any of them and keeps your data. If you still
have a development build (version code 15 or earlier), uninstall it first. That
clears the saved server, sign-in, previews and settings on the device, and
doesn't affect your server. See
[`ui/android/README.md`](https://github.com/hjbdev/patterm/blob/v0.9.0-beta.14/ui/android/README.md).

### Install

Install this prerelease on a Linux test installation. For an existing Rust
installation, enable **Settings → About → Include pre-releases** in the browser
or use the command below. Finish active work and keep a matching backup before
changing versions. Run the command from a terminal outside Patterm, such as an
SSH session, because it restarts Patterm's service.

```sh
curl -fsSL https://github.com/hjbdev/patterm/releases/download/v0.9.0-beta.14/install.sh | bash -s -- --version 0.9.0-beta.14 --update
```

To try Rune in the browser, open `/experimental/` on the same origin. Return to
`/` for Vue. Every interface acts on your real projects and sessions.

If you need the stable server again, restore its matching backup before running
it. For installations still on the TypeScript server, follow the
[stable migration instructions](https://github.com/hjbdev/patterm/blob/v0.8.0/scripts/release/notes.md#upgrading-on-linux) first.

### Known limits

The Linux app still lacks voice calls and an unread badge on its icon.
Terminal search in Rune covers visible cells. Use Vue for HTML figures,
including any that play video.

The [workflow audit](https://github.com/hjbdev/patterm/blob/v0.9.0-beta.14/ui/parity/FEATURES.md)
lists the checks and remaining differences.
