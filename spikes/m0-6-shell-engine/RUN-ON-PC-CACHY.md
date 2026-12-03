# Running the M0.6 shell on pc-cachy

The spike shell is a 2.4 MB tao + wry binary that opens one URL in WebKitGTK.
These steps point it at the devbox server over Tailscale and check what the
headless devbox could not: a real GPU, Wayland, a microphone, the notification
daemon and resize under a compositor. It changes nothing on the server.

## 1. Install the system libraries

```sh
sudo pacman -S --needed webkit2gtk-4.1 gst-plugins-base gst-plugins-good gst-plugins-bad gst-libav xdg-utils
```

`webkit2gtk-4.1` pulls in GTK3 and libsoup3. `gst-libav` (or `gst-plugin-openh264`)
decodes H.264 for figure videos; `gst-plugins-good` demuxes MP4.

## 2. Get the binary

Either copy the prebuilt one from devbox (built against Arch's WebKitGTK 2.52.6):

```sh
scp devbox:Dev/patterm-desktop/.worktrees/rust-rewrite/spikes/m0-6-shell-engine/bin/patterm-shell-spike ~/.local/bin/
```

or build it on pc-cachy (needs Rust; about a minute):

```sh
cd <checkout>/spikes/m0-6-shell-engine/shell && cargo build --release
cp target/release/patterm-shell-spike ~/.local/bin/
```

## 3. Run it

```sh
patterm-shell-spike https://<devbox tailnet hostname>/
```

- Default backend is whatever GTK picks (Wayland in a Wayland session).
  Force X11 with `GDK_BACKEND=x11 patterm-shell-spike …`.
- Cookies and storage live in `~/.local/share/patterm-shell-spike` (override with
  `PATTERM_SHELL_DATA=<dir>`). Delete that directory afterwards.
- Stderr logs bridge events: `[shell] permission request …`, `[shell] open external …`,
  `[shell] notification …`. Run it from a terminal and keep that visible.
- Right-click › Inspect Element opens the WebKit inspector (console for the snippets below).
- Knobs: `PATTERM_SHELL_HW=always|never|ondemand` (hardware acceleration policy),
  `PATTERM_SHELL_FEATURES=WebGPU` (try the WebGPU flag),
  `PATTERM_SHELL_LIST_FEATURES=1` (print all WebKit feature flags).
- If the window is blank, flickers or crashes on NVIDIA: retry with
  `WEBKIT_DISABLE_DMABUF_RENDERER=1`, then `WEBKIT_DISABLE_COMPOSITING_MODE=1`, and note
  which one was needed.

## 4. Checklist

Run each item on **Wayland** and again with **`GDK_BACKEND=x11`**. Compare with
the Electron app side by side where it says so. Note pass/fail and anything odd.

| # | Check | How | Expect |
|---|---|---|---|
| 1 | Sign-in and persistence | Sign in (or the tailnet owner check lets you in). Quit with the window's close button, start again. | Still signed in after restart. |
| 2 | GPU acceleration | Open a second instance with `patterm-shell-spike webkit://gpu` (or navigate there). | "Hardware Acceleration Information" shows your GPU/driver, not llvmpipe; DMABuf renderer with GPU buffers. |
| 3 | WebGL terminal | Open a terminal, run `ls -la --color /usr/lib`, `htop`, scroll fast. In the console: `document.querySelector('canvas').getContext('webgl')` | Non-null (WebGL backend). Smooth scrolling, crisp glyphs. Compare frame smoothness with Electron. |
| 4 | WebGPU | Console: `navigator.gpu`; then restart with `PATTERM_SHELL_FEATURES=WebGPU` and check again. | Expected `undefined` both times (Arch's WebKitGTK 2.52 has no WebGPU). Terminal must still render via WebGL. |
| 5 | Resize tearing | Drag the window corner quickly in circles for 10 s with a busy terminal (`yes \| head -c 10M`). Try maximise/unmaximise and tiling. | No white flashes, no stretched or torn frames, terminal reflows. Compare with Electron. |
| 6 | Fractional scaling | Set display scaling to 125 % or 150 % (Wayland). | Text and terminal glyphs crisp, not blurry; `devicePixelRatio` matches. |
| 7 | Diff review | Open an agent with a worktree that has changes › worktree › diff. | Shiki colours, word-level highlights, split and unified views. |
| 8 | Figure video | Any figure with an MP4 (or ask an agent for `html_render` with a local MP4). | Plays, loops, controls work. |
| 9 | Clipboard | Copy from the terminal (select, Ctrl+Shift+C), paste in another app. Copy in another app, paste in the terminal (Ctrl+Shift+V) and the composer (Ctrl+V). Middle-click paste. | All four directions work on Wayland and X11. |
| 10 | Microphone permission | Console: `s = await navigator.mediaDevices.getUserMedia({audio:true}); s.getAudioTracks()[0].label` | Stderr logs `permission request WebKitUserMediaPermissionRequest … -> allow`; the label names your real mic; no portal prompt needed (or note if one appears). |
| 11 | Assistant voice | Start a voice call with the assistant. | **Expected to fail**: `RTCPeerConnection` is missing in Arch's WebKitGTK. Record the error the UI shows. |
| 12 | Notifications | Console: `pattermShell.notify({title:'Test', body:'click me', url: location.origin + '/settings'})`. Click the notification. | A desktop notification appears; clicking it focuses the window and opens Settings. Also try `new Notification('web api')` after `Notification.requestPermission()`. |
| 13 | Single instance | With the shell open, minimise it, run `patterm-shell-spike` again in a terminal. | Second process prints "focused the running instance" and exits; the first window comes to the front (Wayland focus-stealing prevention may only flash the taskbar: note which). |
| 14 | Close keeps work running | Start a long command in a terminal, close the window, reopen. | The command is still running (the server owns it). |
| 15 | External links | Click a link in a transcript to an external site. | Opens in your default browser; the shell stays on Patterm. |
| 16 | Keyboard | Ctrl+W, Ctrl+T, Ctrl+L, Ctrl+R, F5, Alt+arrows in the terminal and composer; dead keys / compose (e.g. `é`), an IME if you use one. | Keys reach the app (no browser shortcuts eat them); composed characters arrive. |
| 17 | Drag and drop | Drag a file from the file manager into the composer. | Attaches like in Electron. |
| 18 | Idle cost | Leave a busy agent transcript open 5 min; check `top` for `WebKitWebProcess`. | CPU and RSS in the same range as Electron's renderer. |

Send back the table with results, the `webkit://gpu` text (its "Copy to clipboard"
button), and anything from stderr that looks like an error.
