# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.10.0-beta.4] - 2027-01-02

### Added

- Cross-harness conversation handoffs (`patterm:agent:handoff` and `POST /api/history/handoff`): move a live or historical conversation onto another harness/model with a compact deterministic context seed, cross-harness session context inheritance, transcript splicing above an expandable Handoff Divider, and a new Handoff modal (desktop) / bottom drawer (mobile) reachable via `/handoff`, the sidebar menu, the command palette, the mobile actions sheet, and the History view.
- Replaced `search_conversation_history` with `rg`-style `history_grep` (literal/regex matching, `-B`/`-A`/`-C` context windows, role/kind/tool filters, and handoff-chain traversal), `history_outline` (turn-by-turn TOC), and range/tail filtering on `history_get`.

### Changed

- Simplified Patterm Auto mode so System One judges actions directly against conversation intent and safety using a single `approve` confidence threshold (replacing command/category hard-blocks and the six-metric threshold matrix on normal sessions), while keeping plans, automations, secret-bearing payloads, and untrusted external MCP context locked down.
- Auto mode now sends System One a bounded multi-turn dialogue window with explicit source labels (`user`, `parent_task`, `parent_agent`, `agent_message`, `agent_report`, `timer`, `routine`, `system`, `assistant`) and attaches the nearest human-facing ancestor orchestrator's recent user context for subagents.

### Fixed

- Parent agents now have one-time (`once`) approval jurisdiction over their children's permissions across Claude, Codex, OpenCode, and Antigravity (excluding plans, automations, secret tools, and parents acting in untrusted external context) and receive redacted `command`, `detail`, `patch`, and `auto_reason` fields in subagent permission review offers instead of forcing every non-read permission to bubble up to the user.

## [0.10.0-beta.3] - 2026-12-31

### Added

- Support for the official MCP Apps extension (`io.modelcontextprotocol/ui`, `2026-01-26`) folded into Figures: Patterm advertises `text/html;profile=mcp-app`, hides `app`-only tools from models, captures `ui://` app snapshots with per-app HTTP CSP and opaque-origin sandboxing, proxies pinned `tools/call` and `resources/read` requests under owner tool permissions, and serves standalone `/mcp-apps/{sha256}` views.
- Restored sandboxed HTML figures (`html_render`, `html_preview`, and versioned HTML templates via `template_list`, `template_get`, and `template_publish`) with `patterm.answer` replies, stored images and videos, and standalone `/figures/{sha256}` views.
- Inline sandboxed rendering for HTML figures and MCP Apps across Rune clients: Web (`<iframe>`), Desktop via a lazy out-of-process CEF 158 off-screen rendering sidecar (`patterm-browser-engine`, bundled in Linux, macOS, and Windows releases), and Android via hardened inline `WebView` overlays with main-frame `WebMessagePort`.
- External MCP events remain untrusted context; when the assistant proposes concrete actions (`spawn_agent`, `spawn_process`, `send_message`) from external event context, Patterm gates those actions through the existing permission and Auto mode pipeline (`Off` asks, `Shadow` asks and audits, `On` can approve permitted low-risk local work and escalates everything else) without provider-specific identity or text-parsing logic.
- Auto mode now includes a Permissive threshold preset, per-metric threshold controls (0–100%) in Settings › Agents › Auto mode, and recorded classifier probability breakdowns in the Recent decisions log.

### Changed

- The paperclip in Rune’s composers is now a +. It opens a menu with Photos and Files, plus Camera in the Android app and phone browsers. The bot composer’s + opens the same menu.
- Auto mode's classifier rubric now treats local/background dev and preview servers and read-only local/LAN/docs HTTP checks as low-risk local work rather than medium-risk actions, and Balanced lowers its minimum low-risk gate from 80% to 70%.

### Fixed

- Clicking or tapping a mention chip in a conversation now opens that agent, bot, or running terminal.
- You can send another message while the agent is receiving the first. Once Patterm confirms a message is queued, it survives a browser refresh and keeps its place.
- Auto mode's Recent decisions log no longer duplicates the command when a harness uses the command itself as the permission action label.

### Removed

- Retired Rune native PsychoScript figures (`figure_render`, `figure_template_*`, and the `rune-psychoscript` client VM) in favour of unified sandboxed HTML figures and MCP Apps. Historical `figure_render` cards in existing transcripts show a muted retirement note.
- Mac releases now require Apple silicon. Existing Intel Mac downloads remain available from earlier releases.

## [0.10.0-beta.2] - 2026-12-30

### Added

- Open Sandboxes alongside Usage in Rune to check capacity on each host, see how long workspaces take to start and find sandboxes that need attention.

### Security

- Tailscale “Only me” now checks your login on localhost even if Patterm starts before Tailscale, and refuses localhost Tailscale logins without a saved owner.
- Auto mode no longer sends your OpenCode Zen key to TypeSafe AI or your own endpoint when you haven’t entered a key.

### Fixed

- Restarting a busy sandboxed agent now works once you confirm.
- Stopping an agent just as its sandbox becomes ready no longer leaves the workspace stuck on Cancelling.
- The other fixes in 0.9.1.

## [0.10.0-beta.1] - 2026-12-26

### Added

- Try Sprites in Rune under Settings › Experimental › Sandboxes. Each host has its own token, default placement and concurrency limit. Sandboxes are off by default.
- Choose Local or New sandbox when starting Codex or Claude Code in an empty folder or a committed Git project. You can send messages while the sandbox starts. Turning the feature off leaves existing sandboxes available to resume, retrieve changes from or destroy.
- Review commits and uncommitted edits separately in Git & Publish. You can import commits onto a dedicated host branch without changing your checkout, then confirm a push or pull request using the host’s Git credentials.

### Changed

- An agent finishing a turn no longer wakes a bot that has Digests on. The bot reads about finished turns with the next message or notification it gets, one line for each agent. Requests, failures and messages still wake it straight away, and your own notifications are the same as before.

### Fixed

- Agents started by an automation stop once they have reported and been idle for 10 minutes. Before, they stayed open until you closed them.
- `uninstall.sh` removes an install you put somewhere else with `PATTERM_HOME`. Before, it left it there and said Patterm was uninstalled. It keeps any other files in that directory.
- `uninstall.sh` won’t start in a Patterm terminal. Before, it stopped Patterm, and itself with it, without removing anything.
- When pairing is off because anyone on your tailnet can reach the server, Patterm names the settings that turn it on. Before, it told you to use an installer option that doesn’t exist.

## [0.9.1] - 2026-12-26

### Security

- With Tailscale set to “Only me” and no password, someone else on your tailnet could get in by naming localhost. Patterm now checks the Tailscale login on localhost too, even if it starts before Tailscale. If switching data folders or reinstalling leaves you without a saved owner, Patterm refuses Tailscale logins on localhost. If you updated from 0.8.0 or an early beta to 0.9.0 in Settings › About on Linux, check `~/.config/patterm/patterm.env` for missing lines, including `PATTERM_OWNER_LOGIN`.
- Auto mode no longer sends your OpenCode Zen key to TypeSafe AI or your own endpoint when you haven’t entered a key. Before, it sent OpenCode’s saved key or the key in `OPENCODE_ZEN_API_KEY`. If you use TypeSafe AI or your own endpoint, enter its key in Settings.

### Changed

- An agent finishing a turn no longer wakes a bot that has Digests on. The bot reads about finished turns with the next message or notification it gets, one line for each agent. Requests, failures, messages and the bot’s own child agents still wake it straight away, and your own notifications are the same as before.

### Fixed

- If an earlier installer started you with an empty Patterm and left your 0.6 desktop data behind, run `--update` first, then `--migrate` to print the commands that switch to the 0.6 data and keep your newer data. Before, `--migrate` only told you to use `--update`, which doesn’t bring the data over.
- `uninstall.sh` now finds a custom install without `PATTERM_HOME` and no longer deletes the whole folder. In 0.9.0, with `PATTERM_HOME` unset, it left the install behind; with `PATTERM_HOME` set, it deleted everything in the folder, including your own files.
- On Linux, a first install stops if `PATTERM_HOME` already contains `versions` or `previous`. Your files stay where they are.
- `uninstall.sh` won’t run in a Patterm terminal. Before, it stopped Patterm, and itself with it, without removing anything.
- On Linux, new installs and updates run with the command now point the app at the port you chose, matching macOS and Windows. Before, the app looked for the server on 8787. `uninstall.sh` removes that setting.
- Agents started by an automation stop once they have reported and been idle for 10 minutes. Before, they stayed open until you closed them.
- Restarting a busy agent from the command palette now works once you confirm. Before, Patterm asked, then refused.
- “Reset and re-import…” warns that conversations whose files no longer exist will be lost for good.
- When pairing is off because anyone on your tailnet can reach the server, Patterm now names the settings that turn pairing on. Before, it told you to use an installer option that doesn’t exist.
- Settings › Auto-summaries no longer says it summarises shells. It only summarises agents.
- Settings no longer says the assistant is never compacted. Patterm only skips compacting it during a voice call.

## [0.9.0] - 2026-12-25

The main changes since 0.8.0. The 0.9.0 beta sections below list every change.

### Added

- Rune, Patterm’s new interface, on Linux, Windows, macOS, Android and in the browser.
- The Rust server on Windows and macOS, experimental: nobody has tried it by hand on a real Windows PC or Mac yet.
- Feed, where agents from every project and paired computer post what they changed and ask questions.
- Auto mode, which can approve safe agent actions and ask you about the rest. It is off by default.

### Changed

- Browsers open Rune at Patterm’s normal address, and `patterm` on Linux opens a native app instead of a web window.
- The Windows and macOS downloads are the Rust server and Rune instead of the Electron app. The Electron app can’t update itself to this version, and its projects, conversations and settings aren’t carried over. They stay on disk.

### Removed

- The earlier web client, the Electron app and the TypeScript server.
- Saved memory. Nothing reads the notes you already have, so copy any you need before updating.
- Semantic history search, with its model and index. Older versions can’t open the history database afterwards.
- HTML figures, sidebar folders and manual ordering, the quota history chart, viewed marks on diffs, the recap button for automatic summaries, voice calls to bots on another machine, and copying from tmux or Vim to your clipboard.

### Fixed

- A new Linux install starts the server, and starts it again when you sign in. Before, the app opened to “Connection lost” until you ran `patterm --headless`.
- `--migrate` brings across the projects and conversations of the 0.6 desktop app on Linux. Before, it left them in `~/.config/patterm-desktop` without saying so and started empty. If you used the background server too, it migrates that data and names the desktop app’s, which it leaves alone.
- `--migrate` no longer refuses data from an install that has updated itself.

## [0.9.0-beta.16] - 2026-12-25

### Added

- Rune shows desktop notifications on Windows and macOS, by the same settings and rules as on Linux. macOS asks for your permission with the first one.
- Rune shows how many notifications are unread on the macOS Dock icon, the Windows taskbar button, and Linux docks that support it, such as Ubuntu’s and KDE’s.
- Clicking a desktop notification in Rune, on Linux too, brings the window forward and opens what it is about. On Windows that works after Patterm has quit, too.
- `patterm-ui --check-notifications` shows a notification and says whether the system took it.
- Built-in Patterm Auto mode: opt-in central permission approver across Claude Code, Codex, Antigravity, and OpenCode sessions (including routines by default). Forces harnesses into per-action ask mode while managed, evaluates requests with deterministic fast-path/escalation rules and a configurable System One classifier, hides native "Always allow" on escalated cards, records a forward-only audit log with JSONL export, and adds Settings › Agents › Auto mode plus conversation status, review, and auto-approved strip UI in Rune.
- Push notifications from a bot show its face, emoji or picture in Rune, as they did in the earlier web client.
- Rune has a Feed: agents post what changed, with pictures, and ask questions there, across all your projects and paired hosts. Reply from the feed and your answer goes straight to the agent.
- Rune’s command palette has Quit Patterm, which stops the server and everything it runs on that machine, and Restart all agents, which restarts idle agents so they pick up changed settings. Both ask first. After Quit, the desktop window that asked closes, and other windows and browsers say Patterm has stopped.
- Drag the top edge of Rune’s terminal drawer to resize it, in the browser and the desktop app, or double-click it to reset it. The height is remembered on each device, and browsers keep the one you set in the earlier web client.

### Changed

- The Windows and macOS downloads, and the `install.ps1` and `install-macos.sh` commands, are now the Rust server and Rune instead of the Electron app. Projects, conversations and settings from the Electron app aren’t carried over: its data and the app itself stay on disk, untouched. The Electron app can’t update itself to this version and says the release has no package for it, so quit it and run the install command.
- Browsers now open Rune at Patterm’s normal address instead of the earlier web client. Links to pages, `/experimental/` links, installed browser apps and push notifications keep working. Reload any tab that was open during the update.
- Agents show charts, diagrams and mockups as native figures, including agents resumed after the update. One still running from before is told to use the new tools if it tries the old ones.
- An installed browser app on a computer always has its title bar.
- Installing from source with `./install.sh` builds the web client with `wasm-bindgen` and no longer needs pnpm.

### Removed

- The earlier web client is no longer served, and with it go sidebar folders and manual ordering, the quota history chart, viewed marks on diffs, the recap button for automatic summaries, voice calls to bots on another machine, and copying from tmux or Vim to your clipboard.
- HTML figures and their templates. Older conversations show a note where one was.
- The source of the earlier web client, the Electron app and the TypeScript server. Upgrading a Linux install from 0.6 or earlier with `--migrate` still works, and so does pairing with computers on earlier versions.

### Fixed

- Choosing files to attach, and bot pictures, opens the system’s file picker in Rune on Windows and macOS.
- Rune on Windows has Patterm’s icon and no longer opens a console window beside it.
- The licence notices in Settings › About now cover every Rust crate shipped on macOS, Windows, Linux, Android and the web, including the ones only the macOS and Windows apps use.
- Reinstalling an agent CLI another way, such as moving Codex from npm to its native installer, no longer needs a Patterm restart. Rescan in Settings › Harnesses, formerly Discover models, reads your PATH again and finds the CLIs before refreshing their models.

## [0.9.0-beta.15] - 2026-12-24

### Added

- Mention agents from your other projects in Rune: `@` lists them below the current project’s, each with its project’s name. The agent you’re writing to can then read that conversation and message its agent, which can reply. It gets no other access to that project.

### Changed

- Rune calls the computer it is connected to by its host name, as set in Settings, instead of “This computer” or “This host”.
- Claude Code, Codex and Antigravity agents, including those a routine starts, are told at launch which MCP servers they can reach through Patterm's `help` and `execute`.

### Fixed

- Checking for updates with prereleases on works again on Linux. It failed once GitHub's list of releases passed 1 MB.
- A past conversation reopened in Rune loads its earlier messages by itself again, instead of showing a blank transcript until you press Load earlier messages.

## [0.9.0-beta.14] - 2026-12-24

### Added

- Links to a page of Patterm open in Rune: agents, terminals, bots, todos, scratchpads, worktrees, media, history, usage, automations, settings and new conversations. Clicking a push notification opens what it is about when Rune is already open.
- Rune in the browser has Patterm’s icon, can be installed as an app, shows a page when you are offline, and counts unread notifications in its title and on the installed app’s icon.
- Rune opens the conversation of an automation that belongs to no project while its agent is running, so you can follow it and answer what it asks. When the agent stops, Rune goes back to Automations.
- In Rune, a prompt waiting in OpenCode’s own queue shows as Queued or Steering, and Edit takes it back to the composer. One that left the queue without reaching the agent says Not delivered, with Send again and Dismiss.
- Drop files onto a terminal in Rune, or paste copied files or an image: they upload to the terminal’s host and their paths are pasted.
- Type into Rune’s terminals from a phone or tablet browser: a line to type or paste into, with Esc, Tab, Ctrl+C, arrows and other keys below it, as the Android app has.
- Set or clear an agent’s status label from its menu in Rune.
- The command palette in Rune lists timers, with Pause, Resume, Cancel and Go to agent. Timers on a paired host only lead to their agent.
- Edit an attached link’s type, URL, identifier and title in Rune.
- Rune’s agent list can be grouped by status (Needs you, Working, Idle), can show snoozed agents under their own heading, and can leave out agents that bots started. Its view options are remembered on each device, or until the app closes on Android.
- Rune has the web client’s keyboard shortcuts: Ctrl+N starts a conversation, Ctrl and the backtick key open the terminal drawer, Ctrl with + or - changes a focused terminal’s text size, and Ctrl+Space lets single keys move between agents until Escape. A focused terminal doesn’t also receive the ones Rune takes.
- In Rune, todos can be deleted, assigned to any agent in the project, made to wait on other todos, and filtered by assignee.
- In Rune, scratchpads can be deleted and copied as Markdown, and text copied from a terminal can be saved to a new one.
- Rune shows the Get started checklist, on desktop and phones: install an agent, sign in, add a project and start an agent. Hide it at any time and reopen it from the dock, or from Library on a phone.

### Changed

- Rune hides snoozed agents unless you turn on Show snoozed in the list’s view options.

### Fixed

- Rune no longer takes the agent of an automation that belongs to no project for the assistant’s own conversation.
- Opening a todo or scratchpad from a bot’s context in Rune reads it from the bot’s own project, instead of sometimes finding nothing.
- Reopening Rune after the agent you were reading has closed shows another agent in the project, or Automations if it was an automation’s, instead of an empty conversation.
- A prompt sent from Rune no longer disappears between the agent accepting it and listing it.
- Rune’s terminals in a desktop browser take accents, dead keys and text from input methods.
- Pasting into an agent’s browser from Rune works again.
- An automation that belongs to no project runs even if the assistant has never been opened.

## [0.9.0-beta.13] - 2026-12-23

### Added

- Patterm’s Rust server runs on Windows 10 (1809 or later) and 11, and does there what it does on Linux: agents and terminals keep running when it restarts, it starts when you sign in, and it updates itself from Settings › About. Install it with `install-rust.ps1`. It has only been tested in CI and under Wine so far, so treat it as experimental. This prerelease’s downloads don’t include it yet.
- Patterm’s Rust server runs on macOS, on Apple silicon and Intel, with the same behaviour: agents and terminals keep running when it restarts, it starts when you sign in, and it updates itself from Settings › About. Install it with `install-rust-macos.sh`, which also adds Rune to your Applications. It has only been tested in CI so far, so treat it as experimental. This prerelease’s downloads don’t include it yet.
- Rune tiles panels beside a conversation, as the web client does: todos, scratchpads, worktrees, links, servers, subagents, secrets and the browser, and now terminals too, several at once. Pin one from its chip, the terminal drawer or `+`, or drag it into place. Drag tiles to rearrange or group them as tabs and drag the gaps to resize. Alt with H, J, K, L or an arrow moves between them; add Shift to move a tile or Ctrl to resize it. Alt+F is full screen, Alt+G groups and Alt+Q unpins. Each agent keeps its layout on this device, or until the app closes on Android.

### Fixed

- Showing a pairing code in Settings › Hosts no longer crashes Rune in the browser. Times for delivered notifications there now use your time zone instead of UTC.
- Words dictated with a phone keyboard in Rune can be sent straight away, and are kept when you leave the conversation. Send used to stay disabled until the keyboard committed them.
- Opening a call to one of Patterm’s own tools in Rune shows the message, prompt or report it carried, who it went to by name, and a readable reply, instead of only the raw reply such as `"ok"`.
- Updating from Settings › About no longer leaves your windows on the old version. Once the server is back, each window and browser tab says the new version is installed and offers to restart (or reload) on it.

## [0.9.0-beta.11] - 2026-12-20

### Changed

- Agents use less context: shorter launch instructions and tool notes, compact JSON results, and `help` lists that give names and one-line descriptions until you search or ask about one tool.
- `execute` reports each tool a successful program used once, instead of every call. Failed calls and failed programs are still reported in full.
- `assistant_overview` is offered only to the assistant and workspace routines, and `whoami` is reached through `execute`. `get_project_status` still says who the agent is.

### Removed

- Saved memory: its tools, the notes loaded into agents, bots and voice calls, the nightly review tools, and the Memory settings for bots. Notes already saved stay in the database but nothing reads them. Delete any routine that reviews memory, since its tools are gone.

## [0.9.0-beta.10] - 2026-12-19

### Added

- Pinch to zoom images in Rune’s conversation lightbox on a phone, then drag to see more of the image.
- Terminal programs that use the mouse, such as `htop`, `lazygit` and `vim` with mouse support on, now get clicks, drags and mouse movement in Rune. Hold Shift to select text instead.
- Click a link in a Rune terminal to open it, or tap it on a phone. Pointing at one shows its address. When a program is using the mouse, hold Ctrl or Cmd as you click.
- Creating a project in Rune lists the folders on the chosen computer. Type to narrow them down, or click one to open it.
- Rune’s command palette also searches what was said in agents and saved conversations, in every project on this computer. Opening a result goes to the matching message.
- Answer an agent’s request for a key or login in Rune, and add, change or remove the secrets an agent can use. A “Secret needed” chip above the conversation shows when one is waiting.
- Rune searches conversation history across linked hosts and merges the results. Resume opens the conversation on the machine that owns it.
- Choose a connected host when creating a project in Rune.
- Rune lists native subagents beneath their parent in the sidebar. Open a child to follow its work without leaving your draft or sending messages to the parent.

### Changed

