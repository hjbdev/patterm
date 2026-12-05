# The M8 importer

PLAN M8 step 4: one command turns a stopped TypeScript data directory into a
Rust one. It covers `app.db`, `history.db` and the manifest files. Step 5,
the swap, is a later phase of the same command.

```sh
patterm-server import SOURCE_DIR TARGET_DIR [--reserve-gib N] [--rehearsal] [--secrets-key FILE]
patterm-server import SOURCE_DIR TARGET_DIR --cutover --ts-stopped --swap
```

## Safety

- **Source.** The databases are opened read-only. The Linux importer holds an
  open-file-description write lock on `runtime.lock.db` throughout the run.
  It conflicts with the SQLite locks taken by both servers. The importer
  writes the runtime lock directly. SQLite may update its shared-memory
  coordination file while reading.
- **Paths.** The configured live tree needs `--cutover --ts-stopped`. The
  importer checks source and target against the derived staging and sidecar
  paths, including their resolved parents. A partial directory without a
  matching durable ownership marker is preserved. An interrupted, owned
  stage is cleared and rebuilt in its private directory.
- **Verification and publication.** The marker records the canonical source
  path, source and output directory identities, and SHA-256 fingerprints of
  the import inputs, output and report. Database inputs include WAL bytes;
  SQLite shared-memory files and manifest entries deliberately skipped at
  import are outside the source fingerprint. Symlinks in copied assets are
  fingerprinted by their link targets. A retry verifies these pins under the
  source runtime lock. Publication renames the verified staging into an empty
  target pathname and fsyncs its parent. If the rename already happened, the
  importer recognises the verified tree at the target and records publication.
- **Activation.** `--swap` requires the live source and an output without
  seams. It checks that the paths are on one Linux mount and reserves an
  unused backup name beside live. A durable `swapping` marker pins the backup
  path and the lock inode. The importer links the original empty runtime
  lock into the output and fsyncs a temporary invalid SQLite header on that
  inode. The
  old and replacement trees then share the blocked lock, including for a
  TypeScript process that opened it just before the importer acquired it.
  The importer moves the output to the reserved backup name and atomically
  exchanges it with live. The original source ends up at the backup name.
  Both server versions remain blocked until the rename and the `swapped`
  marker are durable. The importer then returns the same inode to an empty
  SQLite lock file. Keep the TypeScript service stopped throughout cutover.
- **Recovery.** Rerun with the original arguments. The importer identifies
  the source and output by their recorded identities, wherever the exchange
  left them. Reusing a `verified` or `published` marker in a real run re-runs
  the current file manifest under the source lock and refuses current seams
  before trusting the stored report, so a marker written before a file became
  a seam cannot bypass it. It also refuses a stored report whose `seams` list
  is non-empty: a rehearsal that omitted data needs a fresh TARGET, not a
  strict reuse. Recovery
  refuses changed inputs, changed output or unexpected occupants. If a crash
  left the lock blocked after writing `swapped`, the importer verifies both
  snapshots before unblocking it. Older markers without identity pins and
  staging created before its ownership marker became durable require manual
  inspection. Preserve those paths and use a fresh target for another
  import.

The free-disk reserve is checked before each write transaction.

## Sign-in after activation

The imported password works unchanged: `server-access.json` keeps the same
scrypt hash, length and NFKC rules. Browser cookies do not. The Rust server
uses Laravel's database session driver (`owner_sessions` in `app.db`) instead
of the TypeScript HMAC token, so every signed-in browser signs in once more
after cutover. Passwords are never reset or re-hashed, and passwordless local
mode still needs no sign-in.

## Rolling back after activation

The exchange is reversible while both trees still share the runtime-lock
inode. Do this only after a completed activation, with the Rust server and its
host units stopped on every host, and with the TypeScript service and host
units still stopped from the cutover. Never run it while either version holds
a tree open.

1. Read the completed marker beside the original target. Check that `.phase`
   is `swapped`, and take the recorded backup and tree identities:
   `PHASE=TARGET.import-phase`,
   `BACKUP=$(jq -r '.swap.backup' "$PHASE")`,
   `OUTPUT=$(jq -r '.verified.output.tree | "\(.device):\(.inode)"' "$PHASE")`,
   `SOURCE=$(jq -r '.verified.source.tree | "\(.device):\(.inode)"' "$PHASE")`,
   `LOCK=$(jq -r '.swap.lock | "\(.device):\(.inode)"' "$PHASE")`.
   If the marker is not `swapped`, stop and inspect; this procedure does not
   recover a partial activation.
