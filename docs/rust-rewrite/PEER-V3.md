# Peer protocol v3

How paired hosts talk once they run the Rust server. TS speaks v2
(`PEER_PROTOCOL_VERSION = 2`). Hosts upgrade together (PLAN), so v3 is built
for v3 peers only:
- It refuses v2 before changing anything.
- It keeps every pairing, so devbox and pc-cachy reconnect after M8 without
  pairing again.
- It delivers or explicitly bounces every message queued across the
  cutover.

The work comes in two parts on one branch, each reviewed separately:
- **Part A:** storage, admission and hello, project links, the agent plane
  (`host_read`, routines, durable messaging, remote watches), with offline
  fixtures.
- **Part B:** the owner plane (merged workbench, typed UI relays, terminal
  relay, uploads). Part B is a merge gate for M8.

## What stays the same

- **Pairing.** `POST /api/peer/pair` with `{protocol_version, code, host_id,
  name}`, which returns `{protocol_version, host_id, name, credential}`.
  - Codes: 8 characters from `ABCDEFGHJKMNPQRSTUVWXYZ23456789`, shown as
    `XXXX-XXXX`. They live 10 minutes, are held in memory only, and are
    dropped after 5 wrong tries.
  - Credentials: `ptp_` + 32 random bytes in base64url. The issuing host
    stores only the lower-case SHA-256 hex of the credential's exact UTF-8
    bytes, in `peer_grants.token_hash`.
  - Host IDs (`host_<uuid>`), the name rule and every message text stay.
- **The link.** One WebSocket per paired host at `/api/peer/link`, with
  `Authorization: Bearer <credential>`.
  - The pairing host dials, with the same backoff
    (1, 2, 5, 10, 30, 60 s ±20%).
  - When both sides dial, the link opened by the lower host ID wins.
  - Pings every 15 s, a 10 s hello timeout and 16 MiB frames.
  - Close codes: 4000 protocol, 4001 incompatible, 4002 replaced,
    4003 unpaired.
- **The envelope.** JSON text frames: `hello`, `request {id, method,
  params?}`, `response`, `event {event, payload?}`. Nothing but `hello` is
  accepted until both hellos have arrived.
- **Binary frames.** Terminal damage only: `'P' 'T' 0x01`, a u16 BE length,
  the UTF-8 process ID, then the sidecar's damage payload.

## What v3 changes, and why

1. **`client.rpc` is replaced** by `client.api`, `client.socket`, `client.tool`
   and `client.upload` (see Owner plane). v2 relays TS `/api/rpc` channel
   names, and Rust has no `/api/rpc`. Its browser uses typed routes, socket
   operations and the remaining `BROWSER_TOOLS`, so v3 relays those, and a
   remote view runs the same handlers as a local one.
2. **Errors are structured.** A response is either `{id, result}` or
   `{id, error: {status, message}}`.
   - `status` is the HTTP status the handler would give a local browser:
     400, 403, 404, 409, 422 or 503. `message` is its exact text.
   - Transport failures are never responses. A closed link, a timeout or a
     full queue fail locally on the calling host, as 502 "<name> is not
     connected." or 504 "<name> did not answer in time." when relayed to a
     browser.
3. **Capability flags go.** v2's `binary_frames` and `workbench_patches` and
   their fallbacks (the base64 `terminal.frame` event, and flagless
   unversioned workbench reads) are dropped. Every v3 host has both.
4. **`data.changed` may name several topics**, and receivers ignore unknown
   ones.
5. **`agents.message` can answer `deferred`** (see Messages).
6. **No permessage-deflate.** tungstenite 0.29 lacks it. Part B rehearses the
   largest frames without it (see Limits).

## Admission and version mismatches

Every check comes before any state change. Nothing consumes a code, issues
or touches a grant, or activates a link until the protocol version matches.

- **Admission is unchanged from TS** and runs on every pair request and
  link upgrade:
  - The Host header must name one of this server's origins, including its
    effective Tailscale Serve origin.
  - No `Tailscale-Funnel-Request` header.
  - When an owner login is set and the request came through the Serve
    origin, `Tailscale-User-Login` must be absent or equal to the owner.
  - No `Origin` and no `Sec-Fetch-Site`, so it's not a browser.
- **Pairing is blocked** on a server reachable over the tailnet that has
  neither an owner login nor a password ("Pairing is off because …").
