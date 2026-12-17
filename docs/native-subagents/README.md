# Native subagents in Patterm and Rune

Research and implementation plan · 17 December 2026 · Patterm `63241dd8`

**Put native children in the same sidebar family as Patterm children.** Select a child to read its own transcript. Leave one compact, linked delegation entry in the parent and keep the parent’s answer intact. Never require a visible tool call to decide who wrote a message.

This review covers all four [registered harnesses](../../crates/patterm-protocol/src/harnesses.rs). The linked audits compare each provider contract with Patterm at `63241dd8`. The diagnosis and design below refer to that baseline.

## What this branch implements

Rune groups live native children with the session that owns them on desktop and mobile and in the palette. Their identity is the owning session and process plus the harness task ID. A native child has no Patterm process of its own. Selecting it opens the harness task output read-only. Selecting the parent returns to the draft. Interruption depends on the owning harness and the controlling connection.

The server projects native task summaries into the workbench, omitting result detail. The paired relay qualifies the process and stored images while preserving native row references. The parent transcript links readable children. When metadata or output is unavailable, Rune keeps attributed rows in labelled detail, including rows whose parent step has left the window. Ordinary shell jobs and aggregate workflows stay in the task list.

| Harness | Evidence and limits |
| --- | --- |
| Codex | Discovery reads one page of up to 100 descendants, with one direct-child fallback on rejection. Live thread events and visible spawn rows provide additional evidence. Direct children have an output reader. Deeper relationships can be displayed without granting access to another thread. |
| OpenCode | A bounded direct session listing supplements tool metadata. Loaded child transcripts can reveal further descendants. Only a verified direct child can be interrupted. |
| Claude Code | Stream events supply task, agent and tool references. Some task types lack local output and some CLI versions omit lineage. |
| Antigravity | The existing tracker recognises direct children. A local transcript file enables reading. Role matching and private file formats remain fallible. |

This change covers live presentation and routing. Hibernated sessions restored after server restart repopulate children on their next live snapshot. Durable history reconstruction, changes to approval policy or MCP identity, new native controls, and whole-family cancellation remain separate work. The checklist below covers those broader concerns as well as this implementation.

### Review decisions

* **Kept** the direct-read boundary for Codex. The driver scenario captures a grandchild row under a thread-scoped spawn ID even though its own endpoint is denied. Rune can show that captured subset in the grandchild drawer while it is still loaded.
* **Kept** the active turn as the source of truth after an earlier wait completed. Projection tests cover a resumed child and a discovered idle thread with no recorded turn outcome.
* **Kept** image and process routing for both message formats. The TypeScript service returns `messages.data` and the Rust service uses `snapshot.messages`. The remote merge smoke exercises both.

## A reproducible cause of the leak

