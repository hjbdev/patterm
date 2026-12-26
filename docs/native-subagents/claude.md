# Claude Code native subagents

[Native subagents in Patterm and Rune](README.md)

Use the parent tool-use ID to group nested output. Correlate task and agent IDs when the stream provides them. A foreground delegation may have no background task. A tool ID alone grants no control over a session.

Expose task output only when a matching source exists. Some CLI versions omit lineage or local output. Preserve attribution when a parent row is missing and only offer stop for a task marked stoppable.

Check interleaved delegations, a foreground child without a task notification and late output after an older task leaves the list.
