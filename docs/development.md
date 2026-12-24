# Development

Use Node >=24 <27, pnpm v11, Rust/Cargo, Git, and the agent CLIs you want to run.
Source builds require Node >=24.11 <27 for the pinned Vite+ renderer toolchain.
The packaged server retains its Node >=24 <27 runtime requirement.
Building from source on Linux also requires glibc >=2.35 for the native
TypeScript checker; Alpine/musl is unsupported. This applies to development
commands and `./install.sh` from source. Packaged releases omit the compiler
and do not acquire this requirement.
The server uses Node's built-in `node:sqlite`; it does not need Electron or a
graphical session at runtime.

```sh
pnpm install
pnpm run typecheck
pnpm run check
pnpm run build:server
node --test tests/serviceInstallerSmoke.mjs
```

For the Rust server, build the web client it gives browsers with
`bash ui/scripts/build-web.sh`, which needs `wasm-bindgen` at the version in
`ui/Cargo.lock` and the `wasm32-unknown-unknown` target. A server run from a
checkout finds it in `ui/target/web`. `./install.sh` builds its own copy.

`build:server` compiles the Node application, renderer, MCP shim, and release
Rust sidecar. `start:server` runs the built server. For desktop development,
use `pnpm run dev`; `pnpm run build` builds desktop artefacts.
Install the desktop app and background server from source with `./install.sh`. Launch the GUI
with `patterm`, or start the systemd user service without a window:

```sh
patterm --headless
```

`install.sh` and `update.sh` install the release build of the terminal sidecar.
Pass `--debug` to give the desktop app the debug build instead; the service
always runs the release build.

To open Patterm from your other devices, choose **Tailscale** in Settings ›
Remote access. Tailscale must already be installed and connected. Restrict the
machine's TCP port 443 to your identity in tailnet policy first. If Tailscale
requires administrator permission, grant your account operator access once with
`sudo tailscale set --operator="$USER"`. Run Patterm without sudo. See
[running from source](running-from-source.md) for what each choice does.
Patterm manages the route only for the default service data directory. With a
custom `PATTERM_DATA_DIR`, don't apply a Remote access choice, because it
replaces `PATTERM_PUBLIC_ORIGIN`. Set that origin and Tailscale Serve up
yourself, as that page describes.

The installer prepares `patterm.service`, and `patterm --headless` starts it. Later
launches start the same service; they do not restart it or interrupt its agents.
Use `systemctl --user stop patterm.service` to stop it. Starting the service does
not enable startup at login or persistence after logout; see [running from source](running-from-source.md).
Desktop and server keep separate data directories.

The installer replaces the `patterm-desktop` launcher with `patterm`. It retains
the existing desktop application and data paths so projects and history remain
available. Remove any unrelated `/usr/local/bin/patterm` installation before using
the new command. Stop the background service before reinstalling.

## macOS and Windows

Releases carry the Rust server and the Rune app for macOS (Apple silicon and
Intel) and Windows 10 (1809 or later) and 11 on x64. They are experimental:
automated checks pass, but hands-on testing with agent CLIs is still needed.
No administrator access is needed. On macOS:

```sh
curl -fsSL https://github.com/hjbdev/patterm/releases/latest/download/install-macos.sh | bash
```

On Windows, from PowerShell:

```powershell
irm https://github.com/hjbdev/patterm/releases/latest/download/install.ps1 | iex
```

