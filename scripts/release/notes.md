## Patterm 0.9.0-beta.7

Attaching files now works in the Linux desktop app. The paperclip opens your
desktop's file picker instead of doing nothing, and you can drop files straight
onto the composer.

### Attaching files

- **The paperclip works.** It opens the file picker in threads, new conversations
  and bot chats.
- **Drop files in.** Drag one or more files from your file manager onto any of
  those composers. Images show a thumbnail, and other files show as chips.
- **Files stay with their draft.** If you switch to another draft while the
  picker is open, the files you pick are discarded, so they can't end up in the
  wrong place.

If the picker can't open, Rune shows a short notice. The app uses your desktop's
portal for this, so check that `xdg-desktop-portal` and a file chooser backend
for your desktop are installed and running.

### What's missing in the Linux app

- It shows no system notifications and no unread badge on its icon. Use the
  browser if you rely on alerts.
- It has no voice calls and no project logo upload.
- It has no update controls. Open Patterm in the browser and go to
  **Settings → About**, then reopen the app after updating.
- It forgets the sidebar width when it closes, and says nothing if a link can't
  open.

If you're coming from beta.5 or earlier, read the
[beta.6 notes](https://github.com/hjbdev/patterm/releases/tag/v0.9.0-beta.6) for
the recent Rune changes. From beta.4 or earlier, read the
[beta.5 notes](https://github.com/hjbdev/patterm/releases/tag/v0.9.0-beta.5)
too. They cover the switch to the native Linux app and signing in again.

### Android

`patterm-0.9.0-beta.7-android-arm64.apk` is signed with the same release key as
beta.4 to beta.6, so it installs over any of them and keeps your data. If you still
have a development build (version code 15 or earlier), uninstall it first. That
clears the saved server, sign-in, previews and settings on the device, and
doesn't affect your server. See
[`ui/android/README.md`](https://github.com/hjbdev/patterm/blob/v0.9.0-beta.7/ui/android/README.md).

### Install

Install this prerelease on a Linux test installation. For an existing Rust
installation, enable **Settings → About → Include pre-releases** in the browser
or use the command below. Finish active work and keep a matching backup before
changing versions. Run the command from a terminal outside Patterm, such as an
SSH session, because it restarts Patterm's service.

```sh
curl -fsSL https://github.com/hjbdev/patterm/releases/download/v0.9.0-beta.7/install.sh | bash -s -- --version 0.9.0-beta.7 --update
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

The [workflow audit](https://github.com/hjbdev/patterm/blob/v0.9.0-beta.7/ui/parity/FEATURES.md)
lists the checks and remaining differences.
