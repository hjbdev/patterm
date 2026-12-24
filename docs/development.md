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

## macOS

Install or update the latest release without administrator access:

```sh
curl -fsSL https://github.com/hjbdev/patterm/releases/latest/download/install-macos.sh | bash
```

Quit Patterm and rerun the same command to update. The installer checks the
archive checksum and app signature, installs in `~/Applications`, and keeps
`Patterm.previous.app`. If Patterm is already in `/Applications`, it updates
that copy instead; that directory must be writable. Set
`PATTERM_MAC_APPLICATIONS_DIR` to choose another directory. It refuses updates
while the installed app runs, accidental downgrades, and concurrent installs.
A failed app switch restores the old app; app data stays separate. Use
`--version` to select a release, and `--allow-downgrade` only with a matching
pre-migration database backup. Gatekeeper approval may still be required.

You can also download `patterm-<version>-macos-arm64.zip` for Apple Silicon or
`patterm-<version>-macos-x64.zip` for Intel from the
[release assets](https://github.com/hjbdev/patterm/releases). Each zip has a
matching `.sha256` file. Unzip it, move `Patterm.app` to Applications, and open it.
Install and sign into your agent CLIs separately.

These experimental builds are ad-hoc signed, not signed with an Apple Developer
ID or notarized. macOS may block opening a downloaded app; after attempting to
open it, use **System Settings → Privacy & Security → Open Anyway** if you trust
the build. Hands-on testing with agent CLIs is still needed before treating
these builds as supported. The Linux service installer does not apply to macOS.

CI uploads both architectures as `macos-arm64` and `macos-x64` artifacts on pull
requests and pushes to main. Tagged releases attach the same app zip format.
To package locally on a Mac of the target architecture:

```sh
pnpm install --frozen-lockfile
pnpm run build:main
pnpm run build:renderer
pnpm run build:mcp
pnpm run build:sidecar:release
node scripts/release/package-macos.mjs --version 0.1.0 --sidecar target/release/patterm-terminal-core --out out/release
MAC_PACKAGE_DIRECTORY=out/release node --test tests/macPackageSmoke.mjs
```

## Windows

Windows desktop builds are experimental, including those attached to stable
releases. Automated checks pass, but hands-on testing with agent CLIs is still
needed before treating these builds as supported.

Install the latest Windows x64 release from PowerShell (no administrator access needed):

```powershell
irm https://github.com/hjbdev/patterm/releases/latest/download/install.ps1 | iex
patterm
```

The installer checks the zip’s SHA-256 and installs under `%LOCALAPPDATA%\Patterm`,
with a Patterm entry in your Start menu and a `patterm` command on your user PATH.
Run the installer again to select the latest release; the Start menu shortcut
follows the selected version. The installer refuses updates while the installed
app runs; quit Patterm and rerun the same command. It blocks concurrent installs
and accidental downgrades, and switches the launcher only after setup succeeds.
If an update fails, the previous launcher remains usable; rerun to retry.
App data and native CLI transcripts stay separate from the installed versions.
For a specific release, download `install.ps1` and run it with `-Version 0.1.1`.
Use `-AllowDowngrade` only with a matching pre-migration database backup.

The desktop app runs natively on Windows 10 (1809 or later) and 11. To run from
source instead, install Node 24 or later, pnpm 11, Rust with the MSVC toolchain,
and Git for Windows, then run from PowerShell:

```powershell
pnpm install
pnpm run dev
```

Agents use Integrated hosts on Windows. Terminals and commands use PowerShell
7 when it is installed, otherwise Windows PowerShell. Agent CLIs installed by
npm or pnpm as `.cmd` shims are started through their Node scripts. Data lives
in `%LOCALAPPDATA%\patterm-desktop` (`patterm-desktop-dev` for development
builds).

Terminals run in detached hosts, so they keep running when the app restarts.
**Quit Patterm** stops every host. If the app crashes, its hosts keep their
agents until the next start reconnects to them or a quit stops them.
Integrated Codex agents talk to `codex app-server` over stdio on Windows.

Some tests create symbolic links and skip those checks unless Windows allows
it (Developer Mode or an elevated shell).

Releases attach `patterm-<version>-windows-x64.zip`, and each CI run
uploads the same build as an artifact. Unzip it anywhere and run `Patterm.cmd`.
Build one locally after `pnpm run build:main`, `build:renderer`, `build:mcp`,
and `build:sidecar:release`:

```powershell
node scripts/release/package-windows.mjs --version 0.1.0-local.1 --sidecar target/release/patterm-terminal-core.exe --out release
```

## macOS and Windows: the Rust server

The Rust releases attach `patterm-<version>-macos-arm64.zip`, `-macos-x64.zip`
and `-windows-x64.zip`, with the installers `install-rust-macos.sh` and
`install-rust.ps1`. The server behaves as on Linux; only how the system is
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
Downloads. Neither installer takes over the data of the earlier Electron app,
which keeps working beside it. To uninstall on macOS, choose **Quit** in
Patterm, then:

```sh
~/.local/share/patterm/current/target/release/patterm-service stop
rm ~/Library/LaunchAgents/cloud.bayliss.patterm.*.plist ~/.local/bin/patterm
rm -r ~/.local/share/patterm ~/Applications/Patterm.app
```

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