Until 0.9.0 is out, `latest` is 0.8.0, with the Electron app. For a beta, use the
commands in its [release notes](https://github.com/hjbdev/patterm/releases), which name the version.

The installer starts Patterm's service, which also starts when you sign in, and
adds Patterm to `~/Applications` or the Start menu and a `patterm` command. The
service listens on port 8787, or `PATTERM_PORT` if you set it for the first
install; the installer stops if another program has the port. For another port it
also writes the app's server to `~/.config/patterm-shell/config.json`, unless that
file exists. If you change the port later, change it there too. Install and sign in
to your agent CLIs separately.

Update from Settings › About, or by hand:

```sh
curl -fsSL https://github.com/hjbdev/patterm/releases/latest/download/install-macos.sh | bash -s -- --update
```

```powershell
& ([scriptblock]::Create((irm https://github.com/hjbdev/patterm/releases/latest/download/install.ps1))) -Update
```

Add `--version 1.2.0` or `-Version 1.2.0` to choose a release. The installers
refuse to go back to an older one.

Releases aren't signed with an Apple Developer ID, notarised, or signed for
Windows. Neither command marks its download as coming from the internet, so
Gatekeeper and SmartScreen don't ask. They may if you download files in a
browser. The zips need the installer: unpacking one doesn't install it.

### Coming from the Electron app

Releases up to 0.8 and the 0.9.0 prereleases to beta.15 had an Electron app on
macOS and Windows. It doesn't update to this version: it says the release has no
package for it. Quit it, then run the command above, which refuses to install
while it runs. Its projects and conversations aren't carried over. Its data stays
untouched in `~/Library/Application Support/patterm-desktop` or
`%LOCALAPPDATA%\patterm-desktop`, and so does the app:

- On macOS, `~/Applications/Patterm.app` becomes `Patterm (earlier version).app`
  there. A copy in `/Applications` stays where it is.
- On Windows it stays in `%LOCALAPPDATA%\Patterm\versions`; run `Patterm.cmd` in
  its version's directory to open it. The Start menu entry and the `patterm`
  command open the new version. Electron points that entry back at the old app
  when it first shows a notification.

### The Electron app from source

It is deprecated and no longer released. To run it on Windows, install Node 24 or
later, pnpm 11, Rust with the MSVC toolchain, and Git for Windows, then run from
PowerShell:

```powershell
pnpm install
pnpm run dev
```

Terminals and commands use PowerShell 7 when it is installed, otherwise Windows
PowerShell. Development data lives in `%LOCALAPPDATA%\patterm-desktop-dev`. Some
tests create symbolic links and skip those checks unless Windows allows it
(Developer Mode or an elevated shell).

## macOS and Windows: the Rust server

Releases attach `patterm-<version>-macos-arm64.zip`, `-macos-x64.zip` and
`-windows-x64.zip`, with the installers `install-macos.sh` and `install.ps1`,
which are `install-rust-macos.sh` and `install-rust.ps1` in `scripts/release`.
The signed manifest names the zips under `macos-rust-<arch>` and
`windows-rust-<arch>`, which the Electron app doesn't read. The server behaves as on Linux; only how the system is
asked differs:

| Linux | macOS | Windows |
| --- | --- | --- |
| systemd user service | `patterm-service`, a launchd agent started at sign-in | `patterm-service.exe`, started at sign-in from the user's `Run` key |
| Host units (`systemd-run`) | launchd jobs of their own | Named job objects, outside the service's own job |
| A unit's control group | The job's coalition | The job object |
| SIGTERM | SIGTERM | The service closes the server's stdin; a unit's stop event |
| Unix sockets, mode 0600 | The same | Named pipes only this user can open |
| File modes 0600 and 0700 | The same | Access lists naming this user, SYSTEM and Administrators |
| `~/.local/share/patterm-server` | The same: a socket's path has to stay under 104 bytes | `%LOCALAPPDATA%\patterm-server` |
| Shell's environment | Login shell's environment | The user's variables in the registry |
| `/proc` | `libproc` and `sysctl` | The Win32 equivalents |
| The journal | `logs/server.log` in the data directory, `host.log` beside each host | The same |

`crates/patterm-platform` holds these. Code elsewhere calls it and does not
branch on the platform. The exceptions are a module with one implementation per
platform (`hosts/units.rs`, `updates/installer.rs`, `patterm-service`) and facts
about an agent CLI, which stay beside that CLI's code.

On macOS the service needs someone signed in to the desktop, since agent CLIs
keep their logins in that session's keychain. If a host is killed outright, what
had detached from its terminals keeps running: launchd doesn't reliably say
which processes a dead job left. The releases are ad-hoc signed, so macOS may
ask again after an update before agents can read Desktop, Documents or
Downloads. To uninstall on macOS, choose **Quit** in Patterm, then:

```sh
~/.local/share/patterm/current/target/release/patterm-service stop
rm ~/Library/LaunchAgents/cloud.bayliss.patterm.*.plist ~/.local/bin/patterm
rm -r ~/.local/share/patterm ~/Applications/Patterm.app
```

To build and test every package a tag would publish, without publishing anything,
run the **Release rehearsal** workflow (`release-rust.yml`) on your branch.

Check either build from Linux with zig as the C compiler
(`pip install ziglang cargo-zigbuild`):

```sh
rustup target add aarch64-apple-darwin x86_64-pc-windows-gnu
cargo-zigbuild clippy --workspace --target aarch64-apple-darwin
cargo-zigbuild clippy --workspace --target x86_64-pc-windows-gnu
```

## Bot guidance

`AgentContextService` supplies a shared delegation default to every bot,
including the built-in assistant: delegate substantial implementation,
investigation, and review to Patterm task agents; handle simple questions, quick
lookups, trivial actions, and coordination directly. Bots reuse the agent already
doing a job for follow-ups and stay responsible for communicating results.
Delegation stays within the bot's project purview and available tools. Explicit
user instructions and per-bot guidance can specify a different approach.

This belongs in runtime context rather than copied defaults in Settings › Bots:
existing and newly created bots receive the same guidance without changing their
saved `instructions` in `bots.v1`. Those notes still appear under “About you,
from the user”. The existing OpenCode context size limit still applies; long
project lists and notes may be trimmed in the delivered context, without changing
the saved settings.

`BotService.context` builds the context and `HarnessLauncher` passes it through
the same Integrated launch/resume path for all supported bot harnesses: Codex
developer instructions, Claude's appended system prompt, and OpenCode's Patterm
session instruction entry. No harness configuration is changed.

After updating Patterm, restart each running bot, including the assistant, to
pick up changed runtime guidance. Resume its existing conversation when restarting;
a fresh conversation is not required. A browser refresh or reconnect to an
already running native host does not replace its launch context. Newly started
bots receive the guidance immediately.

## Native subagents

The [native subagent guide](native-subagents/README.md) covers sidebar ownership,
paired transcript references and the controls each harness supports.

## OpenCode

Install `opencode` on the service account's `PATH`. Integrated conversations
use OpenCode's shared background server and native session API. Patterm registers
a runtime-only MCP bridge for the session's directory; calls from unregistered
native sessions are rejected. It does not edit global OpenCode configuration.

Stop and Close interrupt the attached session without stopping the shared server
or unrelated sessions. Imported history remains readable; resuming requires the
session to exist in OpenCode's server. Run `pnpm run test:opencode` for bridge
regressions, or set `PATTERM_TEST_OPENCODE` to the absolute binary path for
temporary-only shared-server acceptance tests without model calls.


## Linux launch troubleshooting

Patterm uses Electron's automatic Linux windowing behavior by default. On some Electron/Chromium GPU stacks, native Wayland can create a window but grey-screen before the renderer paints. The default launch path is the supported mode on Electron 42:

```sh
pnpm run dev
patterm
```

Forced native Wayland is available as an experimental opt-in for testing virtual-keyboard tools such as Sotto or `wtype`:

```sh
PATTERM_ENABLE_WAYLAND=1 pnpm run dev
PATTERM_ENABLE_WAYLAND=1 patterm
```

If native Wayland grey-screens, `PATTERM_DISABLE_GPU=1` can help diagnose the compositor path but is not expected to fix every Ozone failure:

```sh
PATTERM_ENABLE_WAYLAND=1 PATTERM_DISABLE_GPU=1 pnpm run dev
```

The selected launch mode is written to `debug.log` as `startup` / `launch.windowing`.


## Bot notification replies

`AgentContextService` supplies the same notification rule to every bot, including
the assistant, independently of digest subscriptions. Process notifications,
reports, messages and timer callbacks and perform any required internal work;
only send user-facing text when there is a useful update or user action. Important
failures, user decisions and substantive progress or results still warrant a
reply. Silence must never be implemented by muting, dropping or suppressing
operational notifications.

`BotService.context` builds this application guidance on launch and resume for
existing and new bots. Codex receives developer instructions on thread start or
resume, Claude receives an appended system prompt, and OpenCode receives the
`patterm` session instruction entry. No saved bot settings need
changing. After updating the application, restart already-running bots (including
the assistant) with **resume** to load it; a fresh conversation is unnecessary.
This change does not restart bots or the live service automatically.

This is model guidance, not a guarantee that a model will remain silent. Local
agents can call `stay_quiet` to suppress their own turn-finished notification;
it does not suppress permission prompts or other agents’ notifications. The
three adapters tested below settle turns from native lifecycle events rather than requiring a text reply
(Codex `turn/completed`, Claude `result`, OpenCode execution success/idle). A
model may still emit an acknowledgement despite the instruction. Active voice
calls use separate voice-intermediary instructions and spoken message summaries;
this native text-guidance change does not establish quiet voice behaviour.

On 4 November 2026, isolated no-tool probes using the shared rule and a synthetic
routine notice produced no visible acknowledgement on all three native CLIs:

- Codex CLI 0.166.0 completed with an empty `agent_message` and `turn.completed`.
- Claude Code 2.1.312 (`claude-opus-5-5`) completed successfully with a single
  zero-width space (U+200B). This was not a byte-empty reply; a UI may still show
  a blank message row. Patterm does not strip this content.
- OpenCode 2.2.5 (`openai/gpt-6.1-terra`) emitted a `step_finish` with reason
  `stop` and no text parts. Its default provider had returned a regional access
  error, so that provider's compliance remains unverified.

A separate synthetic important-failure notice requiring a user decision produced
an explicit failure summary and decision question on all three. These samples
establish capability for the tested models, not guaranteed compliance on every
turn or model. Existing adapter smoke suites check native lifecycle handling
without model calls. The probes did not restart Patterm or change its live data.
