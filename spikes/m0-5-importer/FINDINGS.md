**Verdict: PASS** — completed the live paged scan, table inventory and two Rust sample imports. Full cutover remains an extrapolation.

## Question

“Stream a copy of the 16.7 GB history.db into the new schema; time it and measure peak disk use. Produces the per-table disposition list.”

With the spike's disk constraint, read the live history database end to end and write bounded samples. Estimate the full import of both databases and the disk needed for backup, staging and swap.

## What was built

[DISPOSITION.md](DISPOSITION.md) inventories both databases. The Python scanner reads and discards every column from every application and SQLite storage table, including the FTS5 shadows. It also scans the FTS virtual projection, which exposes some of the same payload. The schema catalogue is counted separately as part of the inventory. Reads use a captured high key, rowid ranges or the composite primary key for WITHOUT ROWID tables, and one short transaction per page. The scanner uses a 1.5 s deadline and a 5 ms checkpoint opportunity between pages. It measures logical payload, rows and elapsed time.

The standalone rusqlite binary selects a stable hash bucket of conversation IDs and copies each selected conversation and its related rows through indexed pages. It fetches each distinct referenced vector by (model_key, content_hash). The staging schema retains source IDs, foreign keys and storage classes and drops the redundant non-unique conversation/seq index. It suppresses incremental indexing triggers during bulk load and builds a fresh six-column FTS5 index and row map from the staged records. Headers index the JSON spelling as an approximation of the TS metadata flattener. Base copies and FTS writes use up to 512 rows per transaction, with an additional 8 MiB data-copy threshold for message payloads. Staging uses WAL, synchronous=FULL, autocheckpoint at 2,048 pages and a truncate checkpoint at each phase boundary.

Run from this directory. The two samples use different buckets. Delete each before running the next.

```sh
df -h /
ionice -c2 -n7 nice -n 10 python3 inventory.py \
  ~/.local/share/patterm-server/history.db > history-scan.tsv

df -h /
python3 inventory.py ~/.local/share/patterm-rust-spikes/app.db \
  --dbstat --pause 0 > app-scan.tsv

df -h /
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0
mbx build --release
for bucket in 0 1; do
  df -h /
  (
    umask 077
    trap 'rm -f -- "sample-$bucket.db" "sample-$bucket.db-wal" "sample-$bucket.db-shm"' EXIT
    ionice -c2 -n7 nice -n 10 ./target/release/m0-5-importer \
      "$HOME/.local/share/patterm-server/history.db" "./sample-$bucket.db" "$bucket" \
      > "sample-$bucket.txt"
  ) || break
done
mbx clean
```

Source connections use mode=ro and never checkpoint. The programs check available disk during runs as well as at phase start. No copy of the live history database or credential-bearing app database was made. Both sample databases and their sidecars were deleted.

## Evidence

### Measured full reads

| Database / coverage | Rows visited | Logical payload | Elapsed | Logical payload rate |
|---|---:|---:|---:|---:|
| History, all tables including virtual FTS projection | 10,960,032 | 16.870 GB | 321.865 s | 52.4 MB/s |
| History, excluding the duplicate virtual projection | 9,599,015 | 13.624 GB | 233.755 s | 58.3 MB/s |
| History, ordinary non-FTS/non-index-state tables | 3,873,057 | 5.021 GB | 89.304 s | 56.2 MB/s |
| App snapshot, including virtual FTS projection | 384,346 | 155.6 MB | 1.493 s | 104.2 MB/s |

The history main file was 16.804 GB at scan start. A contemporaneous history WAL was 1.034 GB. App main was 166.2 MB. Python used SQLite 3.53.4 and Rust used bundled SQLite 3.51.1. Longest measured live scan page was 1.501 s. The rates describe delivered SQLite values. Kernel read bytes and cold-cache device throughput were not measured. The source stayed live, so related counts can drift across scans. For example, the small difference between FTS virtual rows and shadow rows is not a consistency check. [history-scan.tsv](history-scan.tsv) · [app-scan.tsv](app-scan.tsv)

### Measured Rust imports

