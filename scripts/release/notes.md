## Patterm 0.9.0-beta.16

Rune is now Patterm's interface everywhere: the old web client is gone, and the
Windows and macOS apps are now Rune with the Rust server, as on Linux. This is
planned as the last beta before 0.9.0. Update the server and every Rune client
together, including paired hosts.

### Before you update

- **Reload any Patterm tab you left open during the update.** Until then it may
  still show the old interface.
- On Windows or macOS, the old app can't update itself to this version, and its data
  isn't carried over. See [Windows and macOS](#windows-and-macos) below.
- Some things went with the old web client. See
  [No longer in Patterm](#no-longer-in-patterm) below.

On Linux, update from Settings › About. If you have beta.14 or earlier and follow
prereleases, that check fails, so run this from a terminal outside Patterm:

```sh
curl -fsSL https://github.com/hjbdev/patterm/releases/download/v0.9.0-beta.16/install.sh | bash -s -- --version 0.9.0-beta.16 --update
```

Agents and commands keep running while the server restarts.

Updating from beta.10 or earlier removes saved memory: agents, bots and voice
calls can no longer read or save memory notes. Copy any you still need into your
project's own files, and delete any routine that reviews memory.

Updating from beta.9 or earlier also deletes the semantic history search index,
and older versions can't open the history database afterwards. Your
conversations stay. Keep a matching backup if you might go back.

### What's new

- **Rune opens at Patterm's normal address.** Links to `/experimental/` go to the
  same page there. Other saved links, installed browser apps and push notifications
  keep working.
- **Notifications on Windows and macOS.** The app shows desktop notifications and
  the number unread, on the taskbar button or Dock icon. macOS asks your permission
  with the first one. On every system, including Linux, clicking one opens what it is
  about.
- **Feed.** Agents post what they changed, with pictures, and ask you questions, on
  one page for all your projects and paired computers. Your reply goes straight to
  the agent.
- **Auto mode.** Patterm can approve safe agent actions for you and ask you about
  the rest. It is off until you turn it on in Settings › Agents › Auto mode. It
  uses a model to judge what its own rules can't, which sends those requests to the
  provider you choose there.

These worked in the old web client and are now in Rune:

- **Quit Patterm and Restart all agents**, in the command palette. Quit stops the
  server and everything it runs on that computer. Restart all agents restarts the
  idle ones so they pick up changed settings. Both ask first.
- **A terminal drawer you can resize.** Drag its top edge, or double-click it to reset
  it.
- **Bot faces.** A push notification from a bot shows its face, emoji or picture.

### Fixes

- Attaching files and choosing bot pictures opens the system's file picker on
  Windows and macOS.
- Rescan in Settings › Harnesses finds an agent CLI you reinstalled another way,
  without restarting Patterm.

### No longer in Patterm

- **HTML figures.** Charts and mockups that agents made with the old HTML tools
  show a short note instead. Agents now draw figures with `figure_render`.
- Sidebar folders and putting agents in your own order. Group them by project or
  status instead.
- Voice calls to bots on another computer.
- The chart of past quota use. Current limits and reset times are still there.
- Marking files as viewed in a diff.
- The buttons on a conversation's automatic recap. Recaps still appear, and their
  settings are still in Settings.
- Copying to your clipboard from inside tmux or Vim. Hold Shift and drag to select
  the text, then press Ctrl+Shift+C (Cmd+Shift+C on a Mac).

### Windows and macOS

Agents and terminals keep running when you close the app, Patterm starts when you
sign in, and it updates itself from Settings › About. **Nobody has tried it by hand
on a real Windows PC or Mac yet**, only in automated tests, so treat it as
experimental.

On macOS (Apple silicon or Intel):

```sh
curl -fsSL https://github.com/hjbdev/patterm/releases/download/v0.9.0-beta.16/install-macos.sh | bash -s -- --version 0.9.0-beta.16
```

On Windows 10 (1809 or later) or 11, in PowerShell:

```powershell
& ([scriptblock]::Create((irm https://github.com/hjbdev/patterm/releases/download/v0.9.0-beta.16/install.ps1))) -Version 0.9.0-beta.16
```

Patterm isn't notarised by Apple or signed for Windows. The commands above
shouldn't set off a Gatekeeper or SmartScreen warning, but you may see one, most
likely if you download the files in a browser instead.

If you use the earlier Electron app:

- **Your projects, conversations and settings aren't carried over.** The new
  version starts empty. The old data stays on disk, untouched, in
  `~/Library/Application Support/patterm-desktop` or
  `%LOCALAPPDATA%\patterm-desktop`.
- It can't update itself to this version, and says the release has no package for
  it. Quit it, then run the command above.
- On macOS the old app becomes `Patterm (earlier version).app` in
  `~/Applications`. A Dock icon you kept still opens it, so add the new one.
- On Windows the Start menu entry and the `patterm` command open the new version.
  A taskbar pin may open either, so pin the new one again. To open the old app, run
  `%LOCALAPPDATA%\Patterm\versions\<old version>\Patterm.cmd`. It still shows
  notifications, but the first one makes the Start menu entry open the old app
  again. `patterm` keeps opening the new one.

Voice calls don't work in the desktop app, on any system. Use a
browser instead, at `http://localhost:8787` on the computer running Patterm or at
an HTTPS address, such as the one Tailscale gives you.

The [changelog](https://github.com/hjbdev/patterm/blob/v0.9.0-beta.16/CHANGELOG.md)
lists every change.

### Android

`patterm-0.9.0-beta.16-android-arm64.apk` is signed with the same release key as
beta.4 to beta.15, so it installs over any of them and keeps your data. If you still
have a development build (version code 15 or earlier), uninstall it first. That
clears the saved server, sign-in, previews and settings on the device, and
doesn't affect your server. See
[`ui/android/README.md`](https://github.com/hjbdev/patterm/blob/v0.9.0-beta.16/ui/android/README.md).
