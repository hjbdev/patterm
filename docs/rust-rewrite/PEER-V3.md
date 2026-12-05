# Peer protocol v3

How paired hosts talk once they run the Rust server. TS speaks v2. Hosts
upgrade together (PLAN), so v3 talks only to v3, refuses v2 before changing
anything, and keeps every pairing, so paired hosts reconnect after M8
without pairing again.

The work comes in two parts on one branch, each reviewed separately:
- **Part A:** storage, admission and hello, the management plane, the agent
  plane (`host_read`, routines, messages, remote watches) and the common
  limits.
- **Part B:** the owner UI plane (merged workbench, typed relays, terminals,
  uploads). Part B is a merge gate for M8.

## Kept from v2

- **Pairing.** `POST /api/peer/pair` with `{protocol_version, code, host_id,
  name}`, which returns `{protocol_version, host_id, name, credential}`.
  - Codes: 8 characters from `ABCDEFGHJKMNPQRSTUVWXYZ23456789`. They live
    10 minutes, are held in memory, and are dropped after 5 wrong tries.
  - Credentials: `ptp_` + 32 random bytes in base64url. The issuing host
    stores only the lower-case SHA-256 hex of its exact UTF-8 bytes.
  - Host IDs (`host_<uuid>`), the name rule and the message texts are
    unchanged.
- **The link.** One WebSocket per pair at `/api/peer/link`, with a Bearer
  credential.
  - The pairing host dials, with a backoff of 1, 2, 5, 10, 30 and 60 s
    (±20%). When both dial, the link the lower host ID opened wins.
  - 15 s pings, a 10 s hello timeout and 16 MiB frames.
  - Close codes: 4000 protocol, 4001 incompatible, 4002 replaced,
    4003 unpaired.
- **The envelope.** JSON text frames: `hello`, `request {id, method,
  params?, timeout_ms?}`, `response`, `event {event, payload?}`. Nothing but
  `hello` is accepted until both hellos have arrived.
  - `timeout_ms` is new in v3: the caller's deadline in milliseconds. It
    defaults to 20,000 when absent and is clamped to at most 120,000. The
    receiver's clock starts when the frame arrives, before it queues (see
    Deadlines).
- **Binary frames.** Terminal damage: `'P' 'T' 0x01`, a u16 BE ID length, the
  process ID, then the sidecar damage payload.

## Changed in v3

1. **`client.rpc` goes.** It relayed TS `/api/rpc` channels, which Rust
   doesn't have. v3 relays what Rust's browser uses instead: `client.api`
   (typed routes), `client.socket` (socket operations) and `client.tool`.
   `client.upload` stays for uploads.
2. **Structured errors.** A response is `{id, result}` or
   `{id, error: {status, message}}`, where `status` is what the handler would
   give a local client. Transport failures are never responses (see Status
   mapping).
3. **No capability flags.** v2's `binary_frames` and `workbench_patches`, and
   their fallbacks, go: the base64 `terminal.frame` event and the unversioned
   workbench reads.
4. **`data.changed` may name several topics.** Receivers ignore topics they
   don't know.
5. **No permessage-deflate.** tungstenite 0.29 lacks it; the rehearsal under
   Limits checks the frames still fit.

## Admission, hello and versions

Every check comes before any state changes. Nothing consumes a code,
issues or touches a grant, or installs a link until the version and
identity match.

- **Admission**, as in TS, for every pair request, link upgrade and dial:
  - The Host header must name one of this server's origins, including its
    effective Tailscale Serve origin.
  - No Funnel header.
  - With an owner login set, a request through the Serve origin must carry
    no `Tailscale-User-Login` or the owner's.
  - No `Origin` and no `Sec-Fetch-Site`.
  - The pairing block ("Pairing is off because …") applies to dialling and
    accepting links as well as to pairing.
- **Hello binding.** Before a link is installed, `hello.host_id` must equal
  the admitted grant's `host_id` (inbound) or the dialled row's `host_id`
  (outbound). Otherwise the link closes with 4003. Until then, only `hello`
  is read.
