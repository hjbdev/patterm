# Peer protocol v3

How paired hosts talk once they run the Rust server. TS speaks v2
(`PEER_PROTOCOL_VERSION = 2`). Hosts upgrade together (PLAN), so v3 is built
for v3 peers only. It refuses v2 cleanly, and keeps every pairing so that
devbox and pc-cachy reconnect after M8 without pairing again.

## What stays the same

- **Pairing.** `POST /api/peer/pair` with `{protocol_version, code, host_id,
  name}`, which returns `{protocol_version, host_id, name, credential}`.
  - Codes: 8 characters from `ABCDEFGHJKMNPQRSTUVWXYZ23456789`, shown as
    `XXXX-XXXX`. They live 10 minutes, are held in memory only, and are
    dropped after 5 wrong tries.
  - Credentials: `ptp_` + 32 random bytes in base64url. The issuing host
    stores only their SHA-256 hex in `peer_grants.token_hash`.
  - Host IDs (`host_<uuid>`), the name rule and every message text stay.
- **The link.** One WebSocket per paired host at `/api/peer/link`, with
  `Authorization: Bearer <credential>`.
  - The pairing host dials, with the same backoff
    (1, 2, 5, 10, 30, 60 s ±20%).
  - When both sides dial, the link opened by the lower host ID wins.
  - Pings every 15 s, a 10 s hello timeout, a 15 s request timeout and
    16 MiB frames.
  - Close codes: 4000 protocol, 4001 incompatible, 4002 replaced,
    4003 unpaired.
- **Text frames.** JSON, one of:
  - `hello {protocol_version, host_id, name}`
  - `request {id, method, params?}`
  - `response {id, result? | error}`
  - `event {event, payload?}`

  Either side may send requests once both hellos have arrived. Nothing else
  is accepted before then.
- **Binary frames.** Terminal damage only: `'P' 'T' 0x01`, a u16 BE length,
  the UTF-8 process ID, then the sidecar's damage payload, unchanged. The
  receiver renames it to `name:process_id`.
- **Methods and events, unchanged in shape:**
  - `peer.ping`
  - `projects.{list,link,unlink}`
  - `agents.{read,routine,message}`, with exactly-once delivery through
    `peer_messages`
  - `workbench.read` (epoch/version patches)
  - `bots.read`
  - `client.conversation`
  - `client.upload`
  - events: `peer.unpaired`, `peer.renamed`, `workbench.changed`,
    `data.changed`, `terminal.lifecycle`, `terminal.control`,
    `terminal.client_request`, `conversation.event`
  - `notifications.*`: methods and events

## What v3 changes, and why

1. **`client.rpc` is replaced.** v2 relays the browser's TS `/api/rpc`
   channels (`RELAY_CHANNELS`: `patterm:mcp:call`, `patterm:terminal:*`,
   `patterm:workbench:record`, `patterm:timers:set`). Rust has no `/api/rpc`.
   Its browser uses typed routes, socket operations and the remaining
   `BROWSER_TOOLS`. v3 relays those same three surfaces, so a remote view
   runs the same handlers as a local one, with no table translating channels
   into routes:
   - `client.api {method, path, query?, body?}`: the remote host's `/api`
     router. Only an allowlist of route patterns that can name paired records
     is accepted: workbench record, timers, uploads and the context reads.
   - `client.socket {op, args}`: socket operations, such as the
     `patterm:terminal:*` set and `patterm:secrets:{save,remove}`.
     `Access::Controller` is checked on the host that runs the process,
     against control held by the peer, as v2 did.
   - `client.tool {tool, arguments}`: tools the owner may call remotely (v2's
     `allowedTools`). Integrated control tools still need control.
2. **Errors carry a status.** `response {id, error, status?}`. Typed routes
   answer 404, 409 and 422 with exact messages; the tab layout retry relies
   on a 409, for example. The relaying host answers its browser with the
   same status and message.
3. **Capability flags go.** v2's hello carries `binary_frames` and
   `workbench_patches` for older v2 hosts. Every v3 host has both. The base64
   `terminal.frame` event and the full-snapshot `workbench.read` reply to
   flagless hosts are dropped.
4. **`data.changed` may name several topics** in one event. v2 sent one per
   event so older hosts would not reject unknown topics; a v3 receiver
   ignores topics it doesn't know.
