# Patterm for Android

This is a development build of the shared Rune client. It connects to an existing Patterm server. The phone runs no agent CLIs, PTYs, project database or server. Actions in the app affect real sessions on the selected server.

## Connect

1. Install the signed ARM64 APK on Android 8.0 or later. For a private Tailscale server, connect the phone to the same tailnet.
2. Enter the server's HTTPS origin, for example `https://workstation.example.ts.net`. Leave out any path. A hostname alone implies HTTPS. The server needs a trusted certificate. A raw tailnet IP generally won't match the certificate.
3. Tap **Connect** and sign in if prompted. The app uses the server's existing HTTP endpoints and secure WebSocket. Use Back from the top level to return to the server chooser. **Forget server and session** removes local sign-in state. It does not revoke a session on the server.

Build 11 requests Internet access and permission to check network status for read-ahead. The composer’s **+** menu opens the phone’s own camera, photo picker and file picker. They hand over only what you choose, so Patterm asks for no camera or storage permission. Voice calls, push notifications and background connectivity are outside this first version. Android can suspend the app or reclaim its process. Run long tasks on the server as usual.

## Startup and offline use

On launch, a saved session tries the authenticated WebSocket directly. If that handshake fails, the client checks the session normally. The first workbench read asks for a full snapshot. A reconnect offers the in-memory epoch and version, with a full read on gaps. Failed reads retry after 1, 2, 4, 8, 16 and then 32 seconds until the workspace recovers. Returning to the phone library releases the conversation subscription.

After a successful sync, Android keeps up to 20 project names (80 characters each) and their thread counts in a separate Keystore-encrypted record. The preview can appear before the server confirms the session. It expires after 24 hours and is bound to the server and saved session. Changing server, forgetting it or clearing the session removes the preview. Cookie rotation invalidates it. Servers without a saved cookie show placeholders. No thread titles, messages, file paths, drafts, images or terminal output are written to this cache.

During a connection drop the current page stays visible in memory with input disabled. Licences remain available from the offline bar. The preview never supplies server IDs, navigation targets or queued actions.

## Motion and Back

On Android 14 or newer, dragging Back on a phone can reveal the thread list behind a conversation, terminal or blank composer. This is a read-only view of the current in-memory list. Cancelling leaves the draft and navigation untouched. The usual Rune Escape handler makes the navigation decision on release. Open menus, the keyboard and nested controls keep their own dismissal behaviour.

Android 11 and newer supply intermediate keyboard insets. Rune uses those positions directly to avoid adding a second layout animation. Earlier versions retain the host's normal inset handling. The app reads Android's animation preference on launch and resume. With animations disabled it skips the gesture preview and uses Rune's reduced motion mode.

## Build on Linux x86_64

Use the repository's Rust toolchain with mbx, a JDK (tested with 21), Kotlin 2.2.21, Python 3, Android SDK platform 36, build-tools 36.0.0 and NDK r28c. Set `ANDROID_HOME`, `ANDROID_NDK_HOME`, `KOTLIN_HOME` (the directory with bin/kotlinc and lib/kotlin-stdlib.jar) and `JAVA_HOME`. Put the JDK tools on PATH.

From the repository root, run

```sh
rustup target add aarch64-linux-android
bash ui/scripts/build-android.sh
adb install -r ui/target/android/patterm-arm64-v8a.apk
```

For an x86_64 emulator, add `x86_64-linux-android` and set `ABI=x86_64` for the build. The output is `ui/target/android/patterm-x86_64.apk`. Always select the intended device when using adb.

The script uses the Kotlin host and native symbol checker from the Rune revision in Cargo.lock. It creates a reusable development key under `${XDG_DATA_HOME:-~/.local/share}/patterm-android-dev/`. Keep the key private. A different signing identity requires uninstalling the previous build, which erases local app data. Do not publish this development key or use it for store builds.

## Release signing

Tagged releases can include `patterm-<version>-android-arm64.apk` and its `.sha256` file. The APK's checksum also appears as `android-arm64` in the minisigned `manifest.json`. The desktop and server update checks ignore that key. The `android` job builds an unsigned APK without access to secrets. The `publish` job, in the protected `release` environment, signs it, then checks that the v2 and v3 signatures verify, that there is exactly one signer, that 16 KiB alignment holds, and that the package name, ARM64 ABI, version name and version code are correct. It refuses the development key at every step.