| Metric | Bucket 0 | Bucket 1 |
|---|---:|---:|
| Conversations | 434 / 8,832 (4.91%) | 458 / 8,835 (5.18%) |
| Messages | 50,400 | 132,770 |
| Media rows | 281 | 514 |
| Embedding passages | 32,698 | 50,529 |
| Distinct vectors | 24,866 | 37,778 |
| Total copied source payload | 198.8 MB | 442.6 MB |
| Copy elapsed, including reads and commits | 25.825 s | 37.559 s |
| Copy payload rate / checkpointed output growth | 7.7 / 11.8 MB/s | 11.8 / 16.7 MB/s |
| Staging size before FTS | 304.2 MB | 627.9 MB |
| FTS build and checkpoint | 7.085 s | 58.098 s |
| Final staging size, including FTS | 505.2 MB | 1,124.9 MB |
| Final bytes per copied logical source byte | 2.54 | 2.54 |
| Peak staging main + WAL + SHM, sampled at commit boundaries | 513.1 MB | 1,135.8 MB |
| Peak WAL file, sampled at commit boundaries | 14.0 MB | 33.5 MB |
| Longest source page | 152 ms | 368 ms |

Both samples contain all four observed conversation providers (Antigravity, Claude, Codex and OpenCode). The first sampled 3.7% of messages and 4.4% of vectors, the second 9.8% of messages and 6.7% of vectors. This skew is why the full estimate scales fields by their measured population, with separate rates for messages and vectors. Both imports passed SQLite foreign_key_check, FTS5 integrity-check and the FTS message-count query. No sampled passage key was missing a vector. All bucket 1 vectors were 2,048-byte BLOBs. The app snapshot had zero declared FK violations. [sample-run.txt](sample-run.txt) · [sample-bucket1.txt](sample-bucket1.txt)

### Inferred full import and cutover

**History: about 13–18 minutes for the data copy and FTS build**, before backup and final verification. The copy projects to 8.1–10.3 minutes by scaling each table's elapsed time to its full logical payload. FTS projects to 3.1–10.0 minutes by scaling by message payload. Sum each sample's own copy and FTS projections. The full inventory's 5m22s is a separate measurement, not an extra pass required by the importer. Bucket 1's FTS ran disproportionately slowly. Page-cache and concurrent disk use were uncontrolled, and larger segment merges can change the rate. Plan a 25-minute staging window for rehearsal and measure the remaining backup/checksum/validation downtime separately. The app snapshot scan took 1.5 s and its complete 166 MB main file suggests app staging in the order of tens of seconds at the measured write rates. App encryption and file migration were not timed.

**History staging: about 12.5–12.9 GB**, including 5.1–5.3 GB of new FTS structures. Scale base output excluding vector pages by non-vector payload and vector pages by vector payload. Scale incremental FTS bytes by message payload. This accounts for a large fixed blob cost: the vector table used 116.4 MB and 176.8 MB in the two samples for 52.9 MB and 80.4 MB of logical vector rows. Keep approximately 0.05 GB extra for source/import/quota ledgers and derived state not copied by the sample.

| Cutover component | Size on this host | Accounting |
|---|---:|---|
| Existing history main and WAL, app main and WAL | 18.02 GB | Already occupied at preflight. Use source WAL allocation until shutdown/checkpoint verifies release. |
| Existing files in the manifest | 2.85 GB | Already occupied. Apparent size, dominated by browser profiles, Chrome, models and transcript images. |
| Separate verified SQLite backups of both databases | Up to ~18.02 GB budget | Size allowance is current main + WAL. VACUUM INTO capacity and temporary output still need validation on the full host. |
| Staged databases, including FTS and app | 12.7–13.1 GB | Inferred above. FTS is already included here. |
| New staging WAL and SHM headroom | 0.25 GB initial allowance | Conditional on a private staging writer and a verified transaction/checkpoint bound. Observed peak WAL was 33.5 MB. |
| Staged manifest files | 2.85 GB | Count once for a copy. Another 2.85 GB if making a separate file backup on this filesystem. |

This projects **~34 GB of new space** and **~55 GB total simultaneous footprint** for the listed live, backup and staging data, before reserve and unrelated files. The rollback rename keeps the source in place on the same filesystem with no further full copy. With an 8 GiB operating reserve, preflight is **~43 GB free** or **~46 GB** with a second manifest copy. The plan's **3× history.db (~50 GB free) is a reasonable conservative floor on devbox** for this design. It remains a heuristic. Large staging transactions, a separately retained previous staging directory, FTS optimisation or a different media/browser mix can push past it. A zero-spill staging design and per-filesystem calculation should be part of the preflight. Until confirmed, allow extra headroom for backup or index-build temporary files.

## Surprises and gaps

