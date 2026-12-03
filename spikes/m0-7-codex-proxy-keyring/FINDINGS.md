# M0.7 Codex, proxy and keyring

**Verdict — PASS.** Rust drove the real Codex app-server through approval, interruption and resume. A 0600 identity file worked at all three Codex launch sites. Keep the current proxy credentials without a TTL and retain the server's 0600 vault data-key file.

## Question

The plan asks for Codex `app-server` over WebSocket on a Unix socket from Rust, `PATTERM_MCP_IDENTITY_FILE` with no token in argv, whether Claude and Codex re-run their header helpers when a credential expires, and headless keyring behaviour across reboots.

## What was built and how to rerun

`src/main.rs` opens a `tungstenite` WebSocket over a `UnixStream` with the same `ws://localhost/` handshake used by `CodexIntegratedHost.ts`. It matches JSON-RPC responses by ID, keeps intervening notifications and answers server-initiated approval requests. `prepare-shim.py` generates a local build of the actual native shim with only the identity lookup changed. `run.py` launches real CLIs, runs a private Patterm socket fixture and serves scripted model responses and a small Streamable HTTP MCP server.

From this directory, confirm at least 8 GB free before building. Run with a shell that can bind private Unix sockets and loopback ports.

```sh
df -h /
python3 prepare-shim.py
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 mbx build --offline
python3 run.py flow
python3 run.py codex-expiry
python3 run.py claude-expiry
python3 run.py claude-authorization
```

The Codex runs use `-c` overrides and an isolated `CODEX_HOME`. Claude uses `--mcp-config`, `--strict-mcp-config` and an isolated `CLAUDE_CONFIG_DIR`. Scratch working directories and sockets are under `/tmp`. The two Claude runs share ports and run sequentially. All fixtures bind within 127.0.0.1:47170–47178. The model labels were GPT-5.4 mini with low reasoning and Claude's `haiku` alias, which resolved to `claude-haiku-5-5`. The replay used zero hosted model calls and no saved harness credentials. Each model prompt was a few words. The fixtures print child PIDs and clean up their own processes.

For the host keyring checks, run these from the actual user session. The last command removes its disposable key on exit.

```sh
busctl --user call org.freedesktop.DBus /org/freedesktop/DBus org.freedesktop.DBus NameHasOwner s org.freedesktop.secrets
busctl --user call org.freedesktop.DBus /org/freedesktop/DBus org.freedesktop.DBus ListActivatableNames
busctl --user get-property org.freedesktop.secrets /org/freedesktop/secrets org.freedesktop.Secret.Service Collections
loginctl show-user "$(id -un)" -p State -p Linger
cat /proc/sys/kernel/keys/persistent_keyring_expiry
keyctl session - bash -c '
  ring=$(keyctl get_persistent @s) || exit 1
  key=$(printf m07-disposable | keyctl padd user "patterm-m07-$$" "$ring") || exit 1
  trap "keyctl unlink $key $ring >/dev/null" EXIT
  keyctl session - bash -c '\''
    ring=$(keyctl get_persistent @s) || exit 1
    key=$(keyctl search "$ring" user "$1") || exit 1
    test "$(keyctl pipe "$key")" = m07-disposable && printf "read across separate sessions, same boot\n"
  '\'' _ "patterm-m07-$$"
'
```

## Evidence

Measured on 3 December 2026 on the Arch Linux host, kernel `7.2.2-arch1-1`, Codex CLI `0.169.0`, Claude Code `2.1.329`, Rust `1.100.1` and Python `3.14.7`.

**(a) Codex app-server.** Both app-server processes returned HTTP 101 over AF_UNIX. The first accepted `initialize`, `initialized`, `thread/start` and `turn/start`. It sent `item/commandExecution/requestApproval` for `/bin/bash -lc 'printf OK'`. The Rust client returned `{"decision":"accept"}` under the same request ID. The command finished with exit 0 and output `OK`, followed by `turn/completed` with status `completed`. A second turn reached the model fixture and finished as `interrupted` after `turn/interrupt`. A newly launched app-server resumed the same thread ID, returned two persisted turns and completed a new turn. The spike routed human approval with `approvalsReviewer: "user"` to exercise Patterm's existing approval reply shape directly. The live Patterm launch normally selects `auto_review`. [Codex App Server protocol](https://learn.chatgpt.com/docs/app-server)