2. Establish orientation before changing anything. Compare each directory's
   `stat -c '%d:%i'` with the marker:
   - `LIVE` matches `OUTPUT` and `BACKUP` matches `SOURCE`: activation
     orientation. Continue at step 3.
   - `LIVE` matches `SOURCE` and `BACKUP` matches `OUTPUT`: an earlier rollback
     already exchanged them. Do not exchange again. If both lock links remain,
     verify them at step 3 and finish only the detach at step 5. If `LIVE`'s
     lock already has one link and `BACKUP`'s is absent, go to step 6. Any
     other lock state needs inspection.
   - Anything else: stop and inspect before running a destructive command.
     Identities, not names, decide the direction: an interrupted rollback
     leaves the same `swapped` marker and two lock links as activation.
3. Confirm both lock names are regular, non-symlink files, the same inode as
   each other and as `LOCK`, with two links and **zero length**:
   `stat -c '%d:%i %h %s' LIVE/runtime.lock.db BACKUP/runtime.lock.db`. The
   `swapped` marker can become durable while the shared lock is still the
   512-byte startup block. If the size is nonzero, stop and rerun the original
   import with `--cutover --ts-stopped --swap` to finish activation and
   unblock the lock; do not shorten it by hand. Then repeat from step 1.
4. In activation orientation, exchange the directories atomically:
   `mv -T --exchange --no-copy -- LIVE BACKUP` (GNU coreutils with
   `renameat2`, as on this host, or the same primitive). `-T` keeps the
   destination from being read as a directory, and `--no-copy` refuses a
   cross-filesystem copy fallback. `LIVE` is now the original TypeScript tree
   and `BACKUP` is the inactive Rust copy. Recheck step 2's identities and
   step 3's shared empty lock after the exchange.
5. Remove the runtime-lock link only from the inactive Rust copy:
   `rm -- BACKUP/runtime.lock.db`. Never remove `LIVE`'s lock: it is the file
   the restored TypeScript server opens. Confirm `LIVE/runtime.lock.db` now
   has one link and `BACKUP/runtime.lock.db` is absent.
6. Fsync both directory names and the exchange parent. On one mount,
   `sync -f LIVE BACKUP` flushes the filesystem holding the exchange parents
   and the inactive Rust directory whose entry was removed. Then start
   TypeScript at the live path.

The source tree is never modified: the removed link belongs to the inactive
copy, and step 5 is scoped to `BACKUP` after the exchange. A later cutover
needs a **fresh target**. The old `TARGET.import-phase` still records the
completed swap, so reusing `TARGET` would replay its recovery path instead of
starting a new import. Keep the inactive Rust copy as it was left, and import
into a new target name.

## Shared pieces

The history importer (`patterm/rr-m8-history-import`, eb2ad087) already has
the lock, alias refusal, refusal of existing targets and stale WAL, the disk
reserve, staged publish and table digests. These move unchanged into a small
new crate, **`patterm-staging`**, which depends only on std and sqlx.
- `patterm-history::import` keeps its logic and calls these helpers. When the
  held branch rebases, it drops its copies, about 150 lines.
- `patterm-server::import` owns the orchestration, because it needs the
  server's migrations and its vault. It calls the history importer with
  `TARGET_DIR.partial/history.db` as the target.

## `app.db`

Staging is built by the Rust migrations. Rows are then copied table by table
in `rowid` or primary-key pages, in bounded transactions, parents before
children. Triggers are disabled during the copy, and `context_revision` is
copied as it is. The table list is a manifest keyed to COVERAGE's rows.
**Every source table must have an entry.** A table with no entry, or a
nonempty table marked *seam*, fails the run. `--rehearsal` reports those
tables instead of failing.

