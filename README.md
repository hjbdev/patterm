# Patterm

A workbench for the coding agents you already use.

Run Claude Code, Codex, OpenCode and Antigravity CLI (`agy`) as Integrated
conversations, signed in with your own accounts. Each project’s agents,
worktrees, diffs and history stay in one window. The native CLIs do the work.

![An Integrated Claude Code conversation in Patterm, with a chart the agent drew inline and its helper agents nested under it in the sidebar](docs/images/patterm-workspace.png)

*A demo project with synthetic data, shown in an earlier layout.*

**[Documentation](https://patterm.com/docs)** ·
**[Installation](https://patterm.com/docs/installation)** ·
**[Changelog](CHANGELOG.md)**

## What you can do

- **Work in conversations.** See native permission requests, plans and diffs,
  and inline charts, tables and diagrams. Run shells and commands in the
  Terminals drawer (Ctrl+`), or the Terminals sheet on a phone.
- **Let agents start helpers.** Agents start helpers, message them and wait for
  their reports. Each one nests under the agent that started it. See supported
  native workflow runs and swarms alongside the conversation.
- **Know when you're needed.** Permission prompts, questions and finished work
  land in one list, and notifications can follow you to your phone.
- **Review before anything lands.** Give a helper its own worktree, then read its
  changes file by file. Patterm never commits for you.
- **Keep plans outside the chat.** Todos with blockers and owners, and Markdown
  scratchpads that agents read and write too.
- **Find old conversations.** Browse and search Claude Code, Codex, OpenCode
  and Antigravity history, including sessions started outside Patterm.
- **Watch your limits.** See available Claude Code, Codex and Antigravity
  limits and reset times. Compare subscription costs with
  estimated API prices and get alerts for runaway threads.
- **Work while you're away.** Routines start an agent on a schedule, and notify
  you when it reports. Bots can also answer mentions and DMs on Discord.
- **Pair your machines.** Agents on your dev box and your desktop can message
  each other, and you see all of them in one window. Manage remote settings,
  notifications, routines and usage from the host switcher.
- **Organise your workspace.** Group agents by project or status, pin context
  panels beside a conversation, and search settings.
- **Share secrets with care.** Agents can request credentials without putting
  their values in the conversation; see [agent secrets](docs/agent-secrets.md).

## Install

On Linux x64 or arm64 with systemd:

```sh
curl -fsSL https://github.com/hjbdev/patterm/releases/latest/download/install.sh | bash
patterm
```

The installer starts Patterm's background server, which also starts when you sign
in. If it can't, it tells you the command to run.

To upgrade a Linux install from 0.6.0 or earlier, finish active work and quit
Patterm before running the one-time TypeScript-to-Rust migration:

```sh
curl -fsSL https://github.com/hjbdev/patterm/releases/latest/download/install.sh | bash -s -- --migrate
```

A Rust build installed from a checkout with `./install.sh` moves to the
release layout with `--update`, not `--migrate`. The installer finds it from
`patterm.service`. It keeps the data directory and settings, leaves the old
build where it is, and saves the old unit and settings as
`*.pre-release-backup` beside them. Run it from a terminal outside Patterm,
such as an SSH session, because it restarts `patterm.service`:

```sh
curl -fsSL https://github.com/hjbdev/patterm/releases/latest/download/install.sh | bash -s -- --update
```

Keep the `.ts-backup-*` directory beside your Patterm data until you have
verified the migrated install. See the [migration notes](https://github.com/hjbdev/patterm/blob/v0.7.0/scripts/release/notes.md#upgrading-on-linux)
for disk space, wrapped secrets and paired hosts.

Install and sign in to the agent CLIs you want to use separately. Add a project
folder, then use **+** to open a new conversation (or Ctrl+N in the desktop
app and installed browser app). Choose a CLI, project and
model, attach files if needed, and send the first message. Linux releases ship
the native Rust server and Rune desktop app. Use Settings › About to check for
updates, choose whether to include prereleases and install an update on the
selected host. Reopen the Linux app after updating this machine.

In Rune’s new conversation composer, open the project picker to choose
this machine or a linked host. The New Agent dialog and command palette
also offer a Target field. Choosing another machine uploads the attachments
there too. Files already uploaded on the first machine stay there until
the upload store clears them.

Drop a ZIP on the composer, or press **+** and choose Files. Rune accepts up to
256 MiB per file and 10 MiB per image. The agent gets a path on its own machine
for ZIPs, videos and files over 10 MiB. Its usual file permissions still apply.
For uploads over 10 MiB to a paired machine, update both servers.

On Linux, `patterm` and the Patterm desktop entry open the native Rune app, and
the browser at `http://localhost:8787` opens the same interface. Reload any tab
that was open during the update. Links, installed browser apps and push
notifications from earlier versions keep working. The app needs libxkbcommon
and either Wayland or X11, and no longer uses WebKitGTK. It opens the server on
this machine unless `~/.config/patterm-shell/config.json` names another, such
as `{"server_url": "https://patterm.example.com/"}`. The installer writes that
file if Patterm's port isn't 8787; if you change the port later, change it
there too. `PATTERM_SERVER_URL` overrides both. If your server has a password,
sign in once more after updating from the old web window. The app keeps that
sign-in in the system keyring, such as GNOME Keyring or KWallet. Without a
keyring you sign in each time you open the app.

The app updates with the Patterm install on this machine. If it opens a server
on another machine, update that server separately.

The Linux app sends desktop notifications through the session bus when the
window is in the background, and shows the number unread on docks that support
it, such as Ubuntu's and KDE's. Voice calls need a browser, at
`http://localhost:8787` or an HTTPS address. The app remembers your sidebar
width and can upload PNG and JPEG project logos. Under Settings → Conversations,
Automatic reads ahead only when the server is on this machine. Choose Always to
allow read-ahead on a remote server or Never to turn it off.

For Antigravity, install the [official CLI](https://antigravity.google/docs/install/)
and run `agy acp --login` on the machine hosting Patterm, then choose
**Antigravity** in a new conversation. Model choices come from `agy models`;
you can configure profiles and MCP servers in Settings. Native history imports
automatically. Automatic idle compaction is not
supported for agy yet. Native questions and supported MCP forms appear in the
conversation.

Antigravity, Codex and Claude receive core Patterm orchestration tools directly.
They use `help` and `execute` to reach other Patterm tools and code-mode MCP
servers in a confined JavaScript sandbox. Patterm checks permissions for each
tool call. OpenCode uses its native code mode. Enabled MCP servers are
available to every harness. Servers use Code mode by default, including ones
added before 0.6.0. A local server that depends on the agent's working
directory should use **Direct** under Settings › MCP servers › Delivery, so the
CLI starts it itself at launch.

New Antigravity sessions use **Auto** when the account and platform offer it.
In Auto, Patterm approves native MCP requests, including writes, on servers
supplied to the session. Code-mode calls also pass Patterm's per-tool permission
checks. Change **MCP in Auto** to **Ask for MCP tools** to review native requests;
Default and Plan modes leave MCP approval to agy's native rules. Shell, file and web
requests still follow agy's native policy, and native deny rules still block.
This is scoped client approval, not `--dangerously-skip-permissions`, and never
changes agy's global configuration. Model, thinking level, mode and MCP choice
are saved per conversation and restored when it resumes. Explicit model or
thinking overrides at resume take precedence. Accounts without Auto retain their
native mode and show a notice instead of pretending Auto is active.
Images are sent inline. PDFs are passed as validated file references for agy's
native tools to read; native file-access prompts can still apply. Embedded PDF
blobs are not used because agy 1.5.8 silently ignores them.
Follow-up messages steer a running turn; they wait while a permission request
is open.

Patterm reads Antigravity's model-group quotas and reset times through
`agy --print /usage --output-format json`, with the Usage page open or closed:
every ten minutes while an Antigravity agent is running, about hourly otherwise,
and at most once a minute while the Usage page is open. This native command
makes no model request and needs no history import. Failed refreshes keep the
last figures and their Seen time.

To keep agents running on a machine that stays on, leave Patterm's server running
and open it in any browser, at `http://localhost:8787` on that machine. If the
server is stopped, start it without opening the app:

```sh
patterm --headless
```

To reach it from your other devices over private HTTPS, choose **Tailscale** in
Settings › Remote access. If you use a custom `PATTERM_DATA_DIR`, leave that
setting alone and set up Tailscale Serve yourself, as
[running from source](docs/running-from-source.md) describes.

Closing the browser stops nothing; agents, processes, timers and imports keep
running. See [Linux server](https://patterm.com/docs/linux-server) and
[Browser and phone access](https://patterm.com/docs/browser-and-phone).

Patterm also runs on macOS (Apple silicon and Intel) and Windows 10 or 11, as an
experiment: it hasn't had hands-on testing with agent CLIs there yet. The same
background service starts when you sign in, and the Rune app opens it. On macOS:

```sh
curl -fsSL https://github.com/hjbdev/patterm/releases/latest/download/install-macos.sh | bash
```

On Windows, from PowerShell:

```powershell
irm https://github.com/hjbdev/patterm/releases/latest/download/install.ps1 | iex
```

The app shows desktop notifications and the number unread on macOS and Windows too.
macOS asks for your permission with the first one. If you have the earlier Electron app,
quit it first. Its projects and conversations aren't carried over, and its files
stay where they are; see [coming from the Electron app](docs/development.md#coming-from-the-electron-app).

Agents can use `figure_render` to show sandboxed, interactive `@rune/ui` figures.
Saved templates keep their original version when an agent publishes a new one.
Manage figures and inspect versions in Settings › Figures. HTML figures and
templates from earlier versions no longer show; a note stands in their place.

Local agents can use `stay_quiet` to finish a
turn without a turn-finished notification.

### Rolling back an update

For the one-time TypeScript-to-Rust migration, follow the
[migration rollback notes](https://github.com/hjbdev/patterm/blob/v0.7.0/scripts/release/notes.md#upgrading-on-linux).

`install.sh` unpacks each release into `~/.local/share/patterm/versions/<version>`
and points `~/.local/share/patterm/current` at the one in use. It keeps the
previous version, and if an update fails its health check it names the version
to go back to. To roll back an update that migrated the databases:

1. Use **Quit Patterm**. If Patterm won't start, stop it from a shell with
   `systemctl --user stop patterm.service 'patterm-host-*' 'patterm-terminal@*.service' 'patterm-integrated-*'`.
   Either way, check that
   `systemctl --user list-units 'patterm.service' 'patterm-host-*' 'patterm-terminal@*' 'patterm-integrated-*'`
   lists nothing still active.
2. Restore the newest `backups/pre-migration-*` set in the data directory
   (`~/.local/share/patterm-server` unless you chose another), following steps
   2 and 3 of [the backup guide](docs/running-from-source.md#automatic-backups).
3. Point `current` back at the previous version, for example
   `ln -sfn versions/0.5.0 ~/.local/share/patterm/current`, then run
   `systemctl --user start patterm.service`.

## What Patterm is not

- It is not an agent. It does not call a model API directly; the CLIs use
  their own credentials.
- Each CLI keeps its own login and runs with your account's permissions.
  Patterm renders native approval requests; Antigravity's scoped MCP approval
  policy is described above.
- It doesn't commit or open pull requests. Agents use their own git and `gh`
  workflows, and Patterm only records the links they attach.
- It keeps your data in SQLite on the hosting machine and doesn't record raw
  terminal output by default. Opt-in [automatic summaries](docs/automatic-summaries.md)
  send redacted text through a CLI you choose.

## Development

Use Rust 1.100 or later and Git.

```sh
cargo test --locked                                  # server, hosts and MCP helper
cargo test --locked --manifest-path ui/Cargo.toml    # Rune client
./install.sh                                         # build and install on Linux
```

[Development](docs/development.md) covers the tools you need, source installs,
macOS and Windows packaging, and the OpenCode bridge.
[Running from source](docs/running-from-source.md) covers a background service
built from a checkout, its settings, updates, backups and rollback.

```text
Rune UI → HTTP, WebSocket → command → action → services/models → events/listeners
Rust server → SQLite, local MCP socket, supervised agent and terminal hosts
```

`patterm-terminal` owns terminal parsing, state, scrollback, selection and process
lifecycle, on `alacritty_terminal`. Rune draws terminals with WebGPU, falling back
to WebGL. See [AGENTS.md](AGENTS.md) for the conventions.

## Licence

Patterm is released under the MIT licence; see `LICENSE`. `THIRD_PARTY_NOTICES.md`
lists the Rust crates shipped on every platform, fonts, statically linked
libraries, and copied source with their licences. Run `pnpm run notices`
after changing dependencies. CI fails when the file is out of date,
or when a dependency has no licence, no licence file, or a copyleft licence that
needs review. Add missing licence texts to `scripts/third-party-licences/`.

Claude Code, Codex, and OpenCode are trademarks of their respective owners.
Patterm uses these names, and the Claude Code, Codex, and OpenCode logos, only to
identify the CLIs it hosts. Patterm is not affiliated with or endorsed by them.
