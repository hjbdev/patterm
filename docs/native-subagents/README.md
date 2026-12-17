# Native subagents in Patterm and Rune

Rune groups live native children with the session that owns them on desktop and mobile and in the palette. Their identity is the owning session and process plus the harness task ID. A native child has no Patterm process of its own. Selecting it opens the harness task output read-only. Selecting the parent returns to the draft. Interruption depends on the owning harness and the controlling connection.

The server projects native task summaries into the workbench, omitting result detail. The paired relay qualifies the process and stored images while preserving native row references. The parent transcript links readable children. When metadata or output is unavailable, Rune keeps attributed rows in labelled detail, including rows whose parent step has left the window. Ordinary shell jobs and aggregate workflows stay in the task list.

| Harness | Evidence and limits |
| --- | --- |
| Codex | Discovery reads one page of up to 100 descendants, with one direct-child fallback on rejection. Live thread events and visible spawn rows provide additional evidence. Direct children have an output reader. Deeper relationships can be displayed without granting access to another thread. |
| OpenCode | A bounded direct session listing supplements tool metadata. Loaded child transcripts can reveal further descendants. Only a verified direct child can be interrupted. |
| Claude Code | Stream events supply task, agent and tool references. Some task types lack local output and some CLI versions omit lineage. |
| Antigravity | The existing tracker recognises direct children. A local transcript file enables reading. Role matching and private file formats remain fallible. |

After a server restart, hibernated sessions repopulate children on their next live snapshot. The sidebar does not reconstruct historical families.

## Ownership across hosts

A workbench session’s `parentId` identifies another Patterm session. Qualify it with the host. A transcript row’s `parentId` refers to a native tool row. Preserve that value alongside the tool ID in both `snapshot.messages` and `messages.data`. Qualify stored images and process references separately.

A process can outlive a session. Look up children by session ID so an ended session cannot inherit the children of its replacement. Treat native IDs as local to the owning session, even when two hosts return identical IDs.

## Adapter controls

| Adapter | Native identity and evidence | What Patterm can open today | Safe actions today |
| --- | --- | --- | --- |
| [Codex](codex.md) | Child thread, parent thread, collaboration receivers or activity | Paged items for a verified direct child. Live tracking also knows some deeper descendants | Interrupt a known descendant’s active turn |
| [OpenCode](opencode.md) | Child session plus parent session and originating tool part | Paged items after an ancestry check. A task kind can be the agent’s name | Interrupt a known direct child. Shells stay separate |
| [Claude Code](claude.md) | Parent tool-use ID for grouping, task and agent IDs when available | Live nested work and task output when a matching source exists. Foreground delegation need not have a background task | Stop only a task marked stoppable. No independent session controls inferred from a tool ID |
| [Antigravity](antigravity.md) | ACP tool activity and provider-specific child or workflow records where correlated | Supported child output, workflow or board views. Evidence can be partial | Agent tasks are read-only in the current adapter. Command stop scopes do not apply to agents |

## Acceptance checks

1. Replay identical local and paired snapshots, live events, bundled reconnects and older pages. Assert the child and anchor still match. Confirm real workbench parent IDs and attachment links still resolve. Mix new and old hosts.
2. Run two children and a grandchild, reverse their start order, interleave identical item IDs, drop the anchor and reconnect. Count each verified child once. Check parent prose, reply previews, copy, search, notifications and cached previews for child content. The parent’s final summary appears once.
3. Switch between two parents on different hosts with identical native IDs. Delay a page and an approval response across a switch. Verify that neither crosses owners. Deny a sibling’s output request and a non-controller’s stop.
4. Exercise a parent that finishes early, a child that asks for approval, failure, interrupt, resumed work, cold restart and missing history. Check desktop, mobile, palette, fold counts, draft retention and back navigation.
5. Exercise a shell, a workflow, a managed Patterm child and a native child together. Confirm the right actions and no double counting. Count output reads with the parent closed, open and with a child selected. The sidebar must not trigger per-child transcript polling.