| Disposition | Tables |
|---|---|
| **Carry, as is** (both schemas match column for column today) | assistant_inbox (ordinary pending and terminal rows; an in-flight digest claim is refused because its delivery is ambiguous; `dispatch_started_at` stays null; the AUTOINCREMENT high-water is seeded explicitly), assistant_memory, auto_summary_enrollments, auto_summary_memory, auto_summary_usage, conversation_import_sources, decisions, external_references, figure_templates, host_identity, harness_rate_limit_readings, harness_rate_limits, mcp_tool_permissions, memory_review_marks, peer_grants, project_links, rendered_figures, scratchpad_references, scratchpads, session_references, session_scratchpads, session_secrets (sealed values carried byte for byte, with `secrets.key`), session_worktrees, settings, timeline_events, todo_assignments, todo_dependencies, todo_references, todos, worktrees, notifications, integrated_submissions (uncertain stays uncertain), opencode_pending_prompts (handed back to OpenCode's host on resume, which settles them against the transcript), routines, routine_runs (the routines sweep fails an interrupted run once the server starts) |
| **Transform** | projects, processes, sessions, runtime_timers, mcp_servers, mcp_server_credentials, push_subscriptions, paired_hosts, peer_messages, integrated_held_prompts, todo_leases (all below) |
| **Rebuild** | app_artifacts_fts and its row map (from content, in bounded commits), migrations (the source ledger is recorded in the report), sqlite_sequence, sqlite_stat1, harness_installations (rediscovered on the host) |
| **Drop if empty, otherwise refuse** | the legacy history tables (conversation_deletions, conversation_import_batches, conversation_import_files, conversation_import_watermarks, conversation_messages, conversations), diff_snapshots, revisions |

A seam whose schema has since merged is refused, so it must become a carry or
transform entry. Each seam is filled in as its owner lands. It takes the PLAN
treatment from DISPOSITION and is verified the same way as every other table.
The hard Focus source checks (ambiguous `assistant_inbox` claims and legacy
`focusDigestId` held markers) run on fresh staging and again, under the source
lock, when reusing an authenticated Verified or Published output. Reuse also
checks a nonzero source `assistant_inbox` sequence against the report's Carry
digest, equal counts and its high-water expectation (`expected` and `actual`).
A zero sequence keeps historical zero-water reports reusable. A report written
before these checks cannot be reused to publish unsafe or under-seeded source
data.
The processes `auto_summary*` and `auto_status` columns and the auto-summary
tables are carried now that their schema has merged.

## Transforms

- **Agents still running** (live copy: 102 processes, 75 open sessions) are
  marked exited, the way TS's `ReconcileRuntimeAction` does after a reboot:
  - `status` becomes `exited`, or `failed` when there's a nonzero exit code;
  - `exited_at` is set to the cutover time;
  - `pty_process_id` is cleared;
  - the open sessions get `exited_at`.

  `resume_id` and `resume_status` stay unchanged, so the agents can be
  resumed natively.
- **Typed state from `argv`.** This follows `resolveSessionRuntimeState`:
  - Structured `runtime_state` wins.
  - Otherwise, when `argv[1]` names a supervised host kind, positions 0–4
    give the executable, host kind, socket, PID and config path, and
    `--patterm-hibernated` marks a hibernated session.
  - The result goes into `sessions.runtime_state`. The socket, PID and config
    path are then cleared, because they died with the host. The executable,
    resumability and hibernation are kept.
  - Packed bookkeeping is removed from `processes.argv`. Real command argv is
    left alone.
  - Argv positions may carry identities, so they're treated as secrets and
    never logged.
  - Rust reads only `saved` back. For Codex (`app-server`) the import fills
    it from the session's `model`, `reasoning` and `service_tier` and from
    TypeScript's `adapterData` (`serviceTierExplicit`, plan mode,
    `answeredPlanId`), as `patterm-host`'s Codex `saved` holds them.
    `adapterData`'s `needsMemoryRefresh` and `instructionsHash` have no Rust
    reader and are dropped. Antigravity's controls stay in
    `harness/acp/settings/`, which is copied.
- **Held prompts without a client ID.** TypeScript gave them `held_<uuid>`;
  the Claude and ACP hosts take only UUIDs, and Rust never mints `held_`.
  A `held_` row still `held` with no submission was never sent (a send
  writes its uncertain submission in the same transaction as it claims the
  row), so it gets a stable UUID derived from the process and message IDs,
  and its payload's `messageId` with it. Any other `held_` row may have
  reached the agent and stays, or becomes, `unconfirmed`. Every other stored
  prompt key is carried unchanged.