A paired host can break nesting even with the spawn tool still visible. The same field name has two meanings. A workbench session’s `parentId` names a Patterm session. A conversation message’s [parentId](../../crates/patterm-protocol/src/conversation.rs#L69-L73) names a native tool row. The [relay](../../crates/patterm-server/src/relay/ids.rs#L11-L26) treats both as host records. Native tool IDs usually pass through unchanged.

I ran the repository’s actual [View::qualify](../../crates/patterm-server/src/relay/ids.rs#L175-L221) and [Rune nest](../../ui/crates/patterm-ui/src/components/transcript.rs#L280-L299) functions together in a disposable local probe. It used the ID shape from the [Codex smoke fixture](../../tests/codexAppServerSmoke.ts#L352), synthetic messages and minimal row types carrying the IDs. No live agent traffic was captured.

| Same two input rows | Tool ID | Child’s parent reference | Top-level rows | Nested rows |
| --- | --- | --- | ---: | ---: |
| Local | `spawn_1` | `spawn_1` | 1 | 1 |
| Through peer `desk` | `spawn_1` | `desk:spawn_1` | 2 | 0 |

I repeated the probe with [OpenCode-style](../../crates/patterm-harness/src/opencode/projection/mod.rs#L488-L498) `msg_abc-0` and [Claude-style](../../crates/patterm-harness/src/claude/projection/rows.rs#L56-L85) `toolu_abc`. Both failed the same way. [Antigravity’s](../../crates/patterm-harness/src/acp/projection/subagents.rs#L13-L20) `tool:abc` stayed nested because the relay leaves IDs containing a colon alone. A synthetic `process_7` also stayed nested because both sides were rewritten. These are sample shapes, not captured provider payloads.

A live replacement in the same probe also acquired `desk:spawn_1`. Both [subscription replies](../../crates/patterm-server/src/relay/client.rs#L418-L461) and [live conversation events](../../crates/patterm-server/src/relay/conversations.rs#L346-L366) use this conversion. The [TypeScript relay](../../app/Services/RemoteClientService.ts#L1190) has the same broad rule. This explains how child output can appear as parent messages on a paired machine. It does not establish which path produced a particular screenshot or whether every occurrence used a peer.

**There is a second, local failure mode.** Removing the anchor from the input also left the child top-level. Rune only nests a child if it finds its parent in the current slice. Trimming, reconnecting or loading a page without the spawn can all leave that reference unresolved. The [Codex audit](codex.md) walks through the eviction sequence and an independent parallel-spawn race. Parent-authored summaries and child results returned by a wait tool are legitimate parent content. They need a different presentation from the child’s raw work.

## What each adapter can support

| Audit | Native identity and evidence | What Patterm can open today | Safe actions today |
| --- | --- | --- | --- |
| [Codex](codex.md) | Child thread, parent thread, collaboration receivers or activity | Paged items for a verified direct child. Live tracking also knows some deeper descendants | Interrupt a known descendant’s active turn |
| [OpenCode](opencode.md) | Child session plus parent session and originating tool part | Paged items after an ancestry check. A task kind can be the agent’s name | Interrupt a known direct child. Shells stay separate |
| [Claude Code](claude.md) | Parent tool-use ID for grouping, task and agent IDs when available | Live nested work and task output when a matching source exists. Foreground delegation need not have a background task | Stop only a task marked stoppable. No independent session controls inferred from a tool ID |
| [Antigravity](antigravity.md) | ACP tool activity and provider-specific child or workflow records where correlated | Supported child output, workflow or board views. Evidence can be partial | Agent tasks are read-only in the current adapter. Command stop scopes do not apply to agents |

The [shared Task](../../crates/patterm-protocol/src/conversation.rs#L242-L275) also represents shells, monitors and workflows. A string comparison with `kind == "subagent"` misses agents and a blanket conversion would turn unrelated jobs into sidebar children. The [workbench](../../crates/patterm-protocol/src/workbench.rs#L245-L274) has a background task count but no native family list. [Rune session selection](../../ui/crates/patterm-ui/src/state/workbench.rs#L45-L91) expects a process. Appending fake sessions would expose actions against the wrong owner.

## What the user should see

* A native child appears below its real parent with the usual indentation, activity indicator, fold behaviour and keyboard navigation. Include the same family in the mobile switcher and “Go to subagent”. Keep the existing muted host label for paired work. Show the provider in details and make read-only status clear on selection.
* Use the assigned name or role and a short task description. Keep prompts, reasoning and tool output out of sidebar metadata. A running or blocked child contributes once to the family’s indicator even if it is also on the task shelf. A parent finishing its turn does not finish its children.
* The parent shows a compact delegation with progress and a link. Group spawn, wait, status updates and result behind that entry where they describe the same delegation. A wait for several children links to each. Keep errors, user decisions and the parent’s own response visible. Full tool payloads remain inspectable. Do not remove text by matching words against a child’s reply.
* Selecting a native child opens its output in the conversation area with a back link to its parent, preserving each view’s scroll position and the parent’s draft. Do not show a working composer that actually sends to the parent. Initially offer read, copy, jump to parent, and a precisely scoped interrupt where supported. Patterm-managed children keep normal session controls.
* Show an approval or question with its origin and an attention marker on the family. Make it reachable from the parent even when the child transcript is unavailable. Render one underlying request, resolve once and clear every view on completion. Never forward a child’s tool action as a new user prompt.
* Keep completed children folded and reachable for the life of the family. Mark a detached or disconnected source as unavailable or stale. Use a verified matching history entry when possible. A missing output file, absent anchor or truncated list is not proof of completion.

## Implementation order

### 1. Repair the existing boundary first

Give integrated conversation payloads a typed relay transformation. Qualify the owning process, mapped project and actual Patterm references such as stored attachment hashes. Preserve opaque native row IDs and their references together. Cover snapshot messages, older pages, task output, replacements and typed appends. Include native IDs that happen to look like `process_7` or `session_1`. Keep [workbench session ancestry](../../crates/patterm-server/src/relay/workbench.rs#L507-L516) qualified. Removing `parentId` from the global list or stripping colons in Rune would break other records. Apply the same rule to the older server if it still serves paired clients.

In Rune, quarantine unresolved child rows from top-level prose. Keep them available via a labelled child detail or unresolved group, fetch the correct window once and reattach by exact identity when possible. Preserve child context across initial reads, buffered deltas and reconnects. Bound unresolved data and signal incomplete output rather than guessing. This repair can ship separately and helps existing versions that still send nested rows.

### 2. Carry identity independently of transcript layout

Have each adapter emit a small, explicit description of a native child. Add an optional collection to the conversation snapshot and a revisioned child update or invalidation. Retain the old task representation for existing clients. Avoid persisting a second agent process or manufacturing a resume ID.

| Proposed information | Rule |
| --- | --- |
| Owner | Stable host identity, project, Patterm session and harness. Resolve current process and connection generation for each read or action |
| Native child key | Provider-scoped child ID under the owning native root. For tool-only observations keep a provisional reference scoped to the parent and call. Merge only with authoritative evidence |
| Relationships | Immediate native parent when known, spawn item IDs, output lookup ID and any separate interrupt target. Keep the root as the authorisation boundary |
| State | Separate current turn activity, outstanding requests, last outcome, last observed revision and source availability. A resumed child reuses the same row |
| Capabilities | Explicit ability to read output, page, observe live updates and interrupt, including stop scope. Unknown defaults to unavailable |

Key child items by owner, native thread and item ID. Never attribute a foreign event to the parent simply because a mapping has not arrived. For concurrent spawns keep early events by thread and reconcile on a receiver, parent or provider link. Validate the entire chain before enabling deeper descendants. Reject cycles and cross-project references. For missing ancestry show only verified, scoped information.

### 3. Use a common sidebar and separate output

Publish child summaries through the existing workbench snapshot and patch mechanism so background parents can show children without one subscription per child. Emit state changes, not token deltas. Build Rune’s family from two explicit targets, a managed session or a native child owned by a session. Keep session commands, close cascades, MCP addressing, timers and worktrees on real sessions. Never expose a native child as a Patterm `send_message` target merely because it has a row.

Reuse [the output route](../../crates/patterm-server/src/http/agents.rs#L73-L93), [output formats](../../crates/patterm-harness/src/task_output.rs) and [drawer reads](../../ui/crates/patterm-ui/src/state/task_drawer.rs#L461-L537). Bind each read to the selected owner, target, request token and generation. Fetch the visible child only. Honour cursors, unchanged responses and missing output. Cancel polling on navigation. No full child reads just to paint the sidebar. Keep the task shelf for shells and jobs, and make any remaining child shortcut open the same view.

Keep mutations on [controller-only operations](../../crates/patterm-server/src/agents/socket.rs#L260-L276), through the owning process and existing [relay allowlist](../../crates/patterm-server/src/relay/allowlist.rs). Revalidate current ownership and exact stop scope at the host. Discard stale replies on peer rename, disconnect or process replacement. Do not replay pending mutations.

### 4. Retire duplicated child output safely

Start with Codex, then OpenCode. For capable clients stop copying child bodies into the parent once the dedicated view can recover them. Preserve parent operations, outcomes and links. Negotiate compatibility for older hosts and clients, including cached previews, before removing nested payloads. Retain fallback details for Claude and Antigravity when there is no independently readable child. Reuse [history families](../../crates/patterm-history/src/families.rs) for verified native relationships. [Claude history](../../crates/patterm-history/src/sources/claude.rs) currently imports child files for usage and skills, so a universal historical transcript cannot be assumed.

## Findings that affect scope

* **Kept for Codex.** Support both collaboration and activity items. Remove the newest-spawn guess. Preserve child identity through seed reconciliation, eviction and concurrent turns. Discovery must cover past the current task cap and retain immediate ancestry. Keep read and interrupt permissions separate for grandchildren.
* **Kept for OpenCode.** Reconcile children created through commands, Code Mode and automation even without a tool anchor. Verify ownership and distinguish interactive delegation from unrelated background jobs. Respect the installed version’s depth and report format. Expose a labelled result when available without displaying a synthetic report as a user message. Separate model-side approvals, native user approvals and Patterm parent review. Label direct interruption accurately and recheck surviving jobs and descendants before reporting a family stopped.
* **Kept for Claude Code.** Carry task lineage and agent IDs when the installed protocol supplies them. The [SDK documents agent IDs](https://code.claude.com/docs/en/agent-sdk/subagents) but Patterm’s [assistant and user frames](../../crates/patterm-harness/src/claude/protocol.rs#L77-L176) currently keep the parent tool reference. Check forwarded text, task updates, resume, orphan notifications and interrupt scope against the CLI before relying on SDK behaviour. Honour permission restrictions even if the request originates in a child. Review inherited MCP access and the parent’s identity before exposing any new actions.
* **Kept for Antigravity.** Treat role matching, idle timeouts and private-file observations as fallible. Recheck wake-ups, pending questions, close counts and hibernation against native activity. Preserve ambiguity when ownership is unclear. Handle nested children and historical family links only with evidence. Check negotiated ACP support before relying on child session events, including permission and free-text question routing.
* **Rejected.** Recursively rendering every child tool in the parent would retain the load and attribution problems. Converting native children into managed processes would introduce misleading controls and duplicate ownership. Matching reports by text would lose legitimate parent replies.
* **Out of scope.** Changing native delegation defaults, auto-approving requests, custom agent definitions, per-child model settings, fork and worktree management, adding a new agent runtime, globally enabling child resume, and implementing whole-tree cancellation. These require separate product decisions or upstream guarantees.

## Acceptance checks

1. Replay identical local and paired snapshots, live events, bundled reconnects and older pages. Assert the child and anchor still match. Confirm real workbench parent IDs and attachment links still resolve. Mix new and old hosts.
2. Run two children and a grandchild, reverse their start order, interleave identical item IDs, drop the anchor and reconnect. Count each verified child once. Check parent prose, reply previews, copy, search, notifications and cached previews for child content. The parent’s final summary appears once.
3. Switch between two parents on different hosts with identical native IDs. Delay a page and an approval response across a switch. Verify that neither crosses owners. Deny a sibling’s output request and a non-controller’s stop.
4. Exercise a parent that finishes early, a child that asks for approval, failure, interrupt, resumed work, cold restart and missing history. Check desktop, mobile, palette, fold counts, draft retention and back navigation.
5. Exercise a shell, a workflow, a managed Patterm child and a native child together. Confirm the right actions and no double counting. Count output reads with the parent closed, open and with a child selected. The sidebar must not trigger per-child transcript polling.

The original comparison used the relay and nesting probe above. These checks are a validation plan, including scenarios that require live harnesses. No live host, installed harness settings or user data were changed.
