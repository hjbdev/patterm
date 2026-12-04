# Working rules for the Rust rewrite

For every agent implementing part of `PLAN.md`. Read `PLAN.md`, `SPIKES.md`,
`CONVENTIONS.md` (once it exists), `COVERAGE.md` (once it exists) and the
`FINDINGS.md` of each spike your task builds on before writing code.

## Branches

- The integration branch is `patterm/rust-rewrite`. It stays local: never push
  anything unless the orchestrator says so.
- Each task works in its own worktree on its own branch, created from the
  integration branch. Commit there with conventional commits. Before your final
  report, rebase onto the latest `patterm/rust-rewrite`. The orchestrator
  merges; you never do.
- Don't touch other worktrees, `main` or the live checkout.
- The TypeScript tree (`app/`, `server/`, `mcp/`, `routes/`, `desktop/`,
  `database/`) is the reference and stays untouched until cutover. The Vue
  client in `resources/js` is ported to the new API milestone by milestone.

## Decisions

- "Decisions taken" in `PLAN.md` are settled. Don't re-argue them.
- Harry makes product and architecture decisions. If your task needs one the
  plan doesn't cover (behaviour users or agents can see, an MCP contract
  change, a dependency that isn't MIT, Apache-2.0, BSD, ISC, Zlib or similar,
  or a schema choice that changes what the importer must do), stop and report
  `blocked` with the options and your recommendation. Never write a choice
  into the docs as decided unless Harry decided it.
- Implementation detail inside your crate is yours. Record cross-cutting
  choices in `CONVENTIONS.md`.

## Quality bar

- Write the smallest code that does the job well. No placeholder crates, stub
  modules, traits "for later", `todo!()`, `unimplemented!()` or commented-out
  code. A crate or module exists once real code needs it.
- Port behaviour, not shape. Read the TypeScript, work out what it does and
  why, then write idiomatic Rust. Don't transliterate classes. Drop workarounds
  the redesign makes unnecessary and note them in `COVERAGE.md`.
- Comments say why, never what. No banner or narration comments.
- No `unwrap` or `expect` outside tests, except for startup invariants with a
  message that says why they hold.
- Library crates use typed `thiserror` errors. `anyhow` only at binary edges.
- Log through `tracing`. Never log secrets, tokens, headers, environment
  values or conversation text.
- British English in docs, UI strings and messages.
- Before reporting, read your whole diff as a hostile reviewer would and cut
  whatever isn't pulling its weight: duplication, needless indirection,
  defensive code for impossible states, over-general helpers.

## Tests

- Approved for the rewrite: contract tests, meaning golden JSON captured from
  the TypeScript server, API round trips, importer counts and search goldens.
  Any other new test file needs the orchestrator's OK first.
- Capture goldens from a throwaway TypeScript server on a scratch data
  directory with synthetic data. Never capture from the live server or the
  live databases: the repository is public.

## Privacy

The repository is public. Commits must contain no home paths, hostnames
(including the tailnet name), usernames, email addresses, credentials,
conversation text, project names, skill lists or memory notes. Before each
commit, search the staged diff for `/home/`, `harry`, `@`, `ts.net`, `sk-` and
`ghp_`, and check every hit.

## Builds and disk

- Use `mbx` in place of `cargo` (`mbx build`, `mbx test`, `mbx clippy`). It
  shares compiled work across worktrees.
- Several agents share 12 cores and one disk. Build with `CARGO_BUILD_JOBS=4`,
  `CARGO_INCREMENTAL=0`, `CARGO_PROFILE_DEV_DEBUG=line-tables-only` and
  `CARGO_PROFILE_TEST_DEBUG=line-tables-only`. A worktree's `target/` is not
  shared through mbx's store: one grew to 29 GB of its own files. Delete it
  between build phases, whenever no build or test is running in it.
- Run `df -h /` before any large build, download or write. Below 20 GB free,
  run `mbx gc`, which keeps active builds' state. If that leaves less than
  15 GB, stop and report `blocked`: the live server writes to the same disk.
- When your task ends, or a probe finishes, delete build output and scratch
  data you created outside mbx's store, including anything under `/tmp`.
  Delete anything derived from live data at once.

## Live data and services

- `~/.local/share/patterm-server` belongs to the live TypeScript server. Open
  its databases only as `file:<path>?mode=ro` (not `immutable=1`) with short
  read transactions. Never write, checkpoint, vacuum or copy them. Prefer the
  read-only snapshot at `~/.local/share/patterm-rust-spikes/app.db` for
  `app.db`.
- Those databases hold plaintext credentials. Never print, log, store or
  commit their values; describe shapes and counts only. Never use a stored
  refresh token or call a provider's token endpoint with one.
- Don't touch the live service, other agents' systemd units, lingering,
  Tailscale or the shared Xvfb displays `:212`, `:213` and `:308`.
- Throwaway servers use a scratch data directory you created, under `/tmp` or
  `~/.local/share/patterm-rust-dev/<task>`, bind `127.0.0.1` on your assigned
  port block, and are stopped by their recorded PID, never by a `pkill -f`
  pattern.
- A throwaway server's `patterm-host-*` user units outlive it, as the live
  service's do. To clean up, stop the server by its PID, then stop each unit
  whose `WorkingDirectory` is under your own scratch directory, then delete
  the directory. Never pick units by name, age or an earlier baseline: other
  agents start servers at any time.
- Harnesses: never edit their own configuration. Pass settings per launch.
  Use a scratch working directory, the cheapest suitable model and tiny
  prompts.

## Coverage

Your milestone's rows in `COVERAGE.md` are your checklist. In your branch,
mark each row done, partial (with what's left) or dropped (with the reason).

## Review and report

Follow the `implement` skill in its local workflow: commit on your branch,
then run `review-loop` with a reviewer on the `Smartypants` preset (Harry's
choice; not a Claude reviewer) until the verdict is GREEN. Reviewers read
code and don't run your suites, so before you report, run `mbx test` for
every crate you touched on the final, rebased head. Don't push or merge. Then `report_to_parent` with the head
commit, what's done, the coverage rows you closed, the checks you ran, what's
left or deferred, and any decision Harry needs to make.
