# M0.6 Shell engine: findings

## 1. Verdict

**PARTIAL.** tao + wry on WebKitGTK runs the Vue client well enough to replace
Electron, with one real loss: stock WebKitGTK has no WebRTC, so assistant voice
breaks. CEF doesn't fix that cleanly, because stock CEF can't play H.264. Use
wry/WebKitGTK and move voice off browser WebRTC. Checks that need real
hardware (GPU, Wayland, mic) are listed in `RUN-ON-PC-CACHY.md`.

## 2. Question

> Open the Vue production build in tao + wry on Linux (Wayland and X11; wry uses
> WebKitGTK there) and check WebGL terminal rendering and resize,
> `@pierre/diffs` and shiki (WASM), `/figure-frame` with video, clipboard, and
> WebRTC microphone for assistant voice. If WebKitGTK fails, try CEF (Chromium)
> instead. (PLAN.md M0.6; bridge pieces from M1.)

## 3. What was built and how to rerun it

- `shell/`: the shell (`src/main.rs`, about 330 lines). It loads one URL and adds:
  - a `window.pattermShell` bridge (`openExternal`, `notify`, `setBadge`, the last only logged);
  - external links (main-frame navigations off-origin, `target=_blank`,
    `window.open`) opened with `xdg-open`;
  - desktop notifications through `notify-rust`, where a click focuses the
    window and navigates;
  - single instance over a Unix socket (a second launch focuses the first and
    passes its URL);
  - closing the window exits only the shell;
  - a permission handler that allows mic, camera, notifications and clipboard
    for the shell's own origin and denies everything else;
  - a persistent `WebContext` (cookies and storage in
    `~/.local/share/patterm-shell-spike`, or `PATTERM_SHELL_DATA`);
  - a dark window and webview background;
  - a WebKit feature-flag switch.

  Spike-only: `PATTERM_SHELL_CONTROL=<socket>` evaluates JS in the page, which
  made the checks scriptable.
- `bin/patterm-shell-spike`: the release binary (2.4 MB, stripped, thin LTO, `opt-level=s`).
- `sysroot/`: this box has no WebKitGTK or GTK3, and there is no sudo.
  `fetch.sh` downloads the 80 pinned Arch packages (`urls.txt`, about 85 MB)
  into `sysroot/root` (360 MB). `enter.sh` overlays them on `/usr` with an
  unprivileged bubblewrap overlay. Build and run with
  `sysroot/enter.sh mbx build --release` and `./run-shell.sh <url>`.
- `tools/`:
  - `ctl.py` evaluates JS through the control socket;
  - `shot.sh` screenshots the Xvfb display with ffmpeg;
  - `wm_delete.py` sends WM_DELETE_WINDOW, what a close button does;
  - `notifyd/` is a fake `org.freedesktop.Notifications` that "clicks" each
    notification after 1 s;
  - `fakebin/xdg-open` logs instead of opening a browser;
  - `cdp-eval.mjs` runs the same probes in CEF over CDP.
- `cef-shell/`: the cef-rs `cefsimple` port (tauri-apps/cef-rs, Apache-2.0 OR
  MIT; files in `src/shared` are copied from its example). Build with
  `CEF_PATH=$PWD/../cef-dist mbx build --release`. That downloads the CEF
  158.0.6 minimal distribution (325 MB archive, 1.6 GB extracted). Run it with
  `--url=… --remote-debugging-port=47161`.
- `shots/`: screenshots referenced below.

Rerun on devbox:

1. `sysroot/fetch.sh`, then build the shell.
2. Start your own `Xvfb :471 +extension GLX`, and `dbus-launch` for
   notifications (write its env to `/tmp/m06-dbus.env`).
3. Start a throwaway server from a built checkout:
   `PATTERM_DATA_DIR=/tmp/m06d PATTERM_PORT=47160 PATTERM_PUBLIC_ORIGIN=http://127.0.0.1:47160 node dist/server/server/main.js`,
   with every `PATTERM_*` and `CLAUDE*` variable unset.
4. `./run-shell.sh http://127.0.0.1:47160/`.

Stop everything by its recorded PID.

## 4. Evidence

Environment: devbox, Xvfb `:471` with software GL (Mesa llvmpipe, no DRI3), no
window manager or compositor. The server was the TS build from the main checkout
(`dist/` from 2 Dec, one commit behind HEAD `0f3b9491`; the only difference is
a sidebar change). WebKitGTK 2.52.6, GTK 3.24.52, GStreamer 1.28.6, wry 0.58.2,
tao 0.38.0. Electron baseline: Electron 42.3.3, with headless Chromium 152
standing in for its renderer where a live comparison was needed.

