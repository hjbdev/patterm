## Patterm 0.7.0

Linux now ships the Rust server and a native desktop shell. This release also
adds dedicated bot chats, script-based automations and a simpler layout on
phones. Existing Linux installs need a one-time migration.

### A new Linux server and desktop shell

On Linux, Patterm now ships a Rust server, a native desktop shell using
WebKitGTK, and separate hosts for terminals and agents. The native binaries
replace the bundled Node and Electron runtimes. The desktop shell and browser
connect to the same server, so work continues while you switch between them.

Agent CLIs still handle their own sign-in, permissions and native resume.
Terminals and agents run in supervised host processes independent of the
server. During normal Rust updates, the server can restart and reconnect to
those hosts. The one-time upgrade from 0.6.0 is a separate migration. Finish
active work first and resume any conversations you want to continue from History.

### Automations that only wake an agent when needed

In 0.6.0, a routine ran an agent prompt on a schedule. Those routines carry
over as scheduled prompts on Linux. 0.7.0 adds scripts for checks you want to
run more often. For example, a release check can remember which blockers it
has already seen and ask a bot to report only when that list changes. Quiet
runs can update their saved state without starting an agent or spending model
tokens.

The Automations page shows prompts and scripts together, with recent runs
and their outcomes. Open a script to inspect its state and permissions.
External calls that require approval are reviewed when the script is created.
Schedules can run once, at fixed intervals or on a cron schedule.

| 0.6.0 · Scheduled prompts | 0.7.0 · Prompts and scripts with run outcomes |
| --- | --- |
| ![0.6.0 Scheduled page with two sample routines][scheduled-before] | ![0.7.0 Automations showing the same prompts, a script, and its quiet runs][automations-after] |

### A chat for each bot

A bot conversation now reads like a chat. Your message appears when you send
it, replies are grouped into bubbles, and a failed send stays visible with
**Retry**. The typing indicator follows replies to your messages, so a bot
checking something in the background doesn't make the chat look busy.
Open **Work log** from the bot menu to see the underlying tool calls and
agent activity. On desktop you can pin a bot to the rail.

Discord-enabled bots can read earlier messages in the channel where you
contacted them. This gives a bot enough context to answer a follow-up that
refers to something said before it was mentioned. The bot reads from the
channel of an allowed request and can page back when it needs older messages.

![Example 0.7.0 bot conversation with grouped replies and Assistant pinned to the desktop rail][bot-chat]

### One navigation bar on phones

The phone layout puts **Threads**, your bot, **Projects** and **Library** in
the same bottom bar. You can move between a conversation, a bot reply and
project files without returning to a project picker. On desktop, **Threads**,
**Bots** and **Projects** are modes on the left rail. The Threads view can
group work by day across projects, split each day by project, or hide threads
that are working so you can see which ones need you.

| 0.6.0 · Projects with separate entry points | 0.7.0 · Projects with the shared bottom bar |
| --- | --- |
| ![0.6.0 phone Projects screen with an inline bot row and an All agents button][phone-before] | ![0.7.0 phone Projects screen with Threads, Assistant, Projects and Library in the bottom bar][phone-after] |

### Documents, questions and history

You can attach Word (.docx), OpenDocument (.odt), Rich Text (.rtf) and plain-text
files with any extension. Patterm extracts text from supported documents,
including headings and tables, and keeps the original in the upload store.
Questions an agent sends through Patterm now appear as cards directly in the
conversation, where you can spot them alongside the surrounding messages.

On the Linux server, renaming a session updates its linked history title.
You can also rebuild or remove the local semantic search index from Settings.
Antigravity quota readings refresh in the background.

### Upgrading on Linux

Quit Patterm after finishing active work, then run the installer attached to
this release for the switch from the TypeScript server:

```sh
curl -fsSL https://github.com/hjbdev/patterm/releases/download/v0.7.0/install.sh | bash -s -- --migrate
```

- The importer stages and verifies the Rust data before swapping it into place.
  Allow room for staging alongside the existing data directory. Large histories
  can take a while. If your source uses an Electron-wrapped `secrets.key`,
  export the plain key using the [key export helper][key-export] and pass it
  with `--secrets-key FILE` during migration.
- Keep the original data directory, which the installer saves as a sibling
  ending in `.ts-backup-*`, until you've checked the new install. If you need
  to roll back, stop Patterm and restore that directory, the matching
  TypeScript service configuration and the previous release before starting
  the old server. The installer saves the previous service unit and
  environment file with `.ts-backup` suffixes when they exist.
- The Rust server uses paired-host protocol v3. Upgrade both Linux hosts to
  restore their link. Experimental macOS and Windows builds in this release
  still use the TypeScript backend and peer protocol v2.
- On the Rust server, use a one-shot `automation_create` with an `at` trigger
  in place of `timer_set` for elapsed-time reminders. Process activity
  and report timers are still available.

### Platform support

Linux x64 and arm64 are supported. The desktop shell uses system WebKitGTK.
The background service installer and Tailscale setup are Linux-only.

The macOS (Apple Silicon and Intel) and Windows (x64) desktop builds remain
experimental. The macOS apps are ad-hoc signed. Use `install-macos.sh` or
`install.ps1` for those platforms.

See the [changelog][changelog] for the full list of changes.

[changelog]: https://github.com/hjbdev/patterm/blob/v0.7.0/CHANGELOG.md
[key-export]: https://github.com/hjbdev/patterm/blob/v0.7.0/scripts/release/export-secrets-key.cjs
[scheduled-before]: https://raw.githubusercontent.com/hjbdev/patterm/v0.7.0/docs/images/releases/0.7.0/scheduled-before.webp
[automations-after]: https://raw.githubusercontent.com/hjbdev/patterm/v0.7.0/docs/images/releases/0.7.0/automations-after.webp
[phone-before]: https://raw.githubusercontent.com/hjbdev/patterm/v0.7.0/docs/images/releases/0.7.0/phone-before.webp
[phone-after]: https://raw.githubusercontent.com/hjbdev/patterm/v0.7.0/docs/images/releases/0.7.0/phone-after.webp
[bot-chat]: https://raw.githubusercontent.com/hjbdev/patterm/v0.7.0/docs/images/releases/0.7.0/bot-chat.webp
