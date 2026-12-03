# M0.9 History storage and search

**Verdict:** PASS. Full-detail external-content FTS5 with SQLx and zstd preserves search parity and projects to 6.4–6.9 GB for full history. Tantivy is viable for a search redesign, with different ranks and snippets.

## Question

How much space and time can Patterm save on history storage and keyword search while preserving the original payload, matches, rank and snippets?

## What was built

A standalone Rust program samples conversations using the same stable hash as M0.5 and copies their messages and existing relational indexes. The sample is frozen before rebuilding any of the search layouts. It rebuilds the keyword projection once per layout and measures the durable database, search index and incremental operations. SQLx 0.9.1 uses bundled SQLite 3.54.1 with FTS5. Tantivy is pinned to 0.27.0 and zstd uses library version 1.6.0. SQLite access, including the live sample, is through SQLx.

From this directory, with at least 8 GiB free and an empty scratch directory:

```sh
umask 077
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0
mbx run --release -- sample "$HOME/.local/share/patterm-server/history.db" 1
mbx run --release
```

Repeat with bucket `0` after removing the sample in `scratch/`. Run `mbx run --release -- audit` on an existing sample to compare the complete scoped match sets. The optional crash probe uses `M09_STOP_AT=sqlite` and `M09_STOP_AT=tantivy` in separate runs of `target/release/m09-history-search tantivy_full`. Each intentional exit is status 137. Run `target/release/m09-history-search recover sqlite` or `recover tantivy` respectively, then remove the recovered layout database, its sidecars and `scratch/index` before the next probe.

Sampling uses `mode=ro`, a captured sequence ceiling per conversation and separate pages of up to 128 messages. The progress handler interrupts a message-page SQL statement after two seconds. Each page is fully read before a scratch write transaction begins. This reselects the same hash bucket from the live database, so new imports can change its membership and contents.

### Search contract tested

The baseline is a fresh contentful six-column FTS5 index using `porter unicode61` and `detail=full`. It indexes artifact kind, owner ID, title and body, with conversation and project IDs as unindexed columns. Conversation headers include the session title first and native title second, plus the provider/path/status fields and flattened header JSON. Message titles prefer the session title. Message bodies join role, kind, message text, tool name, tool status and both tool summaries. This follows `HistorySearchIndexService`, including indexing both headers and messages.

The query suite follows `AgentHistoryReadService` and `HistoryFtsMatches`. User input is split into Unicode letter/number and selected punctuation runs. Each run becomes a quoted FTS term, and terms are ANDed. A path or underscore identifier can therefore produce an actual phrase inside one run. User-typed quotation marks around separate words do not require adjacency. The final run in conversation search becomes a prefix at three UTF-16 code units. Workspace artifacts use unweighted BM25 and a 24-token body snippet. Conversation search weights title 4 and body 1, takes the best matching document per conversation and shows a transcript excerpt only for a message hit. The suite also exercises project, provider, kind and owner filters, and has three direct phrase probes in addition to the user-query path.

The benchmark controls ties on the SQLite side with explicit rowids. The live index's rowids depend on import history. The search harness reproduces the keyword contract over the sampled documents, without app-state quiet reply or resumable-session overlays, JS API marshalling, media hydration, semantic reranking or workspace result merging. SQLite artifact latency includes snippets over the top 20 but excludes API mapping and the final conversation metadata hydration. Owner is an exact-scope probe for the row identity used by the app. Tantivy uses a folded, lowercased alphanumeric tokenizer with an English stemmer, positions, phrase and prefix queries, exact metadata filters and its own BM25 and snippet generation. Its token boundaries, folding and stemming approximate SQLite's tokenizer.

### Output policy

- **Full** indexes the same text as the baseline.
- **Cap** excludes `tool_result.text` and indexes the first 512 Unicode characters of `tool_output_summary`. Names, statuses and input summaries are retained. The change is only in the index projection.
- **No raw** excludes both result text and result output, apart from image placeholders. It retains tool names, statuses, input summaries, output summaries on non-result records and ordinary summary messages. Current Codex, Claude and OpenCode adapters put largely verbatim output into the column called `tool_output_summary`. Antigravity can also duplicate that output into the result's text. A future index can retain genuine output summaries while excluding raw output if importers represent those fields separately.

