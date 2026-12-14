# Vue and Rune feature parity

This checklist tracks observable workflows. A passing scenario covers the named behaviour only. Partial means an implementation exists but a behaviour or verification is missing. The source index lists the individual Vue surfaces to recheck when Vue changes.

## Baseline at ba96d199

| Vue route or surface | Rune entry point | Status and next check |
| --- | --- | --- |
| Home, projects, project, not-found, index redirect | sidebar, mobile, workbench | Partial. Verify deep links, rename, logo, snooze and guarded removal. |
| Process, terminal drawer | terminal, terminal_drawer | Partial. Drawer and resize tested. Check selection, paste, scrollback and find. |
| Worktrees, agent diffs redirect | context, project_pages, diff | Partial. Verify create, link, unlink, dirty state, tree and patch controls. |
| History, todos, scratchpads | context, history, project_pages | Partial. Check paging, search, attachments, resumed sessions and mutation errors. |
| Media, library | images, figure, mobile | Media page missing. Library navigation exists. Check transcript media, attachment opening, safe figure display. |
| Bot link, bot, assistant | bots | Partial. Messages exist. Live call control and audio absent. |
| Settings | settings | Partial. Look and feel, conversations, terminal, harnesses, bots, summaries, compaction, labels, notifications, MCP, hosts, remote access and About exist. Check models, presets, fonts and saving. |
| Usage, routines, routine log | usage, routines | Partial. Inspect filters, schedule editing, history and separate log route. |
| Launch, new conversation | launch, new_conversation | Partial. Check target, provider, preset and model choices. |
| Agent | conversation, composer, conversation_cards | Partial. Verify approvals, queue, interrupt, streamed controls, tools, figures and keyboard navigation. |
| Global palette, tray, mobile navigation | palette, shell, mobile | Partial. Nested launch choices, saved conversations, timer entry, settings, process and worktree actions, confirmation and Back are covered by the native palette suite. See remaining gaps below. |
| Sign-in, reconnect and paired hosts | sign_in, net, wire | Partial. Only fixture recovery, delivery and local state tested. |
| Browser-only and native integrations | net, terminal | Intentional differences include local path selection, native windows and control ownership. Verify per platform. |

## Baseline evidence

The eleven paired Chromium scenarios cover notifications, task layout, arrival, menus, thread switching, transcript groups, editing, mobile Back, settings, delivery and terminal sizing. The network replay covers cached, stale and incremental snapshots. See README.md for test commands. Never use a real backend, account, agent CLI, provider, microphone or production database to run these checks.

## Feature pass

[SOURCES.md](SOURCES.md) indexes 22 Vue routes, 45 palette ID patterns, 37 socket channel literals and the components and API calls behind them. Counts are discovery aids. A route with multiple dynamic actions can have substantially more behaviours.

| Area | Shipped in this pass | Evidence | Still outside this pass |
| --- | --- | --- | --- |
| Projects | Shared project actions on phone and desktop, rename, logo, snooze, wake, removal confirmation, worktree terminal | Browser rename conflict, cancel and SVG to PNG upload. Rust dialog, worktree, validation and stale reply tests | Native upload picker, exhaustive destructive flows against real worktrees |
| Terminal | Cell selection, copy, paste, wheel input and find in drawer and page | Rust text extraction and search. Browser subscription and resize on both, wheel and find in Rune | Server-wide search, application mouse mode, host selection synchronisation, image paste, real OS clipboard, drawer resizing |
| Media | Inline image attachments, conversation image collection and viewer, project Media filters, paging and details | Browser image and project navigation checks. Rust hash, type, decode, viewer and stale reply tests | Paired and imported transcript image retrieval, inline tool image placement, video playback, live agent HTML. Rune shows a notice rather than executing agent HTML |
| Conversations | Earlier pages, overlap handling, approval guard, next waiting on phone, palette navigation and terminal Ctrl+K | Both clients deny a synthetic request, switch to the next waiting thread and load a page with an overlapping row. Rust interaction and palette checks | Queued prompt editing, historical risk, authorisation, outcome and rationale, redaction counts and file references unavailable in the current message projection |
| Settings and launch | Catalogue, explicit discovery, preset editing and selection with model, reasoning and speed | Browser synthetic catalogue and width restoration. Rust preset validation, default ordering and picker layout | Separate one-off model and reasoning overrides. An empty profile list uses the harness default. Demo discovery is inert. Live discovery and launch were deliberately excluded |
| Bots | Local browser voice controls, connection state, mute, retry and teardown | Both clients deny and retry using a fake microphone with zero peers. An additional in-memory check used fake tracks, peer, signalling and audio context to verify mute, unmute and one release of each track and peer | Native audio, paired-host calls, real microphone, provider signalling, network quality and actual playback |