- **Revocation fence.** Installation re-checks that the same grant (inbound)
  or the same `paired_hosts` row and credential (outbound) is still current.
  It does this under the lock that unpairing and re-pairing take.
  - Unpairing revokes the grant and deletes the row. Re-pairing rotates the
    grant.
  - Either one also retires every installed generation for that host and
    drops its waiting requests.
- **Who checks what.** Inbound Host, owner-login and loopback-UID checks run
  on the receiving host. Dials use the stored HTTPS URL and follow no
  redirects.
- **v3 accepting a pair request.** The version is checked first. Version 2
  gets 409 `{error: "This host runs a newer Patterm (peer v3). Upgrade the
  other host, then pair again."}`, and the code is kept. The key stays
  `error`, which TS displays.
- **v3 pairing to TS.**
  - TS answers version 3 with 400 `{error}` before redeeming, and v3 treats
    any non-2xx as a refusal.
  - A 2xx with a version other than 3 is refused before anything is saved.
- **A link to v2.** The hello mismatch closes with 4001.
  - `last_error` is diagnostic only, written for outbound dials, and
    inbound-only status stays in memory.
  - The owner is told once: "<name> runs an older Patterm (peer v2).
    Upgrade it; the pairing is kept."
  - The dialer retries at the 60 s step. TS's dialer also retries and shows
    its own 4001 text.

## Authority

The caller is `PeerCaller {host_id, name}`, taken from the authenticated
link and never from params. Every method is default-deny: one table maps
each method, and each route, socket operation or tool under it, to a
handler. Anything else gets 403. "Hidden" only hides a tool from agents; the
tables decide what a peer may do.

**Management plane (Part A).** These are owner-to-owner actions, sent only by
the calling host's owner actions (the hidden `hosts_*` tools). No agent tool
reaches them.
- `peer.ping`, and the events `peer.renamed` and `peer.unpaired`.
- `projects.list`: every listed project, linked or not, so the owner can
  choose.
- `projects.link` and `projects.unlink`.

**Agent plane (Part A).** Agents act only within linked projects:
`project_id` must have a `project_links` row for the caller, or the answer
is 403 "That project is not linked with <name>."
- `agents.read`, with these tools only:
  - `list_processes`, `get_process_status`, `get_project_status`,
    `get_process_output`, `get_conversation_output`, `search_output`,
    `get_process_ports`, `worktree_list`, `diff_current` and `diff_file`.
    These run as a remote caller scoped to the project.
  - The context reads: `todo_list`, `todo_get`, `scratchpad_list`,
    `scratchpad_get`, `reference_list` and `list_decisions`. These run as
    the owner, scoped to the project.
- `agents.routine`, with `routine_list`, `routine_get`, `routine_create`,
  `routine_schedule_once`, `routine_update`, `routine_delete`,
  `routine_runs`, `routine_log` and `routine_run`. The routine is saved,
  owned and run on this host. `routine_run_now` is not allowed.
- `agents.message`: see Messages.
- Every secret tool refuses a remote caller with "Secrets belong to agents
  on their own host". This is a guard inside the tools as well as their
  absence from the tables.

**Owner UI plane (Part B).** TS parity. Pairing two of the owner's machines
extends owner access, through allowlists ported from TS:
- `client.tool`: TS's peer `allowedTools`, which is `BROWSER_TOOLS` minus
  `hosts_*`, plus `timer_cancel`, `timer_pause`, `timer_resume`,
  `integrated_restart`, `bot_restart`, `secret_save` and `secret_remove`.
  Each tool goes to whatever Rust route or socket operation replaced it.
  - That includes MCP server configuration and update apply, as on a TS
    server.
  - Excluding them would be a product change. I have no concrete security
    reason to propose one: the plane already controls terminals, which
    means a shell.
- `client.api` and `client.socket`: the Rust equivalents of TS's
  `RELAY_CHANNELS` and of the routes above, each entry naming its TS origin.
- Never relayed, as in TS: the pairing, peer, password and access routes.
  Agent secret tools aren't browser tools, so the plane can't reach them.
