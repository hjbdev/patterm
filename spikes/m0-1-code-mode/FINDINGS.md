# M0.1 Code mode

**Verdict** PARTIAL. The Rust host works and preserved every successful result in the primary corpus. Exact npm 0.4.0 parity was 200/248 (80.6%) because 48 failed runs changed diagnostic text. Rust matched all 248 against the TypeScript source used to publish the crate.

## Question

Do today’s Patterm `execute` programs give the same results with the pure-Rust `psychoscript` crate, using Patterm’s host shape, and which crate version should M3 pin?

## What was built

`src/main.rs` and `compare.mjs` exercise the two paths in `McpCodeModeService.execute`. Patterm tools resolve lazily and use `missing` with suggestions. External tools resolve to async functions and fail with `UnknownTool` and suggestions inside the call. Both hosts check argument shape, echo JSON arguments, expose catalogue keys, drop function arguments where the translator specifies it, await promise arguments, and set the output budget to 128,000 bytes. Both run an application deadline with a count of pending approvals. The Rust host uses Tokio and drops the run future on expiry or outer cancellation. The TypeScript host uses the outer and inner abort signals.

The release pin is **crates.io `psychoscript = "=0.2.0"`**, with default features and a lockfile. The crate archive identifies source revision `24d94bcb4b3ebb4524b8fb1dc7a5c783522af1d5`. The current upstream HEAD checked at the start was `00dd6b66c62048e35aba53f628a72ea635168a6f`; no unreleased Rust fix was needed for the observed cases. [Crate release](https://crates.io/crates/psychoscript/0.2.0) · [Matching upstream source](https://github.com/anomalyco/psychoscript/tree/24d94bcb4b3ebb4524b8fb1dc7a5c783522af1d5)

From this directory, check `df -h /` first and stop if free space is below the spike’s 8 GB floor. The npm baseline comes from the main checkout’s installed dependencies. Keep `corpus/` private.

```sh
python3 mine.py
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 mbx build --release --locked
node compare.mjs --bench-startup
```

For the secondary baseline, fetch and bundle the crate’s matching TypeScript source, then run all three-way comparisons under the same Node installation.

```sh
git init upstream
git -C upstream fetch --depth=1 https://github.com/anomalyco/psychoscript.git 24d94bcb4b3ebb4524b8fb1dc7a5c783522af1d5
git -C upstream checkout --detach FETCH_HEAD
mods=/home/harry/Dev/patterm-desktop/node_modules
mkdir -p upstream/node_modules
ln -s "$mods/.pnpm/acorn@8.16.0/node_modules/acorn" upstream/node_modules/acorn
"$mods/.pnpm/esbuild@0.28.0/node_modules/esbuild/bin/esbuild" upstream/src/index.ts \
  --bundle --platform=node --format=esm --outfile=upstream/reference.mjs
PSYCHOSCRIPT_ENTRY=./upstream/reference.mjs node compare.mjs --reference-only
node compare.mjs --classify
```

`corpus/classified.jsonl` records a classification for each case without its source or result. The other ignored corpus files contain private inputs and outputs. No credentials, real MCP handlers or network tools were used for replay.

## Evidence

**Measured corpus.** `mine.py` selected explicitly Patterm-prefixed tool names ending in `execute` from live `conversation_messages`, using `mode=ro` and 4,000-rowid pages. It found 248 distinct programs across 9,924 pages, skipping 44 duplicates and three rows marked redacted. A preliminary broad suffix search reached 450 programs in 151 pages but included 387 rows carrying arguments on tool results. The mixed replay hit 263 undefined `tools` references against Patterm’s globals. That is consistent with OpenCode’s separate native execute contract, so the 450-program run is excluded from the parity rate. In the primary corpus 220 programs reached at least one successful fixture lookup, across a catalogue of nine namespaces with observed tool names or dedicated fixtures. The catalogue came from static property accesses plus fixed probe tools.

**Measured outcomes.** Comparison covers JSON values, errors (kind, message and suggestions), logs, warnings, truncation and stub lifecycle counters. Object key order and diagnostic location fields outside the public error message were excluded. All mismatches were classified against the exact release’s TypeScript source.

| Cases | Exact vs npm 0.4.0 | Version skew | Rust-only divergence vs matching source |
|---|---:|---|---:|
| 248 named historical programs | 200/248 | 26 `ParseError`, 20 `ExecutionFailure`, 2 `InvalidDataValue`, all message-only | 0 |
| 25 synthetic probes | 19/25 | 3 `ExecutionFailure`, 1 `UnknownTool`, 1 `InvalidArguments`, 1 `PermissionDenied`, all message-only | 0 |

Both implementations returned success for the same 200 historical cases. The three synthetic `ExecutionFailure` cases were a missing Patterm tool and two nested namespace accesses. All six synthetic differences added an `Error:` prefix and a program stack frame in the newer implementation. The suggestions and error kinds were identical. The initial Rust adapter also appeared to differ on a lone UTF-16 surrogate. That was a lossy adapter conversion through `serde_json::Value`; forwarding `Data::to_json_string()` as raw JSON restored parity. There were zero remaining unexplained or harmless normalisation-only differences.

**Measured budget and cancellation.** A 100 ms run finished after a 250 ms approval. Overlapping 250 ms and 430 ms approvals both completed in about 432 ms under that same budget. With 200 ms of budget, a 120 ms host wait followed by the 250 ms approval and a second 120 ms host wait timed out at about 452 ms. The second host future was dropped before completion, confirming that the first wait still counted. Without an approval, a pending host call and a pure compute loop both timed out near 100 ms. Explicit outer cancellation during ordinary work and during approval each stopped one started future with zero completions and zero prompts left outstanding. Rust recorded the drops before returning.

**Measured output budget.** All three engines retained the 127,990-character result, truncated the 130,000-character result identically, and retained three lines from the large UTF-8 log probe with the truncation flag set. The oversized string result was 128,094 characters including truncation text. The 128,000-byte setting is a runtime retention budget and needs a separate bound if required at the transport boundary.

**Measured performance.** Node v26.8.1 and rustc 1.100.1, x86-64 Linux, shared machine, default crate features, Rust release profile. Per-program timings are one sequential pass through the 248 historical programs. Each run creates a runtime, builds globals, compiles, executes and prepares the result. Timings exclude corpus loading, subprocess startup and writing JSONL. The Rust timer includes raw JSON encoding of returned values and diagnostics. The cold measurement is 21 fresh processes per engine with warm filesystem caches, timed through one small host call and process exit. It includes CLI runner overhead and library loading. Shared-machine load varied between runs, especially for fresh Node processes.

| Operation | npm 0.4.0 median / p95 | Rust 0.2.0 median / p95 |
|---|---:|---:|
| Historical program | 1.263 / 7.152 ms | 0.074 / 0.205 ms |
| Cold process, first host result and exit | 391.3 / 550.1 ms | 6.70 / 12.53 ms |

## Surprises and gaps

- Conformance tracks the crate’s matching TypeScript source. It does not freeze the separate npm 0.4.0 diagnostic contract. The observed message changes include parser and execution diagnostics as well as added stack frames on host failures.
- Standard JSON stubs exercise call and translation semantics. They leave out result-dependent paths that need real Patterm data, image or figure extraction, MCP transport, and permission policy decisions. Static catalogue inference can also treat a historical typo as a fixture tool. The synthetic missing cases verify both production resolution styles independently.
- A dropped future releases the Rust work it owns. The stub demonstrated that directly. Cancellation of real downstream requests depends on how M3 and M7 own those requests, and a cancellation cannot roll back effects already committed.
- The upstream release documents known locale differences, a Rust source-size cap, and built-in operations such as regular-expression matching that may exceed their budget. This replay contains insufficient coverage to draw conclusions about those cases. [Release README](https://github.com/anomalyco/psychoscript/blob/24d94bcb4b3ebb4524b8fb1dc7a5c783522af1d5/rust/README.md)

## Recommended plan changes

- **M0.1** Record the release pin and both baselines. Qualification is exact for successful sampled calls and for all sampled contracts at the matching source revision. Document npm diagnostic text as a deliberate version change, retaining stable error kinds and suggestions. A strict npm message requirement would need a separate diagnostic compatibility contract, including parser wording.
- **M3** Use lazy namespaces, preserve the two missing-tool paths, serialize values losslessly, and retain default Tokio worker offload behaviour for compute. Wrap the run in an application-owned pausable deadline with an outer cancellation branch. Add small synthetic API contract cases for translation, errors, truncation and host cancellation. Keep real programs private.
- **M4/M7** Exercise real permission waits, disconnect/cancel, concurrent approvals and downstream cancellation through the actual action and external transport boundaries as those integrations land.

## Licences

Direct crates are `psychoscript 0.2.0` and `tokio 1.54.1` (MIT), plus `serde 1.0.229` and `serde_json 1.0.154` (MIT OR Apache-2.0). Linux dependency metadata was checked. The `self_cell 1.3.0` dependency offers Apache-2.0 OR GPL-2.0-only and includes the Apache-2.0 licence file. Use its Apache-2.0 option. No GPL-only, LGPL or AGPL crate was required.

<details>
<summary>Resolved Linux crate licences by manifest declaration</summary>

- **(Apache-2.0 OR MIT) AND Unicode-3.0** `idna_mapping`
- **(MIT OR Apache-2.0) AND Unicode-3.0** `unicode-id-start`, `unicode-ident`, `unicode-normalization`
- **Apache-2.0** `calendrical_calculations`, `unicode-joining-type`
- **Apache-2.0 OR GPL-2.0-only** `self_cell`
- **Apache-2.0 OR MIT** `autocfg`, `equivalent`, `fastrand`, `idna_adapter`, `indexmap`, `pin-project-lite`, `rustc-hash`, `utf16_iter`, `utf8_iter`, `utf_types`, `write16`
- **Apache-2.0/MIT** `bytecount`
- **MIT** `castaway`, `compact_str`, `core_maths`, `cow-utils`, `libm`, `oxc_allocator`, `oxc_ast`, `oxc_ast_macros`, `oxc_ast_visit`, `oxc_data_structures`, `oxc_diagnostics`, `oxc_ecmascript`, `oxc_estree`, `oxc_index`, `oxc_parser`, `oxc_regular_expression`, `oxc_semantic`, `oxc_span`, `oxc_str`, `oxc_syntax`, `phf`, `phf_generator`, `phf_macros`, `phf_shared`, `psychoscript`, `smawk`, `synstructure`, `textwrap`, `tokio`, `tokio-macros`, `zmij`, `zmij_ecma`
- **MIT OR Apache-2.0** `allocator-api2`, `bitflags`, `cfg-if`, `displaydoc`, `either`, `form_urlencoded`, `hashbrown`, `idna`, `itertools`, `itoa`, `libc`, `nonmax`, `num-bigint`, `num-integer`, `num-traits`, `percent-encoding`, `proc-macro2`, `quote`, `regress`, `rustversion`, `seq-macro`, `serde`, `serde_core`, `serde_derive`, `serde_json`, `siphasher`, `smallvec`, `stable_deref_trait`, `static_assertions`, `syn`, `tz-rs`, `unicode-bidi`, `unicode-segmentation`, `unicode-width`, `url`
- **Unicode-3.0** `fixed_decimal`, `icu_calendar`, `icu_calendar_data`, `icu_collator`, `icu_collator_data`, `icu_collections`, `icu_datetime`, `icu_datetime_data`, `icu_decimal`, `icu_decimal_data`, `icu_locale_core`, `icu_locale_fallback`, `icu_locale_fallback_data`, `icu_normalizer`, `icu_normalizer_data`, `icu_pattern`, `icu_plurals`, `icu_plurals_data`, `icu_properties`, `icu_properties_data`, `icu_provider`, `icu_segmenter`, `icu_segmenter_data`, `icu_time`, `icu_time_data`, `litemap`, `potential_utf`, `tinystr`, `writeable`, `yoke`, `yoke-derive`, `zerofrom`, `zerofrom-derive`, `zerotrie`, `zerovec`, `zerovec-derive`
- **Unlicense OR MIT** `memchr`
- **Zlib** `foldhash`
- **Zlib OR Apache-2.0 OR MIT** `tinyvec`

</details>

## Unknowns left

- Verify representative result-dependent branches using synthetic MCP payloads shaped like real tool responses, including image and figure extraction.
- Verify transport cancellation and resource cleanup under concurrency in the real service, including slow built-ins, worker behaviour and abandoned external tool requests.
- Pin explicit compatibility expectations for large source, locale-sensitive output and unusual argument types at the wire boundary. The release’s same-revision conformance evidence and this replay cover ordinary calls.
