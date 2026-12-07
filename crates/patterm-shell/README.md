# patterm-shell

The Linux desktop shell: one window onto a Patterm server, on tao and wry with
the system WebKitGTK. The server owns every agent, process and timer, so
closing the window stops nothing. Quit, which does stop everything, stays in
the command palette.

## Running it

Install the system libraries (Arch package names):

```sh
pacman -S --needed webkit2gtk-4.1 gst-plugins-base gst-plugins-good gst-plugins-bad gst-libav
```

`gst-libav` decodes H.264 figure videos. Then run `patterm-shell`.

- **Server:** `$XDG_CONFIG_HOME/patterm-shell/config.json`, such as
  `{"server_url": "https://patterm.example.com/"}`. Without it the shell opens
  the local server, `http://127.0.0.1:8787/`.
- **Data:** WebKit's cookies and storage live in
  `$XDG_DATA_HOME/patterm-shell` (mode 0700).
- **Sign-in** works as in a browser. The shell runs as the server's user, so
  the loopback uid check lets it connect. With no password set it goes
  straight in; with one, sign in once and the cookie (365 days) survives
  restarts.
- **Single instance:** a second launch focuses the first window and exits.

## Bridge

`window.pattermShell`, in the top frame only: `notify`, `setBadge`,
`readClipboard`, `writeClipboard` and `onNavigate`. The client uses it when present and
behaves as a browser otherwise. Messages carry a per-launch token, because
WebKit offers the message handler to figure frames too.

No frame may navigate away from the server. Web links open in the system
browser as new-window requests (`target="_blank"`, `window.open`), which is
how the client renders them.

## Packaging

The GApplication ID is `com.patterm.Patterm`. Install the desktop file as
`com.patterm.Patterm.desktop`: notification icons, the launcher badge and the
Wayland window icon find it by that name. The badge uses the Unity
LauncherEntry signal, which KDE and several docks show and GNOME shows only
with an extension; the window title carries the unread count everywhere.