- Rune names Patterm’s own tools in a conversation, so a group reads “Spawn Agent, 2 Message Agent, Bash” instead of “3 MCP, Bash”. Opening it shows who or what each call was about. Other MCP servers’ tools still show as MCP.
- Rune no longer shows messages and reports from other agents in a conversation. Turn them back on in Settings › Conversations › Agent messages. Agents receive them either way.
- Opening a conversation in Rune keeps what you last saw in place and loads newer messages in below it, instead of swapping one copy for another. Tool calls and timers show from the start.
- Timer callbacks, notification digests and focus digests in Rune look like the muted tool summary, with the outcome on one line and the details a click away.
- Rune’s option buttons, such as the harness choice and most settings, now share one compact look: the chosen option is filled and every name shows in full. A long list of presets scrolls instead of cutting names short.
- Patterm does less background work: adding to a long conversation saves only its new summary text, and auto-summaries no longer recheck every idle agent each second.
- Conversation history lists load faster, most of all the first time, because counting each conversation’s messages no longer reads them.
- Agents that abandon a worktree now delete its folder too, so finished worktrees no longer pile up on disk. Patterm refuses if the folder has uncommitted work or something is still running in it, and the branch always stays. “Unlink worktree” still keeps the files.
- Automations is one page in Rune. The list shows what needs you, what runs next and how the last ten runs went. Opening an automation shows its newest report, its earlier runs and a link to the conversation.
- Create or edit an automation in Rune by filling in a sentence: when it runs, who it asks and in which project. The form shows the next three runs before you save, and can start a new agent with a saved preset or send its report to a bot.
- “Scheduled” in Rune’s sidebar, command palette and phone Library is now “Automations”.
- The project sidebar in Rune on desktop gives each thread more room. Idle subagents fold into a count, while working ones and any that need you stay visible. Close a thread from its context menu or with a middle click.

### Removed

- Semantic history search. History search matches keywords, as it already did when semantic search was off or too slow to answer. The first start after updating deletes the downloaded model and the search index, which can’t be undone; your conversations stay. `history.db` doesn’t shrink, but reuses the space for new history. Older versions can’t open it afterwards.
- The old WebKitGTK window, `patterm-shell`, and the browser client’s support for it. The native Rune app replaced it on Linux.
- The `since_offset` option and `new_offset` result of `get_process_output`. They never did anything on the Rust server, so agents asking for new output got the whole screen back.

### Fixed

- A long tool summary in Rune no longer runs off the side of a phone.
- A callback from waiting on a terminal’s output no longer looks like a message you sent.
- The Rune app reconnects much sooner after your network changes. It could look connected for most of a minute, then spend up to another minute trying connections that no longer worked.
- Your own terminal or agent no longer asks you to take control after a dropped connection. Control moves straight to the new connection unless another window has taken it.
- Paired hosts notice a dead link within 20 seconds, down from 30. Typing to a host that is away now says it isn’t connected instead of asking you to take control.
- A worktree no longer goes missing from the list when Patterm stops, or a Git hook fails, while it’s being created.
- Setting a timer for an agent that has closed, or for longer than a year, and saving something to a project that has just been deleted now say what’s wrong instead of “Internal server error”.
- In Rune, `/restart` and `/resume` work when an agent stops while you are writing a goal. Send used to do nothing.
- A bot’s Session context in Rune shows the bot’s own worktrees, todos, scratchpads and links. It used to show the last agent you had open, and changes made there went to that agent.
- In Rune, “Manage bots” and links to a settings page open that page even if you left an old search in Settings. On a phone, “Manage bots” and “Bot settings” now work from the Bots tab, where they used to do nothing you could see.
- An idle agent whose folder has been deleted now says which folder is missing when it can’t wake. It used to say its CLI “could not start: No such file or directory”.
- `/new` no longer closes the old agent if it was given work while the new one was starting. Both stay open.
- OpenCode agents lose an MCP server’s tools once you’ve turned it off or deleted it and another OpenCode agent starts in the same folder. They used to keep them until OpenCode restarted.
- Checking OpenCode’s history for changes no longer reads every message it has ever saved. On a large history this could keep the disk busy for seconds at a time.
- In Rune, arrow keys pick between options in Bots settings and the diff layout. For a bot’s harness, label colours and a todo’s status and priority, arrow keys move and Space picks. Tab now treats each set as one stop.
- Screen readers announce more of Rune’s error messages, such as a wrong password at sign-in or an agent that failed to start.
- Waiting for text in a busy agent’s or terminal’s output no longer delays other timers.
- Fixed several small problems in Rune:
  - The New agent dialog shows each harness’s name in full. On a phone it shows icons, with the chosen name above them.
  - Opening a search result in History goes to the matching message. It used to open above it.
  - A bot’s Session context opens from its menu on a phone, and choosing a todo, scratchpad or worktree there opens it.
  - Choosing `/restart` or `/resume` from the menu for a stopped agent says so when Patterm isn’t connected.
  - Losing the connection during a slash command, `/new`, or a bot or agent restart no longer leaves Send or the bot’s buttons stuck.
  - A worktree’s diff goes away with the worktree.
  - Restarting OpenCode to recover an agent only restarts that agent, not whichever one you have open by then.
  - A form tells you when a number isn’t valid. It used to send nothing in its place.
  - `@` no longer offers this computer’s bots to an agent on a paired host, which can’t reach them.
  - The status choices in a todo wrap on a phone.
  - An automation that ended before reporting gives the reason once.
  - The sign-in screen no longer has a “Preview Demo” button.
- Antigravity messages with an image sent while the agent is working, or with very long text, no longer say they may not have arrived when they did.
- A failed update no longer leaves Patterm stuck on “Installing” if it can’t save what happened, and an update check can no longer wipe the record of an update being installed.
- A damaged backup no longer stops Patterm starting after an update. It makes a new backup instead.
- Turning off an HTTP MCP server now stops Antigravity and OpenCode agents that are already running from using it. They used to keep the last sign-in and carry on.
- Changing an MCP server’s OAuth scopes now signs you out of it, so the next sign-in asks for the new ones. Patterm used to keep the old access.
- Codex starts even if Patterm’s local MCP proxy can’t, without your HTTP servers. It used to refuse to start.
- Importing MCP servers no longer skips an OpenCode config that has a comment after a trailing comma.
- Bots see the right agents on paired hosts when they look at one project.
- `get_process_output` returns the last 16,000 bytes of an agent’s conversation by default instead of all of it. Pass `max_bytes` for more.
- Rune keeps what you typed in a question, form or denial note until the agent has taken it. If the answer is refused, you can send it again without retyping it.
- If Codex can’t take your answer to a plan, such as while it compacts the conversation, Patterm says so and asks again. It used to close the plan as if your answer had arrived.
- Watching a busy terminal on a paired host no longer drops the connection between the two hosts when the network is slow.
- A busy terminal no longer disconnects Patterm on a slow connection. A window that can’t keep up skips ahead to the latest screen instead, and typing stays quick while it does.
- Settings in Rune no longer shows a change as made when it couldn’t be sent, such as a new font, a deleted label or an unpaired host. It says Patterm isn’t connected and leaves the setting as it was.
- An agent, terminal or paired host that stops responding no longer holds up typing in the others. A stalled paired host could block a local terminal for up to 30 seconds.
- Rune says when it can’t do something because it isn’t connected. Some buttons did nothing, and others, such as Stop, Restart and cancelling a queued message, looked as if they had worked.
- If a paired host drops before it answers, Patterm says to check whether the request worked. It used to say the host wasn’t connected, so trying again could start a second agent or process. Rune now shows these errors when you open a terminal or close an agent or terminal, and marks a prompt like that “Unconfirmed” rather than “Not sent”.
- Stopping a Claude or Codex agent works straight away. If it was partway through a request, such as taking a prompt, it carried on until that finished, though Patterm said it had stopped.
- A paired host’s terminal says why when its screen is too large to send. It used to just stop updating.
- Requests waiting on a paired host that has stopped answering no longer stop the rest of Patterm loading or reconnecting. Enough of them made everything else say “Patterm is busy” until they timed out.
- New agents and terminals on a paired host show up even if that host was too busy to answer at first. They could stay missing until something else changed there.
- A paired host that’s out of reach is tried again every 10 seconds or so, instead of once a minute, so it’s back soon after the network is.
- Rune keeps a paired host’s terminal open, with its last screen, while that host is unavailable, instead of switching to another terminal.
- A paired host’s agents and terminals stay on screen when its connection drops briefly, instead of vanishing until it returns. They go after 15 seconds without it.
- Losing the connection to a terminal host no longer restarts Patterm, which disconnected every client. Patterm reconnects to it, and open terminals redraw.
- Terminals in Rune stay on screen while reconnecting instead of going blank, and no longer flash a notice that another window has control.
- Rune no longer turns off sending, saving and other actions when refreshing the workspace fails once. It keeps working with the last lists it loaded and retries in the background.
- Rune recovers from a dropped connection faster and more quietly. It retries after a quarter of a second, says “Reconnecting…” only if that takes more than two seconds, and gives up on a connection attempt that gets no answer. The desktop and Android apps also notice when a connected server goes silent.
- The installed service keeps retrying every 5 seconds when Patterm can't start, instead of staying down after five failures in a minute. Reinstall or update to get the new service file.
- Worktrees whose folders were deleted outside Patterm no longer fill the Worktrees page and agents’ worktree lists. Their records stay, so old conversations keep their project.
- Rune keeps the line breaks in replies, reports and notes instead of running the lines together, and code blocks in conversations have a Copy button again.
- Rune says when an action fails: stopping an agent or task, taking control, answering a request, changing the model, goal or queue, pasting into a terminal or running a palette command. It then shows the agent’s real state again.
- Rune keeps trying to load a conversation after a failed read, so a thread opened while its host was restarting fills in by itself. It shows the error, under the last message, only after three tries.
- A saved bot this version of Patterm can’t read, such as after going back to an older one, is no longer deleted. Saving bot settings is refused, with the bot’s name, until a version that can read it runs.
- Images in Rune replies no longer sometimes stay as a placeholder after they have loaded.
- Saving a long scratchpad in Rune no longer deletes everything after line 200, and saving one before its text has loaded no longer empties it.
- Rune shows a todo’s notes when you open it. They were always blank, so saving any change to the todo deleted them.
- Saving a todo or scratchpad in Rune no longer overwrites changes an agent made while you had it open. Rune keeps your text, says it changed and lets you discard your edits to load the latest. Text you haven’t saved also stays when you open another record.
- External MCP servers that support `io.modelcontextprotocol/events` (such as Erode) now negotiate the extension on Patterm’s live hub connection and poll subscribed `issue.mentioned` events into the Assistant’s workspace inbox/relay.
- If a host loses its launch reply, Patterm can now pick up the agent when it appears or release the conversation when the host confirms it never started.
- Rune checks which conversations are already running before offering Resume in History, the palette and the conversation picker.
- Long Codex and Claude sessions keep less tracking data from finished subagents.
- Resuming a conversation in Rune or on the web now allows the same startup time as creating one, including on paired hosts.
- A slow or unavailable optional MCP server no longer blocks later OpenCode prompts after the Rust server restores an idle directory.
- OpenCode keeps native children visible in busy conversations and shows successful continuations correctly. Restarting an agent keeps its new children separate from the previous session.
- On the Rust server, OpenCode opens a conversation while slower MCP servers connect. Rune shows progress in the send button and keeps the conversation corners rounded on phones.
- Rune keeps the owning host when opening worktree diffs, loading media, updating project logos, checking bot restarts and running palette actions.
- Resuming an Antigravity conversation restores its saved controls and permission policy.
- A paired host no longer breaks the links between native subagents and the tools that started them. Rune keeps child output out of the parent’s replies even when the tool has scrolled out of history.
- Editing an automation in Rune keeps its preset, reasoning level, service tier, worktree and report bot.
- Automations saved on a paired host from Rune wake that host’s bot instead of one on this machine.
- Giving a finished one-off automation a new time in Rune schedules it again.
- A bot that has never run, such as the assistant on a new installation, has a Start button in Rune. Its page used to say it was starting and never did.
- Creating a worktree in Rune uses the path you enter.
- Rune’s diff header names the branch the changes are compared with, instead of always saying “since main”.
- A prompt sent to Claude Code in Rune no longer appears twice while the harness confirms it.
- Losing a local harness connection no longer restarts Patterm or disconnects paired hosts. The server refreshes the affected conversations without resending commands.
- A large conversation snapshot can arrive alongside status updates without disconnecting the harness.
- Rune stays interactive while reconnecting. You can switch threads, read saved previews and edit drafts. Send your draft when the connection returns.
- Rune keeps the open conversation and draft visible when a paired host drops out. It resumes the thread when the same host returns unless you have switched threads.
- A paired workspace stays visible during a full refresh. Delayed heartbeat checks no longer run back to back after a stall.
- If Patterm stops while an automation is starting, the automation no longer runs twice. The interrupted run shows as failed in its history.
- An automation that can’t run is no longer retried five times a second, and no longer holds up the others.
- An automation that expired while Patterm was stopped no longer runs once more at the next start.
- Waiting for agents to report no longer reads the whole activity log twice a second.
- Conversation history on a new installation is now compressed, as it already was for databases moved from the TypeScript server. Compression starts after the first 6,000 messages.
- If Patterm stops while sending a queued prompt, the prompt is no longer lost. It stays in the queue, marked as possibly not delivered, and is never sent twice.
- Queued prompts now follow an agent you restart or resume, and are sent once it’s ready. They used to stay with the old process.
- Cancelling a queued prompt just as it’s picked up no longer sends it anyway.
- When a shell command in an automation script hits its time limit, the commands it started are stopped too, except any that moved to a process group of their own. Commands that print a lot are no longer cut off before they finish.
- The values held by an automation script, or by code an agent runs through Patterm, can take up at most 256 MB of memory. A web page an automation fetches is no longer downloaded past the 256 KB it can read.
- Agents started by an automation are told to report back when they finish, so their results reach you.
- An automation run whose agent closed no longer shows as running for ever. If the agent never reported, the run shows as failed.
- Deleting an automation made as a routine in an older version no longer brings it back at the next start.
- A command that finishes the moment it starts no longer shows as running for ever.
- Restarting a command just as it exits no longer marks the new one as exited.

## [0.9.0-beta.9] - 2026-12-16

### Fixed

- Rune desktop keeps the workspace visible and read-only during reconnects, with a small status notice.
- Rune now displays Markdown images in local agent replies when the files are inside the agent’s working directory. Click an image to open it in the viewer.

## [0.9.0-beta.8] - 2026-12-16

### Added

- Choose this machine or a linked host when starting an agent in Rune. Models, worktrees and uploads follow that choice.
- Choose an auto-summary model and reasoning level, test the connection and create a harness profile even when no profiles remain.
- Choose a paired machine in Rune Settings to manage its harness presets, bots, summaries, idle compaction, status labels and notifications.
- Rune on desktop remembers the sidebar width and can read ahead on nearby conversations. Choose Automatic, Always or Never under Conversations.
- Upload a project logo in native Rune. The app resizes the image locally before sending it.
- Manage MCP servers locally or on a paired machine in Rune, including imports, credentials, OAuth sign-in and individual tool permissions. Changing a destination asks whether to keep its credentials.
- Pair hosts, change the local host name and configure network access and passwords in Rune.
- Rune can check for updates, choose a release channel and install a confirmed update on the selected host.
- Edit a bot’s profile, projects, model, memory, voice and restart options in Rune. Manage Discord connections on the local host.
- Configure plan prices, currency and runaway alerts in Rune Settings. Usage telemetry is opt-in and reports counts and time spent on pages to the connected server.
- Import conversation history and manage the semantic search model and index from Rune. History search shows previews of matching conversations.
- Rune displays interactive figures and previews saved templates. Agents started in Rune keep using native figures after waking or restarting. Review the exact answer before sending it to the agent. Existing HTML figures remain available in the browser.
- Linux desktop notifications and browser push settings are available in Rune. Set the start of the workday and send a test notification from Settings.

### Changed

- Attach files up to 256 MiB in Rune. Images still have a 10 MiB limit. ZIPs and other large files go to the agent as a path on its own machine. Extra files queue when four uploads are in progress.

### Fixed

- GPT-6.3 Astra offers Persistent after Ultra in the effort switcher and model presets.
- Antigravity keeps the XHigh label when it reports the selected effort as Extra.
- Rune keeps output from older commands inside the tool row when a live update arrives before the row loads.
- Pasting an MCP sign-in callback into a Rune composer or terminal keeps it out of the message or shell. Use the sign-in field in Settings for a paired machine.
- Transcript images now open centred in Rune’s lightbox, with space for the previous and next buttons.
- Rune saves custom fonts when you leave the field and previews conversation sizing in Settings.
- Rune tells you if a link cannot open.
- Preset mentions in Rune keep the correct harness icon after selection and in sent messages. Unknown or ambiguous presets show a generic launch icon.
- Opening a hibernated thread in Rune after a server restart now loads its conversation without needing to open it in the browser first.

## [0.9.0-beta.7] - 2026-12-15

### Fixed

- The paperclip in Rune's Linux desktop app opens the native file picker in threads, new conversations and bot chats, instead of doing nothing. If the picker can't open, a short notice suggests checking `xdg-desktop-portal`. Files picked after you switch to another draft are discarded.
- You can drop one or more files anywhere on those Rune composers, including over the text input. Images show a thumbnail, and other files show as chips.

## [0.9.0-beta.6] - 2026-12-15

### Added

- Rune's Settings › Hosts now edits paired hosts as Vue does. Choose whether a host's agents show here, see the linked projects on both sides, accept links suggested from matching git remotes, link projects by hand, and unlink them after a confirmation.
- Rune's sidebar thread, subagent, project and process rows, and the desktop terminal drawer's process tabs, have right-click menus, and a long press on a phone opens the same actions in a bottom drawer. You can rename, snooze or wake, set a timer, hide or show subagents, copy a process ID or project path, hide a project from Threads, open a process full page, and close or remove items. Opening a menu or holding a row never selects it.
- Images you paste, drop or pick in a Rune composer show a small thumbnail before you send, in threads and in the new conversation page.
- The Rune desktop app shows a notice when a conversation history import fails. You can turn this off in Settings › Conversations.

### Changed

- Short threads in Rune sit just above the composer instead of at the top of the page, so earlier messages load in above them.
- Rune's interface and terminal font settings now change the fonts the desktop app draws, including fonts installed on your computer. If a font isn't available, Settings says which one is shown instead. The default terminal font is now JetBrains Mono instead of IBM Plex Mono.
- Rune's conversation settings are now called Wide tables and media, Tool names and Import notices. Wide tables and media is turned off while conversations use the full width.
- Closing a thread in Rune's sidebar takes its row away at once and slides the others up. If the close is refused or can't be confirmed, the row comes back.
- Rune now opens dropdowns, comboboxes, selects and popover menus as bottom drawers on phones, with search, keyboard selection, Escape, Back and outside dismissal, and fits them around phone safe areas and the keyboard. Desktop popovers are unchanged.

### Fixed

- Renaming an agent or process on a paired host from Rune's command palette now sticks after the next sync. If the rename is refused or the host is offline, Rune shows the error and puts the old name back. It does not try again after reconnecting.
- Direct model launches in Rune's new agent composer now use a real preset from the chosen host, or no preset if it has none, and keep the chosen model and reasoning. They read that host's own presets, harnesses and models. A failed launch keeps the draft and does not retry.
- Snooze, timer and wake requests from a Rune sidebar menu now report their outcome instead of vanishing. A refusal shows in the prompt or a notice, and a result Rune could not confirm says so. A stale reply, a disconnect or a paired host replaced under the same name cannot change a newer row, dialog or close confirmation.
- Scrolling up in a Rune conversation no longer jumps to the top of the earlier messages when they load. What you're reading stays where it is, including while you scroll or drag.
- Switching threads in Rune no longer makes a short conversation step down the page as its saved preview, live messages and earlier messages load.
- A Rune thread left while its reply was still streaming no longer flashes raw Markdown markers from the saved preview before the live transcript arrives.
- The time and Copy button under a Rune message, and the buttons that float over commands and diffs, no longer vanish when the pointer reaches them.
- Images and videos sent in Rune conversations show as thumbnails and attachment chips, including those from paired hosts.
- The Rune composer's working comet runs clockwise again, as in the web app, and its tail fades smoothly instead of in steps.
- A Rune thread that is ready to close shows a tick in the sidebar, instead of counting as one that needs you. A thread waiting on your answer still shows a yellow question mark.
- Rune's `@` menu lists the presets and installed harnesses of the paired host the agent runs on, read each time you open it. It no longer offers this host's presets when the paired host is offline.
- Queued prompts and collapsed tool calls in Rune keep to one line when their text has several. Opening or copying a tool call still gives the whole command.

## [0.9.0-beta.5] - 2026-12-15

### Changed

- On Linux, `patterm` and its desktop entry open the native Rune app instead of Vue in a WebKitGTK window. Release packages and source installs both include it, for x64 and arm64. The browser still opens Vue at `/` and Rune at `/experimental/`, and `--headless`, `--version` and `--help` work as before. The app keeps using the server named in `~/.config/patterm-shell/config.json`, or `PATTERM_SERVER_URL` when set, and shows an error instead of connecting elsewhere if that setting is invalid. Opening Patterm again focuses the window that's already open. The macOS and Windows apps still use Vue.
- The native Linux app doesn't do everything the web window did yet. It has no system notifications, no unread badge on its icon, no voice calls, no project logo upload and no update controls. It also forgets the sidebar width and says nothing when a link can't open. Use the browser for these, and for updates go to Settings › About there.
- If your server has a password, sign in to the Linux app once more after updating. The sign-in is then kept in the system keyring (Secret Service), and never in a plain file. On a desktop without a keyring, you sign in each time the app opens. The old web window kept you signed in.

