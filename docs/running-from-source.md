# Running Patterm from source

These steps cover a Linux background service built from a checkout with
`./install.sh` and `./update.sh`. Release installs are covered by the
[Linux server docs](https://patterm.com/docs/linux-server).

## Linux background service

Run the service under the development account that owns the repositories and
agent CLI credentials. Building needs Rust 1.100 or later with the
`wasm32-unknown-unknown` target, `wasm-bindgen` at the version in
`ui/Cargo.lock`, and Node 24 or later. No pnpm install is needed.

1. Build and install. The build is copied to `~/.local/share/patterm-desktop`,
   so the checkout isn't needed afterwards.

   ```sh
   ./install.sh
   ```

   It writes `~/.config/systemd/user/patterm.service`,
   `~/.config/patterm/patterm.env`, the `patterm` command and a desktop entry,
   respecting `XDG_CONFIG_HOME` and `XDG_DATA_HOME`. It does not start services,
   enable lingering, or change Tailscale routes. Review the unit and environment
   file, especially `PATH`, `SHELL` and the data directory. The service does not
   see an interactive terminal's temporary environment, so keep the agent CLIs
   and their credentials available to this account.

2. Start the service, and keep it running after logout and from boot. Enabling
   lingering might require administrator permission.

   ```sh
   patterm --headless
   systemctl --user enable patterm.service
   loginctl enable-linger "$USER"
   systemctl --user status patterm.service
   curl --fail http://127.0.0.1:8787/health
   ```

3. To reach it from other devices, choose **Tailscale** in Settings › Remote
   access. First restrict the machine's HTTPS access to yourself in tailnet
   policy, and remove broader rules that allow it: a narrow grant doesn't cancel
   existing broad access, and browser access grants command execution as the
   service account. Do not enable Tailscale Funnel. See the
   [Tailscale grant examples](https://tailscale.com/docs/reference/examples/grants).

   Patterm manages that route only for the default data directory. With a custom
   `PATTERM_DATA_DIR`, set `PATTERM_PUBLIC_ORIGIN` in `patterm.env` to the exact
   HTTPS origin, such as `https://patterm.example.ts.net`, restart the service,
   and add the route yourself. Check for existing routes first.

   ```sh
   tailscale serve status
   tailscale serve --bg --https=443 http://127.0.0.1:8787
   ```

4. Open the URL, add a project, and start an agent. Close the browser and
   reconnect to confirm that it continues. Test that another tailnet user
   without access cannot open the page.

To look at the unit and environment file without installing anything:

```sh
target/release/patterm-server install-service --output-dir /tmp/patterm-unit-preview
systemd-analyze --user verify /tmp/patterm-unit-preview/patterm.service
```

The unit uses `Restart=on-failure`, `KillMode=control-group`,
`TimeoutStopSec=25`, and `OOMPolicy=continue`, so the kernel killing one child
process for memory does not stop the whole unit. `StartLimitIntervalSec=0` means
systemd never gives up restarting it. The environment file uses systemd syntax;
do not source it as a shell script.

## Server settings

The browser uses shareable URLs for projects, agent conversations, process
terminals, worktrees, and conversation history. Refresh and Back/Forward
preserve the selected page. History links can include `conversation` and
`message` query parameters. Older agent diff links open that agent's
conversation. Opening an agent or process link does not resume a stopped agent
or launch a process.

| Setting | Default or requirement |
| --- | --- |
| `PATTERM_PUBLIC_ORIGIN` | An HTTPS `*.ts.net` origin or localhost origin, without a path. |
| `PATTERM_PORT` | `8787`; the default listener binds to `127.0.0.1`. |
| `PATTERM_DATA_DIR` | `~/.local/share/patterm-server`. |
| `PATTERM_OWNER_LOGIN` | Optional. Refuses tailnet requests that Tailscale says come from another login. Tagged devices send no login, so the tailnet policy or a password decides those. |
| `PATH`, `HOME`, `SHELL` | Recorded from the installing account. |

The browser UI and API share one origin. HTTP and WebSocket requests validate
Host and Origin; browser calls run as the owner and cannot choose another
process identity. The CLI MCP socket remains local and answers only agents
Patterm started: each call must carry a running agent's identity. Enabled MCP
servers are available to every harness, either directly or through Patterm's
code-mode hub. Host/Origin checks are not a substitute for restricting tailnet
access.

Only your account and root (`tailscaled`, which runs Tailscale Serve) can
connect to the listener; connections from other accounts on the machine are
closed. Requests through Tailscale Funnel are always refused.

**Settings → Remote access** sets an optional password. With one, `/api` and
the live connection need a sign-in cookie (`HttpOnly`, `SameSite=Strict`, valid
for a year); pages and `/health` stay open so the sign-in page loads. Changing
or removing the password signs out every browser. Only a scrypt hash is kept, in
`server-access.json` in the data directory. If you forget the password, stop
the service, delete that file, and start it again.

**Settings → Remote access** also chooses where browsers can open Patterm from.
Applying a change restarts the web server under systemd; agents and terminals
keep running, and open pages reconnect.

- **This machine** (the default for new installs): only `127.0.0.1`.
- **Tailscale**: Patterm adds its own route, `/` on HTTPS port 443, to Tailscale
  Serve when it starts, and removes it when you switch away. It leaves other
  apps' paths alone and refuses to replace another root route or to run while
  Funnel is on. **Only me** refuses requests that Tailscale says come from
  another login.
- **Network**: Patterm also listens on one of this machine's addresses. This
  needs a password, and the connection is plain HTTP, so use it only on
  networks you trust.

```sh
systemctl --user status patterm.service
journalctl --user -u patterm.service -f
systemctl --user stop patterm.service
systemctl --user start patterm.service
systemctl --user disable --now patterm.service
```

Server startup/shutdown output goes to the journal. Raw PTY recording is disabled
by default. `/health` returns readiness. A second application using the same data
directory fails to acquire its runtime lock.

Browser closure, sleep, or network loss does not stop agents, processes, timers,
or imports. Reconnection reloads state and terminal snapshots. Only one browser
controls each terminal; other browsers can view and explicitly take control.
Installed Linux services keep terminal and Integrated agent hosts in independent
units. Stopping or restarting `patterm.service` preserves their processes,
including native sleeps. Startup reconnects to live hosts and restores control. Patterm timers retain their deadlines; overdue callbacks run after
reconnection. MCP calls can fail while the backend is unavailable and are not
automatically replayed.

Use **Quit Patterm** in the command palette to stop everything. Its confirmation
describes the agents and commands across all projects that will stop, including
sleeps and Patterm timers. Quit stops all registered host generations with bounded
systemd cleanup. Closing a browser tab only disconnects it. Reboot or host failure ends affected processes; saved conversations require
explicit native resume, except that bots resume when Patterm starts.

For an installed service, `./update.sh` builds and stages the checkout before
restarting the application. Refresh the browser afterwards. Host binaries are
copied to private generation directories under the data directory; existing
sessions retain their running version, while new sessions use the updated version.
An incompatible host protocol fails startup without stopping existing hosts.
Linux descendant cleanup requires kernel 5.3 or later and an accessible `/proc`
filesystem.

Keep `PATTERM_DATA_DIR` fixed while hosts are running. To relocate data or restore
a backup, use **Quit Patterm** first and verify all host units have stopped.

Browser paths belong to the server. File/image attachments are uploaded to
`<app-data>/uploads` with generated filenames. Limits are 10 MiB per image,
256 MiB per other file, 1 GiB total, and 1000 retained files. Uploads stream
into temporary sessions before they are committed, so large files are never
buffered whole in memory. Files older than seven days are removed on the next
upload, not by a continuous cleanup timer. Remove unused uploads manually when
storage is full; save lasting artefacts in the project itself.

Imported conversation content lives in `history.db`, separate from the
application's `app.db`.

## Updating a service installation

For an existing service installation, run `./update.sh` to build and stage the
current checkout, then replace and restart `patterm.service`. Independent terminal
hosts keep running. A failed build leaves the installed service untouched. The
script does not pull changes.

Run these steps on the server, as the account that owns Patterm and its agent CLI
logins. This procedure updates an installation made with `./install.sh` and
started with `patterm --headless`. It uses the default
installation, configuration, and data paths. Adjust those paths if your
installation differs.

1. Check the checkout and installed service:

   ```sh
   cd /path/to/checkout
   git status --short
   git branch --show-current
   systemctl --user cat patterm.service
   ```

   Continue with a clean checkout on `main`. The service's `ExecStart` should
   reference `~/.local/share/patterm-desktop/target/release/patterm-server` using
   an absolute path. Check `~/.config/patterm/patterm.env` for a custom
   `PATTERM_DATA_DIR` or `PATTERM_PORT` before using the defaults in these steps.

2. Stop Patterm and back up the stopped data, installed build, and configuration.
   For a full backup or data migration, use **Quit Patterm** first to stop agents
   and terminal hosts. Resume their conversations after rollout. Ordinary code
   updates can instead use `./update.sh` with agents running.

   ```sh
   systemctl --user stop patterm.service
   systemctl --user is-active patterm.service
   ```

   Confirm the service reports `inactive` before copying data. That status command
   returns a non-zero exit code when the service is inactive.

   ```sh
   rollout_backup="$HOME/patterm-backups/$(date +%Y%m%d-%H%M%S)"
   mkdir -p -m 700 "$rollout_backup"
   cp -a --reflink=auto ~/.local/share/patterm-server "$rollout_backup/data"
   cp -a --reflink=auto ~/.local/share/patterm-desktop "$rollout_backup/build"
   cp -a ~/.config/patterm "$rollout_backup/config"
   cp -a ~/.config/systemd/user/patterm.service "$rollout_backup/patterm.service"
   git rev-parse HEAD > "$rollout_backup/source-commit"
   ```

   Keep the whole data directory, including both `app.db` and `history.db`.
   Confirm all backup commands succeed before proceeding.

3. Pull and install the update:

   ```sh
   git pull --ff-only origin main
   ./update.sh
   ```

   The installer builds and copies the server, the web client and the desktop app. It preserves
   application data and existing service configuration. It builds and stages
   before stopping the app. A failed build leaves the existing service untouched;
   a failed new start leaves the updated build installed for diagnosis.

4. Start the installed service and verify it:

   ```sh
   ~/.local/bin/patterm --headless
   systemctl --user status patterm.service --no-pager
   journalctl --user -u patterm.service -n 100 --no-pager
   curl --fail http://127.0.0.1:8787/health
   tailscale serve status
   ```

   `tailscale serve status` prints the server's HTTPS URL if Remote access is set
   to Tailscale. Open that URL from another device on your tailnet, reload
   the browser, and check projects, history, and a resumed agent conversation.
   Keep HTTPS access restricted to your Tailscale identity.

5. For the automatic summary update, open **Settings > Auto-summaries**, select
   Claude Code, Codex, or OpenCode, keep the default model (`haiku` for Claude
   Code, `gpt-5.6-luna` for the others) or choose an available one, and run
   **Test summariser** before enabling summaries. Each CLI needs its own native
   login on the server. Codex requires file-based ChatGPT authentication; see
   [automatic summary setup](automatic-summaries.md). Settings save as you
   change them. Message a top-level agent to make it eligible for summaries.

To restart without installing an update, run `systemctl --user restart
patterm.service`. Tailscale Serve remains configured, and independent terminal
hosts keep agents running. To start Patterm on boot and keep it running after logout, enable these
once on the server:

```sh
systemctl --user enable patterm.service
sudo loginctl enable-linger "$USER"
```

Retain the rollout backup until the browser and agent flows are verified. Never
run an older build against migrated data; follow the rollback requirements below.

## Upgrade and rollback

Stop the service before replacing build artefacts or migrating data. Keep the
previous build and a backup of the stopped data directory. Do not copy only a live SQLite file:
committed data might still be in its WAL.

```sh
systemctl --user stop patterm.service
systemctl --user is-active patterm.service
```

For restoration or a data-directory change, first use **Quit Patterm** and confirm
the application and every `patterm-host-*` unit are inactive. Stopping only
the application leaves the hosts running.
Copy the complete configured data directory to a separate backup destination,
then install the build as above.

### Automatic backups

When an update has `app.db` migrations to run, Patterm first saves `app.db`
into a backup set, `backups/pre-migration-<time>/` in the data directory. The
copy is checked, and `manifest.json` records its SHA-256 hash with the
migrations it has and the ones about to run. If an update fails partway and
Patterm is started again, it keeps that first set rather than backing up the
partly migrated database. The last two sets are kept. A fresh data directory, or
an update without `app.db` migrations, makes no backup. If a backup fails, for
example because the disk is full, the database is left unchanged and Patterm
doesn't start. Uploads and images aren't included.

`history.db` isn't backed up, because it can be many gigabytes. Patterm can
import it again from the harnesses' own transcripts, except conversations whose
transcripts have since been deleted. `history.db` also records which
conversations you deleted, so importing again can bring those back. To keep
both, stop Patterm and copy `history.db` with its `-wal` and `-shm` files
yourself before you update.

Patterm refuses to open a database that a newer version has migrated, and names
the migrations it doesn't know. `install.sh` keeps the build it replaced in
`~/.local/share/patterm-desktop.previous`, with its version and commit in `BUILD`. With
`--update`, it waits until the service answers `/health` before it reports
success.

To roll back an update that migrated the databases:

1. Use **Quit Patterm** and confirm the application and every `patterm-host-*`
   unit are inactive.
2. If the update made a `backups/pre-migration-*` set, normally the newest, move
   `app.db` and its `-wal` and `-shm` files out of the data directory, and keep
   them until the rollback is verified. Copy `app.db` from the set into the data
   directory and check it against `manifest.json` with `sha256sum`.
3. Leave `history.db` where it is. If the older build refuses to open it, stop
   Patterm and move `history.db` and its `-wal` and `-shm` files out too. Put
   your own copy back, or start without one and Patterm imports history again,
   including conversations you had deleted.
4. Swap `~/.local/share/patterm-desktop.previous`, or the build `install.sh`
   named when it failed, back into place as
   `~/.local/share/patterm-desktop`, and start the service.

Use only the build that was installed before the update; `BUILD` shows its
commit. `patterm-server migrate` backs up and migrates without starting the
server, and `patterm-server migrate:status` lists what has run. Both use
`PATTERM_DATA_DIR`, and `migrate` refuses to run while Patterm is using it.

### Task removal

The task-removal migration is forward-only. Before schema changes it creates
consistent database backups using `VACUUM INTO`, checks integrity and foreign
keys, and writes `archives/task-removal-v1-*/task-archive.json`. The versioned
JSON preserves task-only documents/metadata and records SHA-256 hashes for each
backup. Existing installations with `history.db` must preserve both databases
as a matching pair. Do not mix files from different archive directories.

To test restoration without touching live data:

1. Choose the archive whose `task-archive.json` contains
   `databases["app.db"].tables.tasks`. This identifies the application backup
   from before task removal. The later history migration creates another archive
   that can contain an already-migrated `app.db`; do not use that pair with the
   previous application version. Verify each selected backup's SHA-256 hash
   against its manifest, for example with `sha256sum`.
2. Copy `app.db` and, if present, `history.db` from that archive into a new,
   private temporary directory. Use a fresh directory so no unrelated WAL or SHM
   files can accompany the restored databases.
3. Run `PRAGMA integrity_check` and `PRAGMA foreign_key_check` on both copies using
   Node's `node:sqlite` or the SQLite CLI. Integrity must return `ok`, with no
   foreign-key rows.
4. Start the previous application build against that temporary data directory
   using its supported data-directory override. Verify project/session IDs,
   resume IDs, conversations, worktree paths/branches, and archived task material.
   Do not start agents or alter the real repositories during this check.
5. For an actual rollback, stop the current service, retain its upgraded data,
   and point the previous application version at the verified restored directory.
   Restore the previous unit/build paths where applicable. Do not run old code
   against the migrated database, and do not run both versions on the same data.

A complete pre-upgrade copy of the stopped data directory is also a rollback
source. Preserve it until the upgraded service and browser flows are verified.
Neither the installer nor smoke tests alter live data, services, or Tailscale.