## Evidence

Bucket 1 contained 459 conversations and 133,400 messages. The rebuild emitted 133,859 keyword documents. Bucket 0 independently selected 435 out of 8,857 conversations, containing 50,444 messages. Live reads took 27.5 s and 13.4 s, with longest pages of 69 ms and 33 ms. The two buckets contain roughly 10% and 4% of history's messages respectively despite each sampling about 5% of conversations. Inferred peak simultaneous scratch data was below 1.6 GB from the largest main file, two base copies and peak WAL. The same frozen rows were used for every layout within each bucket. [Bucket 1 sample](sample.txt) · [Bucket 0 sample](bucket0-sample.txt)

The 112 KiB dictionaries were trained using a deterministic subset of message fields from each bucket. Bucket 1's canonical SQLite database went from 418.5 MB plain to 184.9 MB compressed, a 56% reduction, with a 5.2 MB peak WAL for the compression pass. Bucket 0 went from 166.2 MB to 73.9 MB. The zstd pass took 22.7 s and 9.0 s respectively, including SQLite writes, and both runs verified every compressed field byte for byte, including NULL versus empty. This measures whole SQLite files with IDs and relational indexes. The side probe's 4× ratio measures message payloads alone. [Bucket 1 dictionary and compression run](bucket1-compression.txt) · [Bucket 0 run](bucket0.txt)

### Size and build time

| Layout | SQLite main (MB) | FTS content / postings (MB) | Separate index (MB) | Peak WAL build / append-delete (MB) | Bucket 1 index build (s) | Full-history size, inferred (GB) | Full index build, inferred (min) |
|---|---:|---:|---:|---:|---:|---:|---:|
| Contentful FTS5 baseline | 928.9 | 346.0 / 141.1 | 0.0 | 29.2 / 12.6 | 20.91 | 12.5–12.9 | 3.6–5.5 |
| SQLite external, full | 350.0 | 0.0 / 141.1 | 0.0 | 13.5 / 10.1 | 17.78 | 6.4–6.9 | 2.4–3.1 |
| SQLite external, cap | 291.0 | 0.0 / 83.4 | 0.0 | 13.3 / 9.0 | 12.86 | 5.9–6.3 | 1.9–2.2 |
| SQLite external, column | 271.0 | 0.0 / 63.3 | 0.0 | 6.6 / 7.9 | 13.91 | 5.5–6.1 | 2.0–2.4 |
| Tantivy full, no stored text | 185.0 | 0.0 / 0.0 | 110.6 | 0.0 / 5.8 | 7.67 | 5.8–6.4 | 1.3–1.5 |
| Tantivy full, stored text | 185.0 | 0.0 / 0.0 | 203.0 | 0.0 / 5.8 | 7.91 | 6.7–7.3 | 1.4 |
| Tantivy cap, no stored text | 185.0 | 0.0 / 0.0 | 66.2 | 0.0 / 5.8 | 6.40 | 5.4–5.9 | 0.8–1.1 |
| Tantivy no raw, no stored text | 185.0 | 0.0 / 0.0 | 60.4 | 0.0 / 5.8 | 6.74 | 5.3–5.8 | 0.8–1.2 |


All checkpointed WAL files measured zero bytes. Search artifacts in SQLite use about 21.5 MB of row mappings in bucket 1 in addition to the FTS structures shown above. The full-detail external layout keeps exactly the baseline's 141.1 MB of postings and removes the 346.0 MB FTS content shadow. Full Tantivy stores 110.6 MB of postings, exact scopes and fast fields without a document body store. Storing text adds 92.4 MB and improves p95 on this machine from 8.30 to 5.18 ms. Dropping raw output cuts the sidecar to 60.4 MB, only 5.8 MB below the cap.

