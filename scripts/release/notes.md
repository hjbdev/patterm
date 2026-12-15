## Patterm 0.9.0-beta.6

This preview is all about Rune, the interface used by the Linux desktop app, the
Android app and `/experimental/` in the browser. Scrolling back through a
conversation no longer loses your place, menus work properly on a phone, and you
can manage paired hosts without switching to Vue.

Vue in the browser and the macOS and Windows apps hasn't changed.

### Conversations

- **Your place is kept.** Scrolling up no longer jumps to the top of the earlier
  messages when they load, even while you're still scrolling or dragging.
- **Less movement between threads.** Short threads sit just above the composer,
  and no longer step down the page as they load.
- **Images and videos.** Sent images show as thumbnails and videos as attachment
  chips, including those from paired hosts. Images you paste, drop or pick show
  a thumbnail before you send.
- **Copy stays put.** The time and Copy button under a message no longer vanish
  when the pointer reaches them. The same goes for the buttons on commands and
  diffs.
- **One line each.** Queued prompts and collapsed tool calls no longer stack up
  when their text has several lines. You can still open or copy the whole
  command.
- **No stray Markdown.** Going back to a thread you left mid-reply no longer
  flashes raw Markdown markers before the live messages arrive.

### Menus and phones

- **Menus in the sidebar.** Right-click a thread, subagent, project or process to
  rename it, snooze it, set a timer, close it and more. On a phone, press and
  hold the row. The terminal drawer's tabs on the desktop have the same menu.
- **Drawers on phones.** Dropdowns and menus now open from the bottom of the
  screen and stay clear of the keyboard. Desktop menus haven't changed.

### Sidebar

- Closing a thread removes its row at once. If the close is refused or can't be
  confirmed, the row comes back.
- A thread that's ready to close shows a tick and no longer counts as one that
  needs you.

### Paired hosts

- **Settings → Hosts** now lets you choose whether a host's agents show here,
  and link or unlink projects. It suggests links from matching git remotes.
- The `@` menu lists the presets and harnesses of the paired host the agent runs
  on. It no longer offers this machine's presets when that host is offline.
- Renaming an agent or process on a paired host from the command palette now
  sticks. If the host refuses or is offline, Rune shows the error and puts the
  old name back.
- Starting an agent on a paired host by picking a model now uses that host's own
  presets, and keeps the model and reasoning you chose. If the launch fails, your
  draft is kept.

### Fonts and settings

- The interface and terminal font settings now work in Rune. The desktop app can
  also use fonts installed on your computer. If a font isn't available, Settings
  says which one is shown instead.
- The default terminal font is now JetBrains Mono instead of IBM Plex Mono.
- The desktop app shows a notice when a conversation history import fails. You
  can turn it off in **Settings → Conversations**.

### What's missing in the Linux app

- It shows no system notifications and no unread badge on its icon. Use the
  browser if you rely on alerts.
- It has no voice calls and no project logo upload.
- It has no update controls. Open Patterm in the browser and go to
  **Settings → About**, then reopen the app after updating.
- It forgets the sidebar width when it closes, and says nothing if a link can't
  open.

If you're coming from beta.4 or earlier, read the
[beta.5 notes](https://github.com/hjbdev/patterm/releases/tag/v0.9.0-beta.5)
too. They cover the switch to the native Linux app and signing in again.

### Android

`patterm-0.9.0-beta.6-android-arm64.apk` is signed with the same release key as
beta.4 and beta.5, so it installs over either and keeps your data. If you still
have a development build (version code 15 or earlier), uninstall it first. That
clears the saved server, sign-in, previews and settings on the device, and
doesn't affect your server. See
[`ui/android/README.md`](https://github.com/hjbdev/patterm/blob/v0.9.0-beta.6/ui/android/README.md).

### Install

Install this prerelease on a Linux test installation. For an existing Rust
installation, enable **Settings → About → Include pre-releases** in the browser
or use the command below. Finish active work and keep a matching backup before
changing versions. Run the command from a terminal outside Patterm, such as an
SSH session, because it restarts Patterm's service.

```sh
curl -fsSL https://github.com/hjbdev/patterm/releases/download/v0.9.0-beta.6/install.sh | bash -s -- --version 0.9.0-beta.6 --update
```

To try Rune in the browser, open `/experimental/` on the same origin. Return to
`/` for Vue. Every interface acts on your real projects and sessions.

If you need the stable server again, restore its matching backup before running
it. For installations still on the TypeScript server, follow the
[stable migration instructions](https://github.com/hjbdev/patterm/blob/v0.8.0/scripts/release/notes.md#upgrading-on-linux) first.

### Known limits

The Linux app hasn't been checked on Wayland, on arm64 or with a real system
keyring yet. Terminal search in Rune covers visible cells. Use Vue for full
scrollback search, video playback, HTML figures and one-off launch overrides.

The [workflow audit](https://github.com/hjbdev/patterm/blob/v0.9.0-beta.6/ui/parity/FEATURES.md)
lists the checks and remaining differences.
