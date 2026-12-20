## Patterm 0.9.0-beta.11

This small prerelease removes saved memory and cuts how much context Patterm
adds to every agent. Update the server and every Rune client together, including
paired hosts.

**Before you update:** agents, bots and voice calls can no longer read or save
memory notes. Notes you already have stay in the database, but nothing reads
them. Copy any you still need into your project's own files, and delete any
routine that reviews memory, since its tools are gone.

Updating from beta.9 or earlier also deletes the semantic history search index,
and older versions can't open the history database afterwards. Your
conversations stay. Keep a matching backup if you might go back.

### Less context

- Agents start with shorter instructions, and only agents with a parent are told
  to report to one.
- Tool descriptions are shorter and say when to use each tool.
- Tool results are compact JSON, and `help` lists names with one-line
  descriptions until you ask about one tool.
- `execute` lists each tool a successful program used once, instead of every
  call.

The [changelog](https://github.com/hjbdev/patterm/blob/v0.9.0-beta.11/CHANGELOG.md)
lists every change.

### Android

`patterm-0.9.0-beta.11-android-arm64.apk` is signed with the same release key as
beta.4 to beta.10, so it installs over any of them and keeps your data. If you still
have a development build (version code 15 or earlier), uninstall it first. That
clears the saved server, sign-in, previews and settings on the device, and
doesn't affect your server. See
[`ui/android/README.md`](https://github.com/hjbdev/patterm/blob/v0.9.0-beta.11/ui/android/README.md).

### Install

Install this prerelease on a Linux test installation. For an existing Rust
installation, enable **Settings → About → Include pre-releases** in the browser
or use the command below. Finish active work and keep a matching backup before
changing versions. Run the command from a terminal outside Patterm, such as an
SSH session, because it restarts Patterm's service.

```sh
curl -fsSL https://github.com/hjbdev/patterm/releases/download/v0.9.0-beta.11/install.sh | bash -s -- --version 0.9.0-beta.11 --update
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

The [workflow audit](https://github.com/hjbdev/patterm/blob/v0.9.0-beta.11/ui/parity/FEATURES.md)
lists the checks and remaining differences.
