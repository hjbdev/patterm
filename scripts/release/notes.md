## Patterm 0.7.0

Linux now ships the Rust server and a native desktop shell. This release also
adds dedicated bot chats, script-based automations and a simpler layout on
phones. Existing Linux installs need a one-time migration.

### Highlights

- **Bot chat.** Bots have a dedicated chat with reply bubbles, typing
  indicators and retry for failed sends. Open **Work log** to see what the
  bot did, or pin a bot to the desktop rail. Discord-enabled bots can read
  earlier messages in the channel where you contacted them.
- **Automations.** Schedule scripts that call Patterm or configured tools,
  keep state between runs, and notify you when they need input. A scheduled
  check can run without starting an agent. Inspect state and run logs from
  the Automations page.
- **Desktop and phone navigation.** The desktop rail switches between Threads,
  Bots and Projects. On a phone, the bottom bar puts Threads, your bot,
  Projects and Library within reach. Group active threads by day across
  projects, split them by project, or hide threads that are working.
- **Conversations.** Attach Word (.docx), OpenDocument (.odt), Rich Text (.rtf)
  and plain-text files with any extension. Agents receive the text from
  supported documents, and the original stays in the upload store. Questions
  from agents appear as cards in the conversation.
- **History and usage.** Rebuild or remove the local semantic search index
  from Settings. The Linux server refreshes Antigravity quota readings in the
  background, and renaming a session updates its linked history title.

### Upgrading on Linux

Finish active work and quit Patterm before migrating. Use the installer
attached to this release for the switch from the TypeScript server:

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