- **Control.** The originating host relays a controller-gated operation only
  if its browser controls that remote process. The executing host checks
  that the peer holds control again at dispatch.
- **No onward routing.** A qualified ID (`x:process_7`) or a `host` field in a
  relayed request gets 400 "That record is on another host."

## Messages

**Cutover.** It follows PLAN M8 step 2: a bounded live drain, then both
hosts stop.
- The importer settles rows still `queued` on the frozen staging copy, never
  on the live TS database:
  - outbound, never attempted: `bounced` "Patterm was upgraded before this
    message was sent.";
  - outbound, attempted: `uncertain`;
  - inbound: `uncertain`.
- The cutover log lists each outcome, and activation asserts that no row is
  queued in either direction.
- After that, it's a reboot of both hosts:
  - Targets that are stopped, closed, missing, not an agent, or in an
    unlinked project bounce.
  - Resumed agents are new processes.
  - Timers follow TS's reboot rules, and M4 owns restart's timer hand-over.

**Sending.** As TS does, plus bounds:
- **Limits.** Bodies are at most 64 KiB. At most 1,000 queued rows or
  16 MiB of queued bodies per peer; past that, `send_message` refuses:
  "send_message: too many messages are waiting for <name>; wait until it
  reconnects."
- **One worker per peer.** Wakes are coalesced, and only one request is in
  flight.
  - It takes the host's FIFO head by `(created_at, rowid)`, so equal
    timestamps keep the source order.
  - The ID stays the same across retries. A closed link or a timeout leaves
    the message queued.
- **Recording an outcome.** One transaction, guarded on `status = 'queued'`,
  so a reply and an unpair settle in whichever order they arrive. The
  first to land wins; the other is ignored.
- **Retries.** These leave the head queued and retry it with the same ID,
  for as long as they last:
  - a closed link or a timeout;
  - 503, including busy and a deadline refused before dispatch;
  - 408 and 429.

  The peer's worker waits on one bounded backoff (5 s, 15 s, 60 s, then
  every 60 s). The first 5 s is a floor nothing cuts short. After it, a new
  link generation may end the wait early; a new send never does. A send
  queued behind a failed head returns at once: "<name> has not taken the
  message yet. It is queued for retry." TS flushes only on send or connect
  and stops at a failed head. Otherwise, with the host connected, a send
  waits until its message's first try has finished (settled or failed for
  now), up to the message timeout plus 5 s, then answers from the row, as
  TS read the row after its flush.
- **A persistent 5xx.** Any other 5xx is retried the same way, but after 10
  such failures of one head, or 30 minutes since its first, the head
  settles `uncertain` with a `message.uncertain` timeline row giving the
  status and message, and the queue moves on.
- **Permanent refusals** settle the head, even after earlier attempts:
  every other 4xx, meaning validation, permission, missing-target and ID
  refusals, including 409. The outcome is `bounced` on confirmed
  non-delivery: a `bounced` reply, a local refusal, or a refusal of a
  first try. It is `uncertain` where an earlier attempt may have delivered
  it.
- **Attempts.** A try is counted in a guarded update (still `queued`, and
  the project still linked), and is sent only if that update changed the
  row, on the link generation chosen before it. The enqueue checks the
  project link in the same transaction as its insert.
- **Unpairing** settles that host's queued rows at once, without a link:
  `bounced` if never attempted, otherwise `uncertain`, because the message
  may have arrived before the unpair. A lost acknowledgement never becomes a
  false bounce. Revoking, deleting the links and settling use one
  transaction under the fence, by the rows' current attempt counts; senders
  are told after it commits.

**Receiving** (`agents.message`). Keyed by `(caller host_id, id)`:
- **The claim.** It inserts `(id, 'in')` atomically, and on a conflict reads
  the winner:
  - The same host's delivery in progress is joined, not run again.
  - Another host's row gets 409 "That message ID belongs to another host."
- **A stored row** from this host replays its outcome. One still `queued`
  with no delivery in progress was interrupted, so it settles and answers
  `uncertain`. The delivery task owns its in-progress entry, so a waiter
  that goes never clears it.