- **Old FTS is the largest read.** Its shadow content and segment-data payload alone total 8.51 GB. That explains why reading every existing table is much slower than traversing just the retained tables. Rebuild FTS from canonical content and build its row map/state with it. Validate scoped results, both titles and snippets against TS. The sample builds the same six-column shape but does not port every metadata rule or run a final FTS optimise.
- **Tombstones and watermarks are importer state.** The live scan found zero tombstones and four watermarks. Preserve tombstones on both hosts and make them visible before any native scan. Preserve watermark kind, provider, source identity, parser version, batch ID and file status. The TS planner uses mtime with a five-minute lookback for JSONL, logical session updated time for OpenCode and forced retries for retired/failed paths. Deliberately invalidate incompatible parser watermarks and re-scan with stable IDs and tombstones. Vary those cases with fixtures during the production importer rehearsal.
- **IDs and credentials.** Preserve every stable identifier and check cross-database links. Vault ciphertext binds to the exact record ID via AES-GCM AAD. Carry the key with its ciphertext, prove existing rows open without logging plaintext, and seal migrated credentials before they ever reach staging or its WAL. Handle desktop key unwrapping before deleting the Electron exporter. Give backups containing old plaintext the same protections as the original data directory.
- **Text, paths, timestamps and vectors.** Preserve storage classes, UTF-8 bytes, null versus empty, embedded NUL, redacted text, and raw BLOBs. Where Rust requires valid UTF-8 or JSON, make invalid input an explicit compatibility case instead of silently replacing bytes. Keep Linux path case, Unicode spelling and existing provider/path identity. Preserve UTC text timestamps and integer milliseconds by field; avoid normalising or converting legacy values globally. Vector compatibility includes byte order, 512 dimensions, model, prompts, chunker, normalisation and hash keys. If parity fails, queue a bounded background rebuild and stage usable keyword search.
- **References and crash recovery.** Load parent rows first and preserve source IDs, message sequence and deduplication keys. Check both declared FKs and logical cross-DB joins, including worktrees, sessions, import-source and import-file IDs, and passage-to-vector links. Historical nullable or detached targets need an explicit policy before strengthening constraints. Keep summary fingerprints and embedding queue generations, backoff and relevant cached vectors. Reconcile interrupted batches, submissions, routines and timers without automatically replaying a native send; preserve absolute deadlines and remote host-qualified watch IDs.
- **Filesystem cutover.** Freeze both sources after Quit for one cross-DB/file cutover point. Copy WAL-visible content into the backup, sync and verify before staging. Hash and verify copied assets and test native-path media locators separately. Treat missing open-time profiles or mutable native transcript files as explicit manifest cases. Swap a fully validated staging directory with an fsynced phase marker, and recover correctly if the process dies between the two renames. Never point TS at migrated databases.

## Recommended plan changes

1. Amend M0.5 to reflect the short-transaction live scan and bounded sample method, and link both spike reports.
2. In M8 preflight, add per-filesystem sizing for backup, base staging, rebuilt FTS, assets, bounded WAL and temporary space plus operating reserve. Retain the 3× multiplier as a first-pass estimate. Run the preflight independently on both hosts.
3. In M8 backup, name the concrete SQLite operation (current implementation uses VACUUM INTO), write a shared cutover manifest with source versions, hashes and byte counts, and verify both backups plus rollback before activation. Give the backup/checksum phases their own measured time budget.
4. In M8 import, require per-table coverage and count/digest checks by disposition, typed argv recovery, cross-DB link validation, credential sealing/key verification and deterministic restart or discard of interrupted staging. Rebuild app and history FTS separately in bounded commits. Enforce a WAL ceiling through private staging, bounded transactions, explicit checkpoints and disk checks. Autocheckpoint and journal_size_limit alone are not ceilings.
5. Keep source/import identity, high-water marks and tombstones ahead of startup/watcher imports. Add verification of an already-deleted native conversation, an incremental scan, an expired timer, a pending native submit, an existing sealed secret and a locally stored image. Check semantic model parity before exposing imported vectors.

## Licences

Direct and compiled Linux dependencies, from their locked crate manifests.

- MIT: rusqlite 0.38.0 and libsqlite3-sys 0.36.0. Bundled SQLite is public domain.
- MIT or Apache-2.0: bitflags, fallible-iterator, fallible-streaming-iterator, hashbrown, hashlink, smallvec, cc, find-msvc-tools, shlex, pkg-config and vcpkg.
- Zlib: foldhash.

## Unknowns left

Rehearse the full quiesced import on both hosts with free disk. Capture actual backup/temp/staging allocated peaks and checksumming, file-copy, vault conversion and validation times. Establish the final Rust FTS and derived-state parity and benchmark its full merge cost. The observed WAL is a sampled file peak with no staging readers and cannot bound larger transactions. Verify big-row handling, old schema versions, pending work, non-empty tombstones and realistic paired-host credentials against sanitised pre-cutover fixtures.