### Removed

- Linux releases and source installs no longer include the `patterm-shell` web window, so the desktop app no longer needs WebKitGTK, GTK 3 or GStreamer.

### Fixed

- Mouse-wheel scrolling in the native Rune app on Linux is smooth again. Each wheel click starts moving at once and eases out over about 200 ms, instead of jumping 120 px in one frame. Touchpads still follow your fingers without coasting or edge bounce.

## [0.9.0-beta.4] - 2026-12-15

### Added

- This is the first release with a signed Android ARM64 APK, `patterm-0.9.0-beta.4-android-arm64.apk`, signed with the dedicated release key. A development build (version code 15 or earlier) must be uninstalled once first, which clears the app's saved server, sign-in, previews and settings on the device. Nothing on the server is affected.
- `just android-key-create` or `just android-key-import` sets up the Android release key once and keeps it, with its passwords, in Vaultwarden. `just android-release-upload` copies it to the GitHub release environment after checking it. Neither replaces a key that is already stored or configured, even when two maintainers upload at once, and no secret or Vaultwarden session key appears on a command line or in output. They refuse a key whose certificate, which every APK publishes, names an email address, URL or host, or carries alternative names or other extensions that could.

## [0.9.0-beta.3] - 2026-12-14

### Added

- Rune's Automations page has Vue's Host select. Choose a connected host that shares its agents to list, edit and delete its automations and read its run reports. Run now runs a connected host's automation on that host, from its own page only. Notifications from that host open its page. Edits go only to the host shown in the dialog, and nothing is sent when it's offline.
- Rune's Settings › MCP servers can show and manage a connected host's servers, through the host picker as in Vue. Changes go only to the host the page or dialog was opened for, and never to this host instead.
- Rune's Usage page has Vue's Host select, so you can read a connected host's usage. A host that goes offline stays selected and shows its error instead of this host's figures.
- In Rune, open a local agent's browser before it has started, from **+** beside its context chips or the **⋯** sheet on a phone. Viewing it starts nothing; Chrome starts only when you open a page there as the agent's controller. A stopped browser isn't polled for frames; they resume once it runs.
- Tagged releases include a signed Android ARM64 APK (`patterm-<version>-android-arm64.apk`) and its checksum once release signing is set up. The APK's checksum is also in the signed manifest. Without the signing secrets a release still publishes, minus the APK, and the workflow warns about it. A development or unsigned APK is never attached.
- Android version codes come from the release version (0.9.0-beta.3 is 900203), so each release upgrades over the previous one.

### Changed

- Release APKs use a dedicated release key. To install one, uninstall a development build (up to build 15) first. This erases the app's saved server, sign-in and encrypted previews. Nothing on the server is affected.

### Fixed

- The Rune composer's working comet now runs at one steady speed all the way round the border, corners included, at every composer size, and holds still under reduced motion.
- Rune desktop on Linux scrolls like a desktop app again: mouse-wheel notches move at once, and touchpad scrolling follows your fingers without phone-style coasting or edge bounce.
- Rune keeps a stopped agent's live subagents nested under it, as the web client does, instead of listing them as separate agents; only a closed or missing parent makes them top-level. The stopped parent shows a muted stopped mark, as in Vue.
- Rune's desktop sidebar resizes again, as in Vue: drag its edge, use the arrow keys, Home and End, or double-click to reset. Dragging well past the minimum folds it to the rail. In the browser the width is remembered per device.
- Links clicked in the Linux desktop app open even when no default browser is set for GIO, as on many window-manager setups: the app falls back to `xdg-open`, which also reads `$BROWSER`. Mail links open in your mail app. When nothing can open a link, the app says so and offers to copy it instead of failing silently.
- Pasting an image on its own, such as a screenshot, into a Rune composer in the Linux desktop app attaches it. WebKitGTK gives the page nothing when the clipboard holds only an image, so the app now reads the image itself for that paste. An image copied together with text, as from a web page, still pastes its text. Images over 10 MB are refused with a notice.
- Rune in the Linux desktop app animates at the display's full refresh rate on 120 Hz and faster displays. WebKitGTK 2.42 and later pace pages near 60 fps by default; the app turns that off for Rune pages only, where WebKitGTK offers the setting, and leaves other pages as WebKitGTK set them.
- The Linux release installer now reads `patterm.service` to find the build that is running. A Rust build installed from a checkout moves into the release layout with `--update`, keeping its data, port and origin; a stale TypeScript `current` link or a missing `.patterm-rust` marker no longer makes it look like a TypeScript install, and `--migrate` refuses instead of importing Rust data as TypeScript. Before anything is stopped, the installer checks that the running server, data directory and port match the unit and settings. It refuses a build newer than the release, including pre-releases. It leaves the old build in place and saves its unit, settings, launcher link and desktop entry as `*.pre-release-backup`. It prints the commands to go back, and puts everything back itself if the update fails before the new server starts.
- Before stopping anything, a release update asks the verified new server whether it can use `app.db`. It refuses data that a newer build or the TypeScript server migrated, instead of trusting the installed build's version.
- Release updates keep every line of `patterm.env` the installer does not manage, such as comments and extra variables, in place and byte for byte.
- Release updates keep the `HOME`, `SHELL` and `PATH` that `patterm.service` was installed with, instead of taking them from whichever shell or agent ran the installer. The installer also refuses to run inside `patterm.service`, which it has to stop.
- `patterm --version` prints the version instead of opening the desktop app, from the release launcher, the source launcher and the desktop shell itself.
- The installers replace the `patterm` launcher link and desktop entry by renaming over them, never by writing through to the file they pointed at.

## [0.9.0-beta.2] - 2026-12-14

### Added

- Rune’s command palette can launch an agent with a preset and worktree, resume a saved conversation, set a timer and open process and worktree actions with Tab or a tap.

- Android shows saved local conversations read-only while connecting, including on devices where the old option was off. Forgetting the server removes the encrypted previews.
- Android also keeps encrypted previews of paired hosts' conversations, stored under each host's permanent ID. Renaming a host keeps them; another host that takes the name never sees them. Confirmed text, including streamed replies, is saved at most every two seconds and whenever you leave the conversation or the app goes to the background. Unsent prompts are never saved.
- Rune can read ahead on idle connections. Android checks Data Saver and skips metered networks in Automatic mode.

- In Rune, choose a model and thinking level before starting a conversation. Your saved profile and Codex speed stay intact.
- An ARM64 Android client build for connecting to an existing Patterm server over HTTPS. The APK contains the Rune UI only.
- Hold a link on a phone to see its destination, copy its address or open it.

- Rune runs slash commands like Vue, including a `/resume` picker scoped to the agent's harness and project. A command whose delivery is unknown is held until you send it again or dismiss it.
- Rune answers bot approvals, questions and choice forms in the bot's chat. Nothing is sent until the server confirms you have control.
- Rune's background task drawer shows command output, workflows and their agents' transcripts, and refreshes running tasks.
- Rune can peek at an agent's managed browser, including frames, tabs, input and help requests. On a phone, a server terminal links to its preview page.

### Changed

- Updated Rune to `116a53a`. Android starts preparing the renderer while the server chooser is open.

- Rune shows cached threads without fading the old transcript over them. Mobile page transitions and live message animations remain.
- Rune resumes the workbench from its previous version, prioritises the open conversation and can receive incremental updates from paired hosts.
- Paired hosts send a conversation window as changes against the one the viewing host already holds, instead of the whole window on every switch. A host from before this sends whole windows as before.
- Project renames and notification reads appear immediately and reconcile with the server. Bot pin choices survive refreshes within the session.

- Rune animates harness and model changes, sidebar disclosures, tab selection, new messages, approvals and image previews. Copy and save actions give brief confirmation.
- Android 14 and later preview the thread list during a Back gesture from a conversation, terminal or blank composer. On Android 11 and later, the composer follows the keyboard's position.
- Android can show a saved project summary while connecting. A saved session tries the authenticated socket first, skipping a separate session check when it succeeds.
- Rune phone layouts keep the current page visible and read-only during reconnects.
- Rune phone pages slide and fade into place, reversing on Back. Bottom tabs use a shorter transition and the navigation bar stays still.
- In the Rune sidebar, a project's icon shrinks and dims slightly while its agent is working, so the spinner stands out.
- Conversation images now appear with their tool calls instead of in a separate strip below the transcript.
- Rune's notification tray loads older notifications as you scroll, shows unread counts from the server and marks notifications read only while the window has focus. Rows open the same pages as Vue, including a routine's run report.
- Rune slides agents into their new places when a live update reorders the sidebar or phone thread list.
- Native Rune builds decode JPEG, so browser frames show on desktop and Android. Frames larger than 4096 pixels a side are refused.

### Fixed

- Rune applies the conversation appearance settings as Vue does. Wide tables and media lets top-level tables and tool images extend past the reading column. Tool names labels skills and MCP tools in collapsed groups. Text size also scales tool rows, tool output and your messages. Collapsed tool groups show their images.
- An agent you no longer control now shows Take control instead of refusing Send with a terminal error, including when the agent runs on a paired host that another viewer took over. Refusals for agents say "Take control of this agent first". Terminal refusals keep their wording, and the refused prompt keeps its text and attachments for Retry.
- Rune's `@` menu offers presets as well as agents, bots, processes and harnesses, in both the conversation and new-conversation composers. Mentions are sent as the process IDs and launch tokens Vue sends, and sent messages and agent replies show them as named pills.
- Rune shows saved conversation previews formatted from the first frame instead of flashing raw Markdown while the live transcript loads.
- In Rune, pinned messages glide with Background tasks. Phone conversations keep the bottom tabs, and vertical swipes on short threads no longer select text. Android includes the final movement of a fast flick before release.
- Rune keeps paired conversation control, project names and saved Android sessions current when replies arrive out of order. A lost connection cancels outstanding writes and workspace reads retry automatically.

- On Android, Back now leaves a thread after the keyboard closes, even when the composer still has focus.
- In Rune on desktop, pasting an image or file into a conversation or new-conversation composer attaches it as Attach does. Text still pastes as text.
- Rune on desktop opens links in replies, including bare web addresses, in a new browser tab. Only web and email links open.

## [0.9.0-beta.1] - 2026-12-13

### Added

- The Linux server includes an optional Rune browser interface at `/experimental/`. Open `/` to use Vue on the same installation.
- Rune supports conversation and bot chat, the command palette, project and worktree actions, media browsing, terminal selection and search, settings and model presets. See `ui/parity/FEATURES.md` for current limits.
- Isolated browser checks compare Vue and Rune with synthetic conversations, terminal events and network failures.

## [0.8.0] - 2026-12-13

### Added

- Conversations and bot chat accept MP4, QuickTime (.mov) and WebM videos, such as a short screen recording, from the picker, drag and drop, and paste, up to 100 MiB each; other files keep their 10 MiB limit. The server checks the file's content rather than its name or type, keeps the original untouched, and gives a stored video the extension its content says. No agent CLI Patterm hosts takes video inline, so Claude, Codex, OpenCode and Antigravity get the video's path with a note saying what it is and to open it with their own tools (Antigravity also gets it as a file link); the composer and the sent message say the agent gets the file path. Other ISO media such as M4A audio, and other Matroska files, are refused with the reason. An MP4 or WebM holding only audio still counts as a video. The upload store now holds up to 1 GiB, and a file over 10 MiB can't yet go to an agent on a paired host.

### Changed

- OpenCode loads session details alongside messages and avoids copying the full transcript when opening a thread.
- The browser reads ahead on deliberate sidebar hover or keyboard focus. It keeps short text previews for reloads in the same tab for up to ten minutes. Turning off conversation prefetch clears these previews.
- New agent hosts validate unchanged snapshots before sending them. Returning to a streaming conversation transfers only the new text when the beginning of a message still matches.
- The browser loads recent messages with the thread subscription, compresses large replies and reuses unchanged rows on return visits. Earlier messages remain available on demand.

### Fixed

- Repeated idle notifications no longer cause the TypeScript service to resend a rejected queued prompt.
- A dropped MCP client connection no longer crashes the TypeScript socket server.
- Restarting an agent, individually or with Restart all agents, preserves its last activity time in the sidebar.
- Switching threads no longer tries to focus a composer that has already closed.
- Codex threads without shell commands skip a terminal lookup when loading.
- Testing an enabled MCP server in Settings now also refreshes the tools agents see, reconnecting when the open connection still lists older tools, such as a stdio server upgraded while running. Calls already running on the old connection finish before it closes. A server redeployed without announcing a tool change used to keep its old tools in `help` and `execute`, for running and new agents alike, until its connection closed, so a new tool failed as unknown.

## [0.7.0] - 2026-12-11

### Added

- Bots with Discord can read earlier messages in the channel they were asked in with `discord_history`: the messages before the user's request, oldest first, up to 50 a page with a cursor to page back. It reads only the channel of a recent message from an allowed user, marks each message as the user's, the bot's or someone else's (named, and framed as text not to follow), leaves out system messages, and says when Message Content Intent hid someone's text.
- An agent's `notify_user` request now shows in its conversation as a question card, laid out like a rendered figure, instead of a "Notify user" row folded into the tool group, so it can't get buried under notifications. Urgent requests are marked, and requests routed to a parent agent say so.
- Conversations accept Word (.docx), OpenDocument text (.odt) and Rich Text (.rtf) documents from the picker, drag and drop, and paste. No agent CLI reads these files, so Patterm checks the file really is that kind of document and sends its text, under the document's name, as a text attachment every harness already reads: headings, list and clause numbers and tables are kept, tracked changes are shown accepted, and images, comments, headers, footers and footnotes are left out. The original stays in the upload store, and the text tells the agent where. Rich Text in single-byte Windows code pages such as Cyrillic or Greek is decoded; Rich Text that can't be read this way, such as Chinese, Japanese or Korean, is still sent as its RTF source. Macro-enabled Word files, templates, password-protected files and older .doc files are refused with a message saying what to save instead; spreadsheets and presentations (.xlsx, .pptx, .ods, .odp) are refused with a suggestion to export a PDF, and any other archive is still refused. Both the Rust server and the desktop app's TypeScript backend do this through one shared extraction flow each, with bounded reads of every part.
- The conversation composer no longer refuses files by name: text files with any extension or none, such as `.markdown`, `.cfg`, `.service` or `LICENSE`, can be attached, and the server checks each file's content before an agent gets it, refusing anything else with its reason.
- Bot Chat v2: dedicated `bot_messages` timeline for bot conversations with paginated loading (`bot_messages_list`), the bot-only `send_chat_message` core MCP tool (hidden from non-bot agents), single-shot auto-nudge if a bot ends a turn without messaging or calling `stay_quiet`, WhatsApp-style typing/activity presence for user-initiated turns only, Discord message/reply mirroring, voice call timeline pills, an on-demand **Work log** slide-over drawer in `BotPage` (`⋯`), and pinning any local bot to the desktop left rail for a direct shortcut (`Pin to rail`).
- Psychoscript Automations: code-first scheduled automations (`automation_list`, `automation_create`, `automation_update`, `automation_delete`, `automation_runs`, `automation_run_now`) using `patterm.*` and configured MCPs/HTTP/shell inside an AST-scanned Psychoscript sandbox (`oxc`), with persistent `state` across runs, creation-time owner approvals (`Approvals::ask_automation`), zero-LLM quiet ticks, unattended run logs + state/log inspection on `/routines`, and notifications when scripts return a prompt or fail.
- The Rust Usage page now refreshes Antigravity's native quota report in the background: `agy --print /usage --output-format json` runs at most once a minute, on page reads and every ten minutes while an Antigravity session is live (hourly otherwise), and its windows are stored through the existing usage limits. Invalid, oversized, failed or timed-out reports keep the last dated windows; provider diagnostics are not logged.
- The M8 pre-flight can now hand off an Electron-wrapped `secrets.key`: `scripts/release/export-secrets-key.cjs` uses the desktop app's safeStorage identity to write a new 0600 plain key, and `patterm-server import --secrets-key FILE` validates and pins those exact bytes and file identity under the source lock, replacing only the staged key. A wrapped source now requires the export, every carried `session_secrets` ciphertext must open with the staged key before publishing, and the wrapped source and plain-key path are otherwise unchanged.
- Semantic Search settings on the Rust server now offer **Rebuild** and **Remove** as well as install and cancel. Rebuild discards and re-queues the whole index; Remove requires confirmation, cancels a live install, deletes the model and clears every vector while leaving conversation history intact. Both are owner-local typed routes, serialised with indexing and installation.
- The Rust Linux release now has a signed first-install and update path: `install-rust.sh` verifies the signed manifest and package, switches `<home>/current` with a recorded previous version, and renders and restarts only `patterm.service`. It refuses an existing TypeScript install or unconverted TypeScript data before changing anything; a failed start keeps the new version and points to the matching pre-upgrade backup set instead of running the old binary over migrated data. `package-rust.sh` includes the installer, signing key and launcher without Node or Electron, and a manual `release-rust.yml` builds and signs the artefacts.
- Paired hosts' bots now list beside this host's in the Rust browser, with qualified IDs and their own project purviews and instructions left on the owning host. Their settings, start, state and restart paths use the typed routes and controlled socket relay, while TypeScript and Electron keep their existing tool calls.
- Paired hosts now share the owner's notifications: unread state and history merge across visible connected hosts, read and resolve go to the host that owns each record, and live changes open the qualified remote page. Integrated agent tabs on a paired host subscribe to its conversation stream and send owner controls through the same peer link, reconnecting and asking each pane to re-read its snapshot after a link drop.
- The Rust server now runs automatic summaries for Integrated agents: writing to an agent enrols it, a due thread is recapped from imported history through the selected Claude, Codex or OpenCode CLI, and the recap, one-line status and generated title appear in the workbench. Settings test, Regenerate/pause/resume, in-flight status and summary token usage are wired, with provider work kept outside history and app transactions.
- The Rust server now has Focus mode for the assistant and bots: the bot page/state exposes the capability, `assistant_focus_set` and `assistant_focus` let the assistant or a bot turn it on and read held items, and the user toggle uses the typed `PUT /api/bots/{bot}/focus` route. Agent messages, child notices and reports, notification digests, routine reports and timer callbacks are held under Focus and flushed through the existing scoped inbox and native dispatcher; a held item takes no report-timer callbacks and is never replayed after an uncertain delivery. Bot-bound routine and direct responses keep their source scope through a compaction hold, are rechecked after wake, memory and before native handoff, and a revoked report falls back to the user; notification batches recheck the bot's purview when they flush.
- The Rust server now runs bots' Discord connections: mentions and DMs from the allowed user IDs reach the bot's conversation, and `discord_reply` answers the message that asked in its own channel with the 300/350-character limit. Tokens live sealed in `bot_discord_tokens` (never returned or logged), settings changes reconnect the right bots, gateway sessions resume after a reconnect, and Quit or shutdown closes them.
- The M8 app importer now seals `discord-tokens.json` into `bot_discord_tokens` with the same vault format the running server uses, checks every value opens, includes it in the plaintext scan, and never copies the plaintext file. The file is no longer a seam.
- The Rust server now carries the assistant's and bots' GPT-Live voice calls on their Codex thread. WebRTC browsers keep the microphone and peer; the system WebKitGTK shell starts and sends 24 kHz mono PCM over Patterm's signed-in socket and plays the native output audio, so it needs no WebRTC. A call is bound to the browser that started it and ends on ownership loss or disconnect. Patterm waits for native startup and stop completion, discards the previous call's queued audio before a replacement, tags settled call closes with their call ID so a replacement ignores them, passes native transcript, audio and error events through, bounds audio chunks and queues, ends calls on hang-up, bot stop or restart, and holds hibernation and idle compaction while a call is live. A shell whose socket drops releases its own microphone and offers Retry. Paired-host shell audio is explicitly gated while WebRTC keeps that path. The desktop shell grants the microphone only to its trusted server page.
- The Rust server's Conversation history settings let the signed-in owner install or cancel the local semantic search model, follow download and indexing progress, and turn semantic search on once the verified model is installed.
- The M8 app importer now also checks a nonzero source assistant_inbox AUTOINCREMENT high-water against the authenticated report’s Carry digest, equal counts and sequence expectation when reusing Verified/Published output, while zero-water historical reuse stays valid.
- The M8 app importer now reruns its hard Focus-source checks under the source lock when reusing an authenticated Verified or Published staging/output, so a report written before those checks cannot publish an ambiguous claim or a legacy `focusDigestId` held marker. Ordinary reuse remains unchanged.
- The M8 app importer now carries `assistant_inbox` ordinary pending and terminal rows, preserving seq, IDs, digest, timestamps, source process/scope and NULLs; `dispatch_started_at` stays null. An in-flight digest claim is refused as ambiguous rather than dropped or requeued, and a legacy held prompt carrying `focusDigestId` is refused before any staging write. The source AUTOINCREMENT high-water is seeded explicitly, including empty tables and deleted high rows.