- **`runtime_timers`** are carried with their absolute deadlines, statuses
  and host-qualified watches (`host_<uuid>:process_id`). Watches on agents
  that were stopped follow TS's after-reboot rules when the server starts.
  The importer settles nothing itself: M4 owns the restart hand-over, so a
  timer that is overdue fires once.
- **Paired hosts.** `host_identity`, `peer_grants` and `project_links` carry
  as they are. `paired_hosts.credential` is sealed as a BLOB under
  `paired_hosts/<host_id>/credential`; the source's bearer text never reaches
  SQL. The other paired-host columns carry unchanged.
- **`peer_messages`** are settled on the staging copy, never the source,
  per PEER-V3.md:
  - outbound, never attempted: `bounced`, "Patterm was upgraded before this
    message was sent.";
  - outbound, attempted: `uncertain`;
  - inbound, still `queued`: `uncertain`.

  A queued row with a missing, non-integer or negative `attempts` value
  refuses the run; only zero is evidence of a never-attempted send. The
  report lists each settled row by ID, direction, attempts and outcome;
  the `(id, direction)` pair keeps a shared ID distinct in each direction.
  Other columns and terminal rows are left unchanged. Verification asserts
  that no row is left `queued` in either direction. The live copy has none
  queued today.
- **Web Push subscriptions.** `push_subscriptions` is carried with its
  endpoint, `p256dh`, label and delivery state. `auth`, the secret that lets
  the server push to the device, is sealed as a BLOB under
  `push_subscriptions/<id>/auth`; the source's plaintext never reaches SQL.
  `push-vapid.json` stays a copied file, so existing devices keep working.
