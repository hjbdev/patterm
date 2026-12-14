## Patterm 0.9.0-beta.2

The second Rune prerelease closes most of the everyday gaps with Vue. Rune
now runs slash commands, answers bot approvals, shows background task output
and can peek at an agent's managed browser. Vue still opens by default, and
Windows and macOS packages continue to use Vue.

### What's new since beta.1

- **Slash commands.** Rune runs native harness commands as Vue does,
  including a `/resume` picker limited to the agent's harness and project. If
  Rune can't tell whether a command arrived, it holds it until you send it
  again or dismiss it. It never resends on its own.
- **Bot approvals and forms.** Answer a bot's approvals, questions and choice
  forms in its chat. Nothing is sent until the server confirms you have
  control.
- **Background tasks.** The task drawer shows command output, workflows and
  their agents' transcripts, and refreshes while a task runs.
- **Managed browser.** Peek at an agent's browser, switch tabs, click into the
  page and answer help requests. Input is left-click only for now.
- **Notifications.** The tray loads older notifications as you scroll, uses
  the server's unread counts and opens the same pages as Vue, including a
  routine's run report.
- **Composer and replies.** Paste an image or file to attach it. Links in
  replies, including bare web addresses, open in a new tab. `@` mentions
  offer presets as well as agents, bots and processes. Conversation
  appearance settings apply as they do in Vue.
- **Motion.** The sidebar and phone thread list slide agents into place when
  they reorder, and a project's icon dims slightly while its agent works.

The server also changed. Paired hosts now send conversation windows as
changes rather than whole windows, and a stale refusal from a paired host no
longer takes control away from a newer owner. When you lose control of an
agent, Send becomes Take control instead of failing with a terminal error.

### Android

The Rune Android client is on `main` and can be built from source; see
[`ui/android/README.md`](https://github.com/hjbdev/patterm/blob/v0.9.0-beta.2/ui/android/README.md).
This release does not include an APK.

### Try Rune

1. Install the prerelease on a Linux test installation. For an existing Rust
   installation, enable **Settings → About → Include pre-releases** or use the
   installer command below. Finish active work and keep a matching backup
   before changing versions.
2. Open Patterm in a browser and visit `/experimental/` on the same origin.
   The first load downloads a WebAssembly bundle.
3. Return to `/` to use Vue again. Both interfaces use the same account,
   projects and live sessions. Changes made in either interface are real.

```sh
curl -fsSL https://github.com/hjbdev/patterm/releases/download/v0.9.0-beta.2/install.sh | bash -s -- --version 0.9.0-beta.2 --update
```

Switching interfaces does not downgrade the server. If you need the stable
server again, restore its matching backup before running it. For installations
still on the TypeScript server, follow the [stable migration instructions](https://github.com/hjbdev/patterm/blob/v0.8.0/scripts/release/notes.md#upgrading-on-linux) first.

### Known limits

Terminal search covers visible cells. Use Vue for the full scrollback search,
video playback, HTML figures and one-off launch overrides. Rune voice controls
are for local browser calls and need browser permission and a secure context.
Live calls and the managed browser have not been checked against real agents
in this release pass.

The [workflow audit](https://github.com/hjbdev/patterm/blob/v0.9.0-beta.2/ui/parity/FEATURES.md)
lists the checks and remaining differences.