The version name is the tag without its `v`. `scripts/release/android-version.mjs` derives the version code as `((major × 100 + minor) × 100 + patch) × 1000 + stage`. The stage is 100 + N for `alpha.N`, 200 + N for `beta.N`, 300 + N for `rc.N`, and 999 for a final release. For example, 0.9.0-beta.3 is 900203. Minor, patch and N must be 0 to 99, and major at most 209. The script refuses any other suffix. Development builds keep the manifest's code (15 or below), so a release always upgrades over a release, never over a development build.

The release environment needs four secrets and one variable:

| Name | Kind | Value |
| --- | --- | --- |
| `ANDROID_RELEASE_KEYSTORE_BASE64` | secret | `base64 -w0` of the release keystore |
| `ANDROID_RELEASE_KEYSTORE_PASSWORD` | secret | keystore password |
| `ANDROID_RELEASE_KEY_ALIAS` | secret | key alias |
| `ANDROID_RELEASE_KEY_PASSWORD` | secret | key password (for PKCS#12, the keystore password) |
| `ANDROID_RELEASE_CERT_SHA256` | variable | the certificate's SHA-256 from `keytool -list -v`, colons optional |

If none of them are set, the release publishes without an APK. That holds even if the `android` job failed. The workflow emits a warning and says so in the job summary. Once signing is configured, the release fails closed. A missing APK fails it, and so do a partial configuration and any failed check. A signed APK that doesn't match `ANDROID_RELEASE_CERT_SHA256` also stops publishing. An unsigned or development-signed APK is never attached.

Create the release key on a trusted machine, not in CI. Every future update must be signed with this key. If it is lost, users have to uninstall and lose their local state again.

The root `justfile` keeps the key in Vaultwarden and nowhere else. Running `just` lists the recipes and changes nothing. The recipes run on Linux with bash and GNU coreutils, and need:

- [just](https://just.systems)
- the Bitwarden CLI `bw`, pointed at your Vaultwarden with `bw config server https://…`
- `jq`
- `keytool` from a JDK, on PATH or in `JAVA_HOME`
- `gh`, logged in with access to the repository's environments

On Arch these are `just bitwarden-cli jq jdk-openjdk github-cli`. On Debian and Ubuntu, install `just jq openjdk-21-jdk-headless`, plus `gh` from GitHub's apt repository and `bw` from Bitwarden's release download or `npm install -g @bitwarden/cli`. Checked with just 1.58, bw 2026.2.0, jq 1.8, Temurin 21 and gh 2.102.

```sh
just android-key-create                  # or: just android-key-import path/to/existing.p12 [alias]
just android-key-show                    # metadata only: alias, certificate SHA-256, size
just android-release-upload              # asks you to type "upload" first
```

`android-key-create` makes a PKCS#12 key (RSA 4096, alias `patterm-release`, a random 256-bit password), stores it, reads it back and checks it. `android-key-import` prompts for the keystore and key passwords and leaves the original file as it is. A JKS keystore can have a separate key password. keytool ignores a PKCS#12 key password and cannot check it, so for PKCS#12 the key password must be the keystore password (press Enter). Both refuse if Vaultwarden already has the item, so they never replace a stored key. They also refuse the development key, and keystores too large for a Vaultwarden note (over 7,000 base64 characters; a 4096-bit key is about 5,700).

Every signed APK carries the key's certificate chain, and anyone can read it, so the recipes check the chain before storing it and every time they load it, `show` and `android-release-upload` included. They refuse a certificate whose owner or issuer name holds an email address, a URL, a host name other than the package name `dev.patterm.client`, or a hex-encoded value, or that wraps onto several lines or has quotes, escapes or control characters. They also refuse any extension other than key identifiers, basic constraints and key usages, because the others (alternative names, access locations, CRL points, policies) can hold addresses and URLs. The error never repeats what it found. A key from `android-key-create`, named `CN=Patterm Release`, passes.

Vaultwarden keeps everything in one login item, `Patterm Android release key` (override with `PATTERM_ANDROID_VAULT_ITEM`). The username is the alias and the password is the keystore password. A hidden `key-password` field holds the key password, a `cert-sha256` field the certificate, and the notes the keystore in base64. Every recipe stops if more than one item has that name. Nothing is kept locally: the keystore is decoded only into a private temporary directory, under `$XDG_RUNTIME_DIR` when it exists, and that directory is deleted on exit. Secrets reach `bw`, `gh` and `keytool` through stdin and per-command environment variables, never on a command line. The recipes reuse a valid `BW_SESSION`. Otherwise they log in or unlock with `--raw`, so the session key is captured rather than printed, and lock the vault again when they finish.

If `android-key-create` stores the key but cannot read it back, it says so and leaves the item in place. Do not delete it or create another. Run `just android-key-show` once Vaultwarden is reachable. A new key is never uploaded before it reads back. So if show reports the item damaged, deleting it by hand and creating a new key loses nothing.

`android-release-upload` checks the stored key before it sends anything. The key must open with both passwords, match its `cert-sha256` and not be the development key. It refuses in three cases: the `release` environment already names a different certificate; it holds `ANDROID_RELEASE_*` secrets without the certificate variable; or the repository itself has any `ANDROID_RELEASE_*` variable or secret, which would apply wherever the environment has none. It also refuses if it cannot list them. Replace a release key in GitHub by hand, and only deliberately. Otherwise it creates the certificate variable first and then sets the four secrets, from stdin. It only ever creates that variable, never overwrites it, so if another maintainer created it in the meantime it checks the value again and stops before writing any secret unless it names this key. If it is interrupted, run it again: the variable already names this key, so the re-run finishes the upload. Every `gh` call names `github.com` explicitly, so `GH_HOST` or `GH_REPO` cannot send the key to another host or repository.

### Moving from a development build

Builds up to 15 were signed with the local development key, certificate SHA-256 `12983033ca2113371b35b76961c7ca0c820fb62f57584ebba9f6239025ac7474`. Android will not install the release APK over them. Uninstall the development build first. This deletes the saved server address, sign-in cookie, encrypted project and conversation previews, and any other local settings. It does not touch the server, its sessions or anything running there. Afterwards, connect to the server again and sign in. Development builds made with `build-android.sh` keep the development key, so switching back also requires an uninstall.

## Verification and limits

The first build used the pinned Rune host on Android 15 (AOSP, x86_64, airplane mode). The emulator installed the APK, displayed the chooser, rejected HTTP, and opened the native reconnect screen for an unreachable HTTPS loopback address. A keyboard submission that originally launched two activities produced one after the launch guard. Back returned to the chooser. Rotation, Home and launcher resume, and forgetting the address were exercised. The APK requests only INTERNET. The ARM64 build passed the native symbol, alignment and v2/v3 signature checks. A physical ARM64 device, successful sign-in, session restoration after login and a live terminal still need device verification.

Review decisions for this build

- Kept the shared UI and native network transport. Responses can only expire or rotate the session they used. An explicit login replaces it under one lock. A regression in the existing transport module covers a late rejection after rotation and login.
- Kept Android Back navigation, including an escape from a failed first connection. During a reconnect with projects loaded, Back keeps the activity and its drafts. The chooser clears saved sign-in when changing server. Switching among multiple remembered accounts is out of scope.
- Kept insets around the phone, status and tablet layouts. Separate floating dialogs and every menu combination have not been verified on a device. Native network thread shutdown after a connected session ends remains unverified.
- R8 keep rules are out of scope because this build uses D8 without shrinking. Preserve the Kotlin JNI entry points and Rune classes if enabling a shrinker.

## Touch terminals and platform choices

On Android the terminal page and drawer add a single-line input while you control the PTY. Tap the field to type or use the keyboard's paste action. **Send** submits the text as typed. **Enter** sends it with a carriage return. **Tab** sends it with a tab for completion. Use the horizontal shortcut strip for arrows, Esc, interrupts, backspace, scrolling and masking. Selection copies on release. The field buffers edits locally until submission, so hardware keys on the canvas are still preferable for interactive editors. Multiline or control-character input is not supported in this field.

- Kept a client-only sideload build with version code 9, Android Back callbacks, landscape phone layout on short displays, palette dismissal priority and Keystore failure isolation. Larger tablets retain the desktop layout. Back at its root returns to the chooser. The launcher spacing is intentional.
- Kept public WebPKI trust for both HTTPS and WSS. Private roots, including certificates installed by the user, are unsupported. Use a publicly trusted certificate, such as a Tailscale Serve HTTPS hostname.
- Kept Linux x86_64 as the build host and API 26 as the minimum. The SDK paths can be overridden with ANDROID_BUILD_TOOLS and ANDROID_PLATFORM. The script checks ELF segment alignment separately from ZIP alignment. Compressed native libraries installed on API 35. Kotlin attribution is included in the bundled notices.
- In-app updates and Play distribution are out of scope. Tagged releases build and sign an APK; see [Release signing](#release-signing).

For the keyboard check, a temporary x86_64 build opened the built-in offline demo terminal. The native canvas rendered, the input raised the Android keyboard, typed text appeared above it and Back returned to Projects after the keyboard closed. No shell received input. The regular entry point was restored byte for byte before building both final APKs. The regular x86_64 APK was installed again and verified on the chooser and reconnect path. The shared UI suite passed 293 tests and the web target compiled.

For build 5, an offline Android 15 emulator used synthetic project names and an unreachable loopback origin. The encrypted summary survived a process restart and a regular APK reinstall. A different origin, a rotated cookie, clearing the session and confirming Forget prevented reuse. The regular APK showed placeholders after Forget. The Rune runtime tests check that reconnects preserve the visible page, block taps and allow offline licence access. No live server timing or physical phone performance was measured.

## Link actions

Tap a web link to open it. Hold the link to inspect its destination and choose **Copy link**, **Open link** or **Cancel**. Back dismisses the sheet. In plain user messages, standalone HTTP and HTTPS addresses are recognised without formatting the rest of the text as Markdown.

Build 6 was checked with an offline Android 15 emulator. Holding a labelled Markdown link and choosing Copy link pasted the exact destination, including query and fragment, into a native Android text field. The Rune runtime checks quick taps, drag cancellation, Back, copying and opening via intercepted URL requests.


## Saved conversations

With a saved session, Android opens the recent list from disk while the socket connects. Anyone with access to the unlocked phone can read saved titles and excerpts even when the server cannot be reached to check for revocation. Forgetting the server clears this cache.

Tap a title to read up to six saved messages of 1,200 characters each. A title can be present without saved text. Back cancels the selection. Only a tapped thread whose project, session and running process match the first live workbench can open automatically. A paired host's thread also needs the same permanent host id. The index is created on the first successful sync.

Android stores this data in a separate Keystore-encrypted SQLite cache. It holds a list of up to 20 thread titles, the last local selection and plain user and assistant text. Threads on this server and on paired hosts are both included. A paired host's threads are stored under its permanent id, never the name this server shows it by, so a renamed host keeps its previews and another host that takes the name cannot read them. A paired thread whose host id is unknown is left out. A thread holds at most 100 messages and 256 KiB. Subscriptions normally deliver a 40-row tail. The cache keeps at most 21 records, expires them after 24 hours and evicts least recently used records first. The 50 MiB ciphertext ceiling is a backstop. At 512 KiB per record the count limit applies first.

A saved selection can highlight a thread in its project if the encrypted read wins the race against the first workbench. A late read never changes the current selection. The phone library waits for a tap before taking control. A saved preview stays in place while the server refreshes it, and newer messages load in below. The open thread is checkpointed while it streams, at most every two seconds. It is also written at once when you leave the thread, the window hides or the phone stops showing the agent. A checkpoint holds only rows the server sent for that process, streamed text included. Prompts the agent has accepted or held, and other sends not yet echoed by the server, are left out. A checkpoint counts as saved only after the store confirms it. An unconfirmed write is retried up to three times, and writes made offline wait for the next connection. A preview can therefore still lag the last few seconds of a stream. It contains no executable links, controls, tool output, approvals, attachments, terminal content or drafts. Message text itself can be sensitive. Use **Forget server and session** to erase the local cache.

Each row is authenticated against the origin, session IV, schema and key. Changing server, rotating or losing the session, or forgetting it invalidates stored data. A corrupt row is a miss. Writes are best effort and bounded, so the latest display may be missing after a fast switch or process exit. Servers without a saved cookie do not use this cache.

The index is rewritten from each live workbench. If a paired host disconnects while the app stays connected, its threads drop out of the index until the host returns. Their thread records stay encrypted until they expire or are evicted, but the recent list no longer offers them. The client cannot yet tell a disconnected host from an unpaired one, so it does not keep those rows. If the selected thread was on that host, the selection moves to the first available project, as it does when any project disappears. Keeping paired rows through a disconnect needs the workbench to report peer presence, and is a follow-up.

**Settings → Conversations → Prefetch conversations** controls speculative reads. Automatic skips metered connections. Always permits metered connections. Both respect Data Saver. Never stops read-ahead and still allows encrypted previews of threads you open. The client asks for at most two inactive local threads per settled selection, one at a time. Older servers can decline these reads. Updates to the server are required for the new preview endpoint and paired windows.

### Verification and review decisions

- Pre-connection display requires the current activity, matching origin and saved cookie. Revocation cannot be detected offline. Authentication failure clears the reader and its visible data.
- Kept encrypted, bounded snapshots. Saving every streamed edit was rejected because the UI mutates displayed rows independently of the original snapshot. A newer revision alone cannot prove text, approvals and held prompts match. Saved data never supplies a revision or a delivery receipt.
- Kept the active page and drafts in memory during a brief outage. Offline writes, background retries of mutations, persistent drafts, media, older archive pages, project context and model credentials are outside this cache. Context and model metadata use the existing live readers.
- Kept the serial cache worker, stale socket checks, and read cancellation. A lost socket releases loading flags and suspends speculative work without losing its eviction order. Network checks and disk work run off the UI thread. A superseded read can still briefly show an error before a fresh reply.
- Checked the actual Kotlin storage code in an isolated Android 15 emulator with synthetic values. Unicode round-trip, wrong origin and cookie rejection, oversized record rejection, eviction, no plaintext marker in SQLite, session rotation and late writes after Forget all passed. The storage probe was temporary and excluded from the APK. ARM64 hardware latency and live sign-in remain unmeasured.

### Build 11 verification

The offline Android 15 x86_64 emulator used synthetic data written through SessionStore in a disposable copy of the chooser. The unmodified x86_64 APK replaced it before testing. The build 11 check covered the former toggle and reading a saved exchange in aeroplane mode. Build 13 removes that toggle. System Back returned to the library, then the chooser. Native tests also checked cancellation and mismatch of each of the three identifiers at handover.

On the SwiftShader emulator a warm return from the chooser took roughly 2.52 seconds with browser tests running and 2.29 seconds after they finished. We measured from the first visible Connect button change to the frame containing the saved title in a 390 × 844 recording. Android reported activity display times of 202 and 92 ms respectively. The 150 ms usable-workspace goal remains unmet here. These are individual samples with software rendering and screen recording. A physical ARM64 device was unavailable.

The signed ARM64 development APK passed JNI export, 16 KiB alignment and v2/v3 signature checks. Its SHA-256 is `73b2d52cca02b336ee7b3e46d2c5a8d6d3bcdf4d2bd20a5cf65db3442a43059c`.

## Renderer investigation, build 12

The client pins Rune `116a53a`. The server chooser loads the native library on a worker and asks Rune to prepare its shared GPU and default renderer. Rune shares that work with surface creation. The chooser passes no credentials or server address to this code.

We instrumented a disposable copy of build 11 (`8b7cfb1`) on the Android 15 x86_64 SwiftShader emulator in aeroplane mode. Times below are milliseconds from the start of the native client, after the chooser. The second connection used the same process.

| Milestone | First connection | Second connection |
| --- | ---: | ---: |
| Encrypted preview ready | 58 | 61 |
| GPU ready | 247 | 124 |
| Renderer setup start | 405 | 253 |
| Renderer setup end | 1840 | 256 |
| First present call returned | 1886 | 285 |

The present call queues a frame. Only the screen recording measures when the saved title is visible. The first recordings of build 12 during compilation took 3.57 s and 4.25 s from the visible button change. The instrumented build 11 first connection took 3.20 s. Host load varied between runs.

Under load the next first and second connections took 5.45 s and 3.88 s. After stopping browser tests and compilation, three warm returns took 0.85 s, 1.00 s and 2.04 s (median 1.00 s). Android reported 136, 185 and 342 ms to display the activity. The older 2.29 s warm run is a single comparison point. These recordings suggest a warm improvement, but do not isolate the effect of prewarming or predict ARM64 performance. The 150 ms target remains open.
