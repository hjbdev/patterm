## Patterm 0.9.0-beta.9

If the connection drops, Rune desktop keeps your workspace on screen with
a small reconnect notice. The workspace stays read-only while disconnected.
Drafts stay in place and pending messages are never resent automatically.

Rune now shows Markdown images in local agent replies. Click an image to
open it in the viewer. Update both the server and the Rune client for this fix.

The file must still exist inside the agent’s working directory. Relative
and absolute paths work for PNG, JPEG, GIF and WebP files up to 10 MiB.
Rune skips external URLs, files outside that directory and paths from
paired agents.

### Android

`patterm-0.9.0-beta.9-android-arm64.apk` is signed with the same release key as
beta.4 to beta.8, so it installs over any of them and keeps your data. If you still
have a development build (version code 15 or earlier), uninstall it first. That
clears the saved server, sign-in, previews and settings on the device, and
doesn't affect your server. See
[`ui/android/README.md`](https://github.com/hjbdev/patterm/blob/v0.9.0-beta.9/ui/android/README.md).

### Install

Install this prerelease on a Linux test installation. For an existing Rust
installation, enable **Settings → About → Include pre-releases** in the browser
or use the command below. Finish active work and keep a matching backup before
changing versions. Run the command from a terminal outside Patterm, such as an
SSH session, because it restarts Patterm's service.

```sh
curl -fsSL https://github.com/hjbdev/patterm/releases/download/v0.9.0-beta.9/install.sh | bash -s -- --version 0.9.0-beta.9 --update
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

The [workflow audit](https://github.com/hjbdev/patterm/blob/v0.9.0-beta.9/ui/parity/FEATURES.md)
lists the checks and remaining differences.
