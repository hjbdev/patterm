# M0.2 Embeddings

**Verdict** PASS. A Rust executable using llama.cpp v0.7.0 can reuse the existing EmbeddingGemma 2 index and model key.

## Question

Can candle or llama-cpp-2 reproduce the stored EmbeddingGemma vectors? If reproduction fails, M0 calls for a background re-embed of roughly 506,000 passages under a new model key.

## What was built

`compare.mjs` calls the repository’s actual `LlamaEmbedder.ts`, `EmbeddingModel.ts` and `HistoryPassages.ts` with the installed Node binding. It feeds reconstructed passage text and the same 20 queries to the Rust binary, which applies the prompts and runs tokenisation, context evaluation and vector preparation independently. `llama_bridge.c` uses the shipped llama.cpp C ABI and exact headers. Rust owns the inference loop and Float32 output. Text, vectors and the database remain in memory or in place.

On this Linux x64 host, from `spikes/m0-2-embeddings`, check for at least 8 GB free before building.

~~~bash
df -h /
export PATTERM_NODE_ROOT=/home/harry/Dev/patterm-desktop
NLC="$PATTERM_NODE_ROOT/node_modules/node-llama-cpp"
export LLAMA_LIB_DIR="$PATTERM_NODE_ROOT/node_modules/.pnpm/@node-llama-cpp+linux-x64@3.22.2/node_modules/@node-llama-cpp/linux-x64/bins/linux-x64"
mkdir -p .headers
git clone --quiet --no-checkout "$NLC/llama/gitRelease.bundle" .llama-source
git -C .llama-source archive 1729d2ec2c4846df7754f4ce8f90f75f8a30ca3b include/llama.h ggml/include | tar -x -C .headers
rm -r .llama-source
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0
# Set only if the sandbox makes the normal MBX cache read-only.
export MBX_CACHE_DIR="$PWD/.mbx-cache"
mbx build --offline --release
taskset -c 0,2,4,6 node compare.mjs
rm -rf target .headers .mbx-cache
~~~

The CPU list selects four distinct physical cores on this host. Adapt it to the test machine. The script prints aggregate results and the Rust child PID. It starts no servers and uses no ports.

## Evidence

### Existing index contract