- **v3 accepting a pair request:** check the version first. A
  `protocol_version` other than 3 gets 409 `{error: "This host runs a newer
  Patterm (peer v3). Upgrade the other host, then pair again."}`, and the
  code is not consumed. The key stays `error`, so TS shows the text.
- **v3 pairing to TS:**
  - TS refuses version 3 with HTTP 400 `{error: "This host uses an
    incompatible Patterm version…"}` before it redeems the code. v3 treats
    any non-2xx reply as a refusal and shows `error`.
  - A 2xx reply whose `protocol_version` isn't 3 is refused before anything
    is saved.
- **The link.** Both sides send `hello` first. The bearer check reads only.
  - On a version mismatch v3 closes 4001. The link never enters the link
    table, no connect listeners run, and `last_connected_at` and
    `last_used_at` stay as they were.
  - `last_error` is diagnostic only, written for outbound dials as TS does.
    Inbound-only peers' status lives in memory.
  - The owner is told once per distinct refusal: "<name> runs an older
    Patterm (peer v2). Upgrade it; the pairing is kept."
  - The dialer keeps retrying at the 60 s step, so the link comes up by
    itself after the upgrade.
  - TS's dialer also retries on 4001 and shows "The hosts run incompatible
    Patterm versions. Update both."

## Authority on the receiving host

A peer's identity is the grant (or `paired_hosts` row) that authenticated
the link: `PeerCaller {host_id, name}`. It never comes from request
parameters. Every method is default-deny: a fixed table maps each canonical
method, plus its route, socket operation or tool, to a handler. Anything not
in the table answers 403. "Hidden" tools are hidden from agents, which says
nothing about what a peer may do; only these tables decide that.

**Agent plane (Part A).** Agents on a paired host act within linked
projects only. `project_id` must be a local project with a `project_links`
row for the caller's `host_id`, or the answer is 403 "That project is not
linked with <name>."
- `agents.read`: `REMOTE_READ_TOOLS` only. Context reads (`todo_*`,
  `scratchpad_*`, `reference_list`, `list_decisions`) run as the owner,
  scoped to that project. The rest run as a remote caller scoped to it.
- `agents.routine`: `REMOTE_ROUTINE_TOOLS`. The routine is saved, owned and
  run on this host. `routine_run_now` is not in the set.
- `agents.message`: see Messages.
- `projects.list`, `projects.link` and `projects.unlink`.
- `peer.ping`, `peer.renamed` and `peer.unpaired`.
- Every secret tool refuses a remote caller: "Secrets belong to agents on
  their own host". This is a guard inside the secret tools too, not just an
  absence from the tables.

**Owner plane (Part B).** Pairing two of the owner's machines extends owner
access, as in TS, but only through allowlists:
- `client.api` allows a list of `(method, route pattern)` pairs. It is
  ported from TS's peer `allowedTools` and `RELAY_CHANNELS` to the Rust
  routes that replaced them, and each entry names its TS origin.
  - Examples: `GET /api/workbench/record`, the processes routes, the timer
    routes, context and history reads, `GET /api/processes/{id}/secrets`
    (metadata only), and figure and transcript-image reads by hash.
- `client.socket` allows the `patterm:terminal:*` operations, plus
  `patterm:secrets:{save,remove}`, which stay controller-gated.
- `client.tool` allows the tools still on the browser surface, minus the
  exclusions.
- **Excluded everywhere:**
  - pairing and hosts (`hosts_*`, `/api/peer/*`, host settings);
  - remote access, passwords and owner login;
  - update apply;
  - MCP server and credential configuration;
  - agent secret execution (`secret_run`, `secret_write`,
    `secret_request`, `secret_list`, `browser_fill_secret`).
- **Control is checked on both hosts.**
  - The originating host relays a controller-gated operation only if its
    requesting browser controls the remote process there.
  - The executing host runs it only if that peer holds control of the
    process, which is gained by subscribing or taking control, as in TS.
  - Control held by a peer is dropped when its link closes or is replaced.
- **No onward routing.** A relayed request may name only the executing
  host's own records. Any qualified ID (`x:process_7`) or `host` field in a
  relayed request is refused with 400 "That record is on another host." A
  peer can never make a host reach a third host.

## Messages across the cutover

PLAN M8 stops the TS service and its host units, not Quit, so
`runtime_timers` survive. The importer marks agents that were still running
as exited, so they can be resumed. Messages follow these rules from then on:

- **Sender.**
  - Each message has one ID (`pmsg_<uuid>`) for every retry and for its
    final outcome. It stays `queued` until the other host answers
    `delivered`, `uncertain` or `bounced`. That outcome is stored, and the
    message is never sent again.
  - Delivery is FIFO by `(created_at, rowid)` within each target
    (`host_id`, `to_process_id`). A deferred message holds back only later
    messages to the same target.
  - A closed link, a timeout or a "busy" answer leave the message queued.
- **Receiver**, for `agents.message`:
  - **Dedupe by host.** Look up `(id, 'in')`. A row stored for a different
    `host_id` is refused, with 409 "That message ID belongs to another host."
    A row from this host replays its stored outcome, which is what happens
    after a lost acknowledgement.
  - **An interrupted claim.** A stored inbound row still `queued` was
    recorded but interrupted while being typed. It is settled and answered
    as `uncertain`, which is the truth: the agent may have it.
  - **Deferred delivery.** The target is an agent in the linked project
    that has not been closed, but has no live session, for example after
    cutover or a reboot. The receiver answers `{status: "deferred"}` and
    stores nothing.
    - The sender keeps the message queued and puts the reason in `error`.
    - It retries when the receiver sends `agents.available {process_id}`,
      which it does when an agent starts or resumes, and on every connect.
    - While connected, it also retries every 5 minutes.
    - After 7 days queued, the message bounces: "<name>:<process> was not
      resumed within 7 days."
  - **Bounce, as TS does,** for these targets: missing, not an agent,
    closed, or in a project no longer linked.
  - **Otherwise,** record `queued`, type the message, and settle it as
    `delivered` or `uncertain`.
- **Records.** Timeline `message.sent`, `message.received` and
  `message.bounced` keep TS's metadata keys: `to_host_id`, `from_host_id`,
  `from_process_id`, `to_process_id`, `body`, `peer_message_id`,
  `delivery`.
- **Remote report watches.** These are stored in `runtime_timers.record` as
  `host_<uuid>:process_id`, by host ID, so renaming a host keeps them. A
  watch is satisfied by a `message.received` row whose `from_host_id` and
  `from_process_id` match, whose `to_process_id` is the timer's owner, with
  no `delivery` and made after the timer started.

## Relay limits and recovery (Part B)

Both hops recover: browser to originating host, and originating host to
executing host.

- **Limits per link:**
  - at most 64 requests in flight each way;
  - at most 16 handlers running for one peer, beyond which the answer is 503
    "busy";
  - outbound buffered bytes up to 32 MiB (twice the frame), beyond which
    the link is closed and redialled.
  - Upload bytes count against these limits like any other request.
- **Order.** Socket operations for one process run on one ordered lane on
  the executing host, in arrival order. One WebSocket preserves the
  originating host's order.
- **Fencing.**
  - Every link has a generation. Closing or replacing a link fails all of
    its pending calls with "The link closed.", and replies on an old
    generation are dropped.
  - No layer replays a mutating request; the browser is told it failed.
    Peer control, terminal subscriptions and conversation subscriptions
    held through the old link are released.
- **Terminals.**
  - After any reconnect, the originating host subscribes again to every
    remote terminal its browsers still show, and asks for a full snapshot
    before applying damage.
  - A gap in `frame_seq` or `resize_seq`, or a dropped frame, also triggers
    a snapshot.
  - The browser hop keeps the server's existing rule: a slow browser socket
    is disconnected and resynchronised, never buffered without a bound.
- **Binary frame checks.**
  - The `PT 0x01` header, an ID length from 1 to 200 inside the frame, a
    damage payload of version 2 or 3, and its own ID field inside the
    payload.
  - The receiver rewrites the inner process ID to `<name>:<id>` and keeps
    every other byte, including the sequences. A frame that fails any check
    is dropped and a snapshot is requested.
- **Workbench.** `workbench.read {bots: true, since: {epoch, version} | null}`
  answers `current`, `patches`, or a versioned full snapshot.
  - A new peer, an unknown epoch, a history gap, or patches that fail to
    apply all lead to a full snapshot (`since: null`).
  - `workbench.changed` only triggers a read.
