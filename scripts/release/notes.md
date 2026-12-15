## Patterm 0.9.0-beta.5

On Linux, Patterm now opens as a native app. `patterm` and the desktop entry
start Rune directly instead of showing Vue in a web window. The browser still
opens Vue, and the macOS and Windows apps still use Vue too.

The native app doesn't do everything the old window did. If you rely on desktop
notifications, read "What's missing in the Linux app" below before you update.

### The Linux app

- **Same server.** The app opens the server you already use, including one
  named in `~/.config/patterm-shell/config.json`. `PATTERM_SERVER_URL`
  overrides it. If the setting is invalid, the app says so and connects to
  nothing.
- **Smoother scrolling.** Each mouse-wheel click starts moving at once and
  eases out over about 200 ms, instead of jumping in one frame. Touchpads still
  follow your fingers without coasting.
- **One window.** Opening Patterm again returns to the window that's already
  open.
- **Fewer dependencies.** The app no longer needs WebKitGTK, GTK 3 or
  GStreamer. It needs libxkbcommon and either Wayland or X11.

`patterm --headless` and `patterm --version` work as before.

### Signing in again

If your server has a password, sign in to the app once more after updating. The
app then keeps that sign-in in your system keyring, such as GNOME Keyring or
KWallet, and never in a plain file. Without a keyring, you sign in each time you
open the app.

### What's missing in the Linux app

- It shows no system notifications and no unread badge on its icon. Use the
  browser if you rely on alerts.
- It has no voice calls and no project logo upload.
- It has no update controls. Open Patterm in the browser and go to
  **Settings → About**, then reopen the app after updating.
- It forgets the sidebar width when it closes, and says nothing if a link can't
  open.

### Paired hosts and remote servers

Paired hosts stay paired, and pairing doesn't change which interface opens. The
Linux app updates with the Patterm install on the same machine. If it opens a
server on another machine, update that server separately.

### Android

`patterm-0.9.0-beta.5-android-arm64.apk` is signed with the same release key as
beta.4, so it installs over beta.4 and keeps your data. If you still have a
development build (version code 15 or earlier), uninstall it first. That clears
the saved server, sign-in, previews and settings on the device, and doesn't
affect your server. See
[`ui/android/README.md`](https://github.com/hjbdev/patterm/blob/v0.9.0-beta.5/ui/android/README.md).

### Install

Install this prerelease on a Linux test installation. For an existing Rust
installation, enable **Settings → About → Include pre-releases** in the browser
or use the command below. Finish active work and keep a matching backup before
changing versions. Run the command from a terminal outside Patterm, such as an
SSH session, because it restarts Patterm's service.

```sh
curl -fsSL https://github.com/hjbdev/patterm/releases/download/v0.9.0-beta.5/install.sh | bash -s -- --version 0.9.0-beta.5 --update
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

The [workflow audit](https://github.com/hjbdev/patterm/blob/v0.9.0-beta.5/ui/parity/FEATURES.md)
lists the checks and remaining differences.