## Review decisions

- **Kept** the busy affordances and future-time check for snooze, workday time from notifications with local date conversion, a loading guard when there is no connection, disabled busy logo choices, wake failure reporting and duplicate wake prevention. **Rejected** the claim that a second snooze already reached the server. The submit handler checked busy before sending.
- **Kept** scoped dialog replies. A late removal triggers a workbench refresh. **Rejected** clearing whatever project is selected at reply time because a new project can already be active. A regression test switches the dialog target. **Kept** the four Vue phone actions and the extra desktop shortcuts.
- **Kept** earlier pages for arbitrary cursors with visible loading, retry, deduplication and a manual fallback. **Kept** history refresh, detail labels and Escape, request timeouts, retry after failed transcript images, a payload bound, clearing on sign-out and ignoring old media responses. **Rejected** appending every 48-image page to the collection. Rune retains a 12-item page with Previous and Next and fetches two images at a time to bound decoded image ownership.
- **Kept** fewer search invalidations and corrected the dim foreground index against the local VTE enum. **Rejected** changing modified key sequences or overlapping search semantics. Vue's TerminalInputRouter uses the same Ctrl arrows, Alt prefix and ordinary Home, End and Delete. The Rust host uses non-overlapping match_indices. **Rejected** accepting a snapshot for an unexpected PTY. Subscription changes explicitly clear the grid and late snapshots must stay isolated. **Rejected** routing paste at the root because another pane may own focus.
- **Kept** preset identity across refreshed defaults and cached relay updates arriving before bot settings. **Out of scope** are the remaining platform and workflow differences listed above and unaudited actions in the baseline matrix.
- **Kept** the second review's call ownership check. A replacement process or a change to a remote bot ends the call. The browser drops the callback with the peer, and settled calls stop scheduling polls. Late signals carrying a different call ID are ignored.
- **Kept** separate denial drafts and an in-flight reply guard through acknowledgement, failure or disconnect, including question, form and close responses. Rune stacks permissions one at a time, but the old shared draft could still cross requests on a refresh. **Kept** discarding old pages and stale errors on cursor expiry.
- **Kept** confirmation before deleting a global preset, and one installed-harness list for both launch surfaces. A separate Chromium run restricted the synthetic workbench to Codex and verified the new conversation prompt named Codex without starting an agent. Cancelling Delete left the preset intact and made no write.

## Reproduction and limits

Run the [offline commands](README.md) with separate static bundles. For the native suite use `mbx test --manifest-path ui/Cargo.toml --offline --locked`. The browser runner fails on unexpected API calls, socket operations, page exceptions or mismatched summaries. Some additional assertions exercise one client only. For example, Vue uses a native confirmation prompt for preset deletion and Rune uses a rendered dialog.

The reviewed build passed 292 Rust tests. All 15 cases passed in both Vue and Rune. The browser set comprises tray, tasks, arrival, voice, permission, waiting, earlier, overlays, navigation, conversation, composer, mobile, settings, delivery and terminal. Three generated overlay sequences passed with seed 157. All eight network replays passed using synthetic Rust responses for both clients at four simulated round trips from 5 to 250 ms, including an invalid cache base. These checks cover isolated behaviour only. They do not measure production latency or prove complete parity.

## Linux beta release review

- Kept the upstream licences for Rune's vendored crates. The regenerated notices cover 876 components and retain every npm and Rust entry from 0.8.0.
- Kept conditional requests for static Rune assets. The local WASM exceeds 40 MiB. A matching ETag saves transfer and compression on reload. The server still reads and hashes the file. Session HTML stays private and uncached.
- Kept the 2 MiB stack setting. Building from the UI directory picks up its Cargo configuration. The initial stack pointer was 2,097,152 in both the raw module and the wasm-bindgen output.
- Kept HTTP contract coverage for the redirect, separate Vue root, session injection, missing assets, WASM type, empty 304 response and same-size asset replacement.
- Out of scope for this beta are a permanent Rune build on every pull request and updating the dormant manual release-rust workflow. The local build covers the PR and the tag workflow builds Rune for both Linux packages. The manual workflow does not package Rune.


## Rune command palette

The server supplies commands for the current context. Tab or the actions button opens a process or worktree menu. Escape backs out one level. A destructive command requires confirmation. Saved conversations come from the loaded project history, limited to 20 entries.

Remaining Vue differences include workspace content search, quitting the server, assistant and bulk agent restarts, managing existing timers, per-agent action menus, the integrated new conversation command, project snooze and visibility controls, bot filters and the Agents page. Search ranking, aliases, recent commands, page affinity, section limits and scroll reset when typing also differ. Launch from a blank new conversation needs a first message.