- **Rehearsal.** Without compression, Part B measures these against the
  16 MiB frame and the 32 MiB buffer:
  - the largest terminal snapshot (500×200 with scrollback);
  - a synthetic workbench of 2,000 processes;
  - a 10 MiB upload.

  If any of them doesn't fit, the fix is chunked replies, decided with
  those numbers in hand, not deflate.

## Uploads, replies and examples (Part B)

**Uploads** have one path.
- A browser posts `/api/upload?name=&process_id=` to its own host. When the
  process is on a paired host, that host sends
  `client.upload {name, data}`, with the raw bytes in base64, under the
  same 10 MiB limit.
- The executing host saves the file in its own uploads directory and
  returns its own path, which the agent can open there.
- Until Part B lands, the Rust upload route keeps its 409 for a paired
  host's process. Uploads never go through `client.api`.

**Replies to the browser.** The originating host returns `result` with
remote IDs qualified (`devbox:process_7`), or the remote `{status,
message}` as its own HTTP status with `{message}`. Some examples:

1. Reading a record:
   - The browser on pc-cachy calls
     `GET /api/workbench/record?process_id=devbox:process_7`.
   - pc-cachy sends `client.api {method: "GET", path:
     "/api/workbench/record", query: {process_id: "process_7"}}`.
   - devbox replies with `result`, and pc-cachy returns it with `process_id`
     and `parent_process_id` qualified again.
2. Typing into a terminal without control:
   - The browser sends the socket operation
     `patterm:terminal:input {process_id: "devbox:process_12", …}`.
   - pc-cachy sends `client.socket`, and devbox finds pc-cachy doesn't hold
     control. It answers `error {status: 403, message: "Take control of
     this terminal first"}`.
   - The browser's socket call fails with that message.
3. devbox is offline: the same request fails on pc-cachy with 502 "devbox
   is not connected." Nothing is queued or retried.

Tab layouts are per-host UI settings and are never relayed, so their 409
retry doesn't widen the allowlist.

## The hard rule: no re-pairing at M8

These tables carry over row for row. Shapes were checked against the live
`app.db`, read-only, schema only:

| Table | Shape (live) | At import |
|---|---|---|
| `host_identity` | singleton, `host_id`, `name`, created/updated | As is: the same `host_id` and name. |
| `paired_hosts` | `host_id` PK, `name`, `url`, `credential`, `show_agents`, created/updated, `last_connected_at`, `last_error` | As is, except `credential`. It becomes a vault-sealed BLOB (AES-256-GCM, AAD = `host_id`, the secrets vault's layout), which unseals to the exact bearer bytes. Same `url`. |
| `peer_grants` | `id` PK, `host_id`, `name`, `token_hash` unique, `show_agents`, `created_at`, `last_used_at`, `revoked_at`; partial index on active grants | As is, active and revoked. |
| `project_links` | PK (`host_id`, `project_id` → projects, cascade), unique (`host_id`, `remote_project_id`), `remote_project_name`, `created_at` | As is. Project IDs are kept. |
| `peer_messages` | PK (`id`, `direction`), `host_id`, `project_id` → projects (set null), `from_`/`to_process_id`, `body`, `status`, `error`, `attempts`, created/updated; partial queue index | As is: the same IDs, order, statuses and inbound dedupe rows. |

Rust migrations `2026_12_06_000070`–`099` create these tables with the same
columns, keys and indexes, made STRICT. `paired_hosts.credential` is the only
type change. The importer seals it with the carried-over `secrets.key`,
creating the key if it's missing.

**Access must carry over too:**
- The server must still answer on its effective Serve origin, the `url` the
  other host stored.
- Its owner login and its `server-access.json` password must carry over.
  Otherwise admission or the pairing block changes under the peer.
- `runtime_timers` and `timeline_events` must carry over unchanged.

**The M8 check:**
- devbox and pc-cachy show each other `connected` with no pairing step.
- Messages queued before cutover are delivered once their agents are
  resumed, or bounce with a stated reason.
- A report timer that watched `host_<uuid>:process_<n>` before cutover fires
  when that agent, resumed, messages its owner.

## Seams after M4 part 2

These need Integrated sessions:
- `client.conversation` and `conversation.event`;
- remote Integrated control;
- notification relays (`notifications.*`).

Their methods are in the tables and answer 503 "Not available yet" until
then. `agents.available` is sent wherever Rust starts or resumes a session;
until M4 provides that, the 5-minute retry covers it.
