# M0 spikes

Throwaway programs that each answer one question in
`docs/rust-rewrite/PLAN.md` (milestone M0). Read the plan first. Spike code is
never merged into the real workspace; what survives is each spike's
`FINDINGS.md`.

| Spike | Directory |
|---|---|
| M0.1 Code mode | `m0-1-code-mode/` |
| M0.2 Embeddings | `m0-2-embeddings/` |
| M0.3 MCP client | `m0-3-mcp-client/` |
| M0.4 Harness hosts | `m0-4-harness-hosts/` |
| M0.5 Importer | `m0-5-importer/` |
| M0.6 Shell engine | `m0-6-shell-engine/` |
| M0.7 Codex, proxy and keyring | `m0-7-codex-proxy-keyring/` |
| M0.8 Laravel Rust | `m0-8-laravel-rust/` |
| M0.9 History storage and search | `m0-9-history-search/` |

## Rules for every spike

**Stay in your directory.** Write only inside your spike directory (and small
scratch files under `/tmp`). Read anything. Each spike is a standalone Cargo
project with an empty `[workspace]` table in its `Cargo.toml`. Do not commit,
push or edit files elsewhere in the repo; the parent agent commits.

**Disk is nearly full.** `/` has about 15 GB free and the live Patterm server
writes to the same disk; a full disk breaks it. Before any large build,
download or write, run `df -h /`. If less than 8 GB is free, stop and report
`blocked`. Never copy `history.db`. Keep scratch data under 3 GB. `/tmp` is
RAM-backed, so keep it small there too.

**Builds.** Use `mbx` in place of `cargo` (for example `mbx build`,
`mbx run --release`; see `mbx --help`). It shares compiled crates across
checkouts. Set `CARGO_PROFILE_DEV_DEBUG=0` and `CARGO_INCREMENTAL=0`. When you
finish, remove your build output (keep any binary the parent asked for).

**Live data is read-only.** `~/.local/share/patterm-server` belongs to the
running server. Open its databases with `file:<path>?mode=ro` (not
`immutable=1`, which can read torn pages while the server checkpoints). Keep
each read transaction short (seconds): page by rowid instead of one long scan.
Never write, checkpoint or vacuum them. A consistent read-only snapshot of
`app.db` is at `~/.local/share/patterm-rust-spikes/app.db`; prefer it for
`app.db` reads.

**Secrets.** `app.db` and the data directory hold plaintext credentials
(OAuth tokens, MCP headers and env, passwords, keys). Never print, log, store
or commit their values; describe shapes and counts only. Never use a stored
refresh token or call a configured provider's token or authorise endpoint:
token rotation would sign the live server out. For Clerk-hosted CIMD servers,
never send narrowed scopes (shared memory note).

**Harnesses.** Never edit a harness's own configuration (`~/.claude.json`,
`~/.codex/config.toml`, OpenCode settings). Pass settings per launch with
files in your spike directory, flags or `-c` overrides. Run them in a scratch
working directory, on the cheapest suitable model, with tiny prompts.

**Processes and ports.** Throwaway servers bind `127.0.0.1` on your spike's
port range: `471N0`-`471N9` for spike M0.N (M0.3 uses 47130-47139). Record
each PID and stop processes by PID, never with `pkill -f` patterns. Do not touch
the live service, systemd units, Tailscale, or the shared Xvfb displays `:212`,
`:213` and `:308`; start your own display if you need one.

**Dependencies.** Note each new crate's licence. No GPL or AGPL. LGPL only for
the system WebKitGTK and GTK libraries in M0.6 (approved).

**No test files.** Spikes are programs with a `main`; do not add test suites.

**Time box.** Aim for about two hours of work. If something proves impossible,
record why and stop rather than gold-plating.

## FINDINGS.md

Each spike ends with `FINDINGS.md` in its directory:

1. **Verdict:** PASS, PARTIAL or FAIL, in one line.
2. **Question** as the plan states it.
3. **What was built** and how to rerun it (commands).
4. **Evidence:** numbers, outputs, versions. Mark what was measured and what
   was inferred.
5. **Surprises and gaps**, including anything the plan gets wrong.
6. **Recommended plan changes:** concrete edits to `PLAN.md`.
7. **Licences** of crates used.
8. **Unknowns left** and how to close them.

Then call `report_to_parent` with the verdict, a short summary and the path to
`FINDINGS.md`.