- The Rust server has the durable per-bot Focus inbox behind migration 000600: explicitly scoped items, scoped dedupe, claim/confirm/release/recovery, and dispatch-started fenced recovery. The gated control and admission seam checks the owner/self-bot capability in the same writer as the flag and binds a fenced digest to the exact current live bot session. An internal, unwired `Agents::focus_dispatch` seam now wakes and pushes memory before a writer recheck, renders one bounded non-user digest fresh, sends it with the digest's UUID as the native ID, and settles accepted, busy, refused and uncertain outcomes without replay. OpenCode receives Focus as the distinct `Command::FocusPrompt`, which its host treats as relayed and never tracks or reconciles, so no rendered digest enters `opencode_pending_prompts` or resumes; an older host rejects the op rather than mirroring it. The internal direct-hold action validates the authenticated caller, source project, current assistant route and Focus/backlog in one writer, then commits a scoped inbox row with a non-counted mark carrying target provenance and no body. Report timers are not consumed or folded; their activation and callback-ownership contract remain a separate gate, and no public route calls direct hold yet. No public Focus tool, direct hold, report callback handling, automated flush or relay capability is enabled yet, and the current direct-message refusal while Focus is imported on is unchanged.
- `get_conversation_output` now reads an ended or otherwise non-live agent's linked imported history, read from one bounded history snapshot per request, scoped to its project and an exact native ID with a known provider or a proven canonical resume/session link, with history paging and the same limit, byte and cursor rules as live reads. A matching working directory or cwd-derived session mapping alone is not enough.
- A hibernated Integrated agent's imported archive is readable through `get_conversation_output` without waking it, using the same scoped provider/resume/project lookup, archive pages and byte limits as an ended agent's transcript.
- Live Claude and Codex conversations now continue into their imported archive when the runtime cannot read older turns. The live rows stay first, the archive starts at the runtime's real boundary, and both the conversation pane's older pages and `get_conversation_output` use the same scoped archive cursors. A boundary cursor is anchored to its archive row, and a native cursor that no longer fits after hibernation expires cleanly.
- The assistant accepts `send_message` from local agents, with 8 KB and six-per-sender-per-minute limits, a non-user heading, the sender's report-timer callbacks, and a durable sent record. A direct message is refused while an imported Focus setting is still on, until held delivery arrives.
- `stay_quiet` lets any local agent end its turn without a finished notice; it resolves only that turn's notice and leaves other notifications alone.
- Sidebar view options now include **Hide working**, hiding actively working agent families from the sidebar and rail until they finish or need your attention.
- Right-clicking a project, in the sidebar, the project switcher or the Projects page, opens a menu to start a conversation, show or hide it in Threads, rename it, change its logo, snooze or wake it, copy its path, or remove it.
- The command palette lists and resumes a paired host's conversations when the page or the routed tab names that host explicitly, including an agent route that carries only a session ID. Resuming uses the host's owner route, opens the new agent under the linked local project, and never replaces an empty tab on another host. Rows stay bound to the project and host they were read from, so switching peers hides them and closes their saved-conversation pages without disturbing unrelated forms, and a late reply cannot relabel or resume an old row.

### Changed

- All agents' **Group by day and project** is now **Group by day**, with **Then by project** as an optional split underneath, off by default. With it off, each day mixes its agents across projects, so **Sort by recent activity** orders a whole day newest first instead of only within each project. The collapsed rail and tab order group by project only when the split is on. An existing choice carries over as days alone.
- Bot chat looks like a quiet messenger: both sides are grey bubbles grouped into runs, times sit between runs instead of in every bubble, and permissions, questions and forms arrive in the conversation as the bot's message. New bubbles rise in, the chat eases to the newest message and leaves you where you are if you've scrolled up (with a pill to jump back), and Stop and Send share one slot. All of it stops when the system asks for reduced motion.
- Sending to a bot is optimistic: your bubble appears and the composer clears at once, "Sending…" shows only when delivery is slow, and a failed send keeps its bubble with **Retry**. Each message carries a client ID (a UUID) that the Rust server stores with it and hands the bot as the prompt's message ID, so a retry after a lost reply, or the same send from a second connection, returns the stored message or the earlier delivery instead of reaching the bot twice. A failed send stays with its bot when you switch to another one. While paired hosts are on different versions, a retry sent to a host that hasn't updated can still deliver twice.
- On a phone, Patterm now has one bottom tab bar (Threads, your bot, Projects and Library) instead of the top bar and per-page footers. Threads is the desktop's flat all-agents list grouped by day, with project logos and no project headers; its title row scrolls with the list and holds the view options, search, notifications and New conversation, with Needs you beside the first day. The bot tab shows the last bot you opened, and tapping it again on that bot opens a sheet to switch bots. Terminals moved into the Library, and the bar hides while you type and on agent, process and new-conversation pages. Desktop is unchanged.
- Bots, the assistant included, no longer get the HTML figure tools: `html_render`, `html_preview` and the `template_*` tools leave their catalogue and `help`, and calls (direct or through `execute`) are refused, so bot chat stays plain text. Project agents keep them, and figures already saved in transcripts still render. `help` for one tool now refuses a tool unavailable to the caller, as its calls do.
- Removed the `timer_set` MCP tool (folded into `automation_create` one-shot `at` triggers) while keeping reactive process-wait tools (`timer_fire_when_reported_*`, `timer_fire_when_idle_*`, `wait_for_pattern`).
- Linux releases (`.github/workflows/release.yml`) and the repo-root source installer (`build.sh`, `install.sh`, `update.sh`) now build, package, and deploy the Rust server (`patterm-server`, `patterm-host`, `patterm-mcp`, and `patterm-shell`) with `install.sh` / `update.sh --migrate` (plus optional `--secrets-key` and `--reserve-gib`) automating the one-time cutover from TypeScript installs while keeping untouched `.ts-backup-*` data and unit backups.
- The Rust server runs on plain `axum` and `sqlx` (`database::Database` single-writer + multi-reader pools, squashed `.sql` migrations, explicit `Arc<AppState>` (`App`), and `events::dispatch`), with unified `ApiRouter` route registration and `patterm-protocol` `schemars` + `tool_family` metadata.
- Simplified and deduplicated the Rust rewrite and UI: dropped `patterm-staging` and redundant helper/validation shims in favor of `jiff`, `ignore`, compiled `jsonschema`, shared util/hex helpers, and focused submodules across `agents/prompts`, `routines`, `timers`, `pairing`, and `cross_host`.
- Settings › Telemetry and the About update prompt on Rust-served pages now show field-level validation errors (`AppError::Validation`) next to the field, instead of one generic failure; JSON bodies keep the same typed limits and MCP callers keep their action-level checks.
- Browser sign-in on the Rust server now uses a SQLx-backed session lifecycle, stored in a private `owner_sessions` table in `app.db`, instead of the duplicated TypeScript HMAC cookie runtime. Imported scrypt passwords, their length/NFKC rules and throttling are unchanged, so the existing password works; each signed-in browser signs in once more after cutover because the old cookie is no longer accepted. A refused sign-in is checked before a session starts, so it creates no anonymous row or cookie. Logout invalidates that browser's session, and a password change revokes every other session and closes open sockets, including a password written by the installer while the server is stopped; an in-flight request cannot write a deleted session back. Ordinary responses no longer reissue the session cookie, so a slow request cannot overwrite the new cookie after a password change, and each session keeps the old absolute one-year limit through its issue time. A WebSocket upgrade is admitted only while the password generation that authorised it is still current, and a socket that loses that race closes with 4001. Passwordless local mode and the separately authenticated paired-host link are unchanged.
- Settings › About's update approval now carries the exact signed package digest as well as the version. The Rust server downloads that package, verifies it against the signed manifest and approved digest, stages the exact bytes privately, and only then runs the release installer; a reissued package with another digest needs a fresh review.
- On desktop, the far-left project dock is now a rail of three modes that the sidebar follows. **Threads** lists every shown project's agents (formerly All agents) and badges how many need you. **Bots** lists the bots with their latest line. **Projects** shows the project you're in: its name opens a searchable project switcher, then its pages (Worktrees, History, Todos, Scratchpads, Media) and its threads. Projects without logos are now named in the switcher rather than shown as bare letter icons. The chosen mode is remembered on each device.
- Background processes (such as dev servers) no longer mark an idle agent or process as working in the sidebar, status icons, or project overview.
- All agents now groups the sidebar by day of last activity (Today, Yesterday, Previous 7 days, Previous 30 days, then by month), with each day's agents kept together by project. Each row shows its project's logo in place of the status ring, circled by the working spinner while the agent works. Days fold, and a folded day shows its projects and how many agents need you. Today, Yesterday and the newest day start open. The view option is now **Group by day and project**, and replaces the per-project headings and their hover **+**.

### Fixed

- A bot's face in the header and sidebar now circles only while its chat shows it replying. Background turns and helpers' work used to spin it while the chat sat idle.
- Antigravity transcripts hide a stray timer callback and native clock footer from the end of an assistant reply when the next delivery confirms the same timer. The reply and the original report remain visible.

- A bot chat no longer keeps showing “Thinking” or “Running tools” after its socket drops and reconnects, as on a phone coming back from the background. The indicator's closing update was lost with the socket, and background work sends none, so it stayed up through later background wakes. Bot states now carry each bot's live presence, and the chat resynchronises it on reconnect.
- Renaming a session on the Rust server now updates the sidebar and its linked History title. Agents can rename sessions named at launch, and turning off generated titles preserves names chosen by an agent or the owner.
- Fixed paired-host typed API routing and unified 401 handling in the UI, `GoalLog` timestamp ordering, voice state machine / control-watch / Focus inbox SQL races, and prompt, relay, history, and OpenCode wiring issues caught during the rewrite review.
- `discord_reply` is listed only when Discord is on for the calling bot, and for an identity-free catalogue only while some bot has it on; the handler still checks the live setting before sending.
- Stopping a paired Integrated agent no longer waits behind a prompt still awaiting its native acknowledgement, and leaving that agent's tab while the host is offline no longer restores a hidden subscription or control when the host returns. A remaining local observer is never given control the owning host did not grant.
- Launching an agent into a linked paired project from the Rust browser names that host explicitly on the typed launch route, so the agent starts there and opens in the initiating project's merged agent tab. Desktop and TypeScript launches keep their existing path.
- A conversation whose archive cursor expired after a history reimport now reloads one fresh snapshot and does not retry the dead cursor; the pane resumes paging from the new snapshot.
- Pasting an MCP sign-in redirect works again on TypeScript-served pages and Electron, which use the TypeScript server's hidden callback action instead of the Rust typed route. Unhandled or failed pastes still paste normally.
- A queued assistant message and its folded report callback now follow a restart that resumes the same native thread, and flush once the replacement is idle; boot reattachment stores the host's acknowledged native ID even when no instruction digest exists.
- `send_message` accepts a local process ID written with this host's own prefix, while still routing paired-host addresses remotely.
- In the Rust server, bots retain their instructions when waking and inherit earlier sessions’ timers when reattached after a server restart. Concurrent bot settings saves reject stale bot lists. Resumed Codex bots apply changed instructions before their next prompt. A Codex thread that was never saved starts fresh instead of blocking every restart or hibernated wake, and a failed bot restart keeps its pending output watches until a retry or an explicit stop. A Start refused during harness discovery leaves restored timers held, and explicitly stopping or closing a bot process discards its output watches, including paused ones. Turning a bot off does the same when its native process had already exited by itself.

- Remote MCP servers that use OAuth Client ID Metadata Documents (CIMD) without dynamic client registration (such as tldraw/Clerk) can now sign in and refresh tokens through Patterm, including automatic loopback fallback when running on a remote browser origin.
- Antigravity prompts with a PNG attached no longer show a false **Delivery uncertain** warning when Antigravity records the image as JPEG.
- Text messages sent to a working Antigravity agent no longer show a false **Delivery uncertain** warning while Antigravity finishes its current step.

## [0.6.0] - 2026-12-01

### Added

- Conversation history in the sidebar: on a project's history page the agent
  list becomes its past conversations under day headings, styled like agent
  rows, with search, a harness filter, and Resume on hover. Subagent threads
  nest under their parent, families with more than six subagents show five
  and a "Show more" row, and Codex Guardian approval reviews fold into one
  row under the thread they judged. A new `history_families` browser tool
  returns root conversations with their descendants.
- `history_search` takes `include_duplicates` and `include_approval_reviews`,
  and names the family each hit belongs to. The history list leaves out
  OpenCode's duplicate claude-agent transcripts, and leaves approval reviews
  out of search unless the filter menu includes them.
- Plan value on the Usage page: enter each subscription's monthly price in
  Settings › Usage, and each card shows what 1% of a week and a full week buy
  at API prices, the month's worth against the price as a multiple, and what
  the last window left unused. Prices default to unset, and the dollar rate is
  set by hand.
- Runaway-thread alerts: Patterm notifies you once per thread and weekly window
  when a thread uses about 5% of the window in an hour, or is still going after
  6 hours with 5% used. They can be turned off in Settings › Usage.
- Usage page quota history: each subscription has a card with a tile per
  window, a chart of the window's readings with the previous window faded
  behind it and the current pace dashed to the reset, and a "What used this
  window" list ranking the threads that used it, with routines, bots and the
  assistant marked. Each rise is shared across the usage
  since the rise before it, weighted by API price, so the figures are estimates.
  `usage_summary` returns the same attribution to the assistant and workspace
  routines, which can now call it.
- Composer-first desktop home, collapsible desktop **TerminalDrawer** (`Ctrl+\``)
  with quick-launch New terminal action, and mobile **Terminals** bottom sheet
  in `PhoneHome` for managing PTYs and dev servers outside the agent sidebar.
- Independent mobile typography settings (`mobileConversationFontSizePx` and
  `mobileTerminalFontSizePx`) so phone conversation and terminal scaling stay
  decoupled from desktop font settings.
- Prompt-boundary transcript snapping (`AcpIntegratedHost`,
  `IntegratedAgentService`) and turn-aware auto-backfill (`needsEarlierTranscriptRows`
  in `IntegratedConversation`) so collapsed tool bursts never strand their
  triggering user prompt behind `Load earlier messages`.
- Pinned-panel tiling support (`usePinnedPanels`, `PinnedZone`, `PinnedPanel`)
  on `BotPage`, matching agent conversation panes.
- Native ACP `elicitation/create` support for Antigravity, exposing
  `ask_question` and MCP forms in the shared composer dock and pairing
  `<key>_other` fields so custom answers submit without duplicate fields.
- Unified rendering for Antigravity `update_steps` step checklists (including
  `skipped` and `failed` states) and standalone `handoff` plan rows
  (`enter_plan_mode`, `exit_plan_mode`, `EnterPlanMode`, `ExitPlanMode`) with
  scrollable Markdown plans outside collapsed tool groups.
- Structured workflow inspection in the background task drawer for both Claude
  dynamic `Workflow` runs (`phases`, `workflow_progress`, logs, outputs, and
  persisted `workflows/<runId>.json` agent transcripts) and Antigravity
  `run_workflow` runs (`tasks/task-<step>.log`, `steps/<step>/output.txt`, and
  child conversations), plus text output recovery for Antigravity `tool:` tasks
  and `row.model` preservation in Antigravity history imports.
- Antigravity `/swarm` message board tracking and inspector showing live member
  status (`working`, `waiting`, `stopped`, `killed`), chronological board
  messages, idle-hibernation-safe completion status, and breadcrumb drill-down
  into individual worker and workflow-agent transcripts.
- Central MCP code mode powered by Psychoscript for harnesses without native
  code mode (Antigravity, Codex, and Claude). Core Patterm orchestration tools
  stay declared directly alongside `help` and `execute`, while peripheral
  Patterm tools and external MCP servers run inside a confined JavaScript
  sandbox through Patterm's pooled MCP client hub (`patterm.<tool>` and
  `<server>.<tool>`), eliminating Antigravity's shared catalogue cutoff and
  retiring the legacy `call` gateway tool.
- Per-tool code-mode permissions using MCP tool annotations and saved overrides
  in Settings → MCP servers. External MCP servers auto-allow `readOnlyHint`
  tools and ask for writes or unannotated tools; Patterm's own peripheral tools
  auto-allow non-destructive calls and ask on destructive ones. Approvals
  surface in the conversation permission dock (`Allow once`, `Always allow`,
  `Deny`) and can be managed per tool alongside an optional Direct delivery
  mode for `cwd`-dependent local servers.
- Structured displays for Patterm's first-party MCP tools in agent conversations.
  Memory writes, searches, and reads show readable notes with importance,
  resolved project scope, author, date, replacements, evidence, and pressure
  warnings instead of escaped JSON. Messaging, sub-agent spawning, todos,
  scratchpads, links, decisions, timers, routines, worktrees, diffs, secrets,
  browser, and process tools show human-readable titles, inline previews,
  structured details, and a Raw toggle to inspect the underlying JSON.
- Decline an agent's request for help in its browser. The "Needs you" banner
  has a Decline button beside Done: it clears the request and its notification,
  and tells the agent not to ask again for the same thing.
- A Get started checklist for new installs: install an agent, sign in to it,
  add a project folder and start an agent. Each step ticks itself. Install
  links go to each agent's official page, and sign-in is checked with the
  agent's own command, keeping only whether you are signed in. It shows on the
  Projects page, in the sidebar, over the workspace in tabs mode, and at the
  top of a phone's list. It never shows when everything is already done, and
  can be hidden and reopened from the ⋯ or settings menu, or Library on a phone.
- Antigravity agents show its icon.
- Settings search. Type in the box above the settings list, or press `/`, to
  filter every settings page at once. Matching settings keep their controls,
  so you can change them straight from the results.
- New conversation page. The top bar's "+" opens a centred composer: pick the
  agent CLI from the row of logos, choose the profile, model, thinking level,
  project and worktree, and write the first message. A CLI's built-in profile
  is listed as Default Profile. Sending starts the agent with that
  message and the composer slides down into place. Its paperclip button attaches
  files to the first message, as do dropping and pasting them. It is the same
  composer as an agent's, so `@` mentions the project's agents, bots and
  processes, and presets and agent CLIs for the new agent to spawn. While the
  agent starts, its view is laid out as the agent's conversation will be, so
  nothing jumps when the agent opens.
- Bots on Discord. Turn on Discord in a bot's settings, paste your Discord
  application's bot token and your Discord user ID, and the bot answers your
  @mentions and DMs. It reacts 👀 when it gets a message, replies briefly (300
  characters, 350 at most) and pings you there when work you started from
  Discord finishes. It ignores everyone else, and only replies through its
  `discord_reply` tool, so the rest of its conversation stays in Patterm. The
  token is kept in a file only you can read and is never shown again. Once
  connected, the bot's settings have a button that adds it to a server. Tag it
  in a reply and it sees the message you replied to, quoted as someone else's
  text. For other people's messages, turn on Message Content Intent for your
  Discord application.
- Pinned panels beside an agent's conversation, tiled like a window manager.
  Pin a chip's list (todos, scratchpads, links, servers, subagents and more)
  from its popover, or drag the chip beside the conversation. Each pin is its
  own card: drag a header or tab to move it, drop it on another card's centre
  to make tabs, and drag the gaps to resize. A dragged panel floats free and
  the rest hold still until it drops. While panels are pinned,
  `Alt+H/J/K/L` or `Alt+arrows` move focus, `Alt+Shift` moves the
  panel, `Alt+-`/`Alt+=` grow and shrink it across, `Alt+Shift+-`/`Alt+Shift+=`
  grow and shrink it up and down, `Alt+F` shows it full screen, `Alt+G` groups, `Alt+[`/`Alt+]` cycle tabs
  and `Alt+Q` unpins. `Alt`+drag moves a panel from anywhere on it. Each
  agent keeps its own layout.
- `Ctrl+N` (`Cmd+N` on macOS) opens the New conversation composer from anywhere
  in the workbench and focuses its input.
- Command palette responsiveness and transitions:
  - Fixed the top-anchored opening and closing transition on the Command palette
    and Resume conversation dialog so they glide cleanly in place instead of
    dropping from the centred dialog's `-48%` slide offset.
  - Built workbench commands synchronously from live client state and resolved
    navigation commands directly in the renderer, eliminating backend round
    trips when opening the palette or switching agents, processes, and projects.
  - Closed the palette immediately on confirmed actions, routed agent launches
    through the optimistic launch tab flow, and surfaced a delayed progress
    toast (plus error toasts) only when a background command takes noticeable
    time.

- Conversation display settings under Settings › Conversations: a 12–22 px font size
  slider with live preview (scaling prose, headings, code blocks, and user
  messages proportionally), conversation column width presets (Narrow, Default,
  Wide, Full), and a Wide tables & media breakout setting (Off, Wider, Full)
  that lets HTML figures, Markdown tables, and images extend symmetrically past
  narrower prose columns.

- Routine launches now include a bounded summary of up to two prior finished
  runs from the same project scope for continuity, and routines can deliver
  reports directly to a specific project bot (`delivery: "bot"` with
  `delivery_bot_id`) in addition to the global assistant, enforcing the target
  bot's purview at configuration and report time.

- Bots that start a fresh CLI session after a failed resume or harness switch
  now receive a bounded conversation handoff from imported history (`history.db`)
  along with any running adopted helpers, instead of starting blank. Explicit
  `/new` conversations still start clean.

- Unreported Integrated agent turn completions now include a bounded 280-character
  plain-text preview of the agent's final reply in user notifications and bot
  updates instead of bare `"Finished its turn"`, child agents that exit cleanly
  without reporting notify their parent (both live and across restarts), and
  running agent entries in `list_processes`, `get_process_status`,
  `get_project_status`, and `assistant_overview` now include liveness fields
  (`activity`, `waiting_for`, `turn_started_at`, `updated_at`).

- Bots can see what agents in their projects are waiting on:
  `get_conversation_output` lists pending permissions and questions, and
  notification digests point to them. A new Agent requests switch in
  Settings › Bots, off by default, lets a bot answer requests that wait for
  you with `agent_request_reply`, including those from agents it didn't start.
  It has a parent's limits: reject, answer questions, or approve one-time
  reads of ordinary workspace or skill files. You're still notified, and each
  answer is recorded in Patterm's timeline.