**Extrapolation.** M0.5 estimated a fresh contentful history database at 12.5–12.9 GB, against today's 16.8 GB. The table scales each layout's savings from that rebuilt baseline by each bucket's share of the M0.5 full message payload, using 10.34× for bucket 1 and 26.54× for bucket 0. The inferred range brackets both samples and the M0.5 baseline range. This preserves allowances for embedding vectors, passages, usage, media rows and the other unchanged tables. The ranges are estimates for a fresh build. Build timings are individual runs per layout and sample. For example, the bucket 1 baseline took 20.9 s in the reported run and 30.4 s in the earlier run. Live index churn, old allocations, staging merge workspace and retained WAL can change disk needs. The full index-build times use the same scaling, excluding the message copy, compression, integrity validation and backups. Read and write timings do not predict exact full-load performance. The compression pass alone scales to roughly four minutes, including writing the canonical SQLite rows, so it overlaps work already counted in the M8 data copy. [M0.5 staging model](../m0-5-importer/FINDINGS.md)


### Latency

| Layout | Page of 50 (ms p50 / p95) | Search incl. snippets (ms p50 / p95) | Add 500 (ms p50 / p95) | Write (µs/msg p50 / p95) | Delete 500 (ms p50 / p95) |
|---|---:|---:|---:|---:|---:|
| Contentful FTS5 baseline | 0.27 / 0.38 | 4.98 / 41.98 | 186.8 / 275.2 | 374 / 550 | 52.8 / 84.2 |
| SQLite external, full | 0.48 / 0.81 | 5.67 / 43.08 | 175.3 / 251.0 | 351 / 502 | 54.0 / 74.8 |
| SQLite external, cap | 0.48 / 0.77 | 3.74 / 28.41 | 85.0 / 212.7 | 170 / 425 | 33.9 / 60.4 |
| SQLite external, column | 0.48 / 0.76 | 69.19 / 1934.69 | 57.9 / 90.9 | 116 / 182 | 46.0 / 64.1 |
| Tantivy full, no stored text | 0.48 / 0.75 | 3.39 / 8.30 | 217.2 / 285.5 | 434 / 571 | 65.1 / 118.1 |
| Tantivy full, stored text | 0.50 / 0.83 | 2.24 / 5.18 | 234.7 / 290.4 | 469 / 581 | 71.3 / 92.8 |
| Tantivy cap, no stored text | 0.45 / 0.75 | 1.69 / 4.82 | 253.0 / 283.5 | 506 / 567 | 69.8 / 92.9 |
| Tantivy no raw, no stored text | 0.51 / 0.79 | 2.06 / 5.55 | 225.4 / 258.4 | 451 / 517 | 67.8 / 92.2 |

| Tantivy variant | Replay add (ms p50 / p95) | Commit add (ms p50 / p95) | Replay delete (ms p50 / p95) | Commit delete (ms p50 / p95) |
|---|---:|---:|---:|---:|
| Tantivy full, no stored text | 5.0 / 5.6 | 185.7 / 215.4 | 0.9 / 1.0 | 48.7 / 69.1 |
| Tantivy full, stored text | 5.6 / 12.7 | 188.7 / 211.7 | 2.7 / 4.3 | 44.9 / 64.8 |
| Tantivy cap, no stored text | 9.8 / 22.6 | 179.3 / 197.8 | 3.4 / 4.2 | 45.7 / 46.8 |
| Tantivy no raw, no stored text | 5.5 / 16.7 | 170.5 / 185.0 | 1.9 / 4.2 | 41.8 / 54.5 |


These are bucket 1 measurements on devbox. The warmed figures use five repeat passes per query or page, with a separate first pass recorded in the logs and no system cache flush. Search and snippets use read-only SQLx connections. The 50-message reads use 25 conversations and fetch all four payload fields, with about 202 KB of uncompressed payload per page. The 500-row batches match the current importer chunk size, use identical synthetic appends of sampled messages against each layout and use SQLite WAL with `synchronous=FULL`. The table reports ten batches after a functional warm-up. Replay includes Tantivy operations before commit. Commit includes publication and reader reload. Appends also include SQLite row writes and acknowledgement.