- **Otherwise**, target checks as in TS:
  - bounce if missing, not an agent, not running, or not linked;
  - else claim it as `queued`, type the message, then settle it as
    `delivered` or `uncertain`. The outcome and its `message.received`
    timeline row are written in one transaction, only if the guarded
    update changed the claim; otherwise the stored outcome is the answer.

**Records.** The timeline's `message.sent`, `message.received` and
`message.bounced` keep TS's metadata keys. `message.uncertain`, new in v3,
has `message.bounced`'s keys. Remote report watches stay in
`runtime_timers.record` as `host_<uuid>:process_id`. Each is satisfied by a
`message.received` row with that `from_host_id` and `from_process_id`,
`to_process_id` equal to the timer's owner, no `delivery`, made after the
timer started.

## Limits and fencing

Common to every request, so they come in Part A.

- **Ingress.** Each text frame's bytes count from the moment the socket
  reader receives it, including while it waits in the inbound queue, until
  it is handled: a request's until its reply is sent, an event's until its
  handler ends.
  - **Per peer:** at most 16 running, 64 in total, and 32 MiB in total.
  - **Server-wide:** at most 256 requests and 128 MiB.
  - Every frame is read only as far as its envelope first; params are
    never decoded for a frame that isn't kept. Past a bound, a request is
    answered at once with 503 and an event is dropped.
  - A response is kept only if its ID is a call this host is still
    waiting on; any other is dropped unread. Kept responses count against
    a per-socket budget of 32 MiB, and one past it closes the socket
    (4000): they answer this host's own requests, so they can't be
    refused.
  - One hello of at most 4 KiB. A larger one or a second is a protocol
    error and closes 4000. Nothing is charged past the bounds.
  - Binary terminal frames (Part B) are charged like events, from receipt
    until handled. Past a bound one is dropped unread, and the originating
    host's terminal resyncs at the `frame_seq` gap.
- **Deadlines.** A request carries the caller's timeout in `timeout_ms`:
  20 s for reads, 30 s for messages and relays, 60 s for uploads. Its clock
  starts at receipt. A request still waiting when its deadline passes gets
  503 "The request waited too long; try again." and is never started; the
  deadline and generation are checked again just before it starts. A
  request that has started runs to completion.
- **Fencing.** Each link has a generation, and every queued request records
  it.
  - At dispatch, a request from a replaced generation is discarded, and
    controller-gated operations check control again.
  - Closing a generation fails its own pending calls with "The link
    closed." and releases what it held: control, subscriptions and
    waiting work.
  - Anything acquired for a generation is attached only if that generation
    is still current at publish time: control, terminal and conversation
    subscriptions, and listeners. Otherwise it is released at once.
  - Events are sent only on the generation they were published for.
  - An accepted ordinary mutation may still finish after its link closes,
    but writes to the pairing's topology (project links), and events such
    as `peer.unpaired` and `peer.renamed`, commit under the fence only
    while their generation is current. The hello's name and the connected
    status are published the same way. It is never replayed.
  - The one exception is `agents.message`, whose durable queue retries with
    the same ID and is deduplicated as above.
- **Unpairing a connected peer.** The owner's host sends the event
  `peer.unpaired`, then closes 4003, in that order on one socket.
  - Both are queued on the one open link, under the fence, after the
    unpair commits. The event is never refused for a full outbox.
  - Removing the host's dialler doesn't cut the outbox short: a writer
    whose transport is dropped without being stopped keeps flushing for
    the 2 s close grace, so data queued ahead of the event still goes out
    and the event and close follow it. Only an explicit stop (a link that
    fell behind, or one this host terminates) drops the outbox at once.

  The receiver treats a `peer.unpaired` of at most 4 KiB as a control frame:
  - It is never charged to or dropped by the ingress bounds.
  - The link's read loop applies it inline, as TS applied it
    synchronously: under the fence, while its generation is current, it
    revokes, deletes the links and settles the queue, before any later
    frame on the socket, including the close, is read.

  This is chosen over an acknowledged request, which would need its own
  deadline and fallback. If the peer is offline, or the link drops before
  the event arrives, the unpairing host's own revoke still stands. The
  other host's next dial gets 401, and its owner is told "<name> no longer
  accepts this host. Pair again."; as in TS, its row and queue stay until
  its owner unpairs there.