5. **No permessage-deflate.** tungstenite 0.29 doesn't offer it. Terminal
   damage is already compact binary, and workbench reads are patches.

## Meeting a v2 host

The check comes before any state changes. Both sides send `hello` first, and
neither accepts a request before the other's hello. Authentication touches
nothing either: `last_used_at` and `last_connected_at` are written only after
a matching hello.

- **v3 dials or accepts a v2 host.** On `protocol_version: 2`, v3 closes with
  4001 "Incompatible Patterm version".
  - v3 records `last_error` and tells the owner once: "<name> runs an older
    Patterm (peer v2). Upgrade it; the pairing is kept."
  - The dialer keeps retrying at the 60 s backoff, so the link comes up by
    itself once the other host is upgraded.
- **v2 meets v3.** v2's own check closes 4001, and v2 shows its existing
  "The hosts run incompatible Patterm versions. Update both."
- **Pairing across versions.** v3 answers a v2 pair request with 409
  `{error: "This host runs a newer Patterm (peer v3). Upgrade the other host,
  then pair again."}`.
  - The body key stays `error`, not the Rust API's `message`, because v2
    shows `body.error` and so shows this text.
  - A v3 host pairing to v2 refuses on the version in v2's reply, before
    saving anything.
- **During the M8 window.** Messages from either side wait in
  `peer_messages` as `queued` and go out when the link comes up (flush on
  connect). Reads fail with the "upgrade" text. Nothing is lost or
  half-applied.

## The hard rule: no re-pairing at M8

These tables carry over row for row. Shapes were checked against the live
`app.db`, read-only, schema only:

| Table | Shape (live) | At import |
|---|---|---|
| `host_identity` | singleton, `host_id`, `name`, created/updated | As is. The same `host_id` and name, so peers still recognise this host and `name:process` addresses still resolve. |
| `paired_hosts` | `host_id` PK, `name`, `url`, `credential`, `show_agents`, created/updated, `last_connected_at`, `last_error` | As is, except `credential`. It becomes a vault-sealed BLOB (AES-256-GCM, AAD = `host_id`, the secrets vault's layout). The importer seals today's plaintext with the carried-over `secrets.key`, creating it if missing. Same `url`. |
| `peer_grants` | `id` PK, `host_id`, `name`, `token_hash` unique, `show_agents`, `created_at`, `last_used_at`, `revoked_at`; partial index on `host_id` where not revoked | As is. The same hash scheme means the other host's stored credential still verifies. |
| `project_links` | PK (`host_id`, `project_id` → projects, cascade), unique (`host_id`, `remote_project_id`), `remote_project_name`, `created_at` | As is. Project IDs are kept by the importer. |
| `peer_messages` | PK (`id`, `direction` in/out), `host_id`, `project_id` → projects (set null), `from_`/`to_process_id`, `body`, `status`, `error`, `attempts`, created/updated; partial queue index | As is. Queued outbound rows flush on the first v3 connect. Inbound rows keep their dedupe, so a resend after a lost answer is still delivered once. |

The Rust migrations (`2026_12_06_000070`–`099`) create these tables with the
same columns, keys and indexes, made STRICT. `paired_hosts.credential` is the
only type change.

Other state the rule depends on:
- `timers.watched` entries such as `workstation:process_7`.
- `message.received` timeline metadata (`from_host_id`, `from_process_id`,
  `to_process_id`, `delivery`), which remote timer watches read.

The Rust timer and message code keeps these keys. The M8 check is that
devbox and pc-cachy show each other `connected` with no pairing step, and
that the queued messages and remote timer watches resolve.

## Built now, and left as seams

Built now:
- pairing, codes, unpair and rename (the hidden owner tools)
- the link
- project links
- `host_read` and forwarded routine tools
- `host:process` addressing for reads, `send_message` and timers
- paired rows in `list_processes`
- the workbench merge and `client.api`/`client.socket`/`client.tool` relays
  for terminals
- the client's host views on the typed API
- the paired-host refusals: secrets, the upload 409, and the "until M7" notes

Seams for after M4 part 2, which needs Integrated sessions:
- `client.conversation` and `conversation.event`
- remote Integrated control
- remote report watches
- notification relays (`notifications.*`)

These methods are registered and answer "not available yet" until then.