- **Settled, never replayed:**
  - `integrated_submissions` and `opencode_pending_prompts` stay `uncertain`
    or `dropped`;
  - interrupted `routine_runs` are carried as they are: their agents are
    marked exited, so the routines sweep fails each one ("The agent ended
    before it reported.") when the server starts, as TypeScript's did;
  - `todo_leases` held by ended owners are released.

## Credentials, sealed before staging

Values are sealed in memory, so plaintext never reaches the staging
database or its WAL. If the source has no `secrets.key`, a fresh key is
written with mode 0600. If the source key is Electron-wrapped, export it once
with the desktop app's safeStorage identity
(`scripts/release/export-secrets-key.cjs --out NEW_FILE`) and pass the new
0600 file as `import --secrets-key FILE`; a wrapped source without one is
refused. The importer replaces only the staged copy with those exact bytes,
pins their digest and file identity in the verified marker under the source
lock, and never changes the source. Before search, history and publication it
opens every carried `session_secrets` ciphertext with that staged vault and
its bare record ID, refusing on any mismatch; no carried ciphertext is
allowed after the structural checks. A plain source key keeps the existing
path and needs no option.

| Source | Sealed as |
|---|---|
| `mcp_server_credentials.tokens`, `.client_information`, `.discovery_state` | BLOB, AAD `mcp_server_credentials/<server_id>/<column>` |
| `mcp_servers.env`, `.headers`, `.oauth_client_secret` | BLOB, AAD `mcp_servers/<id>/<column>` |
| `push_subscriptions.auth` | BLOB, AAD `push_subscriptions/<id>/auth` |
| `paired_hosts.credential` | BLOB, AAD `paired_hosts/<host_id>/credential` (PEER-V3) |
| `discord-tokens.json` (keyed by bot) | a vault row per bot. The file is not copied. |

**This changes M7.** The Rust MCP registry and credential store currently
read and write these columns as plaintext text, because I assumed the
importer would copy them as they are. This branch adds a migration that
retypes the columns to BLOB, and moves the adapters to seal and open. That
keeps the Rust server's own writes sealed as well.

**The AAD.** As CONVENTIONS fixes it, sealed columns use
`<table>/<id>/<column>`, so ciphertext can't be pasted into another column,
row or table. `session_secrets` keeps TypeScript's bare record ID, and
pairing's credential design stays with its own slice.

**`telemetry.v1.apiKey`** is a PostHog project ingestion key, which is
public by design, so it's carried unsealed. `server-access.json`,
`push-vapid.json` and the proxy files are copied with mode 0600, as they are
today.

## Files

These are copied per PLAN's manifest:
- each file is hashed and checked after the copy;
- symlinks are copied as symlinks and never followed (Chrome profiles keep
  `Singleton*` links);
- sockets and pipes inside copied directories are skipped and counted;
- permission modes and modification times are kept;
- anything in the "not copied" list is skipped by name. Under `harness/`,
  everything but the two copied directories is per-session state.

An entry the manifest doesn't list fails every run, rehearsal included.

Missing optional files, such as `discord-tokens.json` or `models/`, are
reported, not treated as errors.

`history.db` is a database entry: the combined stage imports it into the owned
staging and never copies it as a file. With it present, the file copier skips
its `history.db-wal` and `history.db-shm` entries so neither can be published
as a file; the history importer opens the source read-only and SQLite replays
a complete WAL into the staged database. A `-shm` holds coordination state,
not history. On their own, without `history.db`, either sidecar is an orphan
and names the history seam, so an app-only run cannot publish a split
snapshot.

## Verification, before `verified` is written

- **Coverage:** every source table and every manifest file has an outcome.
- **Carried tables:** row counts and per-column digests are compared with the
  source, using `patterm-staging`'s `TableDigest`. The comparison keeps
  storage class, null versus empty, and bytes.
- **Transformed tables:** counts are compared. Every change is accounted for
  by the transform's own log, such as rows marked exited or messages settled.
- **Sealed values:** each one opens to its source bytes.
- **Database checks:** `foreign_key_check` passes, `integrity_check` passes,
  and the FTS index passes its integrity check against the content.
- **Cross-database links:** six source-versus-staged joins are audited by
  identity, using read-only attached databases and aggregate queries:
  `conversation.session_id`, `session.(harness, resume_id)`,
  `conversation.source_file_id`, and batch/file/watermark `source_id` into
  `app.conversation_import_sources`. IDs and nulls are copied unchanged; a
  source reference that already pointed nowhere is reported as
  `source_missing` and does not fail. An identity that joined before but not
  after is `lost`, which fails the import before publication.
- **Report:** JSON with times, outcomes, the source ledger and checks. The
  top-level `app_peak_staging_bytes` and `app_peak_wal_bytes` describe app.db
  and its WAL only; `history.peak_wal_bytes`, `history.peak_disk_bytes` and
  `history.database_bytes` describe the history phase only. They are recorded
  as separate scopes, never summed into a whole-import claim. Older reports
  keep their `peak_staging_bytes`/`peak_wal_bytes` names through serde aliases
  and omit history counters that were not measured; a measured zero is
  recorded as 0. It contains no values.

## Status

Built on `patterm/rr-m8-app-import`: the command, the phases and swap, the
`app.db` half, the files, and the MCP sealing (migration
`2026_12_08_000001`; `vault::field` in CONVENTIONS). The combined wiring
stages `history.db` and carries the usage tables. Current dispositions:

- **history.db** is staged by the combined wiring: the parent calls
  `patterm_history::import_with_known_values` on the source under its runtime
  lock, with readable known values from the already-staged app vault, into
  `TARGET.partial/history.db`. A complete `-wal` is replayed by the read-only
  importer; the `-wal`/`-shm` files themselves are skipped by the file
  copier. An orphaned `history.db-wal` or `history.db-shm` names the same
  seam.
- **Usage** tables are carried: `conversation_import_sources` and the
  `harness_rate_limits`, `harness_rate_limit_readings` and
  `auto_summary_usage` tables match the TypeScript schema column for column
  and are copied row for row, then digested. A synthetic TypeScript-ledger
  fixture (75 migrations; 2 import sources, 3 rate limits, 6 readings and 3
  auto-summary usage rows) matched row for row, including IDs, NULLs and a
  quoted source path; `foreign_key_check` was clean. A source-only column was
  refused at preflight, and the report records all 75 source migrations.
- **`discord-tokens.json`** is sealed by the bots' Discord token owner: each
  `{bot_id: token}` entry becomes a `bot_discord_tokens` row sealed under
  `bot_discord_tokens/<bot_id>/token`, checked to open and added to the
  plaintext scan. The file is never copied.

The five paired-host tables are carried: identity, grants and project links
as they are; the outbound credential sealed; queued messages settled once
with their outcomes in the report. None is a seam any more.

**Combined staging** (reviewed importer `e9129ce3` on integration
`7404218a`; the vault-aware history API from `81d02113` is ported onto the
integration's current shared title planner): after the app tables and
files are staged and verified, the parent reads the readable known values
from the staged `session_secrets` through the staged vault, in process only,
and calls `patterm_history::import_with_known_values` on the source
`history.db` under the source runtime lock, into `TARGET.partial/history.db`.
Titles and the title search documents are redacted; the body parity check
covers the messages. Then the six cross-database joins are audited. An
orphaned `history.db-wal` or `history.db-shm` remains a named history seam;
beside a complete `history.db`, the file copier skips them and the read-only
importer replays a complete WAL through SQLite.

The source pin covers the main databases and non-empty WAL bytes. Beside its
main database, SHM and any zero-length WAL are coordination files and are
excluded from the pin; a non-empty WAL is pinned. A sidecar without its main
database is an orphan, a named history seam, and is pinned as one. An empty
`-wal` therefore cannot fail an unchanged source when a read-only open
materialises one. With that, a conversation committed only to
`history.db-wal` (absent from a main-file-only copy) was carried into the
staged database without warming the source. A marker saved before empty WALs
were ignored can still be reused: when the normalised digest mismatches for
the same directory and a regular zero-length WAL is present beside its
database, the saved-pin check retries the exact legacy digest. Non-empty,
malformed, removed or orphan sidecars do not use that fallback.

A published output's pin ignores only a deliberate empty coordination pair: a
regular zero-byte WAL and a regular 32 KiB WAL-index shared-memory file with
both headers initialised, `mxFrame = 0`, an at-rest checkpoint area and no
page-map bytes, beside a regular, singly linked database and no rollback
journal. The SHM is opened without following symlinks, read under its opened
descriptor and its pathname is rechecked while that descriptor is open. Before
either the normal or legacy digest is accepted, every present SQLite main and
WAL/SHM leaf must also be a regular file owned by this process, singly linked
and not a symlink; `runtime.lock.db` is deliberately separate. A read-only
inspection that creates or updates the pair therefore cannot invalidate reuse.
A changed main database, a non-empty WAL, an orphan, a symlink, a hard link or
a fabricated/non-regular artifact still fails. An older output pin that
included the pair still matches its exact legacy digest; once the pair's bytes
change, neither digest matches, so the pin fails closed. The staged join audit
opens a checkpointed staged database `immutable=1`; the source history keeps a
normal read-only WAL open.

Absent optional links stay as they are: `conversations.session_id` and the
batch/file `source_id` columns are nullable, and TypeScript's
`ResumeIdCaptureService` models a missing resume ID. A stored non-null ID
that points nowhere is kept with the history row and reported as
`source_missing`; dropping the row or nulling the ID would invent a
different history. Only a reference that joined before staging and not after
fails the run.

A synthetic TypeScript fixture (75 source migrations, 3 sessions, 3
conversations, 2 messages, 1 sealed secret, 2 import sources and joined/dangling/
null batch, file and watermark rows) imported strictly with `lost = 0` on all
six edges and `source_missing = 1` on each edge's deliberately dangling row.
The staged secret opened to its source bytes, the redacted title and the
search index contained no secret, and the report recorded all 75 source
migrations. A strict rerun reused the Published report with the target bytes
and inode unchanged. A rehearsal whose saved report carried usage and history
omissions was reused positively by another rehearsal; a non-rehearsal run
refused it as a stored seam, and the same report in a Verified marker was
refused before the partial could be renamed to the target. A rehearsal output
cannot be swapped in. A read-only inspection created the empty coordination
pair on both staged databases and two further inspections still reused the
Published output; changed main databases, a non-empty WAL, an orphan,
a fabricated 32 KiB SHM, hard-linked mains, hard-linked or symlinked SHMs and
an empty rollback journal all refused. A genuine `47f1fd3e` Published report
with the older peak names and no history counters reused unchanged, and
changing that output's SHM made it fail closed; hard-linking that legacy
output's main or its sidecar also refused. The new report records app.db and
history peaks in their separate scopes, including history WAL, disk and final
database bytes.

**Rehearsal boots.** A server started on a rehearsal's output reads the
copied `server-access.json`, including remote access, and tries to set up
Tailscale Serve for the live origin. Before booting one, remove `remote`
from that copy and set `password` to `null`. Its `mcp-proxy.json` port also
collides with the running TS server's.

**Rehearsal on devbox** (4 Dec, on integration c1f87cb2, a `VACUUM INTO`
copy of `app.db` plus the manifest files except `browser/` and `models/`):
42 s, 284 MB in 1,674 files, peak staging 83 MB, peak WAL 5.7 MB. Every
carried table matched its digest, routines (91) and routine_runs (210)
included. Expected versus actual, all equal:

| | Count |
|---|---|
| Running processes marked exited | 108 |
| Open sessions closed | 81 |
| Agent argv bookkeeping removed | 2,402 |
| Session runtime states recovered from argv | 2,401 |
| Uncertain submissions kept uncertain | 61 |
| OpenCode prompts kept pending or uncertain | 0 |
| Held prompts given a native UUID / kept unconfirmed | 0 / 0 |

No dead host fields (socket, PID, config path, `adapterData`) remain; 1,790
Codex sessions got `saved` and 34 keep a hibernation mark. A seeded copy with
four held prompts (an unsent `held_`, one with a submission, an
`unconfirmed` one and a plain UUID) gave 1 re-minted, 2 unconfirmed and 1
unchanged, and the minted UUID matched an independent derivation. Sealed
values: 31 MCP credential columns, 1 header map; all 7 `session_secrets`
ciphertexts opened, and the 55 plaintext secret values checked appeared
nowhere in the staged files. 18 seams hold data.

**Snooze columns carried** (4 Dec, on integration 239bd213, after snooze
merged): `projects.snoozed_until`, `processes.snoozed_at` and
`snooze_reminder` are no longer seams. A fresh copy ran in 41 s with the
same counts, push_subscriptions still a seam (1 row). The live copy has no
snooze values, so a scratch copy was seeded with 2 snoozed projects, 3
snoozed running agents and 2 woken ones with reminders: all came through as
they were, the 3 agents marked exited, and projects and processes matched
their digests. Like TypeScript's reboot reconcile, the import leaves an
exited agent's snooze alone; the workbench shows `snoozedAt` only while it
runs.

**Web Push and auto summaries carried** (4 Dec, rebased on integration
c071c9b4): a scratch source was built from the checked-in TypeScript
migrations and seeded with 300 push subscriptions, 3 enrolments, 2 memory
rows, 2 usage rows and 3 processes with the auto-summary columns. A
rehearsal copied push_subscriptions 300/300 and both auto-summary tables
3/3 and 2/2 with matching digests. All 300 `auth` values were sealed and
opened back by the shared vault (`vault::field`); the report's plaintext
scan passed, 26 WAL samples taken while the staging WAL was populated
(23 MB) held no auth plaintext, and the final WAL was absent after the
checkpoint. `push-vapid.json` was copied byte for byte with mode 0600. The
seed also held rows in `auto_summary_usage`, `paired_hosts` and
`peer_messages`: that rehearsal, before this peer slice, reported them as
seams and left them out, and a non-rehearsal run refused them. With those three tables emptied,
the non-rehearsal run published with no seams.

**Paired-host import** (4 Dec, scratch TypeScript schema): 1 identity, 1 grant,
1 project link, 1 paired host and 88 messages came through. Of 85 queued
messages, 22 outbound never-attempted rows bounced with the exact PEER-V3
sentence, 21 attempted outbound rows and 42 inbound rows became `uncertain`;
three terminal rows kept their status, error, attempts and timestamps. A
shared ID exercised both directions, the report listed all 85 outcomes, and
none remained queued. The credential opened with
`paired_hosts/<host_id>/credential`; 27 staging WAL samples (23 MB) and the
final staging files held no plaintext. A queued negative or non-integer
attempt count refused the run; a terminal negative count carried. History and
usage fixtures still refused.

A mismatch between an expected and actual count fails verification.