- **Egress.** 64 requests in flight. More than 32 MiB buffered closes the
  link, which is then redialled.

Part B also needs these:
- **Order.** Socket operations for one process run on one ordered lane, in
  arrival order. Interrupt is the exception: it runs beside that lane, as
  the local `Lane::Interrupt` does, so Stop reaches an agent whose prompt is
  still waiting for its native acknowledgement. Interrupts for one process
  still wait for each other.
- **Terminals.** The originating host resyncs with a full snapshot after a
  reconnect, a `frame_seq` gap, a dropped frame or an epoch change, with at
  most one refresh outstanding per terminal.
  - `resize_seq` can validly jump, so it is a watermark only: frames older
    than the latest snapshot's are dropped.
- **Binary frames.** The checks are:
  - the `PT 0x01` header;
  - an ID length from 1 to 200 inside the frame;
  - a damage payload of version 2 or 3, with its ID field inside it.

  The receiver rewrites the inner ID to `<name>:<id>` and keeps every other
  byte. A frame that fails is dropped and resyncs.
- **Workbench.** `workbench.read {bots, since: {epoch, version} | null}`
  answers `current`, `patches`, or a versioned full snapshot. A new peer, an
  unknown epoch, a gap or a failed apply all read the full snapshot.
- **Rehearsal.** Measure both hops without compression: the largest
  terminal snapshot, a synthetic 2,000-process workbench, and a 10 MiB
  upload. Check them against the 16 MiB frame, the 32 MiB peer buffer and
  the browser socket's 4 MiB outbox. Anything that doesn't fit gets chunked
  replies, not deflate.
  - **Measured (Part B, two loopback hosts).** Nothing the relay adds needs
    chunking; the limits it reaches are the local ones.
  - *Terminal snapshot:* always the full grid, `cols × rows × 16 + rows × 6
    + ~90` bytes. The relay adds 5 bytes plus the ID on the peer hop and
    `<name>:` on the browser hop. 400×200 is 1,281,283 B (1,281,289 B
    relayed). 511×511, 4,181,091 B relayed, is the largest a browser's
    4 MiB outbox takes; 520×520 drops the browser socket on the local host
    and through the relay alike. The terminal host's 8 MiB output bound
    caps a local snapshot at about 720×720. The server allows 1000×1000:
    16.0 MB, which would fit the 16 MiB frame by about 0.77 MB (less with
    hyperlinks) and the 32 MiB buffer, but resets the terminal host first.
    That is a pre-existing M2 bug, fixed separately.
  - *Workbench, 2,000 processes:* 753,335 B on the executing host, 795,389 B
    merged, and 795,163 B for the patch that brings them to a browser,
    about 375 B a process.
  - *Upload, 10 MiB:* 13,981,016 B of base64, about 2.8 MB under the frame.
    The browser hop is HTTP; over 10 MiB is refused with 413 before it
    crosses.
  - A paired host's socket client holds one frame (16 MiB) rather than a
    browser's 4 MiB, so it fails where a browser here would. If it still
    falls behind, the link closes and the terminals resync.

## Status mapping (Part B)

- **HTTP relays.**
  - A remote `{status, message}` with a 4xx status comes back to the browser
    as that status with `{message}`. That covers 400, 403, 404, 409, 413
    and 422, and any other 4xx a handler returns.
  - A remote 5xx comes back as 502 "The request failed on <name>.", without
    its text, as the Rust server hides faults.
- **Local failures.**
  - 502 "<name> is not connected." when the link is offline.
  - 504 "<name> did not answer in time." on timeout. A hung host shows as
    502 instead: 15 s pings close its link within 30 s, which is never
    later than the relay's 30 s deadline, and detecting it sooner is better.
  - 503 "Too many requests to <name> are waiting; try again." when this
    host's own limits are full.