Tantivy full's median append was 217 ms per 500 messages versus 175 ms for external FTS5. The sidecar commit consumed about 186 ms of that, so coalescing matters. A 100-row probe put the full sidecar commit at about 214 ms median on the same host, consistent with a substantial per-commit cost. At 500 per commit, the full sidecar's p95 add/delete totals were 286/118 ms. Its p95 search was five times faster than the baseline in bucket 1, but the differences were smaller in bucket 0. The 100-row run used the writer connection for reads and is linked only as commit-cost context. [Bucket 1 run](bucket1.txt) · [100-row probe](bucket1-100.txt)


### Search result parity

| Layout | Top 10 shared / baseline | Top 20 shared / baseline | Queries with changed results or order | Error cases | Shared hits moved / mean positions | Identical snippets for shared hits |
|---|---:|---:|---:|---:|---:|---:|
| Contentful FTS5 baseline | 561/561 (100%) | 1085/1085 (100%) | 0/59 | 0 | 0 / 0.00 | 1085/1085 |
| SQLite external, full | 561/561 (100%) | 1085/1085 (100%) | 0/59 | 0 | 0 / 0.00 | 1085/1085 |
| SQLite external, cap | 316/561 (56%) | 629/1085 (58%) | 56/59 | 0 | 511 / 3.29 | 571/629 |
| SQLite external, column | 411/411 (100%) | 791/793 (99.7%) | 1/44 | 15 | 9 / 0.03 | 791/791 |
| Tantivy full, no stored text | 390/561 (70%) | 812/1085 (75%) | 53/59 | 0 | 460 / 2.10 | 79/812 |
| Tantivy full, stored text | 391/561 (70%) | 814/1085 (75%) | 54/59 | 0 | 457 / 2.08 | 79/814 |
| Tantivy cap, no stored text | 260/561 (46%) | 544/1085 (50%) | 57/59 | 0 | 464 / 4.00 | 68/544 |
| Tantivy no raw, no stored text | 173/561 (31%) | 394/1085 (36%) | 57/59 | 0 | 351 / 4.90 | 38/394 |
| Tantivy cap vs its full index | 322/561 (57%) | 659/1085 (61%) | 57/59 | 0 | 542 / 3.59 | 555/659 |
| Tantivy no raw vs its full index | 238/561 (42%) | 490/1085 (45%) | 57/59 | 0 | 422 / 4.30 | 410/490 |


Overlap is the number of results in both lists, divided by the available baseline results. Rank movement is measured across shared IDs, with their mean absolute position change across all shared hits. Searches that return a parser error are reported separately and excluded from overlap. Artifact searches compare document IDs. Conversation searches compare conversation IDs and track changes in the winning message separately. For common hits, snippet equality is byte-for-byte, including empty previews where applicable. [Every differing query and its diagnosis](QUERY-DIFFS.tsv)

- **SQLite full** matched every rank and snippet in both buckets. Bucket 1 has 1,085 shared top-20 results. Bucket 0 has 1,066. The extra storage savings from capped or narrower postings are therefore optional search changes.
- **SQLite cap** changed 56 of 59 rank or result lists in bucket 1. Of 456 full-FTS winners missing from the capped top 20, 260 original documents ceased to match and 196 still matched outside the window. Examples of lost matches include `undefined reference`, `zstd` and `alacritty_terminal`.
- **SQLite column** rejected 15 cases, including `alacritty_terminal`, `node:sqlite`, `src/main.rs`, `history.db`, `pnpm-lock.yaml` and all three direct phrase probes. Among supported bucket 1 queries, only `project` changed its top results. Despite saving 79 MB over full detail, on-demand retokenisation took warmed search p95 to 1.93 s.
- **Tantivy full** changed 53 of 59 rank or result lists. Every one of the 273 displaced baseline winners still matched when probed directly. This indicates a ranking shift in the top results. Shared hits often appeared at a different rank, and artifact snippet equality was rare even where the document matched. Storing document text speeds up retrieval, but uses the same relevance model and snippet logic.
- **Tantivy no raw versus full Tantivy** changed 57 of 59 rank or result lists. The only unchanged queries were `Überprüfung`, with no results in bucket 1, and the exact message-owner `sqlite` probe. Of 595 winners displaced from the full Tantivy top 20, 481 winning documents ceased to match and 114 still matched outside the window. `command not found` lost all 20 full-index winners, and `undefined reference` and the direct `permission denied` phrase each lost 19. The original text remains available in the transcript. Changed corpus term counts and lengths also rerank documents whose text remains searchable.

