## Patterm 0.9.0-beta.15

This prerelease fixes the update check on Linux, lets you mention agents from
your other projects, and fixes reopened conversations showing blank in Rune.
Update the server and every Rune client together, including paired hosts.

### Update by hand this time

If a Linux server follows prereleases, its update check has stopped working and
says GitHub's list of releases is "larger than 1048576 bytes". It can't offer
this release, so rerun the installer on each server, from a terminal outside
Patterm:

```sh
curl -fsSL https://github.com/hjbdev/patterm/releases/download/v0.9.0-beta.15/install.sh | bash -s -- --version 0.9.0-beta.15 --update
```

Later updates show in Settings again. Agents and commands keep running while the
server restarts.

Updating from beta.10 or earlier removes saved memory: agents, bots and voice
calls can no longer read or save memory notes. Copy any you still need into your
project's own files, and delete any routine that reviews memory.

Updating from beta.9 or earlier also deletes the semantic history search index,
and older versions can't open the history database afterwards. Your
conversations stay. Keep a matching backup if you might go back.

### New in Rune

- `@` also lists agents from your other projects on the same computer, below the
  current project's. The agent you're writing to can then read that conversation
  and message its agent, which can reply. It gets no other access to that
  project, and only your own messages can give it.
- Rune calls the computer it is connected to by its host name, as set in
  Settings, instead of "This computer" or "This host".

### Fixes

- Checking for updates with prereleases on works again on Linux.
- A past conversation reopened in Rune loads its earlier messages by itself.

### Rust server on Windows and macOS

The Rust server now runs on Windows and macOS, but it isn't in this prerelease's
downloads yet. The Windows and macOS packages here still contain the TypeScript
version.

The [changelog](https://github.com/hjbdev/patterm/blob/v0.9.0-beta.15/CHANGELOG.md)
lists every change.

### Android

`patterm-0.9.0-beta.15-android-arm64.apk` is signed with the same release key as
beta.4 to beta.14, so it installs over any of them and keeps your data. If you still
have a development build (version code 15 or earlier), uninstall it first. That
clears the saved server, sign-in, previews and settings on the device, and
doesn't affect your server. See
[`ui/android/README.md`](https://github.com/hjbdev/patterm/blob/v0.9.0-beta.15/ui/android/README.md).