**(b) Identity file.** The fixture created a fresh random identity with mode 0600 in a private directory. The native shim read it and sent a matching identity in local IPC for `catalog` (built-in stdio MCP), `mcp-exec` (managed stdio wrapper) and `mcp-proxy-headers` (HTTP helper). The IPC listener ran `ps -eww -o args=` while each shim was blocked waiting for the reply, then searched every returned argv for the identity. All three checks returned zero matches. The Codex command line exposed the path and configuration keys. The first HTTP request for each harness also checked the issued proxy bearer against every argv and found zero matches. Representative `ps` rows, with paths shortened:

```text
codex ... -c mcp_servers.patterm.env.PATTERM_MCP_IDENTITY_FILE="<scratch>/identity" ...
<bin>/file-shim
<bin>/file-shim --mcp-exec wrapped
<bin>/file-shim --mcp-proxy-headers codex
```

**(c) Proxy expiry.** The server expired each bearer 8 seconds after issuance and returned plain-text 401 without a challenge, matching Patterm's proxy rejection shape. It logged the generation and age on each request. Warm calls reused the first bearer in both CLIs. Each long-lived client made the next call after 10 seconds, another 4 seconds later, and a final call after 25 seconds of idle time. Claude's `Authorization` comparison ran through the first expiry. The Codex requests used the real `mcpServer/tool/call` RPC. Claude called the same tool from real stream-JSON turns driven by a scripted Messages endpoint.

