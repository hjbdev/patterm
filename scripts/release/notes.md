## Patterm 0.9.0

Patterm has a new interface, Rune, on Linux, Windows, macOS, Android and in the
browser. The old web client and the Electron app are gone, and so is the
TypeScript server behind them. Update every computer you have paired, and every
Rune app, together.

### Before you update

- **Reload any Patterm tab you left open during the update.** Until then it may
  still show the old interface.
- On Windows or macOS, the old app can't update itself to this version, and its data
  isn't carried over. See [Windows and macOS](#windows-and-macos) below.
- Some things went with the old interface. See
  [No longer in Patterm](#no-longer-in-patterm) below.
- **Updating from 0.8.0 removes saved memory:** agents, bots and voice
  calls can no longer read or save memory notes. Copy any you still need into your
  project's own files, and delete any routine that reviews memory.
- It also deletes the semantic history search model and index; history search matches
  keywords. Older versions can't open the history database afterwards. Your
  conversations stay. Keep a matching backup if you might go back.

### Updating on Linux

Update from Settings › About, or run this from a terminal outside Patterm:

```sh
curl -fsSL https://github.com/hjbdev/patterm/releases/download/v0.9.0/install.sh | bash -s -- --version 0.9.0 --update
```

Agents and commands keep running while the server restarts.

`patterm` now opens a native app instead of a web window. It needs libxkbcommon and
either Wayland or X11. If your server has a password, sign in to the app once more.

If you have 0.6.0 or earlier, follow the
[migration instructions](https://github.com/hjbdev/patterm/blob/v0.8.0/scripts/release/notes.md#upgrading-on-linux),
but use this release's installer:

```sh
curl -fsSL https://github.com/hjbdev/patterm/releases/download/v0.9.0/install.sh | bash -s -- --version 0.9.0 --migrate
```

This now includes projects and conversations from the 0.6 desktop app. They stay in
`~/.config/patterm-desktop`, where the Tailscale choice in Settings › Remote access
doesn't apply, so set up Tailscale Serve yourself if you want it. **If you
migrated a desktop-only install to 0.7 or 0.8 and Patterm came up empty**, they are
still in `~/.config/patterm-desktop`. Don't let `uninstall.sh` delete your data.

### What's new since 0.8.0

- **Rune**, at Patterm's normal address and in the apps. Links to `/experimental/`
  from the betas go to the same page. Other saved links, installed browser apps and
  push notifications keep working.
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
- **Automations** has its own page, with what needs you, what runs next, and each
  run's report.
- **Agents from your other projects.** Mention one with `@` and the agent you're
  writing to can read that conversation and message its agent.
- **Search.** The command palette searches what was said in every conversation, and
  History searches paired computers too.
- **Terminals** pass mouse clicks to programs that use them, open links, and take
  typing from a phone.
- **Better on a bad connection.** Rune stays usable while it reconnects, keeps your
  drafts, and never resends a message by itself.
- **An Android app**, to install from this release.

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

The Windows and macOS apps are now Rune with the Rust server, as on Linux. Agents
and terminals keep running when you close the app, Patterm starts when you sign in,
and it updates itself from Settings › About. **Nobody has tried it by hand on a real
Windows PC or Mac yet**, only in automated tests, so treat it as experimental.

If you have beta.16, update from Settings › About. Otherwise, install it.

On macOS (Apple silicon or Intel):

```sh
curl -fsSL https://github.com/hjbdev/patterm/releases/download/v0.9.0/install-macos.sh | bash -s -- --version 0.9.0
```

On Windows 10 (1809 or later) or 11, in PowerShell:

```powershell
& ([scriptblock]::Create((irm https://github.com/hjbdev/patterm/releases/download/v0.9.0/install.ps1))) -Version 0.9.0
```

Patterm isn't notarised by Apple or signed for Windows. The commands above
shouldn't set off a Gatekeeper or SmartScreen warning, but you may see one, most
likely if you download the files in a browser instead.

If you use the earlier Electron app, from 0.8.0 or a beta up to beta.15:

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

The [changelog](https://github.com/hjbdev/patterm/blob/v0.9.0/CHANGELOG.md)
lists every change.

### Android

`patterm-0.9.0-android-arm64.apk` is signed with the same release key as
beta.4 to beta.16, so it installs over any of them and keeps your data. If you still
have a development build (version code 15 or earlier), uninstall it first. That
clears the saved server, sign-in, previews and settings on the device, and
doesn't affect your server. See
[`ui/android/README.md`](https://github.com/hjbdev/patterm/blob/v0.9.0/ui/android/README.md).