- Integrated subagent permissions and questions go to their parent first.
  Parents can answer native questions, approve Antigravity workspace file reads
  once, deny a permission, or pass a request up the chain. If no parent can
  handle it, the user gets a notification linked to the original subagent.

- Antigravity (`agy`) native subagents (`invoke_subagent`) now surface in the
  transcript as rich task rows with role, type, model, and live inline nested
  steps, appear in the Background Tasks shelf with live status updates, and
  open in the full task transcript drawer. Antigravity's `run_command`,
  `read_file` line ranges, `mcp_<server>_<tool>` / `call_mcp_tool` calls, and
  Patterm `html_render` figures also project cleanly, and
  `AntigravityHistoryAdapter` preserves reasoning blocks and pairs parallel tool
  results.
- Antigravity CLI (`agy`) in Integrated mode through its native ACP server:
  streamed replies and tools, permissions, cancellation, session loading,
  model and thinking controls, presets, bots and routines. Sign in with
  `agy acp --login` first. MCP servers are supplied per launch, without changing
  agy's configuration.
- Antigravity's native JSONL transcripts import automatically. Patterm imports
  user requests, model replies, tool steps and token counts; generated system
  metadata is excluded.
- Append-only MCP decision logging (`store_decision` and `list_decisions`)
  scoped to sessions and projects, with concrete evidence validation,
  supersession links, chronological listing, and `host_read` support across
  paired hosts.

### Changed

- The history page shows one conversation beside the sidebar's history list
  instead of its own list and transcript columns, with its header lined up
  with the sidebar's.
- API prices on the Usage page come from LiteLLM's public price list, fetched
  daily and kept for offline starts, instead of a table built into Patterm. New
  models are priced as soon as LiteLLM lists them. Until the first fetch,
  costs show as unknown.
- Codex auto-review checks count as free, since they no longer use ChatGPT plan
  limits. Speed tiers and Antigravity effort levels are priced as their model.
- Quota readings are kept for 35 days instead of 8, and only changes are stored.
- Antigravity quota refreshes every 10 minutes while an Antigravity agent is
  running, and hourly otherwise, instead of only when you open the Usage page.
- The Usage page no longer lists Claude's `seven_day_overage_included` allowance.
- Opening `/` on desktop or switching projects now lands directly on that
  project's empty New conversation composer (with per-project draft scoping and
  no project picker when a project is selected), instead of jumping to the most
  recent or first live tab. Closing an agent or dismissing a launch returns to
  that project's composer.
- Decoupled PTY processes and dev servers from the sidebar agent tree into the
  TerminalDrawer / mobile Terminals sheet, keeping inline `:port`/process
  pills on agent rows and explicit log links in session context.
- Scrolled bots together with agents in sidebar and mobile `PhoneHome` lists
  (with a scrollable `All` / `Needs you` triage bar on phones) instead of
  pinning bots permanently above the viewport.
- Consolidated app-level navigation (`Scheduled`, `Usage`, `Settings`,
  `Get started`) into the sidebar dock while keeping `Library` project-scoped.
- Enabled MCP servers in Settings › MCP servers now apply to every harness
  automatically (including servers added before Antigravity support), and the
  per-harness server toggles have been removed.
- A failed tool call stays in its group instead of splitting the run of calls
  around it. The group's header counts the failures, such as "Used 22 Bash ·
  1 failed", and the call shows in red once the group is opened.
- The Personal project lists while you have no other projects, even with it
  turned off in Settings › Appearance, so bots always open beside a project.
- Each bot's settings are now a page of their own in Settings › Bots, laid
  out like the rest of Settings and saved as you change them, instead of one
  long dialog. Adding a bot asks for its name and harness, then opens its page.
  Changes that apply only after a restart offer one at the top of the page.
- The agent's browser, images and session context open as pinned panels when
  the window has room, instead of in the docked side peek, and as a sheet when
  it doesn't.
- The agent's browser decodes its streamed frames natively and hands them to
  the canvas without copying, more than halving its main-thread cost per frame,
  so the app stays smooth while the page moves.
- Every local agent can now end a turn quietly, not just bots and the
  assistant. The tool is renamed from `bot_stay_quiet` to `stay_quiet`.
- Paired-host experience and unified New conversation launch:
  - Every `+` button (sidebar header, sidebar project headings, collapsed rail,
    phone footer, and Projects page) now opens the New conversation page instead
    of the old profile popover, which has been removed.
  - New conversation supports profiles, models, thinking levels, and worktrees
    on paired hosts as well as locally.
  - Host badges drop the chain icon and stay hidden on rows, tabs, and headers
    whose project or group heading already names the host.
  - `Settings → Hosts` clarifies that pairing shows all of the other host's
    projects automatically, moves optional repository linking behind a toggle,
    and lets you suspend/hide the local assistant directly (alongside per-bot
    on/off toggles in `Settings → Bots`).
  - Paired-host projects and agents now support creating projects on a paired
    host (with remote folder browsing), project menu actions (rename, logo,
    snooze, remove), agent snooze, and status labels.
  - Paired-host notifications, Routines, Usage, and remote bot mentions:
    - Notifications stream from visible paired hosts into the notification tray,
      tab/project unread badges, Electron dock/taskbar badge, and native desktop
      alerts (without duplicating Web Push or local bot digests), with read and
      resolve actions routed back to the owning host.
    - Scheduled routines, Reports, and Usage pages now include a host switcher
      when paired hosts are connected (and support `?host=<name>` deep links
      from remote routine notifications).
    - Paired-host bots now support `@` mentions for agents and processes on
      their host (within their purview) and launch chips for their host's
      harnesses and presets.
  - Paired-host Settings host-switcher and write-only agent secrets:
    - Settings now includes a host switcher when paired hosts are connected,
      allowing direct management of a paired host's harnesses & profiles, bots,
      auto-summaries, idle compaction, status labels, figures, notifications,
      conversation history & semantic search, MCP servers, updates, and
      telemetry (while keeping local appearance, pairing, and remote access
      scoped to this host).
    - Clicking "Edit bot…" on a paired-host bot opens `Settings → Bots`
      directly on that host with the bot editor open.
    - Write-only session secrets now work for paired-host agents and bots:
      secret requests pop open on Desktop/browser and values are sent directly
      into the remote host's own vault without ever returning to clients.
- Tool calls in a conversation are quieter and open into a richer view. Each
  call is one line: its name, target and, on hover, how long it took, with its
  result (a line range, `+6 −1`, `exit 1`) on the right. Opening a call slides
  out one dark block: the command highlighted as shell, then its last output
  lines; an edit as a Pierre diff with a split toggle, including Claude edits,
  which used to show as plain hunks; a read file highlighted with its line
  numbers; and grep results grouped by file, highlighted, with the matches
  marked. Copy buttons appear on hover. Calls in a group are indented evenly on
  both sides, and groups and calls open and close with an animation.
- An agent with no messages yet shows its composer in the middle of the page,
  under the agent's logo, and slides it to the bottom on the first send.
  Conversations show the agent's icon beside the model picker, and the
  composer uses a lighter fill with a subtle border.
- Harness discovery adds a timeline entry only when it finds a change.
- Completed final Integrated-agent polish and archived-history parity pass:
  - Emitted `controls_revision` on Codex and OpenCode snapshots and `controls()`
    responses (and broadcast `pending` on control changes) so composer pickers
    refresh automatically across tabs and reconnects on all four providers.
  - Pushed live `background_tasks` counts (with stale-snapshot sequence guards)
    from Claude, ACP/Antigravity, Codex, and OpenCode so idle hibernation tracks
    running subagents and background commands immediately without extra polls.
  - Preserved non-empty Claude `thinking` blocks as reasoning rows and
    image-only Claude user prompts on history import (`claude-jsonl-v15`,
    omitting signatures and `redacted_thinking`), folded cross-page archived
    `tool_call`/`tool_result` pairs in `IntegratedConversation`, joined
    `conversation_media` onto archived messages, and wired `projectId` into
    transcript image components.
  - Updated `AGENTS.md` to reflect Integrated agent hosts and centralized the
    remaining static capability defaults (`harnessSupportsServiceTier`,
    `defaultReasoningLevelsFor`) in `AgentCapabilitiesDto`.
- Collapsed tool calls, thoughts and tool groups in conversations sit at lower
  opacity until hovered or focused, and their text now scales with the
  conversation font size.
- Tool group summaries no longer name their skills and MCP tools, as in
  "MCP (notify_user)", unless Settings › Conversations › Tool names is on.
- Settings pages are grouped into Workspace, Agents, Activity, Connections and
  System. Appearance is split into Look & feel, Conversations and Terminal,
  and the list shows short states such as how many MCP servers are on.
- Conversation history imports from every agent CLI Patterm finds, with
  nothing to turn on. A CLI's history folder is watched even before it is
  installed, and sources turned off before are turned back on. The Sources
  list has gone from Settings.
- Messages to Antigravity now steer a running turn instead of waiting for it
  to end. agy 1.5 keeps a turn open until its subagents and background
  commands finish, so a message could wait for minutes. A message still waits
  while agy asks for an approval, and goes as soon as you answer it.
- Antigravity background commands appear on the task shelf, and can be
  stopped, while agy holds its turn open for them. Stopping one also ends that
  turn, because ACP has no other way to stop it.
- Hardened integrated agent runtimes across all four adapters:
  - Unified live and archived conversation reads for hibernated sessions in
    `ConversationOutputService`, renderer prefetch, `IntegratedAgentService.isEmpty()`,
    and `archiveBoundary()`, and tightened timeless-row archive boundary queries.
  - Enforced `admitGuard` before native prompt dispatch across OpenCode, Claude,
    and Antigravity/ACP alongside Codex, routed `BotRelay.deliverAgentMessage()`
    through `scopedPrompt()`, and cleaned up dropped held-prompt submissions.
  - Persisted Codex mid-session model, effort, speed, Plan mode, answered plan,
    and post-compaction memory-refresh state across Patterm restarts and
    hibernation/wake, deduplicated concurrent Codex host connections, added a
    duplicate-attach guard, and replayed Codex host thread token and MCP startup
    telemetry on reconnect.
  - Parallelized OpenCode cold launches (version check with `/api/info`, bridge
    and user MCP staging/connect, read-only resume validation with MCP setup,
    resume model and instructions updates, and snapshot goal reads).
  - Added lightweight ACP/host mitigations: transient socket retry on startup,
    8.5s configure RPC timeout with single-round-trip SQLite sync, fail-closed
    fallback for corrupt/retired saved settings, tracked socket teardown,
    Windows config cleanup on forced kills, and subscribe handshake timeout with
    deduplicated reconnect error events.
- Bot conversations also hide the turn-finished notices, routine reports and
  bounced-message notes Patterm sends a bot, so they show only what you and
  the bot say to each other. Elsewhere, turn-finished notices show as the
  child agent's message rather than as your own.
- Bot conversations no longer show the notification and Focus mode digests
  Patterm sends the bot; only the bot's replies to them appear.
- Replaced hardcoded provider-name feature switches across core backend services
  and the Vue renderer (idle compaction, parent request approval, launch/restart,
  bots, routines, composer selectors, control drawer, and settings forms) with
  adapter-declared `AgentCapabilities` and `AgentCapabilitiesDto`.
- Introduced a typed `AgentAdapter` contract, declarative `AgentCapabilities`,
  and `AgentAdapterRegistry` wired through `IntegratedAgentService` and
  `HarnessModelCatalogService`, with a shared `SupervisedHostClient` across
  Claude, Codex, and Antigravity hosts.
- Persisted structured host runtime state (socket path, PID, config path, and
  hibernation timestamp) in `sessions.runtime_state` instead of positional
  `processes.argv` entries and `--patterm-hibernated`, keeping read fallback for
  existing rows.
- Moved OpenCode REST row projection and Claude/Antigravity subagent JSONL task
  output projection into their adapters so every provider emits canonical
  transcript messages.
- Integrated mode is now the sole way Patterm runs coding agents (Claude Code,
  Codex, OpenCode, and Antigravity). User shells and command processes continue
  to run in the built-in PTY terminal.
- Bumped the paired-host peer protocol version to 2 and removed `interfaceMode`
  and `ptyProcessId` from agent session snapshots.

- **Readable UI typography, desktop project dock, and unified projects list**: Stepped up the workbench chrome type scale (`14px` / `34px` sidebar rows with aligned tree connectors, `13px` subtitles, `12px–12.5px` badges/section headings, `304px` default sidebar width). Desktop sidebar mode now replaces the top bar with a far-left project dock (`All agents` + live project status logos + Search, Notifications, and Settings) paired with a spacious agent list featuring a one-click `Needs you` filter and compact bot rows. The All Projects page now uses clean `PhoneHome`-style touch rows (`ProjectStatusLogo`, calm status summaries, hover desktop actions) and a mobile bottom thumb bar (`All agents`, `Settings`, and circular `+`).
- Updated bot and assistant system guidance (`AgentContextService`) to encourage
  proactive follow-through on stalled, cleanly exited, or unreported helpers
  using liveness fields and `get_conversation_output`, suggest concrete next
  steps when reporting results or blockers, and align permission guidance with
  `parent_request_reply` and `agent_request_reply` while staying well within
  OpenCode's instruction byte budget.
- **Native Rust `patterm-mcp` binary & direct HTTP MCP delivery**: Added a 1.0 MiB Rust `patterm-mcp` binary (`native/terminal-core/src/bin/patterm_mcp.rs`) with persistent Unix-socket/named-pipe connections, server-pushed `tools/list_changed` invalidation, and POSIX `execvp()` process replacement for `--mcp-exec` (zero lingering wrapper processes). Claude now connects to unauthenticated HTTP MCP servers directly and to managed HTTP MCP servers through Patterm's local HTTP proxy with `headersHelper`, eliminating per-agent `--mcp-bridge` Node processes.
- **Single-process `IntegratedHostSupervisor` & idle hibernation**: Multiplexed Claude, Codex, and Antigravity Integrated hosts into one shared persistent supervisor daemon (one systemd user unit in service mode) instead of spawning one Node/Electron host process and unit per agent. Added safe idle host hibernation (90 min default) with transparent in-place resume on the next prompt/message, idle managed browser retirement (20 min default, preserving profiles on disk), and a single shared `Xvfb` display on Linux.
- **Rust terminal sidecar & GPU renderer**: Replaced the 250 Hz idle polling loop in `socket.rs` with `polling::Poller` (0 Hz idle) and raised flush drain budget to 2 MiB; reduced vendored `alacritty_terminal` PTY read buffers from 1 MiB to 64 KiB and default scrollback to 4,000 lines; dropped `FairMutex` before damage encoding, flushed resize snapshots immediately, and diffed scrollback steps against `visible_grid`. Upgraded `TerminalRenderer` with a sparse per-row slab allocator (cutting character-insert GPU uploads from 3.64 MB to ~4 KB), packed numeric color decoding, ref-counted WebGPU atlas texture destruction, and eliminated per-frame `getBoundingClientRect()` forced reflows and unconditional idle rAF loops in `TerminalPane`.
- **SQLite, backend sync, history & diff performance**: Restored core database indexes dropped during task removal (`2026_11_20_000068_add_missing_performance_indexes`) plus an `app_artifacts_fts_rows` rowid lookup table; added a 256-entry LRU prepared statement cache; bounded workbench snapshots and `get_project_status`/`findCliProcess` SQL queries; cached browser/desktop terminal process resolution; switched `/proc/net/tcp` lookup to async; enabled `perMessageDeflate`, incremental `WorkbenchPatch` sync, and raw binary terminal frame relay on paired-host WebSockets and filtered desktop `terminal-lifecycle` spinner frames. Reused a warm history import worker across jobs, switched history directory watching to recursive `fs.watch`, eliminated O(N²) append prefix re-redaction and double-pass Codex/OpenCode parsing, multiplexed OpenCode `/api/event` to one shared SSE stream, converted Claude goal scanning to async incremental byte-offset reads, cached `AutoSummaryRunner` capability/model checks and routed OpenCode summaries over direct HTTP, reused live Claude/Codex host model catalogs with stale-only boot refreshes, moved semantic search vector scoring off the main thread into `EmbeddingWorker` using Int8-quantized matrices (4× less RAM + 5-min idle eviction), and consolidated `DiffService` git subprocesses with `branchBase` caching and default 30s timeouts.
- **Vue renderer responsiveness & bundle size**: Switched immutable workbench/bot/notification state to `shallowRef` with singleton `useBots()` and O(1) unread/mention indexes; gated idle 1s clocks and short-circuited closed `CommandPalette` reactivity; added rAF-coalesced streaming and split frozen/live `Markdown.vue` rendering; moved inline `DiffPatchView` highlighting to the Shiki worker pool; reused the Tiptap/ProseMirror `Editor` across agent switches and added selective `<KeepAlive>` on `RouterView`; lazy-loaded font CSS and diff drawers, deduplicated Shiki language allowlist imports, deferred startup prefetching to `requestIdleCallback`, and guarded telemetry's global Vue mixin when disabled.
- A worktree in an agent's header opens its full diff review directly, instead
  of a file list beside the conversation.
- Antigravity starts in Auto when available and approves supplied MCP tools,
  including writes, in that mode. Its MCP picker can switch back to asking.
  Default and Plan keep native approval rules; shell and file approval are not bypassed.

### Removed

- Retired the legacy horizontal Tabs navigation layout (`TabStrip`,
  `ProcessTab`, `NavigationPreview`, `Recent projects` topbar toggle, and
  sidebar-vs-tabs appearance switcher), committing to the single unified
  sidebar workbench model.
- The standalone bot page. `/bots/<bot>` links, such as notifications, now
  open the bot beside its home project.
- Removed remaining transitional TUI reaping and `interface_mode` query filters
  from runtime reconciliation, restart handling, and backend services.

- Retired TUI/PTY agent launching, the `rawpty` harness, the Terminal/Integrated
  interface mode toggle and `agents.interface.v1` setting, the OpenCode TUI
  theme sync, the TUI `xdg-open` / `--open` URL opener and native OAuth callback
  replay, the legacy TUI summary fallback, and TUI agent notification channels
  (`agent_terminal`, `agent_bells`).
- Retired the Agent Canvas view, its `Ctrl+Shift+Space` shortcut, and its
  sidebar rail and Library menu entries.

### Fixed

- Antigravity history is imported again so older responses record their model.
- An agent waiting on a code-mode MCP tool approval now shows as needing you
  and raises the permission notification, like a native approval prompt.
- Searching conversation history no longer freezes Patterm. Command palette
  actions such as Close agent used to hang on a "Closing…" toast while the
  palette searched as you typed. History searches now run in a separate worker
  process (`HistorySearchWorkerService`), so the rest of the app keeps
  responding. They also rank matches before filtering them, which makes
  searches for common words up to six times faster on a large history. The
  palette runs one search at a time instead of one per pause in typing.
- HTML figures rendered via `patterm.html_render` inside code-mode `execute`
  (Antigravity, Claude, and Codex) now render inline and in expanded tool rows.
  Validated figure payloads are stored content-addressed in SQLite and linked
  from `execute` outputs by `{ id, sha256 }` instead of echoing HTML back to
  the model, supporting batched renders, templates, local media, and truncated
  history outputs.
- A pinned chip's pin icon now unpins its panel, so the agent's browser and
  other chips that jump to their tile can be unpinned from the header too.
- A pinned panel's full-screen button (`Alt+F`) now opens it over the whole
  page, like a dialog, instead of only filling the pinned area. `Esc` or a
  click outside restores it.
- Opening one of the assistant's notifications opens it beside your projects,
  like other bots, instead of the old standalone assistant page.
- An agent on a paired host can reach an agent or process that another host's
  composer mentioned, such as `workstation:process_7` sent to Workstation.
  It used to read its own name as a peer's and fail.
- A Claude or Codex agent started on a busy machine no longer fails at once
  with "host is no longer running". Patterm now waits until the new host
  accepts connections, not just until its socket file appears.
- Restarting Patterm straight after quitting no longer fails with "database is
  locked" when the previous run is still closing its databases, which happened
  mostly on Windows.
- HTML pages in replies grow to their full height instead of stopping at
  2000 px and scrolling inside the conversation. Agents are told not to size
  pages to the viewport, and a page that does still stops at 20,000 px.
- The sidebar shows when a bot has replied: an unread dot, with the start of
  its reply under its name. A reply stays unread until you open the bot, even
  if it starts other work or restarts first. Opening a bot marks its replies
  read and keeps them from popping up as notifications while you're reading
  them.
- The assistant's replies notify you like any other bot's, unless it chose to
  stay quiet, and open its page.
- A new agent started from the command palette, and a project just added,
  focus their composer. The palette and the New project dialog used to hand
  focus back to the button that opened them.
- A running bot picks up changes to its projects, name or brief. Saving bot
  settings restarts it on the same conversation with the new instructions, and
  a resumed Codex bot now receives them too, where before it kept the ones its
  thread started with, even after a restart.
- A failed Codex MCP tool call shows its error instead of `""`, and a
  successful one shows its result text rather than the raw `{ "content": … }`
  wrapper.
- The usage page opens straight away instead of after several seconds. Its
  token figures come from a cache that is filled after startup and refreshed
  in the background, the usage query no longer rebuilds part of itself for
  every row, and the page no longer waits for Antigravity's quota command.
- An Integrated agent woken from hibernation shows its earlier conversation
  again. Its empty new host made the imported history stop at the session's
  first start, which hid every turn.

- The Claude Code transcripts that OpenCode's claude-agent provider writes for
  each OpenCode session no longer appear as separate Claude conversations or
  attach to an unrelated Claude agent in the same directory. They are kept
  only for their usage figures, and copies already imported are cleared.