- **Codex with Patterm's current header.** One helper call on connection. The permanent public marker stayed in `Authorization`, and the rotating credential was in `X-Patterm-Mcp-Authorization`. A tool call at age 11.06 s got 401 and the helper ran again about 40 ms later. Codex retried with generation 2 and got `pong` directly, without an MCP initialise. The next call reused generation 2. At 29.01 s, another 401 triggered generation 3 and another successful retry. No proactive refresh was observed during the idle intervals. [Codex MCP HTTP header configuration](https://learn.chatgpt.com/docs/extend/mcp?surface=cli#streamable-http-servers)
- **Claude with Patterm's current header.** One helper call on connection. Tool calls at ages 11.75 s, 15.87 s and 41.04 s all presented expired generation 1 and got 401. Claude attempted OAuth discovery and registration against the loopback fixture and returned an MCP tool error. There was no second helper invocation, fresh bearer or successful retry. The scripted final turn text said `OK` even after the failed call. The wire status and tool result establish the outcome.
- **Claude with helper-supplied `Authorization`.** One helper call on connection and two warm tool calls with generation 1. At age 11.63 s a tool call got 401. Claude reran the helper about 40 ms later, negotiated a new MCP connection, retried with generation 2 and returned `pong`. The standard header changed the result while the expiry response stayed the same. [Claude Code dynamic MCP headers](https://code.claude.com/docs/en/mcp#use-dynamic-headers-for-custom-authentication)

**(d) Headless keyrings.** The user D-Bus worked from the host. `NameHasOwner("org.freedesktop.secrets")` returned `false`. The name was absent from the activatable set and the collection query returned “The name is not activatable”. There was consequently no advertised collection available unlocked. The host checks found no GNOME Keyring or KWallet PAM entry in `/etc/pam.d`. The observed user state was `closing`, with `Linger=no`. Two distinct kernel session keyrings attached the same per-UID persistent ring and the second read the first's disposable key. The observed expiry setting was 259200 seconds (three days).

**Reboot inference.** This machine has no configured Secret Service unlock path for an unattended user service. A user manager starting after boot would still require an available Secret Service and a way to unlock a durable collection before reading the vault key. The kernel persistent ring can outlive a session within a boot. Its contents are held in kernel memory and are lost with the boot. Neither option supplies the server's existing key after an unattended reboot on this setup. No reboot was performed. [Secret Service locking and unlocking](https://specifications.freedesktop.org/secret-service/latest/unlocking.html) · [Linux Kernel Key Retention Service](https://www.kernel.org/doc/html/latest/security/keys/core.html)

## Surprises and gaps

- Claude's documented 401 helper retry worked with `Authorization`. It did not work with the custom header Patterm actually emits. Claude's native OAuth fallback obscured the original proxy rejection in the tool error.
- Codex returned `no active turn to interrupt` once when the client sent the interrupt immediately after the `turn/start` reply. The successful probe waited for `turn/started` and allowed the provider fixture to receive the in-flight request.
- The argv check covers the app-server, helpers and wrapped stdio launch during measured invocations. The spike tests neither Windows ACLs and stdio transport nor the lifetime of a file under a versioned host surviving a server restart. The prototype checks file type and mode after opening. It leaves production ownership, symlink handling and atomic creation to the rewrite.

## Recommended plan changes

- **Codex launch.** Keep Rust WebSocket over AF_UNIX on POSIX and preserve the current Windows stdio fallback. Preserve independent host lifetime and observe turn notifications when tracking interruption state. Replace all three identity-value deliveries with `PATTERM_MCP_IDENTITY_FILE`. Write the file atomically at 0600 inside a private per-host directory and keep it available for late helper invocations until that host exits.
- **Proxy credentials.** Replace the open M0.7 condition with the measured decision. Keep the current no-TTL policy for v1. Codex refreshes the current proxy header, but Claude requires helper-supplied `Authorization` in the tested setup. Revisit shared expiry if the proxy deliberately accepts that header for Claude, confirms upstream auth is kept separate and verifies rejection before forwarding so retry cannot duplicate a tool call.
- **Secrets at rest.** Keep the headless server's vault data key in a 0600 file in its private data directory. Desktop keyring support remains a separate option. Kernel persistent keyrings are unsuitable as the sole store for this data key because the key must survive reboot.

## Licences

Direct crates `anyhow 1.0.105`, `serde_json 1.0.154` and `tungstenite 0.30.0` are MIT OR Apache-2.0. The Python fixture uses the standard library. The generated shim comes from this MIT-licensed repository.

- MIT OR Apache-2.0, transitive. `block-buffer`, `cfg-if`, `chacha20`, `const-oid`, `cpufeatures`, `crypto-common`, `digest`, `getrandom`, `http`, `httparse`, `hybrid-array`, `itoa`, `libc`, `log`, `proc-macro2`, `quote`, `rand`, `rand_core`, `serde`, `serde_core`, `serde_derive`, `sha1`, `syn`, `thiserror`, `thiserror-impl` and `typenum`.
- MIT. `bytes`, `data-encoding` and `zmij`. `memchr` offers Unlicense OR MIT.
- `unicode-ident` is (MIT OR Apache-2.0) AND Unicode-3.0. The lockfile includes `r-efi` for UEFI, with MIT OR Apache-2.0 OR LGPL-2.1-or-later. It was outside the Linux build and offers the MIT or Apache-2.0 option if used.

## Unknowns left

- Before shipping a TTL, replay expiry against the actual Rust proxy with both managed deliveries, including expiry at connection startup, concurrent requests, stale hosts and a failed helper. Repeat against the minimum supported harness versions. The current measurements cover plain-text 401 from a same-origin tool POST and idle gaps up to 25 seconds.
- Verify old hosts can read their identity file across a Patterm restart and that the file is removed after host shutdown. Exercise Windows separately with the packaged Rust shim and user-private ACLs.
- A live hosted model, automatic approval reviewer and login recovery were outside the transport probe. A smoke run with authorised disposable provider credentials can cover them if needed. No configured keyring daemon or hypothetical unattended unlock system was installed or tested.