| Item | Observed behaviour |
|---|---|
| Model | `~/.local/share/patterm-server/models/embeddinggemma-2/embeddinggemma-2-Q8_0.gguf`. GGUF v3 with architecture `gemma-embedding2` and file type Q8_0. llama.cpp reported 218 Q8_0, 194 float32 and one bfloat16 tensor. Measured 309,855,456 bytes and SHA-256 `2188ac1deca4b77dffefd603c2776a9d76d9d74ec01841392982ebb840b09135`. |
| Provenance | `EmbeddingModel.ts` pins the `ggml-org/embeddinggemma-2-GGUF` revision `bfcd298762cc34d0357ece5ebdd31791a3a374d8` and source `google/embeddinggemma-2@914f7f89142e33e77833254d9c9b90c3cef7303b`. The text GGUF is sufficient. The separate vision and audio encoder file is unused. |
| Runtime | `node-llama-cpp@3.22.2`, CPU prebuilt `@node-llama-cpp/linux-x64@3.22.2`, llama.cpp v0.7.0 from bundle HEAD `1729d2ec2c4846df7754f4ce8f90f75f8a30ca3b`. GGML selected `libggml-cpu-alderlake.so`. The workspace prebuilt and deployed copies of the addon, llama and used GGML libraries compared byte for byte. `gpuLayers: 0`, mmap, Flash Attention Auto, sliding window of 1,024 and full sliding-window cache disabled. |
| Passage text | The indexer selects `message` and `summary` rows with `user`, `assistant` or `system` role. It first uses SQLite `substr(text, 1, 4000)`. `messagePassages` collapses JS `\s+` to one space, trims, and emits up to two chunks of at least 12 UTF-16 code units. If more than 1,200 code units remain, the chunk ends at the first sentence boundary between 1,000 and 1,200, otherwise the last space there, otherwise the 1,200-unit cut. A final remainder of at most 1,200 code units is used whole. It trims each chunk and hashes its UTF-8 bytes with SHA-256 before prompting. |
| Prompts | Passage `'title: none \| text: '`. Query `'task: search result \| query: '`. Append the text directly, including the space after the last colon in each prefix. |
| Tokenisation and length | Byte-pair encoding, with special-token parsing off. Tokenise without automatic special tokens and take the first 1,020 passage or 508 query tokens. Then add BOS ID 2 and EOS ID 1 where absent. Usable request contexts are 1,024 and 512 tokens, with physical batch and microbatch capacities of 1,025 and 513 (the Node sliding-window adjustment). GGUF reports a training context of 262,144. |
| Pooling and dimensions | GGUF selects mean pooling (enum 1). The encoder width is 512 and the projected sequence vector has 768 unnormalised float32 components. Read that output, take the first 512 components (Matryoshka truncation), compute the L2 norm over those 512 using Float64 accumulation, then divide and round each component to float32. Reject non-finite or zero-norm vectors. |
| SQLite format | `history_embedding_passages` carries a reference keyed by `(model_key, content_hash)`. `history_embedding_vectors` stores a 2,048-byte BLOB of 512 consecutive native-endian IEEE-754 float32 values, little-endian on this host, with no header, scale, padding or vector quantisation. Q8_0 applies to the model weights. |
| Search format | `EmbeddingWorker` builds an in-memory Int8 matrix from the float32 BLOB. For each passage it rounds `x * (127 / maxAbs)` with JS `Math.round`, clamps to ±127 and stores a float32 scale of `maxAbs / 127`. It scores the normalised query with a Float64 dot sum and multiplies by that scale. The standard floor is 0.65. The in-process `HybridHistorySearchService` fallback scans the raw float32 matrix. |
| Model key | Measured `bee42637390f8f4c` in the DB and computed by the current code. It is the first 16 hex digits of SHA-256 over `JSON.stringify([modelSHA256, queryPrompt, documentPrompt, 512, 1, 'mean-pool-l2'])`. The 1 is the chunker version. |

The probe follows the Node addon’s call to `llama_decode`. llama.cpp logs that it dispatches to `encode()` for this encoder-only model.

### Sample and comparisons

The script opened the live database with `mode=ro` and used seeded reservoir sampling over occupied row IDs, reading at most 2,048 IDs per statement up to the initial maximum. It fetched joined message and vector rows 32 IDs at a time and closed the DB before inference. The longest statement in the measured run was 8.7 ms. The paged view found 694,470 passage references, all on the same key. Concurrent live writes can change that count between runs.

All 520 sampled passages matched their stored content hash, with zero missing rows and zero malformed vectors. The sample contained 485 distinct hashes, 398 first chunks and 122 second chunks. It included 335 Codex, 122 OpenCode, 48 Claude and 15 agy passages, from 288 assistant and 232 user messages. The seeded sample contained no system or summary rows.

| Comparison | n | Min cosine | p1 | p50 | Bit-for-bit equal | Max abs. component delta |
|---|---:|---:|---:|---:|---:|---:|
| Rust passages vs stored | 520 | 1 | 1 | 1 | 520/520 | 0 |
| TypeScript passages vs stored | 520 | 1 | 1 | 1 | 520/520 | 0 |
| Rust passages vs TypeScript | 520 | 1 | 1 | 1 | 520/520 | 0 |
| Rust queries vs TypeScript | 20 | 1 | 1 | 1 | 20/20 | 0 |

All 20 queries returned the same ten sampled passage IDs in the same order against both the stored Float32 matrix and the worker-style Int8 matrix. The 0.65 worker threshold left those results unchanged. Replacing the stored corpus vectors with freshly embedded Rust vectors also preserved all ranks. This tests passage retrieval in the sample.

All sampled passages had matching token counts. The evaluated lengths ranged from 10 to 794 tokens (median 87, p95 426.1), so two separate synthetic inputs exercised actual truncation. The passage went from 1,207 raw tokens to 1,022 evaluated tokens and the query went from 1,058 to 510, including BOS and EOS. Both vectors were bit-identical across runtimes.

### CPU throughput