The bucket 0 audit enumerated the complete scoped matches for all 59 cases, before conversation deduplication. External FTS5 matched every baseline document in all 190,464 query/document pairs with zero additions. Full Tantivy retained all 190,464 baseline pairs and added 13 matches across eight queries. The largest additions were `user` (+3), `file` (+2), `test` (+2) and `sélection` (+2). This confirms that ranking was the main departure on this corpus, alongside small tokenizer or query-match differences. [Complete match-set audit](match-sets.txt)

### Second bucket cross-check

| Layout | SQLite + sidecar (MB) | Search ms p50 / p95 | Top 20 shared / baseline in successful queries | Errors |
|---|---:|---:|---:|---:|
| Contentful FTS5 baseline | 372.9 | 4.19 / 17.50 | 1066/1066 | 0 |
| SQLite external, full | 141.5 | 4.53 / 18.35 | 1066/1066 | 0 |
| SQLite external, cap | 123.9 | 3.40 / 15.49 | 685/1066 | 0 |
| SQLite external, column | 110.1 | 62.09 / 785.23 | 772/776 | 15 |
| Tantivy full, no stored text | 119.0 | 3.39 / 8.33 | 811/1066 | 0 |
| Tantivy full, stored text | 155.4 | 1.80 / 4.86 | 811/1066 | 0 |
| Tantivy cap, no stored text | 105.4 | 1.71 / 5.50 | 571/1066 | 0 |
| Tantivy no raw, no stored text | 103.4 | 1.78 / 10.30 | 412/1066 | 0 |

## Surprises and gaps

