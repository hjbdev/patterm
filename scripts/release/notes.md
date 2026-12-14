## Patterm 0.9.0-beta.4

This prerelease is the first to include a signed Android APK. Download
`patterm-0.9.0-beta.4-android-arm64.apk` below to run the Rune Android client
on a 64-bit ARM phone or tablet with Android 8.0 or later. Nothing else in the
app has changed since
[beta.3](https://github.com/hjbdev/patterm/releases/tag/v0.9.0-beta.3), and Vue
still opens by default on the desktop and in the browser.

### Android

- **Signed with a release key.** The APK is signed with Patterm's dedicated
  Android release key. Every future release will be signed with the same key,
  so later APKs install over this one and keep your data. Its checksum is in
  the minisigned `manifest.json` and beside the APK as a `.sha256` file.
- **Uninstall a development build first, once.** If you sideloaded a
  development build (version code 15 or earlier), Android won't install this
  APK over it because the signing key changed. Uninstall the development build
  first. That deletes what the app saved on the device: the server address,
  your sign-in, the encrypted project and conversation previews, and local
  settings. Afterwards, connect to your server again and sign in.
- **Your server is not affected.** Uninstalling only clears the phone. Your
  server, its projects, sessions and anything running there carry on as
  before.

The app connects to an existing Patterm server over HTTPS with a publicly
trusted certificate, such as a Tailscale Serve hostname. See
[`ui/android/README.md`](https://github.com/hjbdev/patterm/blob/v0.9.0-beta.4/ui/android/README.md)
for connecting, what the app stores and its current limits.

### Maintainers

`just android-key-create`, `just android-key-import` and
`just android-release-upload` set up the Android release key once, keep it
out of the repository and copy it to the GitHub release environment after
checking that its certificate names no address or host. See
[Release signing](https://github.com/hjbdev/patterm/blob/v0.9.0-beta.4/ui/android/README.md#release-signing).

### Try Rune

1. Install the prerelease on a Linux test installation. For an existing Rust
   installation, enable **Settings → About → Include pre-releases** or use the
   installer command below. Finish active work and keep a matching backup
   before changing versions.
2. Open Patterm in a browser and visit `/experimental/` on the same origin.
   The first load downloads a WebAssembly bundle.
3. Return to `/` to use Vue again. Both interfaces use the same account,
   projects and live sessions. Changes made in either interface are real.

```sh
curl -fsSL https://github.com/hjbdev/patterm/releases/download/v0.9.0-beta.4/install.sh | bash -s -- --version 0.9.0-beta.4 --update
```

Switching interfaces does not downgrade the server. If you need the stable
server again, restore its matching backup before running it. For installations
still on the TypeScript server, follow the [stable migration instructions](https://github.com/hjbdev/patterm/blob/v0.8.0/scripts/release/notes.md#upgrading-on-linux) first.

### Known limits

The Android app has not yet been checked on a physical ARM64 device with a
live server, so treat it as a preview. Terminal search covers visible cells.
Use Vue for the full scrollback search, video playback, HTML figures and
one-off launch overrides. Rune voice controls are for local browser calls and
need browser permission and a secure context.

The [workflow audit](https://github.com/hjbdev/patterm/blob/v0.9.0-beta.4/ui/parity/FEATURES.md)
lists the checks and remaining differences.