Measured on the shared Intel Core i5-12500, Node 26.8.1 and rustc 1.100.1, with four inference threads and the same four physical cores per runtime. Each executed the same ten sequential batches of 52 passages after warm-up. TypeScript ran first and closed its contexts before Rust started. Batch wall time includes tokenisation, inference and normalisation. The Rust timings include local pipes and a small native diagnostic log.

| Runtime | Total batch wall time (s) | Aggregate passages/s | Median batch passages/s | p95 batch time (s) | Process-cold model and contexts (s) | First passage after load (ms) |
|---|---:|---:|---:|---:|---:|---:|
| TypeScript | 182.59 | 2.85 | 3.01 | 22.41 | 3.16 | 27.7 |
| Rust | 251.75 | 2.07 | 3.36 | 60.07 | 0.68 | 143.5 |

Process startup ran with a warm filesystem cache. Rust had the higher median batch rate and the lower aggregate rate in this shared-host run. Its slowest batches took 69.38 s and 48.68 s. The sequential run cannot attribute those differences to either runtime.

Re-embedding is unnecessary with the tested engine. **Inferred contingency cost** at the aggregate rates, assuming one inference per passage and continuous processing, is 68.0 hours in Rust or 49.4 hours in TypeScript for 506,000 passages. Using the 694,470 live reference count gives 93.4 and 67.7 hours respectively. Deduplication reduces inference work. Low worker priority, import pauses and writes can increase elapsed wall time.

## Surprises and gaps

- `llama-cpp-2` and `llama-cpp-sys-2` 0.1.161 declare MIT OR Apache-2.0. Their packaged llama.cpp source identifies itself as v0.6.0-dev and registers `gemma-embedding` only. The loader rejects an unknown architecture and the file declares `gemma-embedding2`. This is a source-based compatibility finding. The spike skipped compiling that package. The v0.7.0 C ABI is the tested Rust route. [Published Rust binding](https://docs.rs/crate/llama-cpp-2/0.1.161) · [Published sys crate](https://crates.io/crates/llama-cpp-sys-2/0.1.161)
- The plan’s 506,000 is an earlier passage estimate. This run saw 694,470 references. References can share a content hash and production embeds each uncached hash once. The sample measures references and their vectors. The current whole-database unique count remains open.
- Search compatibility here is vector and passage-rank compatibility on one host. Full project filtering, conversation grouping, FTS/BM25 fusion and the query timeout are outside this run. The performance timings exclude indexing transactions, search matrix creation and background scheduling.

## Recommended plan changes

- **M0.2** Record PASS for the exact llama.cpp v0.7.0 CPU engine. Name the source-confirmed architecture support gap in the inspected release of `llama-cpp-2` and retain the v0.7.0 C ABI as a verified option.
- **M6** Reuse the installed model, `bee42637390f8f4c` and the existing passage/vector tables. Implement the existing JS chunk and prompt semantics, BPE boundary tokens and caps, 768 → 512 preparation, float32 BLOB layout and Int8 search matrix. Pin a passing llama.cpp revision and run sampled stored/query parity with the actual shipping Rust build.
- **M8** At pre-flight, run the comparison on each cutover host and verify ranking and query latency with the production worker. Keep the new-key background re-embed as a contingency for a build that fails parity. Stage it so active vectors remain available until the replacement is ready. The current indexer’s reconciliation deletes other model keys.

## Licences

The spike adds no Rust dependency crates. llama.cpp and GGML are MIT. Node’s `node-llama-cpp` is MIT. The pinned EmbeddingGemma 2 model is Apache-2.0 per the existing manifest.

## Unknowns left

- Verify the production Rust port of chunk reconstruction against stored SHA-256 hashes, particularly JS Unicode whitespace, UTF-16 slice limits and code points split across boundaries. The probe calls the reference TypeScript chunker so it can isolate inference parity.
- Verify the eventually packaged engine and CPU backend on pc-cachy and any other supported platform. Re-run the same comparison before changing the pinned runtime.
- Exercise full history search with production project filtering, Int8 matrix lifetime, rank fusion and the existing four-second query timeout. Repeat throughput with the production worker and representative background load if a re-embed becomes necessary.

