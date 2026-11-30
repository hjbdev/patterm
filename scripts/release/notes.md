## Patterm 0.6.0

Patterm 0.6.0 moves coding agents to Integrated conversations, adds
Antigravity, and brings more of your work together in one workspace. The
workspace, MCP permissions and some upgrade details have changed; see below
before updating.

### Highlights

- **Starting work:** Opening or switching projects now puts an empty composer
  in front of you. Choose an agent, model, thinking level and worktree, attach
  files and send the first message in one place. The Get started checklist helps
  with installation and sign-in. Shells and dev servers have their own terminal
  drawer, while navigation is gathered in the sidebar.
- **Antigravity:** Run Antigravity CLI (`agy`) through its native ACP server,
  with streamed conversations, permissions, models, subagents and history.
  Sign in with `agy acp --login`. Questions and forms now appear in the
  composer, and plans, workflow runs and the swarm message board can be
  inspected alongside the conversation.
- **Integrated agents:** Claude Code, Codex, OpenCode and Antigravity run as
  Integrated conversations. Shells and command processes still use the built-in
  terminal.
- **Paired hosts:** Start conversations on another host, manage its projects,
  settings and bots, and switch hosts in Routines, Reports and Usage. Remote
  notifications appear alongside local ones, and secret requests can be
  answered from your desktop or browser into the owning host's vault.
- **Context and history:** Pin todos, scratchpads, subagents, browser and other
  context beside a conversation, arranging them as resizable panels or tabs.
  Conversation history now lives in the sidebar, with search, filters and nested
  subagents, so you can find and resume a past conversation in place.
- **MCP tools:** Enabled servers are available to every harness. Antigravity,
  Claude and Codex can discover and run tools through a code-mode hub, with
  per-tool permissions; OpenCode keeps its native code mode. This also avoids
  Antigravity's tool catalogue size limit for servers using the hub.
- **Conversations and settings:** Tool calls take up less room and open into
  readable commands, output, diffs and structured details for Patterm tools.
  Settings are grouped by purpose and searchable from one box; conversation
  and terminal text can also be sized separately on mobile.
- **Bots and routines:** Bots can answer your Discord mentions and direct
  messages using their own Discord application, restricted to your user ID.
  Routine reports can go to a project bot, and runs get a short summary of
  recent runs for continuity. Bots can optionally answer certain agent
  requests within limited permissions, and agents can finish a turn quietly.
- **Usage:** Quota history shows how usage changed over each window and
  estimates which threads contributed. Add subscription prices to compare plan
  value with API prices, and receive alerts about runaway threads. Model prices
  update from LiteLLM; estimates depend on available usage and price data.
- **Performance:** Idle agent hosts can hibernate and resume on the next
  message. History search, usage, terminal rendering and conversation streaming
  are also more responsive, especially in larger workspaces.

### Upgrading

- **TUI agent mode is retired.** The Terminal/Integrated toggle, `rawpty`
  harness, TUI-specific settings and notification channels have been removed.
  Use an Integrated conversation for coding agents; terminals remain available
  for shells and commands. Agent Canvas and the old horizontal tabs layout are
  also gone.
- Paired-host protocol changed from version 1 to 2. Update both hosts to 0.6.0
  to reconnect a 0.5.0 pair.
- Enabled MCP servers now apply to every harness; the per-harness switches have
  been removed. For code-mode calls, external tools marked read-only and not destructive are
  allowed by default, while writes and unannotated tools ask. Patterm's own
  non-destructive peripheral tools are allowed and destructive ones ask. Review
  per-tool rules in Settings › MCP servers. Direct delivery and OpenCode use
  their harness's own permissions.
- Antigravity's old `call` gateway has been replaced by `help` and `execute`.
  Update any instructions that explicitly name `call`.
- New Antigravity sessions start in Auto when available. Its native MCP
  approval setting can approve reads **and writes** for supplied servers;
  choose **Ask for MCP tools** to require native approval. Code-mode per-tool
  rules still apply separately. Shell and file requests follow Antigravity's
  native permissions.
- Default conversation-history sources are now imported automatically, even if
  previously switched off; the Sources settings list has been removed.
- `bot_stay_quiet` is now `stay_quiet` and is available to local agents as well
  as bots. Update any instructions or integrations that name the old tool.
- Agent secrets continue to expire after 24 hours by default, unless a longer
  lifetime was chosen. Secrets entered before 0.5.0 expire on upgrade because
  their creation time was not recorded; agents can request them again.

## Platform support

Linux x64 and arm64 are the supported release platforms.

**macOS and Windows desktop builds are experimental**, including when attached
to a stable release. They pass automated build checks but still need hands-on
testing with agent CLIs; bugs and platform differences may remain.

- **macOS:** Apple Silicon (`macos-arm64`) and Intel (`macos-x64`) app zips.
  These builds are ad-hoc signed, not Apple Developer ID signed or notarised,
  so macOS may block opening them. Install or update with `install-macos.sh`.
- **Windows:** a portable x64 zip (`windows-x64`) and the per-user PowerShell
  installer (`install.ps1`).
- The background service installer and Tailscale setup are Linux-only.

Each app archive has a matching `.sha256` file. Install and sign into your agent
CLIs separately. See the repository README for platform installation details.

See [CHANGELOG.md](https://github.com/hjbdev/patterm/blob/main/CHANGELOG.md) for the full list of changes.