- **Socket relays** keep the socket's existing message-only contract
  (`{id, error}`, text): the message passes through and the status is
  dropped.
- **Uploads** have one path. The browser posts `/api/upload?name=&process_id=`
  to its own host.
  - Over 10 MiB gets 413 locally.
  - For a remote process, the host sends `client.upload {name, data}` (the
    raw bytes in base64). The executing host saves the file and returns its
    own path.
  - Until Part B lands, that case answers 409.
- **Faults.** A remote 5xx is sanitised the way local socket faults are
  ("Server Error", reported on the host where it happened) before its status
  is dropped.
- **Tab layouts** are per-host settings. The allowlist ported from TS's
  `BROWSER_TOOLS` and `App.ts` peer set drops `settings_tab_layout_get` and
  `settings_tab_layout_save` explicitly, so they are never relayed.

**Part B parity.** Part B must also carry these, or typed replacements for
them. Each is gated on the link generation and, where relevant, the
subscription:
- `bots.read`: remote bots;
- `workbench.changed`: live refresh;
- `terminal.lifecycle`: mouse mode;
- `terminal.control`: control hand-over;
- `terminal.client_request`: the clipboard.

None of these is stubbed in Part A.

Examples, from the desktop host's browser to devbox:

1. **HTTP read:**
   - The browser calls `GET /api/workbench/record?process_id=devbox:process_7`.
   - The desktop host sends `client.api {method: "GET", path:
     "/api/workbench/record", query: {process_id: "process_7"}}`.
   - devbox returns `result`, and the desktop host re-qualifies its IDs.
2. **HTTP refusal:**
   - The browser posts a 12 MiB file for `devbox:process_7`.
   - The desktop host answers 413 itself and sends nothing.
3. **Socket operation without control:**
   - The browser sends `patterm:terminal:input` for `devbox:process_12`.
   - devbox answers `{status: 403, message: "Take control of this
     terminal first"}`.
   - The browser gets that message.

## No re-pairing at M8

These tables carry over row for row. Their shapes were checked against the
live `app.db`, read-only, schema only:

| Table | At import |
|---|---|
| `host_identity` (singleton, `host_id`, `name`, timestamps) | As is. |
| `paired_hosts` (`host_id` PK, `name`, `url`, `credential`, `show_agents`, timestamps, `last_connected_at`, `last_error`) | As is, except `credential`. It becomes a vault-sealed BLOB (AAD = `paired_hosts/<host_id>/credential`) that unseals to the exact bearer bytes. |
| `peer_grants` (`id` PK, `host_id`, `name`, unique `token_hash`, `show_agents`, `created_at`, `last_used_at`, `revoked_at`; partial index on active grants) | As is. |
| `project_links` (PK `host_id`+`project_id` → projects cascade, unique `host_id`+`remote_project_id`, `remote_project_name`, `created_at`) | As is. |
| `peer_messages` (PK `id`+`direction`, `host_id`, `project_id` → projects set null, process IDs, `body`, `status`, `error`, `attempts`, timestamps; partial queue index) | As is. After the drain, every row is settled. |

- **Migrations.** `2026_12_06_000070`–`099` create these tables with the same
  columns, keys and indexes, made STRICT. Only `paired_hosts.credential`
  changes type. The importer seals it with the carried-over `secrets.key`,
  with AAD `paired_hosts/<host_id>/credential`.
- **Access that must carry over:** the effective Serve origin (the `url`
  peers stored), the owner login, `server-access.json`, `runtime_timers` and
  `timeline_events`.
- **The M8 check:**
  - Paired hosts show each other `connected` with no pairing step.
  - The drain log lists every row it settled.
  - A remote report watch made before cutover behaves as it would after a
    TS reboot.

## Implemented after M4 part 2

`client.conversation` and `conversation.event` carry a paired host's
Integrated conversation, and the owner agent writes relay as `client.socket`
operations with control checked on both hosts. `notifications.state`,
`notifications.list`, `notifications.read` and `notifications.resolve` serve
the owner's notification view, merged on the host the browser talks to.