### WebKitGTK (wry)

All of these were measured unless marked inferred.

| Check | Result | Electron today |
|---|---|---|
| Vue client boots, first-run panel, sign-in page, sign-in | ✅ `01-first-load`, `21-sign-in` | same |
| Sign-in survives a shell restart | ❌ with wry's default context (cookie lost; localStorage kept). ✅ after passing `WebContext::new(Some(dir))`, which turns on WebKit's persistent cookie storage. | ✅ |
| WebGL | ✅ WebGL1 + WebGL2, max texture 16384 (llvmpipe). Renderer string masked as "Apple GPU" by WebKit. | ✅ |
| WebGPU | ❌ `navigator.gpu` undefined, even with the `WebGPU` feature flag on and the GPU process forced. The 2.52 GTK build doesn't enable it. | ✅ (Chromium) |
| Terminal renderer | ✅ WebGL backend (`getContext('webgpu')` null, `webgl` live), 256-colour table, bold, italic, underline, input through the hidden textarea: `04-terminal-colours`. Missing 256-colour backgrounds and CJK/emoji tofu look identical in Chromium (`04b`), so they come from Patterm and this box's fonts, not the engine. | same |
| Terminal resize | ✅ canvas follows the window (900×600 → 786×534 px canvas; 1560×960 → 960×894), grid reflows, no blank frames during 40 rapid resizes (`06-resize-sheet`). One glitch: newly exposed edges flashed **white** for a frame. Fixed by `with_background_color` on the window and webview (`24-resize-sheet-darkbg`). Tearing under a real compositor not tested. | n/a |
| `@pierre/diffs` + shiki | ✅ split diff with syntax colours and word-level highlights (`12-diff`). Shiki ran its Oniguruma WASM engine in a worker (`wasm-*.js` chunk loaded). | same |
| `/figure-frame` with MP4 (H.264 High, 640×360) | ✅ plays, autoplays muted, loops; timecode advanced 1.70 s → 3.43 s between grabs (`14-figure-video`, `14d-timecodes`). `canPlayType` H.264 / VP9 / AV1 all "probably"; MSE H.264 true. Decoder: `avdec_h264` from gst-libav (openh264 also present). | ✅ (Electron's ffmpeg has H.264) |
| Clipboard: page → system | ✅ `navigator.clipboard.writeText` without a gesture (with `javascript-can-access-clipboard`); terminal select + Ctrl+Shift+C reached the X CLIPBOARD. | ✅ |
| Clipboard: system → page | ✅ Ctrl+V into the composer; ✅ terminal paste shortcut (its `readText` runs inside keydown). ⚠️ `navigator.clipboard.readText()` **without** a user gesture returns `""`, no error. | ✅ via IPC |
| getUserMedia + permission handler | ✅ with WebKit's mock devices: `WebKitUserMediaPermissionRequest` reached the shell's handler and was allowed; the track was live; an AudioContext analyser read RMS 0.07. ⚠️ With no capture device, `getUserMedia` fails with `OverconstrainedError` before any permission request. No real mic here. | ✅ |
| WebRTC (`RTCPeerConnection`) | ❌ **undefined.** Arch builds WebKitGTK with upstream defaults, and upstream makes `ENABLE_WEB_RTC` a PRIVATE option tied to `ENABLE_EXPERIMENTAL_FEATURES` (`OptionsGTK.cmake:143` on the 2.52 branch). The library doesn't link `libgstwebrtc`. GStreamer's `webrtcbin` is installed, so only the WebKit build flag is missing. Assistant voice (`assistantVoice.ts:39`, `new RTCPeerConnection()`) cannot work. | ✅ |
| Web Push | ❌ `PushManager` undefined (`PushAPI=false`). Not needed in a shell: native notifications replace it. | n/a |
| Native notification (bridge) | ✅ `notify-rust` → D-Bus Notify with a `default` action; the simulated click navigated to `/settings`. | ✅ |
| Web Notification API | ✅ permission request reached the handler; `new Notification()` went to D-Bus; `onclick` fired. | ✅ |
| External links | ✅ `target=_blank`, `window.open`, a main-frame off-origin navigation and `pattermShell.openExternal` all went to `xdg-open`; the page stayed put. | ✅ |
| Single instance | ✅ the second launch handed its URL to the first and exited 0. | ✅ |
| Close window | ✅ WM_DELETE → shell exits, instance socket removed, server `/health` still ready. | Electron asks to quit and stops everything |
| Footprint | Binary 2.4 MB; system WebKitGTK + JSC libraries 126 MB (shared, from the distro). RSS on an idle project page: shell 143 MB + WebProcess 286 MB + NetworkProcess 60 MB ≈ 490 MB (llvmpipe inflates it). | Electron dist 309 MB (binary 217 MB) |
| Build | Fast once system packages exist; 4–8 s incremental. 293 crates across all targets. | n/a |

### CEF (cef-rs 158.0.0, Chromium 158.0.8127.89, stock Spotify-CDN minimal build)

| Check | Result |
|---|---|
| Vue client boots | ✅ (default Chrome runtime style shows a tab strip and omnibox; a real shell would use Alloy style or Views without the toolbar) |
| WebRTC | ✅ `RTCPeerConnection` present, offer created |
| getUserMedia | ✅ (fake device) |
| WebGPU | ✅ adapter (SwiftShader) |
| WebGL | ❌ under Xvfb (Chromium disables software GL without `--enable-unsafe-swiftshader`); inferred ✅ on a real GPU |
| **H.264 / AAC** | ❌ `canPlayType` returns `""` for `avc1` and `mp4a`, MSE false; the figure video is a blank 0:00 player (`20-cef-figure`). Stock CEF binaries have no proprietary codecs. Getting them means building Chromium/CEF from source with `proprietary_codecs=true ffmpeg_branding=Chrome`: hours of build time on a large machine, plus H.264/AAC patent-licensing questions. |
| Size | `libcef.so` 1.4 GB as shipped, 285 MB stripped; distribution 1.6 GB extracted, roughly 350 MB+ per install once stripped (inferred) |
| Build complexity | cef-rs downloads the distribution in `build.rs`; it worked first time (2 min 48 s). Every release must ship and update its own Chromium. |
| Licence | BSD-3-Clause (CEF) plus Chromium's third-party set (`CREDITS.html` is 5.3 MB); cef-rs Apache-2.0 OR MIT. |

So CEF swaps one failure for another: WebRTC works, H.264 figure videos don't.
It also costs about 100× the install size and a Chromium update treadmill.

## 5. Surprises and gaps

- **This box had no WebKitGTK or GTK3.** Without sudo, an unprivileged
  bubblewrap overlay of extracted Arch packages worked cleanly, including
  WebKit's own nested bwrap sandbox. Arch packages to install on any machine
  that runs the shell: `webkit2gtk-4.1 gst-plugins-base gst-plugins-good gst-plugins-bad gst-libav`.
- **wry loses cookies by default** (no data directory means in-memory cookies).
  Harry would have had to sign in on every launch. M1 must pass a
  `WebContext` with a data directory.
- **WebRTC is off in every distro build** that follows upstream defaults, not
  just Arch. The plan's assumption that WebKitGTK would cover "WebRTC
  microphone for assistant voice" is wrong.
- **WebGPU is off too**, so the terminal always takes its WebGL path in the
  shell. That fallback already exists and works, but WebGPU-first gains nothing
  in the shell.
- **Async clipboard read without a gesture returns `""`.** Today's call sites
  all run in keydown/paste handlers and work. Any future "read clipboard on
  mount" feature would silently break.
- **The browser-mode client is what loads in the shell**
  (`window.patterm.runtime === 'browser'`). It registers the service worker; Push
  is unavailable, so the client must route notifications to
  `window.pattermShell.notify` itself (M1 client work).
- **`GetUserMediaRequiresFocus=true`** in WebKit: a mic request from an
  unfocused window may stall. Untested here (no WM).
- **The navigation handler sees subframe navigations too** (wry's
  `decide-policy`). Same-origin iframes (`/figure-frame`) are fine. A future
  cross-origin iframe would be bounced to the system browser. The M1 handler
  should check whether the navigation is in the main frame.
- **Badge:** Linux has no universal unread badge. The Unity `LauncherEntry`
  D-Bus API works in KDE and some docks; GNOME needs an extension. Left as a log
  line.
- Resize under Xvfb exposed a white edge flash; the dark background fixed it.
  Real tearing with a compositor and fractional scaling remain unknown.

## 6. Recommended plan changes

1. **Decision table:** "Desktop before Rune: tao + wry on the system WebKitGTK
   (`webkit2gtk-4.1`). CEF rejected: stock builds lack H.264/AAC (figure
   videos), and it adds about 300 MB+ and a Chromium update cycle per release."
2. **M1 `patterm-shell`:** add these requirements:
   - a persistent `WebContext` data directory (cookies);
   - a window and webview background matching the theme;
   - a permission handler scoped to the server origin (media, notifications,
     clipboard);
   - a main-frame-only external-link policy;
   - single instance over a Unix socket in `$XDG_RUNTIME_DIR`;
   - `notify-rust` with click-to-navigate;
   - a `window.pattermShell` bridge object;
   - the client detecting `pattermShell` to send notifications natively
     instead of Web Push.

   Document the runtime packages
   (`webkit2gtk-4.1 gst-plugins-good gst-plugins-bad gst-libav`) in the
   install docs and the systemd/desktop packaging.
3. **New item: assistant voice without browser WebRTC.** Pick one before
   cutover:
   - (a) Voice over WebSocket: `getUserMedia` + AudioWorklet PCM to the
     server, with the server bridging to the realtime API. Both pieces work in
     WebKitGTK (measured). This needs codex app-server or the realtime
     endpoint to accept a WebSocket transport (unknown).
   - (b) Native voice in the shell: Rust `webrtc` crate plus `cpal`, exposed
     through the bridge.
   - (c) Accept that desktop voice needs the phone or browser until then.

   Recommendation: (a), since it also frees the server from browser-specific
   WebRTC. M0.7 (Codex) can check the transport question.
4. **Terminal renderer note:** in the shell, WebGL is the production path, so
   M2's renderer checks must cover WebGL resize and atlas behaviour, not just
   WebGPU.
5. **M1 licence audit:** WebKitGTK/GTK/GStreamer are LGPL-2.1 (dynamic, as
   approved), gst-libav brings FFmpeg (LGPL), and wry's HTML parser pulls in
   MPL-2.0 crates (`cssparser`, `selectors`, `dtoa-short`, `option-ext`).
   All need notices.

## 7. Licences

Shell crates:
- wry 0.58.2: Apache-2.0 OR MIT
- tao 0.38.0: Apache-2.0
- webkit2gtk-rs 3.x and gtk-rs 0.19: MIT
- notify-rust 4.19 (zbus 6): MIT OR Apache-2.0
- open 5.4: MIT
- serde_json: MIT OR Apache-2.0

Transitive (293 entries across all targets): MIT and/or Apache-2.0,
Unicode-3.0, Zlib, BSD-3-Clause options, and 5 MPL-2.0 crates (`cssparser`,
`cssparser-macros`, `dtoa-short`, `option-ext`, `selectors`). `r-efi` is
"MIT OR Apache-2.0 OR LGPL-2.1-or-later", so we use it under MIT. No GPL or AGPL.

System, dynamically linked:
- WebKitGTK: LGPL-2.1 and BSD
- GTK3 and libsoup3: LGPL-2.1
- GStreamer and plugins: LGPL-2.1
- gst-libav: LGPL (FFmpeg)
- openh264: BSD-2

CEF path: CEF BSD-3-Clause plus Chromium's set; cef-rs and download-cef are
Apache-2.0 OR MIT.

Spike tool: `fake-notifyd` uses zbus 5 (MIT).

## 8. Unknowns left and how to close them

| Unknown | How to close |
|---|---|
| Real GPU WebGL performance, resize tearing, fractional scaling, Wayland vs X11, NVIDIA DMABuf quirks | Harry runs `RUN-ON-PC-CACHY.md` items 2–6. |
| Real microphone through the permission handler (and whether an xdg portal prompt appears on Wayland) | Checklist item 10. |
| Notification daemon behaviour (KDE/GNOME actions, focus on click under Wayland focus-stealing prevention) | Checklist items 12–13. |
| IME, dead keys, browser-ish shortcuts, drag-and-drop on Wayland | Checklist items 16–17. |
| Whether the realtime voice path can run over WebSocket (option 3a) | Fold into M0.7: probe codex app-server realtime for a WebSocket audio transport. |
| A WebKitGTK built with `ENABLE_EXPERIMENTAL_FEATURES` (WebRTC via GstWebRTC) as a fallback | Not recommended (custom WebKit package and a 1–2 h compile per update). Only if 3a and 3b both fail. |
| Idle CPU/RSS vs Electron on real hardware | Checklist item 18. |