- An external-content view successfully calls a connection-local decompressor registered via SQLx `lock_handle` and `as_raw_handle` plus `sqlite3_create_function_v2` from the exact bundled `libsqlite3-sys` version. It is marked deterministic and innocuous. Install it on every reader, writer and maintenance connection. The test dictionary is stored in the database with ID 1. Production needs an immutable ID per dictionary, a decoder cache keyed by ID and a rotation procedure that keeps old dictionaries until the last referencing row has gone. A trained dictionary can contain literal text from the corpus. Protect it under the same permissions as the history database.
- Index removal or replacement on SQLite must use the old projection while it is still available. Apply FTS deletion, canonical row update and new FTS insertion in one SQLite transaction. Cover title changes that affect child projections, conversation moves, deletes and tombstone replay. Give every artifact a stable integer identity and avoid collisions or recycling on partial replay. The spike verifies FTS consistency after building. M8 also needs parity checks after mutation and across import restart.
- `detail=column` preserves column filtering and can handle single-token queries and prefixes, but drops positions. Phrase, path and identifier runs that tokenize into phrases and NEAR queries are unsupported. FTS5 can recover positions for ranking/highlights from an external-content view by fetching, decompressing and retokenizing the matching rows. [SQLite FTS5 detail documentation](https://sqlite.org/fts5.html#the_detail_option)
- Tantivy stores positions but has a different ranking model. FTS5 combines column term counts and weights with a whole-document length normalisation. Tantivy scores fields independently, with field-level statistics and normalisation. Adding a 4× title boost does not reproduce the FTS5 score. Its native tie breaker uses segment/document addresses. The tested single-token prefix path uses a term range with its own scoring and expansion limits. The built-in snippet generator sees only visited exact terms, so a plain prefix needs explicit highlight handling. App-style conversation previews can still be generated from the canonical SQLite row, but a different winning message produces a different preview. Tantivy's artifact excerpts choose and mark a different window, and a title-only hit can produce no body highlights.
- Derived indexes are rebuildable. Deletions can leave stale text in old SQLite pages/WAL or Tantivy segments until normal maintenance; product requirements for physical erasure would need separate verification. With Tantivy, use the canonical SQLite generation to gate visibility so a stale index cannot serve deleted messages or obsolete project/owner scope.

### Tantivy crash consistency

SQLite owns canonical data and a monotonically sequenced outbox. Write message/header changes and their stable artifact IDs to the outbox in the same commit, including deletes. A single worker reads committed entries and canonical rows from one SQLite snapshot, then deletes the old Tantivy document by its stable ID and adds the canonical projected row if it still exists. Tantivy atomically records the highest applied sequence in its commit payload. Only acknowledge in SQLite after the sidecar commit. Reopen from the sidecar sequence on boot. A crash before publishing a commit leaves the old sequence, so replay applies the unacknowledged rows. A crash after publication and before SQLite acknowledgement leaves the new sequence, so replay can acknowledge without adding duplicates. Advance the replay watermark only to the last consumed event. Catch up fully before serving search, or gate search on a coherent pair of snapshots. A missing, corrupt or incompatible index needs a rebuild from SQLite, with a new generation bound to the source/database identity and replay from the rebuilt snapshot's cursor. Acknowledge and truncate the outbox only when this generation is durable. Restore from the SQLite backup by rebuilding the sidecar or validating that the sidecar and SQLite snapshot share the same generation and watermark.

In bucket 0 the probe sent SIGKILL to its own process at both commit boundaries. Reopening after the SQLite commit replayed all 500 queued documents. Reopening after only the Tantivy commit replayed zero and acknowledged all 500. Both recoveries ended with exactly 51,379 documents and an empty outbox. The incremental benchmark also checks that delete commits return the view to the original document count. This covers two process-death boundaries on devbox. Power loss, restored backups and concurrent visibility still need a rehearsal. [Crash probe](crash.txt)

## Recommended plan changes

- **M6:** Use SQLx over the existing SQLite engine with a dictionary-compressed canonical message payload and full-detail, full-body external-content FTS5 as the parity implementation. Keep the current query conversion and BM25 weights. Port and exercise the real quiet/resumable visibility overlays and verify project/provider/kind filtering, title edits, tombstones, phrase/path/prefix matches and snippets with TS goldens.
- **M8:** Publish the dictionary alongside its rows and build postings from the destination projection in bounded transactions. Check losslessness, external-content integrity against the view, WAL bounds and search goldens before the cutover rename. Keep the old source and verified backup in the disk calculation. Rehearse on both hosts before changing the M0.5 preflight floor.
- **If Harry chooses changed relevance:** Tantivy can use a small sidecar without stored text, with authoritative SQLite replay. Its commit cost needs asynchronous coalescing for short append bursts. Approve an explicit search behaviour change first. Keep exact phrase/prefix support, version the tokenizer and projection, add a stable tie breaker and test ranking/snippets with judged query examples. Put exclusion of raw output behind a separate index policy. Keep whole output in the transcript. A cutover that requires today's result parity should use full-detail SQLite.

## Licences

Tantivy 0.27.0 and the English stemmer support were taken from the pinned registry release. Tantivy, Tokio and `libsqlite3-sys` use MIT, bundled SQLite is public domain, zstd and Frostem use BSD-3-Clause, and SQLx, anyhow, serde_json and regex are MIT or Apache-2.0. Futures-util is MIT or Apache-2.0. The cached lockfile manifests expose no GPL/AGPL-only crates. Two optional EFI entries offer MIT or Apache-2.0 as alternatives to LGPL and are outside the measured Linux build. Use the existing notices workflow for production. [Tantivy crate](https://crates.io/crates/tantivy) · [SQLite copyright](https://sqlite.org/copyright.html)

## Unknowns left

Benchmark full-history segment churn and cutover time on devbox and pc-cachy. Capture live TS search goldens for true production tie order, visibility decisions, per-query synonyms/folding edge cases, and title precedence after edits. If Tantivy is selected, expand crash coverage to deletes, title changes, power loss, backup restore and corrupt-index rebuild, and verify query visibility during concurrent replay. Test long-term index growth and delete reclamation under the actual append/reimport mix.