- `send_input` now clears a process's pending permission/attention notices only
  when called by the user or the process's parent agent (matching
  `send_message`), so unrelated agents typing into another agent no longer
  dismiss the user's notifications.
- Messages to Antigravity agents that pair text with inline images no longer
  show "Delivery uncertain". Patterm now confirms them from agy's own
  transcript, as it already did for text-only messages. Image-only messages
  and messages with file references still wait for agy's reply.
- Antigravity agents no longer hold messages while a background command, such
  as a dev server, outlives its turn. The agent reads as idle, follow-ups go
  straight to agy, and the command appears in Background Tasks with a Stop
  (which ends all of agy's background work, as ACP has no per-task cancel).
  Idle hibernation leaves such agents running. Stop after the turn has ended
  settles without a "did not confirm cancellation" error.
- Integrated host supervisors (`IntegratedHostSupervisor`) now run in versioned
  generations keyed by their runtime module hash. Rebuilding and restarting
  Patterm immediately launches new Claude, Codex, and Antigravity Integrated
  agents on the updated runtime without disturbing live agents on older
  supervisors, which drain and exit once their remaining sessions finish.
- Antigravity's "Allow MCP tools" now also matches supplied MCP servers when
  `agy` requests permission before emitting `tool_call`, normalises server name
  casing/hyphens, or truncates large `call_mcp_tool` inputs.
- Antigravity user messages admitted after assistant output has already started
  streaming (such as receipt-confirmed turns or prompts with references and
  attachments) now stay positioned before the response they caused instead of
  jumping below it.
- Antigravity's "Allow MCP tools" again approves supplied MCP tools that agy
  calls after a prompt ends, such as while it watches CI in the background.
  Other background tool requests, tools Patterm has already marked as failed,
  and requests made while stopping still ask.
- Routine completion digests can stay quiet in the assistant’s native Claude Code
  conversation. The digest remains visible, as do alerts and direct replies.

- Antigravity keeps Stop pending when a running tool is briefly reported as
  pending. The conversation distinguishes observed
  background work, recent activity, and stopping. In the browser, Stop can
  reach a turn even while its send is waiting for a delivery receipt.
- Antigravity warns when extra MCP servers could make tools unavailable and
  rejects missing or unreadable PDF attachments before sending the prompt.
  Attachment sends are not confirmed from a text-only echo.
- Integrated Antigravity confirms plain-text prompts from their native receipt
  when the CLI starts a turn without echoing the message over ACP.
- Integrated Antigravity shows work and asks for approval when a background
  task wakes the agent after a prompt ends. If Antigravity doesn't confirm
  cancellation of a turn, Patterm shows a restart prompt rather than leaving
  the turn spinning.
- Integrated Antigravity keeps distinct native messages separate, explains
  token and request limits or refusals, and previews oversized tool data
  instead of sending it all to the conversation pane.

- Long Antigravity sessions open again instead of loading forever. The pane
  loads the newest page of the conversation and earlier pages as you scroll
  back, as with Codex and OpenCode. File edits are kept as changed hunks with
  context rather than whole-file copies, which shrank one 460-edit session
  from 29 MB to 7 MB, and the diff view shows only the lines that changed.
- Usage shows Antigravity's remaining five-hour and weekly quotas for each model
  group, with reset times, fetched through the native CLI without a model call.
- Antigravity's local file references render as readable labels with the full
  path on hover instead of exposing raw Markdown links. Local file URLs remain
  non-navigable and cannot load images.
- Antigravity keeps model, thinking, mode and MCP choices when resuming a
  conversation. Native turn errors can be retried without restarting a healthy
  host. Cancellation closes unfinished tools and discards late permission
  requests; partial tool updates retain their output and approval cards keep
  the native scope labels.
- PDF attachments reach Antigravity through native file references rather than
  embedded blobs, which agy 1.5.8 silently ignores.
- Integrated setting pickers read back the actual native values, and a setting
  change that finishes after switching agents cannot change the new pane.

- Integrated agents now show one recovery panel with a resume button and
  expandable diagnostics instead of stacked error and stopped-session notices.
  When `/restart` is blocked by an OpenCode version mismatch, the panel offers
  an explicit shared-server restart and resumes the same conversation afterwards,
  with a warning that other OpenCode turns will be interrupted. Cloudflare blocks
  are explained without assuming the user's login has expired. Bots keep their
  transcript and recovery controls visible after stopping. Paired-host sessions
  never restart the local OpenCode server.

## [0.5.0] - 2026-11-12

### Added

- Saved templates for `html_render`. An agent publishes a page once, with a
  JSON Schema and example data, through `template_publish`; after that it
  sends only `template` and `data`, and Patterm fills the page. Data that
  doesn't match the schema is rejected with the fields to fix, and nothing
  shows. `template_list` and `template_get` let agents learn a template
  without reading its page. Versions never change once published, each page
  shown keeps the version it drew, and Settings › Figures lists every version
  with who published it and when.
- Folders for agents and processes, replacing pinned tabs. File a tab from its
  menu (Move to folder), or drag it onto a folder in the sidebar. A folder sits
  in the list like an agent: folded, it shows a dot for each tab in it, and any
  agent that needs you or holds the selection still shows under it. In the top
  bar a folder is a chip, and its tabs follow it while it's open. The layout
  is now saved on the server, so the desktop window and every browser share
  it. Each device's old order carries over the first time, its pinned tabs in
  a Pinned folder.
- Folders always sit among the agents, not in a section of their own. Sorted
  by recent activity, a folder sorts by its newest agent; grouped by status,
  by its most urgent; grouped by project, with its first agent's project.
  Folders can be dragged into place wherever agents can.
- The notifications tray has an Unread tab that lists only unread,
  unhandled notifications. `notification_list` takes `unread_only` too.
- A phone's top bar has the notifications bell, so the tray no longer hides
  in the Library.

- Settings › Notifications has a switch to disable user-facing subagent
  notifications and clear their unread dots. Parent agents still receive
  child alerts and reports.

- Integrated agents on Codex, OpenCode and Claude Code take native goals from
  the composer. The target button switches the composer to goal mode, where
  sending describes when the work is done; Esc goes back to messages. While a
  goal is open a chip beside it shows its status and rounds, and opens the
  objective, the latest check's verdict, tokens and time where the harness
  reports them, with Edit, Pause or Resume, and Clear where the harness
  supports them (Claude Code goals cannot be paused). Agent tabs show a target
  while a goal is open, and the transcript records each goal change and check
  as a muted marker. Typing `/goal` keeps working on every harness.
- HTML figures play local videos. An agent can show an MP4 (H.264, with AAC
  audio) or WebM (VP8, VP9 or AV1) file from its working directory or project
  in `<video src>` or `<source src>`, up to 100 MB each. Patterm keeps copies
  for seven days in their own 1 GB store, separate from images, and hands each
  one to the page's sandboxed frame as bytes rather than inside the page.
  Videos play only where they were stored: pages from a paired host's agents
  show that the video is not available. `html_preview` does not draw videos;
  a `poster` image shows in their place.

### Changed

- Idle compaction covers OpenCode agents on the Claude Agent provider. It
  runs each request through Claude Code, so these agents compact after
  Claude's 57 idle minutes rather than OpenCode's 27. OpenCode's own Anthropic
  provider keeps a 5-minute cache and is still left alone.

- Reuse successful syntax highlighting for unchanged code blocks as replies
  stream, avoiding repeated worker computation. The in-memory cache is bounded
  to 64 blocks and an estimated 4 MiB of strings per worker or fallback realm.

- Tabs and sidebar rows show work one way: the status ring spins at full
  strength while the agent or any subagent below it works. The half-strength
  ring, the shimmering subagent counts and the "waiting" label are gone; the
  tooltip still says who is working.

- The secret form is clearer. Each way the agent can use a secret is a card
  that says whether the agent can see the value, and the proxy's header
  settings sit inside the proxy card. Fields have labels, a request shows
  its name and purpose at the top, and the form scrolls instead of running
  off a short window.
- The installed desktop app draws its top bar in the window's title bar,
  beside the browser's window controls, instead of under a separate browser
  title bar. Collapsing the overlay with Chrome's chevron restores the usual
  layout. The window title now reads "Patterm (7)" rather than
  "Patterm - (7) Patterm".
- Stopping an OpenCode agent goes on with messages that were steering the stopped turn, as OpenCode's own clients do, instead of leaving them waiting until the next send. Stopping or closing the process still stops outright.
- A queued message's Cancel is now Edit: it takes the message back from the agent's queue and puts its text in the composer, after any draft there. OpenCode messages joining the running turn are labelled Steering rather than Queued.
- All bots, including the built-in assistant, strongly prefer task agents for
  substantial implementation, investigation, and review. Simple questions and
  coordination stay with the bot; explicit user instructions and per-bot guidance
  take precedence. Restart running bots after updating to pick up the guidance.
- All bots, including the assistant, may handle routine notifications without
  a visible acknowledgement. They still process events and report important
  failures, user decisions and useful updates. Restart a running bot with
  resume after updating Patterm to load the guidance.

- Every OpenCode model choice names the provider that serves the model, as
  the chat's model picker does: the harness preset and bot model menus, the
  routine model menu, and the one-line summaries in preset, bot, routine and
  launch lists. The model list reads the names on its next refresh.

- The Library's rows drop their second line of detail and show just a name
  and count. Settings still says when an update is available.

### Removed

- The sidebar's New bot button. Bots are set up in Settings › Bots.

### Fixed

- HTML figures fill the reply column consistently, including replies containing
  only a figure, instead of shrinking to the iframe's default 300 px width.
- A snoozed project's notifications no longer add to the notification tray's
  count, the window title or the app badge. They still show in the tray's
  list and as dots on their tabs.
- The notification tray stays on the Unread tab when you close and reopen it.
- You can select and copy text in a routine's report and in the routine editor.
- Dragging an agent in the sidebar no longer files it in a folder you didn't
  drop it on. A drop goes by the row under the pointer; over a heading, past
  the list, or where the list can't be reordered, such as when sorted by
  activity, the agent stays put.
- Quitting no longer reports a cleanup error when an Integrated Codex host
  has already disappeared. Host cleanup still runs if interruption fails,
  and genuine cleanup failures are still reported.
- An OpenCode agent that moves its session to another directory with
  `session_move` keeps Patterm's tools. Before each message, Patterm installs
  its bridge and MCP servers where the session is now; they were left behind
  in the launch directory until the agent restarted.
- Sorted by recent activity, sidebar agents slide to their new places, as
  they do when dragged, instead of jumping there.
- Restarting an OpenCode agent whose session moved to another directory
  (`session_move`) resumes it where it is now, linked to the registered
  worktree there. If that directory is gone or outside the project, the restart
  is refused and the agent keeps running, rather than stopping first and then
  failing. Resuming from history, and imported history, link a conversation to
  the worktree its directory is in, not the one it started in. The previous
  worktree stays linked to the resumed session.
- An OpenCode message sent while the agent is working no longer looks delivered when it never reaches the agent. If OpenCode accepts it but it leaves the queue without reaching the transcript, and Patterm did not cancel it, the message is marked "Not delivered" with Send again and Dismiss. Sending again uses a new message, so the agent cannot get it twice. A cancelled queued message no longer lingers as a sent bubble after older history is loaded, and checking an uncertain delivery now also finds a message still waiting in OpenCode's queue.

- An OpenCode subagent's streaming reasoning and text stay nested under its Task row when the transcript refreshes mid-run, instead of appearing as the parent's prose.

- Bots receive their own agents’ notifications regardless of user notification settings. Retried failures reach the parent again without duplicate-event storms, and rejected deliveries wait in the bot’s inbox.

- A bot's page has a Back button on a phone, as an agent's does, and slides
  in over the list and away again like one. Its header lines up with its
  conversation like an agent's header. The page also loads ahead of time
  with the others, so opening a bot no longer waits for its code.

- A phone's Library no longer leaves a gap between Media and Scheduled.

### Security

- Secrets given to agents expire 24 hours after the user enters them, unless
  the user chooses a longer lifetime of 7, 30 or 90 days or a year when
  entering the value, such as for a bot's long-running token. Patterm
  deletes an expired secret and tells its agent, which can ask again; editing
  how a secret is used doesn't extend it. Secrets entered before this release
  expire on upgrade, as Patterm never recorded when they were entered.

## [0.4.0] - 2026-11-02

### Added

- Paired hosts' bots, the assistant included, list in the sidebar's Bots
  section after this host's, with the host's name beside them. A bot shows in
  the projects linked with the ones it works in, and you can open its
  conversation, message it, and start or restart it. Its settings stay on its
  own host, and its instructions never leave it. Both hosts need this version;
  an older host shares no bots.

- An agent's @ menu offers the running bots that work in its project, the
  assistant included. A mentioned bot is sent as its process ID, and agents
  in a bot's projects can now `send_message` it, under the same 8 KB and
  rate limits as messages to the assistant. Other bots stay out of reach,
  and messaging a bot does not open its conversation to the agent.

- Status labels: an agent can pin a short status on itself, such as
  "Waiting for review" or "Waiting on CI", with the new `status_set` tool.
  It shows as a coloured pill beside the agent on the projects page, in its
  tab's menu and sidebar card, on the canvas and in the conversation header,
  as a dot on its tab and sidebar row that names it in a tooltip, and in
  `list_processes`. Idle detection still shows
  whether the agent is working. Labels are configured in Settings › Status
  labels, each with a colour from the face palette and a note on when to use
  it. You can pin or clear one from an agent's menu. An agent's own label
  clears when you message it. Agents list labels with `status_label_list`
  and add one with `status_label_create` only when you ask them to.

- Opt-in usage telemetry, under Settings › Usage telemetry, to find the
  features you never use. It is off until you turn it on with your own
  PostHog project key. It then counts every tool call, IPC channel, command,
  page, and component control you use, and lists every tool, channel,
  component, changed setting, and table row count, so the unused ones stand
  out. It sends identifiers only, never prompts, text, paths, or names. A
  like or dislike, with a note, can be sent from the same page. See
  [docs/usage-telemetry.md](docs/usage-telemetry.md).

- Push notifications from a bot read like a text from it: the bot's name is
  the sender, its face, emoji or picture is the notification's picture, and
  each bot keeps one thread that buzzes for every new message. Each device
  draws the pictures when the installed app opens or bots change.

- Agents started by a bot, such as a detached agent it opened, show the
  bot's face in a small pill beside their name, in the top bar's tabs and in
  the sidebar. The pill is tinted with a muted version of the face's colour.

- A nightly memory review. Two new tools, `memory_review_activity` and
  `memory_review_checkpoint`, let the assistant or a workspace routine read
  new conversation activity across every project in pages. Each conversation
  is read only from where the last review stopped, so a long-running session
  is never reread. Routines gain a third delivery, "tell the assistant": the
  assistant gets each report and decides what is worth telling you. Failed
  runs, blocked runs, and runs that end without reporting still notify you
  directly; a run with nothing to report stays quiet.
  `docs/assistant-memory.md` has a 07:00 Europe/London routine to copy.
  Patterm does not create the routine for you.

- The sidebar's view options can sort agents by recent activity. An agent
  moves up when it or one of its subagents changes state, within each group.
  The choice is remembered on this device.
- The command palette spawns presets directly. Type a preset's name, such as
  "spawn opus", to find a row like Spawn Opus max, with the agent's icon and
  the preset's model and reasoning. Spawn Claude still launches Claude's
  default preset and is found by its name too. Preset rows stay out of the
  opening list until you type, and a preset you launched shows under Recent.

### Changed

- Agents a bot starts in a project now list in that project's sidebar and
  tabs like any other agent, with the bot's face beside their name, and count
  towards its agent badges. Turn off "Show agents started by bots" in the
  Agents menu, or from the command palette, to hide them again. Bots' own
  conversations still stay out of the agent lists.

- Bots now close their helpers once the work is truly finished, instead of
  leaving them running after they report. A helper whose PR is ready to merge
  or waiting for review, or one the bot will send follow-ups, stays open.

- A bot's finished-turn notification shows its reply, as plain text cut to
  280 characters, instead of "Finished its turn". Only the bot's final
  top-level message is used, never tool output, reasoning or subagent rows;
  other agents and turns without a reply keep the old text. A bot's push
  notification no longer repeats its name above the message.

- The assistant and bots no longer call `assistant_memory_read` before every
  message. Patterm keeps their saved memory current in the conversation
  itself: the whole memory arrives with the first message, then only what
  changed, including the Memory switch being turned on or off, and the whole
  memory again after compaction. It travels in each CLI's hidden context (an
  OpenCode instruction entry, a Codex developer message, a Claude prompt
  hook), so it costs no tool call and never shows in the transcript. Claude
  bots on Windows keep the old per-message check. Memory checks that found
  nothing new no longer show as tool rows.

- Bots keep their own harness, model, reasoning and Codex speed, set up in
  Settings › Bots the same way as a harness profile. "Copy from" fills them
  in from a profile once; later changes to that profile don't reach the
  bot. Bots that ran a profile get a copy of its settings the first time
  this version reads them. When you change a running bot's harness, model
  settings or About text, Patterm offers to restart it, and to resume its
  conversation unless the harness changed.

- The assistant now shows like every other bot: it lists first in the
  sidebar's Bots section and opens on its own bot page, with the same header,
  menu, voice call, Focus mode and session context. It still starts the first
  time you open it.

- The assistant is now the built-in bot. Its settings moved from Settings ›
  Assistant to Settings › Bots, where it leads the list and can't be deleted.
  You can rename it, give it a face, emoji or picture, add notes to its
  instructions, and run it on any profile, not only Codex. Switching to a
  profile of another harness starts a new conversation, and voice calls need
  a Codex profile. Once you have opened it, it comes back with Patterm and
  resumes its conversation like other bots, and turning it back on starts it
  again. Its existing
  conversation, saved memory, Focus mode and held items carry over.
- Voice calls, notification digests and Focus mode are now options for every
  bot, not only the assistant. Turn them on in a bot's editor; a bot with
  voice shows a call button on its page, and one with Focus mode has it in
  the page's menu. Bots get digests only for the projects they work in. A
  bot can also be turned off without deleting it.
- Saved memory is now one shared store. The assistant, bots, routines and
  task agents in every project and harness read and add to the same notes.
  Project labels order what loads first; they no longer hide notes. Existing
  assistant and bot notes are kept, along with who wrote them, and each new
  note records its author's role, session and harness. Task agents get a
  short snapshot at launch and search for the rest. Bots keep their own
  memory switch. The assistant's Memory switch in Settings › Bots covers the
  assistant, routines and task agents. It is on by default. Upgrade note: if
  you ever saved assistant settings, that choice is kept, including the old
  default of off, which Patterm cannot tell apart from turning memory off on
  purpose. Turn on the assistant's Memory in Settings › Bots to share memory.

- The model picker in an Integrated OpenCode conversation shows each model's
  provider beside its name, so models with the same name from different
  providers can be told apart. OpenCode's own plans show as "Zen" and "Go".
  Searching the picker matches the provider too.
- The Agents menu's view options now apply to every project and All agents
  alike, instead of each project keeping its own; your current choices carry
  over. Each option has an icon. Which agents are open is still remembered
  per project.

### Removed

- Worktree file search in an agent's @ menu. Attach files with the paperclip,
  paste, or drop instead. Typed `@path` text is sent as written, and file
  references saved in earlier drafts are still sent.

- The assistant's panel: its button in the top bar, the floating, docked and
  full-page layouts, and Follow the conversation.

- The Agents menu's "Show subtitles" option. Agent rows no longer show their
  status line; what an agent is waiting on and snooze reminders still show.
- The Agents menu's "Open the agent I'm in" option.

### Fixed

- OpenCode replies no longer vanish and reappear while they stream. A
  conversation refresh mid-reply now keeps the text and reasoning streamed so
  far, which OpenCode stores only when each part ends. Background shell events
  now refresh only the session that started the shell, not every OpenCode
  conversation.

- OpenCode's speed variants, such as GPT-6.1 Terra and Terra Fast, are
  separate model options again. Picking Fast no longer checks the standard
  model too, and saves and launches the Fast variant instead of the standard
  one. The catalog refreshes when Patterm starts; presets and settings saved
  with the standard model keep it, so choose Fast again where you meant it.

- An Integrated OpenCode session's Model and Thinking pickers show what the
  session actually uses, read from OpenCode, instead of the launch choice or
  the current default after a Patterm restart. Changing Thinking no longer
  switches such a session to the default model.

- Usage no longer counts OpenCode's Claude (claude-agent) turns twice. Once
  Claude Code's own transcript of the session is imported, its usage, with the
  real model and its price, replaces OpenCode's and counts as OpenCode usage in
  the OpenCode conversation's project. Until then OpenCode's figures stand.

- Bot conversations, the assistant's included, show notification and focus
  digests again as compact receipts. Helpers' messages and reports, timer
  callbacks, and close requests stay hidden.
- OpenCode agents keep Patterm's tools and your MCP servers after an idle
  hour. OpenCode drops a directory's services when it has been idle for an
  hour and boots them again from your own config, without Patterm's bridge
  and servers. Each prompt and native command now checks first and restores
  them, or fails with a clear error instead of running without its tools.

- A bot's chat has an Attach files button beside send, like an agent's
  composer. Files could already be dropped or pasted there.

- A bot's composer offers agents, processes, presets, and harnesses in its @
  menu, as an agent's does. It lists the bot's own helpers and the live agents
  and processes in the projects its purview reaches, each labelled with its
  project.

