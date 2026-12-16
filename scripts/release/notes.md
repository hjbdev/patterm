## Patterm 0.9.0-beta.8

You can now choose which machine runs an agent in a linked project and manage
paired hosts from Rune Settings. Threads that slept through a server restart
load again without a trip to the browser.

### Working across machines

- Choose a machine in the new conversation composer, New agent dialog or
  command palette. Models, profiles, worktrees and uploads follow that choice.
- Attach files up to 256 MiB in Rune. Images still have a 10 MiB limit.
  ZIPs and large files go to the agent as a path on its machine. Extra files
  queue while four uploads are running. Update both hosts before sending
  files over 10 MiB to another machine.
- Configure MCP servers on either host, including credentials, sign-in and
  tool permissions. For a paired host, paste the sign-in callback in that
  host’s MCP settings.

### More controls in Rune

- Pair hosts, configure remote access, edit bots and harness profiles, and
  manage updates from Settings. Check the selected machine before updating.
- Import history, set up semantic search, test auto-summaries and configure
  usage plans, alerts and optional telemetry.
- Linux desktop notifications and browser push settings are available.
  Rune also remembers the desktop sidebar width and can read ahead when
  you switch threads.
- Agents started in Rune can show interactive figures directly in the
  conversation. Review the answer before sending it. Older HTML figures
  still open in the browser.

### Other fixes

- GPT-6.3 Astra offers Persistent after Ultra. Antigravity keeps XHigh
  selected when it reports that option as Extra, including after a restart.
- Preset mentions keep the correct harness icon. Transcript images open
  centred, and output from older commands stays inside the tool row.
- The Linux desktop app can upload a project logo and tells you when a
  link cannot open.

### Android

`patterm-0.9.0-beta.8-android-arm64.apk` is signed with the same release key as
beta.4 to beta.7, so it installs over any of them and keeps your data. If you still
have a development build (version code 15 or earlier), uninstall it first. That
clears the saved server, sign-in, previews and settings on the device, and
doesn't affect your server. See
[`ui/android/README.md`](https://github.com/hjbdev/patterm/blob/v0.9.0-beta.8/ui/android/README.md).

### Install

Install this prerelease on a Linux test installation. For an existing Rust
installation, enable **Settings → About → Include pre-releases** in the browser
or use the command below. Finish active work and keep a matching backup before
changing versions. Run the command from a terminal outside Patterm, such as an
SSH session, because it restarts Patterm's service.

```sh
curl -fsSL https://github.com/hjbdev/patterm/releases/download/v0.9.0-beta.8/install.sh | bash -s -- --version 0.9.0-beta.8 --update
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

The [workflow audit](https://github.com/hjbdev/patterm/blob/v0.9.0-beta.8/ui/parity/FEATURES.md)
lists the checks and remaining differences.