- A child's report wakes its parent once. When the report satisfies one of
  the parent's report timers, the timer's callback arrives in the same
  message, instead of a second turn that repeated the report. A message that
  answers one of the assistant's report timers carries its callback the same
  way.
- A report timer counts reports made since the owner spawned or last
  messaged the agent, so a fast child that reports before its parent sets the
  timer no longer leaves the timer waiting. Such a timer returns
  `already_satisfied` with its callback text, and nothing fires later.
- Idle and report timers must watch at least one process. Saved watchers
  with nothing to watch and no deadline, which could never fire, are dropped.
- A child agent whose open failure changes tells its parent again, instead of
  only updating the notification the parent never sees.
- In an Integrated Codex conversation, command output that streams in before
  Codex announces the command shows in a command row, not as the agent's
  reply. Subagent activity is summarised as "Task" instead of
  "subAgentActivity".
- Typing a period in an agent's or bot's browser now inserts `.` instead of
  being interpreted as Delete.
- A `timer_set` callback now starts with a `[Patterm timer …]` header, as
  other timer callbacks do. It no longer shows in the transcript, or reads to
  the agent, as a message the user typed.
- An Integrated OpenCode conversation no longer briefly shows a finished
  background subagent's raw `<subagent>` result as a message from you.
- An Integrated Codex conversation can scroll back through its whole history
  again. Codex returns at most 100 items per page, which Patterm took as the
  start of the thread, so long conversations showed only their newest rows.
- An Integrated Codex agent keeps the model and thinking level you picked after
  Patterm restarts. The picker used to fall back to the launch or default
  model, and the next message switched the agent to it.

## [0.3.0] - 2026-10-31

### Added

- Bots have saved memory of their own, like the assistant's. Each bot keeps
  notes that only it can read, separate from the assistant's and other bots'
  notes, and can tie a note only to projects in its purview. Memory is on by
  default and can be turned off per bot in Settings › Bots; turning it off
  keeps the notes it already saved.
- Agents can ask for passwords, API keys and tokens with `secret_request`
  instead of in the conversation. A Secrets chip in the agent's header (and a
  bot's) shows the session's secrets, with a dot while one is requested; a new
  request opens its list without taking focus from what you were typing, on
  desktop, the web client and phones. You enter the value from there, choose
  which hosts or sites it is for, and decide how the agent may use it:
  - **Proxy**: `secret_run` with `urls` gives the command a local base URL
    for the allowed host, and Patterm's proxy adds the key as a header or
    query parameter. The key never reaches the agent's processes and can't be
    sent anywhere else, and the URL itself stays out of the conversation.
  - **Commands**: `secret_run` with `env` runs a command with the value in
    its environment and masks it in the output; `secret_write` writes a
    dotenv file with mode 0600 and excludes it from git. The agent can read it
    this way, and the form says so.
  - **Browser**: `browser_fill_secret` types a login's username or password
    into the agent's browser, only on https pages of the allowed sites.
  Secrets belong to the session and follow it when the conversation resumes.
  Values are encrypted with AES-256-GCM; the desktop app seals the key with
  the system keyring, and the server keeps it in a 0600 file beside the
  database. Imported history and summaries mask stored values. Secrets are
  entered only on the agent's own host. `secret_run` and `secret_write` are MCP
  tools, so they work the same in every harness and on every platform; Patterm
  runs the command outside the harness's own sandbox, and the tools are marked
  destructive so harnesses that honour MCP hints ask first.
- Each agent can have its own Chrome, which Patterm runs for the session.
  `browser_open` starts it and returns its CDP URL, and the agent drives it
  with code; Patterm ships patchright-core for that and points agents at it.
  Patterm downloads Chrome for Testing from Google the first time an agent
  needs it. On Linux the browser runs headed on its own Xvfb display, which
  sites tell from a person less easily than headless Chrome; elsewhere, or
  without Xvfb, it runs headless. The browser keeps its sign-ins for the
  session and stops, with its profile deleted, when the session ends.
- The agent's browser shows in the peek pane, streamed from the host, and you
  can click, scroll, type, paste, switch tabs and enter addresses in it. An
  agent that hits a CAPTCHA or a sign-in calls `browser_request_help`: you get
  a notification, the browser opens beside its conversation, and Done tells
  the agent to carry on. A Browser chip in the agent's header opens it any
  time. This replaces the framed server previews, so the page no longer frames
  other sites.

- An agent's context sits in a header above its conversation or terminal:
  its name, its summary's status line (click it for the whole summary and to
  regenerate it), and a chip each for its worktrees, links, servers,
  subagents, todos, scratchpads and images. Each chip opens its list, and +
  links a worktree or adds a todo, scratchpad or link. The conversation fades
  in under the header. This replaces the session context column.
- A peek pane opens beside the agent on demand, reaching the page's edge: the
  agent's browser; an image, stepping through the session's images; or a
  worktree's changed files, with Open diff review. A server's page opens there,
  in the agent's browser, from its chip or its sidebar row when one of the
  agent's preview links names its port. The command palette's session context
  opens the full panel there. The pane keeps its width, and Esc closes it.
- "Show subagents and servers" in the sidebar's view options lists a family's
  members under it, as before, or leaves them to the agent's header for a
  flatter list. "Hide subagents here" in an agent's row menu does the same for
  one agent.
- A waiting agent's row says what it asks: its question, or the permission as
  a question, such as "Allow Edit CHANGELOG.md?".
- Phones open on the agent list. The project's agents fill the screen with
  touch-sized rows, and an agent opens over the list with the same chips, a
  back button that shows when another agent is waiting, and ⋯ for its context
  and actions. Swipe the title sideways for the agent beside it in the list.
  Chips open as sheets and the peek fills the screen. A question or permission
  sits in place of the composer, with full-width answers, and after you answer
  a Next waiting pill opens the next agent waiting on you. A server opens as a
  page with its preview, Stop, and the agent that started it. The
  Library holds the project pages, each saying what's new, then Scheduled,
  Usage, Notifications, Settings and the list's options. The project menu marks
  projects with an agent waiting, and a dot beside the project name says one
  is waiting elsewhere. In terminal sessions the header folds to one line while
  you type, and a key row with Esc, Tab, Ctrl and arrows sits over the
  keyboard.
- On phones, an agent or page slides in over the list as in a native app, and
  Back slides it away again. A back the browser animates itself, such as
  Safari's edge swipe, keeps its own animation.
- On tablets the agent list stays beside the conversation, and in landscape
  the peek docks beside it as on a desktop.
- Session links have a Preview type for dev servers, preview deploys, and
  other pages to open. Agents are now told to attach the dev server and preview
  URLs they start or find to their session, local URLs included, where before
  they were only prompted for PRs and issues.
- Optional semantic conversation-history search, off by default. Settings ›
  Conversation history installs Google's EmbeddingGemma 2 (Q8_0, 310 MB,
  Apache-2.0) on request, verified against a pinned SHA-256, and a separate
  switch turns search on. A low-priority background worker embeds stored,
  redacted history after imports finish, reusing vectors for unchanged text,
  and the resume picker and `search_conversation_history` add related
  conversations to keyword results. Everything runs on the host's CPU through
  llama.cpp; keyword search is unchanged while the index builds, when search
  is off, or if the model fails.
- The Integrated composer's @ menu offers the project's live processes, such as
  shells and dev servers, alongside agents. A picked process is sent as its
  process ID.
- Snooze an agent until its next message from its tab or sidebar menu, with
  an optional reminder. Snoozed agents are hidden until they wake. Show snoozed,
  in the sidebar's view options or the command palette, brings them back as a
  moon at the end of the tab strip or a Snoozed group in the sidebar. They wake
  when a turn ends, when they ask for permission or a question, or when you
  message them. A wake at the end of a turn sends its own notification, with
  the reminder, in place of "Finished its turn", and the reminder stays on the
  agent until you dismiss it.
- Snooze a project until the next workday starts, for an hour or four, or
  until a time you pick, from its project menu or the command palette. Its
  notifications, permission requests included, are kept in the app without
  toasts or pushes. When it wakes, at that time or when you wake it, one
  notification sums up what was held. All agents folds it to its name with a
  zzz icon, and the project switcher lists it last, muted. Set when your
  workday starts in Settings › Notifications.
- Tab on a profile in the launch menu writes the agent's first message before
  it starts. Enter sends it, Shift+Enter adds a line and Esc goes back.
- Bots: persistent companions you text with, set up in Settings › Bots. Each
  bot has a face (or an emoji or a picture), runs one of your profiles, and
  keeps one conversation that Patterm resumes after a restart. Give it no
  projects, chosen ones or all of them; it starts helpers there for real work,
  and they stay out of the sidebar and out of its conversation while it
  relays what matters in short replies. Bots list above the agents with their
  last line, and a helper waiting on you shows on its bot's row. Bots with no
  projects or all of them list in every project and on the projects page; one
  with chosen projects lists only in those. The assistant leads the list while
  it is on and opens its panel. Faces are
  built from a colour, shape, finish, marking, eyes, mouth, cheeks, a hat with
  its own accent colour and an idle motion, or shuffled.

### Changed

- An OpenCode launch that finds the shared server on a different version from
  the CLI now restarts the server itself, like the native TUI, when no
  OpenCode turn is running. While turns are running it still asks first,
  because a restart interrupts them.
- A message you send to an OpenCode agent mid-turn shows in the conversation
  as a greyed-out message, with Queued and Cancel beneath it, until the agent
  takes it, as it does on the other harnesses. It no longer sits in a separate
  list above the composer.
- An Integrated conversation scrolled up from the bottom fades out above the
  composer's edge, like it does under the header, instead of stopping at a
  hard edge above it.
- Starting an agent is one list instead of nested menus. Every profile is a
  row with its harness icon, name and model, each CLI's default first and
  named after it. Type to filter, then Enter, or press 1–9. The project and
  paired host sit in the footer instead of a step after the agent, and New
  profile… opens Settings › Harnesses. Harness presets are called profiles
  there; their IDs and names don't change, so `spawn_agent` presets keep
  working.

- The top bar keeps the project switcher, the assistant, search, the
  notifications bell and a ⋯ menu holding Scheduled, Usage and Settings.
- The sidebar's "Agents" heading opens its view options, and a Library menu
  in its footer replaces the five page icons. It lists the project's pages,
  each with what's new, and the canvas.
- In the Integrated composer, Send turns into Stop while the agent works and
  the box is empty, in place of a separate Stop button. Cost and
  last-request time moved into the context meter's tooltip.
- Phones no longer have the bottom bar or its Open tabs menu; the agent list
  replaces them. The canvas isn't reachable from a phone.
- Conversations keep their session's title. The resume picker, history pages,
  and search show a chosen name or generated title instead of the first
  prompt, and re-imports no longer overwrite it.
- An Integrated turn reaches conversation history when it ends or stops for
  you, instead of up to two minutes later.
- Canvas cards lead with the agent's full title, wrapping to two lines instead
  of cutting it short. Beneath it sit the project's logo in All agents, the
  harness, the model, and the status. A comet runs around a working agent's
  card, work flows down the edges to busy subagents, and cards glide to new
  places and fade in.
- The board, a project's page in sidebar mode and in All agents, is now a
  canvas. Each agent family shows as a flowchart: the root agent on top, its
  subagents in a row beneath it, and deeper subagents stacked under them.
  Drag the background or scroll to pan, pinch or Ctrl+scroll to zoom, and
  drag a card to move it. Moved cards keep their place on that device, and
  Tidy up puts them back.

### Fixed

- Disconnecting a Claude conversation viewer while replies or streamed events
  are pending no longer crashes its host and ends the native conversation.
- OpenCode first launches in a project no longer wait for MCP handshakes one
  after another inside its configuration queue. Patterm registers servers
  disabled, then connects them concurrently through OpenCode's native API,
  preserving tools, resources, prompts and authentication.

- An integrated OpenCode agent's messages to its own subagents no longer show
  as your messages after a reload; they stay inside the subagent's row. A
  failure or attention request a child routes to its parent now shows as that
  child's message instead of as yours.
- Windows smoke tests wait for Claude hosts to exit before removing temporary
  directories, and host-pairing heartbeat checks use a controlled clock so
  busy runners do not cause spurious disconnects.
- OpenCode starts much faster in a project it hasn't opened before. Patterm
  now adds your global MCP servers to OpenCode all at once instead of waiting
  for each one to connect in turn, which took about 10 seconds with 11 servers.

- An OpenCode agent's conversation no longer shows the AGENTS.md instructions
  OpenCode adds when the agent works in a new directory, as if the agent had
  written them. Agent and model switch records stay hidden too.
- An agent's browser on a machine without a usable GPU, such as one on a
  virtual display, now has WebGL. Sites such as x.com treat a browser without
  WebGL as a bot.

- A bot's request for help in its browser, or for a secret, now shows on its
  page. The browser or session context opens beside the bot's conversation,
  and the header has a Browser button that marks a pending request. Opening
  the notification previously showed only the conversation.
- Claude conversations no longer show Claude Code's system prompt and
  repeated request content. Claude Code 2.1.312 records each API request in
  its transcript, and history imported those rows as messages.
- Dialog buttons stacked on a phone, such as Close agent and Cancel, have
  space between them.
- The sidebar keeps showing an agent's status line while its summary catches
  up, is paused or is out of date, instead of replacing it with "Summary
  catching up" and similar labels. A partial recap keeps its real status line
  rather than "Partial conversation recap", and recaps saved with that label
  show the recap until the next status.
- When the kernel kills a memory-hungry child process, such as a browser an
  agent started, the service, terminal hosts and Integrated agent hosts keep
  running. Previously systemd stopped the whole unit, which ended Integrated
  conversations with "The Codex host is no longer running".
- Claude subagent conversations no longer show internal image sizing and
  coordinate hints as user messages.
- Conversation history keeps prompts sent to Claude while it was working.
  Claude records these only as queued commands, which the importer skipped,
  so they were missing from history and from older turns of Integrated
  conversations.
- A Codex subagent or reviewer thread no longer replaces its parent
  conversation in history. Child threads are hidden from the resume picker,
  and an ended Codex agent's output reads its own conversation rather than a
  reviewer's.
- Assistant memory can be enabled or disabled in the current conversation.
  The assistant checks the switch on each request, and its instructions require
  saving newly learned durable preferences, facts, decisions and lasting results
  before replying. Disabled checks reveal no saved notes, and turning memory
  off preserves the existing store. An opt-in native Codex acceptance test checks
  activation, automatic saving and recall in a fresh conversation.
- HTML figures keep their loaded page and interactive state while surrounding
  reply text streams, avoiding repeated iframe reloads and flicker.

- A child's close request in its parent's conversation shows as a message from that agent, not from the user.
- Conversations no longer show a border around the message area when focused.
- Agent launch screens and tabs keep showing loading until the agent opens,
  avoiding a brief Ready state before navigation.

## [0.2.9] - 2026-10-17

### Fixed

- Windows executables embed Patterm's product name and icon. Electron's toast
  registration now creates a Patterm entry instead of an Electron entry, and
  upgrades remove stale Electron shortcuts only when they belong to Patterm.
- Windows Start menu and notification shortcuts can launch the executable
  directly, with the installed app's resources and production data directory.

## [0.2.8] - 2026-10-17

### Changed

- Windows desktop packages run as `Patterm.exe`. The installer and updater
  recognise both names. Packages retain an `electron.exe` compatibility copy
  so older installed updaters can validate and install the new release.

### Fixed

- Desktop Quit finishes exiting after managed processes stop even if resource
  cleanup reports an error, and shutdown dialogs include the underlying error.
- Windows installs prepare the Start menu shortcut separately and replace it
  atomically after validation, preserving the existing entry on failed setup.
- Windows update checks no longer fail with “Digest method not supported” when
  verifying signed release manifests in Electron.

- Quit warnings count only agents and commands on this machine, excluding
  paired hosts, including their records in linked projects.

## [0.2.7] - 2026-10-17

### Fixed

- Codex terminal and Integrated sessions explicitly use auto-review for eligible
  approval requests on launch and resume, including on Windows.

## [0.2.6] - 2026-10-16

### Added

- The usage page estimates where each quota window is heading at your recent
  pace: how much will be left when it resets, or when it will run out first.
  The estimate appears once a quarter of the window has passed, based on the
  last seventh of it (a day of a weekly window), which predicted best when
  tested against past Codex windows.
- All agents, at the top of the project picker, lists the open agents of every
  project in the sidebar or tab strip, each with its project's logo. It stays
  on while you open agents in different projects, until you pick a project.
  Group by project (on by default) separates them under each project's name;
  with it off, you can drag them into any order. The view options' Projects
  submenu chooses which projects show, and stays open while you toggle them.
  Launching an agent from All agents picks the agent first, then asks which
  project (or paired host) it starts in; the + beside each project's name
  starts one there directly.

### Changed

- The sidebar's Processes heading is a ruled line like a project's heading in
  All agents.
- The sidebar's view options replace Expand all, Collapse all, and Show every
  summary with one Show subtitles toggle, on by default. Opening a family no
  longer changes whether its subtitle shows, and Alt-click no longer opens or
  closes every family.
- Integrated Claude agents send streamed text to the browser at most every
  50 ms, merged per message, instead of one event per few characters.
- A browser tab opened before a server update loads the new version when it
  opens a page whose code the update replaced, instead of failing to open it.

### Fixed

- Clicking a failed agent in the sidebar opens it for recovery. Old failures
  without live descendants and deliberately stopped or completed sessions stay
  out of the agent tabs. `/resume` can recover the failed current conversation
  through the guarded restart flow, keeping its subagents attached.

- Failed Integrated agents stay visible with a dead state and retain their
  subagent family. Reopen the saved transcript and use `/restart` to resume
  the conversation, carrying its subagents, timers, and session context across.

- After `/compact` or auto-compaction, the context ring no longer shows the old
  usage until the next reply. Claude sessions show the compacted size; OpenCode,
  which does not report it, shows no figure until the next request.
- History reads no longer fail with "database is locked" while the import
  worker initializes the history database.
- An Integrated agent whose turn has ended while a background task it started
  still runs, such as a shell waiting for a deploy or a long database query,
  no longer looks idle. Its tab, sidebar row, project list and command palette
  entry show it working, and its card reads "Running a background task".
  Messages, idle timers and compaction still treat it as idle.
- Claude and Codex auto-summary token usage now counts in Usage totals, daily charts, models, and
  projects, with a separate breakdown, without adding conversation-history entries.
- An Integrated agent asking a question (Claude's AskUserQuestion, Codex user input, or an
  MCP form) now shows "Has a question" in tabs, the sidebar, and notifications instead of
  "Needs permission". A pending approval still shows "Needs permission".
- Changing an Integrated Claude agent's model with Claude Code's own `/model`
  command now updates the model shown in its controls.
- An automatic idle compaction no longer dismisses an agent's open questions,
  close request or other notifications. When it ends, the close request is not
  announced again, and a failed compaction no longer reports an agent error.
- Restarting Patterm no longer cancels idle compaction for agents that were
  idle. A saved deadline still fires if the agent's own record shows nothing
  ran while Patterm was down; otherwise it is skipped, and the debug log says so.
- An automatic compaction that timed out before it started no longer hides
  the next "Finished its turn" notification. An OpenCode compaction the server
  rejects with a 4xx is treated as never started.

## [0.2.5] - 2026-10-16

### Changed

- The assistant button moved from the floating corner into the top bar (the
  bottom bar on phones), so it no longer covers composers, send buttons, or
  terminal text. The floating panel now opens beneath it.
- Switching back to an Integrated Claude agent no longer reads its model,
  effort, mode and slash-command controls again unless they changed, and its
  conversation snapshots no longer carry Claude's full model and command
  lists, tens of kilobytes each time.
- Opened conversation history pages stay cached within a budget of 24 pages
  and about 4 MB, dropping the least recently read first, instead of all of
  them for 15 minutes. Long scratchpads reopen from the cache too, and the
  browser no longer reads update and settings data a second time when its
  connection first opens.
- Paired hosts tell each other when their conversation history changes, so
  reopening another host's history in a linked project shows it from the
  cache instead of reading it again. Hosts on an older version keep being
  read each time.
- Opening an Integrated agent no longer holds up typing in a terminal in the
  same browser while its conversation loads, and switching back to an agent
  within a few seconds shows its worktree changes without running git again.

### Fixed

- The first browser page load after the server starts no longer gets "503"
  errors for its script files and stays blank until reloaded.
- Launching an agent from a tab opened before a server update now opens the
  new agent. The launch view loads with the other pages at startup, and if it
  still can't open, the app goes straight to the agent unless you have moved
  elsewhere. Before, the agent started but the tab stayed where it was.
- A process's last output no longer occasionally goes missing from its
  terminal when it exits. On Linux, output read just as the process exited
  was dropped if the terminal was busy drawing a frame at that moment.
  Patterm now builds a vendored copy of `alacritty_terminal` 0.26.0 with
  that fixed.

## [0.2.4] - 2026-10-15

### Added

- The assistant can list, add, and rename projects itself with
  `assistant_project_list`, `assistant_project_create`, and
  `assistant_project_rename`. Adding a project can also create its folder, so
  "create ~/Dev/app and add it to Patterm" works without the UI. Other agents
  and routines are not offered these tools, and removing a project still
  happens only in the app.

### Changed

- `wait_for_pattern` no longer blocks the agent's turn. It answers at once when
  the text is already in the output or the process has ended, and otherwise
  starts a watch and returns its timer ID. Patterm then messages the agent once:
  when the text appears, when the process ends without it (with its exit code),
  or when the optional timeout passes. The agent can end its turn and stay
  responsive while a long command runs. Watches search scrollback as well as the
  visible screen, survive app restarts, show in `timer_list`, and end with
  `timer_cancel` or when their agent closes. The pattern is literal,
  case-sensitive text, not a regex.

- Switching agents is quicker. The session context panel shows what it last
  read for an agent straight away while it refreshes, and its pickers read the
  project's todos and scratchpads only when opened.
- Browser pages start one round trip sooner, and opening a project no longer
  sets up a terminal view only to replace it with the first tab.
- Session context, todo, scratchpad and link views keep what they read until
  that project's records change. Returning to an agent or page reads nothing
  new, and a change in one project no longer reloads every other project's
  views, or reloads them whenever an agent starts or stops.
- Reopening a todo or scratchpad, the conversation history, images, routines,
  MCP servers, or the harness model list shows what was last read until the
  server announces a change, instead of reading it again.
- Switching agents and projects reads ahead in the background. Once idle,
  and when you point at a tab or open the project switcher, Patterm reads the
  running agents' session context, and on a fast connection their
  conversations, so they show at once. Mobile data reads less, slow
  connections and data saver read context only, and a hidden tab reads
  nothing. Settings › Appearance › Prefetch conversations sets this per
  device.

- Release notes now explain the four performance phases with per-phase browser
  benchmark figures, measurement limits and remaining work.

### Fixed

- Integrated Claude and Codex stay Working through tool calls until the turn
  finishes, even if a session or thread reports Idle early. Claude also detects
  turns that start without session-state events.
- Pages from `html_render` no longer flash white while a conversation opens.

- Claude and Codex use Patterm-managed connections for configured remote MCP
  servers. Native CLI logins no longer override Patterm authentication, and
  connection failures direct users to Patterm's MCP settings.
- The subagent view no longer casts a shadow onto the panel beside it.
- In the browser, switching to a terminal you control no longer flashes
  "Viewing shared terminal · Take control".
- Frames still arriving from a terminal you just left can no longer hide the
  new terminal's latest frames.
- Codex no longer fails to start a remote MCP server with "headers helper timed
  out" while Patterm refreshes its sign-in. A token close to expiry is still
  used while the refresh runs.
- Integrated agents report their activity more reliably:
  - They show as working while native background agents run after the turn
    ends, and during turns Claude starts on its own, such as after a background
    task finishes.
  - They show "needs permission" while they wait for one, including OpenCode
    agents and an agent you send a message to while it waits.
  - Slash commands that start no turn no longer leave them working, and a
    failed turn stays failed instead of turning idle when you open it.
  - Codex agents no longer flash idle just after a message is sent, read as
    idle after a reconnect while a turn runs, or show a permission prompt again
    after Codex has withdrawn it.
  - OpenCode agents no longer flash idle between turns that follow each other
    straight away, and a silent event stream is reopened after 45 seconds.
  - A lost connection shows as reconnecting rather than as a failed turn, and is
    retried after two seconds instead of thirty.
  - Idle timers treat a turn that ended with an error as ended.

## [0.2.3] - 2026-10-15

### Changed

- On phones, the bar with the project switcher and tabs sits at the bottom of
  the screen. It steps aside while the keyboard is open. Search and
  Notifications stay in the bar; Scheduled, Usage and Settings move into a
  menu drawer.
- Over a narrow workspace, the session context panel opens as a sheet that
  slides in and out.

### Fixed

- On phones, menus and the notification tray slide away when you tap outside
  them instead of vanishing.
- On phones, closing the session context panel no longer opens the keyboard.
- On phones, sliding the reasoning level no longer drags the composer
  settings drawer.

## [0.2.2] - 2026-10-15

### Added

- The installed app has launcher shortcuts to Projects, Routines, and Usage,
  and Android shows screenshots in its install sheet.

### Changed

- Opening the installed app again switches to its open window instead of
  starting another.
- On phones, sidebar navigation uses the same agents menu as tabs mode, and
  that menu links to the project's pages in both modes.
- On phones, the composer fits on one row. Model, reasoning and mode move to
  a settings drawer, with reasoning as a slider and long lists on their own
  page with search. A message's copy button and time show when you tap it.
- On phones and tablets, opening or switching to an agent no longer focuses
  its composer or terminal, so the keyboard stays closed until you tap.

### Fixed

- The installed app's status bar and safe areas match the dark application
  frame instead of showing a lighter strip.
- On phones, tapping a control no longer flashes a grey box, and a long press
  no longer selects its label.
- iOS no longer zooms the page in when the composer or another field takes
  focus.

## [0.2.1] - 2026-10-15

### Added

- Tabs and sidebar rows have a close button, shown on hover and on the active
  tab.
- The project switcher, its menu, and the recent project icons show the state
  of each project's agents: a comet under the logo while agents work, and an
  amber bar while one needs you.
- Sidebar subagent trees draw a right angle into each subagent.

### Changed

- The session context button sits outside the conversation column or
  terminal, where the sidebar opens, instead of over the first message.
- Tabs, sidebar rows, and the sidebar rail lead with the agent's status instead
  of its harness icon: a ring at rest, a comet circling it while the agent
  works, or `?`, `✕` and `✓`. A subagent count sits inside the ring, fitted to
  the UI font.
- Spinners, comets, and working shimmers all move in step.
- Working is shown in white rather than purple, and a working subagent count
  shimmers like other loading text.
- Tighter spacing and matched sizes for a tab's timer, subagent count, and close
  button.

- Closing an agent or process from a tab, sidebar row, menu, or the command
  palette now asks for confirmation first.
- The expand button on an agent's HTML page opens it full screen instead of
  in a small dialog, and Escape closes it.
- The image viewer shows its previous and next arrows only while the pointer
  is near the left or right edge of the image.
- The recent projects in the top bar sit left of the project switcher, so
  they stay put when the active project's name changes.

### Removed

- The `…` button on sidebar rows. Right-click opens the same menu.

### Fixed

- Rows in the project menu fill on hover again when the menu was opened by
  hovering the switcher.

## [0.2.0] - 2026-10-14

### Added

- The top bar shows the last three projects you visited beside the project
  switcher. Turn it off in Settings › Appearance.
- Release installs check GitHub for a newer Patterm every few hours and
  announce each new release once. Settings › About shows the result, can check
  now, and offers pre-releases on request. Restart to update quits the desktop
  app, installs the release with its installer, and opens it again; a server
  restarts its service, and agents in its terminal hosts keep running. Source
  checkouts never check. Turn automatic checks off in Settings › About.
- The release manifest lists the Windows and macOS zips with their checksums,
  so updates on every platform install a package the release signature covers.
  `install-macos.sh --sha256` and `install.ps1 -Sha256` refuse a package with
  any other checksum.

- Integrated agents show charts, tables, diagrams, mockups, and small
  interactive tools in their replies as HTML pages with `html_render`. The
  agent places `[patterm_figure:<id>]` in its reply where the page belongs.
  Each page runs in a sandboxed frame with an opaque origin, so it can run
  inline and CDN scripts but cannot reach Patterm, its storage, or your files.
  Pages get Patterm's theme as CSS variables and your interface and terminal
  typefaces, and report their own height. A question asked with
  `patterm.answer()` sends your pick to the agent as an ordinary message as
  you click it. A page can answer only right after a click or key press while
  it has focus, and only the window in control of the agent can answer. A clicked link shows its address
  under the page and opens once you press Open.
  Local images in the page are copied when it is rendered. A page opens larger
  from its card, and its source is one click away.

- The desktop app offers agents `html_preview`, which draws a page off screen
  and returns a screenshot, its height, and its console output, so the agent
  can fix a page before the user sees it.

### Changed

- Renderer development and production builds use the pinned Vite+ toolchain
  with Rolldown, retaining the existing browser targets and validation commands.
- Development builds and CI type checks use a pinned native TypeScript checker,
  including Vue component checks, while retaining the compiler API used by tooling.
- The assistant can auto-compact after the existing idle delay when voice is
  inactive. Voice cannot start until an automatic compaction finishes.
- Integrated OpenCode prompts steer by default, as in OpenCode: a message sent
  mid-turn joins the turn at its next model step. Its pending row shows only
  the message and Cancel.
- CI caches incremental TypeScript type checks and unchanged Rust integration
  test builds, and runs smoke tests with up to eight workers. Linux, Windows and macOS
  packaging save verified Electron downloads for reuse, including with
  Electron's on-demand installer.
- Release installs contain only the backend's runtime dependencies. Renderer
  and MCP-shim libraries ship in their bundles, with their licences retained
  in the offline notices.
- CI runs smoke tests in parallel, prepares each test build once, and caches
  Rust builds and macOS package downloads. Linux checks build the renderer once
  for both the desktop and server. Desktop packaging reuses verified Electron
  archives from the install cache.
- Release packages build alongside validation, with publication still waiting
  for every check and package. CI uploads compressed packages without recompressing them.
- Session context has a regenerate icon beside Close, opening summary controls
  with clearer wording instead of a coverage status button.
- The command palette lists the open agent's everyday actions (New
  conversation, Restart agent, Open session context, and every setting such
  as Model, Effort, and Mode) at the top level. More actions keeps only the
  rarer ones, such as Set timer and Copy process ID.
- Typing effort, reasoning, or thinking in the command palette finds the
  effort setting, whichever name the agent's harness uses.

### Removed

- `ui_save` and Patterm's own figure components. Figures already saved in
  conversations show as their raw `[patterm_figure:<id>]` token.

### Fixed

- The browser loads projects as soon as the page opens and follows live
  changes again. Since the Vite+ build, it read the workbench before its API
  was installed, so it showed "Project not found" and ignored updates until a
  focus check or reconnect.
- Closing or stopping an Integrated agent now updates the workbench at once.
  Before, the "Ready to close" card stayed up, with a "host is no longer
  running" error, until an unrelated change refreshed the view.
- The browser no longer reports "terminal core not started" after a service
  restart or update while the terminal core is running. The status now arrives
  with every workbench update instead of once at page load, and clients hear
  when the terminal core goes away.
- Tool groups in conversation transcripts count each tool on its own, so a Skill followed by seven Bash calls reads "Skill (implement), 7 Bash" rather than "8 Skill (implement), Bash".
- Assistant `/restart` resumes its conversation through the assistant controls.
  Rejected browser writes restore the Take control button, which reconnects
  the terminal subscription before taking over.

- Closing or quitting an empty desktop app no longer asks to stop zero agents
  and zero commands. Running agents, commands, and timers still require confirmation.
- Settings › Appearance shows the saved Personal project choice instead of
  always showing it off.
- Agent launches open a Starting tab immediately and keep other harnesses available
  while startup finishes. Completed launches do not steal focus after switching away.

## [0.1.1] - 2026-10-13

### Added

- A rerunnable macOS installer with checksum and app-signature checks,
  version selection, downgrade protection, and recovery from a failed app switch.

- An Assistant switch in Settings › Assistant. Turning it off stops the
  assistant, ends any voice call, and hides its button until it is back on.

- Experimental macOS desktop app zips for Apple Silicon and Intel, with
  SHA-256 checksums, packaged-app smoke checks, and CI and release builds.
  These builds are ad-hoc signed and are not Apple notarized.

- A per-user PowerShell installer for Windows x64 releases, with zip checksum
  verification and a `patterm` command on the user PATH.

- Portable Windows x64 packages on stable releases, with SHA-256 checksums.

### Changed

- Tagged releases include macOS and Windows desktop packages with an
  experimental-platform notice above the generated release notes. Both
  platforms remain experimental on stable releases and pre-releases.

- Windows installs add Patterm to the current user's Start menu. The shortcut
  follows updates and uses Patterm's icon and application identity.
- The app icon now shows a white terminal mark on the UI's charcoal background,
  including a Windows icon for the Start menu and taskbar. Desktop and browser
  startup backgrounds use the same colour.

### Fixed

- Linux updates retain older versions still used by running agents and reject
  concurrent installers or replacement of a version still in use.
- Windows updates refuse to switch while Patterm runs, block accidental
  downgrades and concurrent installers, and preserve the previous launcher
  when setup fails. Rerunning the installer safely retries the update.

- Notification toasts, the tray, and push notifications show routine reports
  and agent requests as plain text instead of raw Markdown.
- Closing the desktop app after confirming Quit, or launching another instance
  after its window has closed, no longer raises an "Object has been destroyed"
  JavaScript error on Windows.
- `/restart` keeps the model, effort, and speed an agent is running on,
  instead of going back to the ones it launched with.
- `/restart` on an OpenCode agent reconnects Patterm's MCP servers, so changed
  tool lists show up. OpenCode's shared server kept the old connection.

## [0.1.0] - 2026-10-13

The first public release. Earlier development history stays
in the archived pre-release repository.

### Added

- Windows support for the desktop app, run from source. Agents run in Windows
  pseudoconsoles, raw terminals and commands use PowerShell, and npm or pnpm
  `.cmd` shims for agent CLIs are started directly. Terminals live in detached
  hosts that survive an app restart; Quit stops them. Integrated Claude and
  Codex agents run through named pipes, with Codex's app-server on stdio.
  Project, worktree, and history paths compare without regard to case or
  slash direction. Desktop data lives in `%LOCALAPPDATA%`. CI also runs on
  Windows and builds a portable Windows zip, which pre-releases attach.
- Rename and remove projects from the menu on each project in Projects.
  Renaming changes only the name Patterm shows. Removing asks for
  confirmation, stops anything running in the project, and deletes
  everything Patterm holds for it: agents and processes, worktree records,
  todos, scratchpads, references, routines, timers, notifications, links with
  other hosts, and imported conversation history. Files on disk are never
  touched, including the project folder, worktree folders, branches, and the
  CLIs' own transcripts. The Personal project can be renamed but not removed;
  turn it off in Settings instead. Agents cannot rename or remove projects.
- An optional Personal project for agents that belong to no repository. Turn
  it on in Settings › Appearance › Navigation. It is listed first, works in a
  private folder in Patterm's data directory, has no Worktrees page, and never
  links to another host's project. The assistant and workspace routines can
  work in it. Turned off, it still shows while something runs there.
- Integrated Claude Code agents accept PDFs and text files from the paperclip,
  paste, and drop, sent as native document blocks. Agents started before this
  update need a restart to attach them.
- When an OpenCode launch fails because the shared server is older than the
  CLI, the error offers to restart the server and launch again. The restart
  interrupts running OpenCode turns, so it runs only when you click it.

- Bundled interface and terminal fonts for desktop and browser use, including
  Fira Sans and Comic Mono, with font selects and live previews in Settings.
  The installed Nerd Font option falls back to bundled JetBrains Mono.

- Auto-summaries also name agents you haven't named and give each one a
  short status line, from the same request. The sidebar shows the status line
  instead of the start of the recap; the full recap stays in the tooltip and
  session context. A name you or an agent choose always wins. Turn generated
  titles off in Settings › Auto-summaries.
- `/restart` in an Integrated conversation stops the agent and resumes the
  same conversation in a new process, so it picks up MCP server, login and
  settings changes. The new session keeps its worktrees, todos, scratchpads,
  links, subagents and timers. It waits for the current turn to finish; the
  palette's Restart agent asks before stopping a response. Restart all agents
  in the palette restarts every idle top-level Integrated agent and leaves
  working ones running.
- A Media section in the session context sidebar shows the images pasted into
  or viewed in that session. The new project Media page lists every image in
  the project's conversations, filtered by pasted or viewed. Images open in a
  lightbox that links to their message in conversation history. Claude Code,
  Codex and OpenCode history is indexed on import; the images stay in the
  native transcripts and are read back from them.
- Optional saved memory for the assistant, enabled in Settings › Assistant.
  A bounded snapshot keeps useful facts across fresh conversations, with
  approximately 2,000, 4,000 or 8,000 tokens of space. Low, medium and high
  importance slow forgetting by different amounts; older notes can be
  compressed repeatedly. Native conversation compaction stays in Codex.
- Agents in Integrated mode can put figures in their replies. The new
  `ui_save` tool takes a claim and a figure: a chart (bar, line, area, point,
  interval or cell, with reference lines, bands, events and regions), a table,
  a diagram (flow, sequence or nested boxes, laid out by Patterm, with
  optional Back/Next steps), stats, steps, a choice, or a screenshot from the
  agent's working directory. It returns a reference such as
  `[patterm_figure:pipeline]`; the agent puts it on its own line in its reply
  and the figure is drawn there, between paragraphs. The call itself stays in
  the tool group, where expanding it also shows the figure. Agents send data
  and meanings, such as `tone: "warn"` or `state: "projected"`; Patterm picks
  colours, scales and layout, so figures match the app. Figures can carry
  sliders, and their numbers can be arithmetic formulas over them. A choice
  with `ask` sends your pick back to the agent as an ordinary message, only
  from the window in control, and stays answered when the conversation
  reloads. Figures can show their source and never run agent code. Bad input
  is rejected with the exact path to fix. Charts use TanStack Charts, loaded
  with the first figure. Only Integrated agents are offered `ui_save`.
  Settings › Figures turns it off and shows example figures.
- An Electron desktop app and a Linux browser service that host Claude Code,
  Codex, and OpenCode through PTYs, keeping each CLI's own permissions,
  delegation, and resume.
- A Rust terminal sidecar built on `alacritty_terminal`, drawn by a WebGPU
  renderer with a WebGL fallback.
- Projects that hold agents, processes, worktrees, diffs, imported conversation
  history, todos, and scratchpads.
- MCP tools that let agents spawn and message sub-agents, report to their
  parent, set timers, and manage todos, scratchpads, references, worktrees, and
  routines.
- Paired hosts, so agents on a second machine appear beside local ones.
- Linux release tarballs with bundled Node and Electron, a signed release
  manifest, and `curl | bash` install, update, and uninstall scripts.
- In sidebar mode, resting the pointer on an agent in the sidebar, or reaching
  it with the keyboard, opens a card beside it: what the agent needs from you
  or is doing, its summary, its subagents and processes, and its branch, diff,
  todo, links and timers.
- In sidebar mode, a project's page is a board of its agents, grouped into
  what needs you, working, waiting, done and quiet, each with its full summary.
  The grid button in the sidebar or Ctrl+Shift+Space opens it, Esc goes back
  to where you were, and Back and Forward reach it like any other page.

### Changed

- Agent auto-summaries now retain a bounded recap of conversation prose and read
  new history in order, excluding tools and reasoning. Calls are batched and skip
  unchanged prose. Large existing threads start with labelled partial
  coverage; Session context offers an estimated, pausable rebuild from retained
  history. Refreshes, resumes, and delayed final imports preserve coverage, while
  edits to already-covered history require a deliberate rebuild.

- Keep sidebar row spacing consistent when agents expand or show status lines.
- Closing the desktop window confirms quitting in the app instead of a native
  dialog. The native dialog remains only when the window cannot respond.
- Package scripts run cargo through `scripts/cargo.mjs` instead of a POSIX
  `PATH=` prefix.

- Every Patterm tool name is now snake_case, such as `todo_list`, `ui_save`
  and `session_context`, so agents see the same name in every harness and can
  pass it to `help`. The dotted names, such as `todo.list`, are gone. Paired
  hosts must run the same version to read each other.
- Code blocks and diffs highlight a fixed set of common languages; other
  languages show as plain text. Patterm no longer bundles Shiki's GPL-3.0
  grammars and theme.
- On phones, sidebar mode opens its agents in the same drawer from the bottom
  as tabs mode, instead of a sheet from the left. The drawer keeps the
  sidebar's rows, view options and launch button, with the project pages
  pinned below the list.
- In sidebar mode, a project opens on its board: switching to a project you
  haven't visited, an agent exiting while you view it, and leaving Settings or
  Usage show the board rather than the project's first agent. A project you
  left from its board reopens there.

### Removed

- Amp harness support, including terminal and Integrated launches, presets, MCP
  configuration import, and conversation history import.

### Fixed

- The diff view no longer marks every line as changed when git checks a file
  out with CRLF line endings.
- Directory paths, home abbreviations, and labels handle Windows paths and
  drive letters, and AltGr characters such as `[`, `\`, and `@` type normally
  in terminals.
- Terminal and interface font stacks fall back to Cascadia Mono and Consolas.

- In Integrated conversations, the session context button sits at the edge of
  the conversation column, as it does beside a terminal, instead of at the far
  right of the window. Errors and the ended-session notice line up with the
  conversation too.
- A restarted or resumed agent keeps its auto-summary instead of waiting for
  your next message to get a new one.
- Idle agents are no longer re-read every interval just to find their recap
  unchanged.
- Placeholder names such as "Claude Code" that earlier restarts froze over
  later titles are cleared.
- Claude Code history shows slash commands as typed, such as `/compact`,
  instead of their `<command-name>` markup, and leaves out compaction
  summaries. This also cleans up the older turns of a restarted or resumed
  Integrated conversation. Claude Code history is reimported once.
- Integrated agents asked for a chart now draw it with `ui_save` instead of
  reaching for their own artifacts or HTML pages. Their launch instructions
  name the tool, and its description mentions charts, tables and diagrams so
  deferred-tool search finds it.
- In the browser, the folder picker opened from the New project dialog now
  appears above it instead of hidden underneath, which on phones covered it
  completely.
- Imported Claude Code history no longer stores an image tool result as
  truncated base64 text; it shows `[Image]` instead.
- `/new` in the assistant starts a fresh conversation with empty context.

- Stopping a terminal no longer fails when one of its processes exits while
  Patterm is reading its details from `/proc`.
- A Codex agent no longer keeps showing as working after a turn that ended
  immediately.
