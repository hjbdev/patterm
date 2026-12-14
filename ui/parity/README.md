# Vue and Rune browser parity

Run the two real frontends in fresh Chromium contexts with the same synthetic workbench. The test runner never opens the preview. It answers page requests in memory, blocks service workers, intercepts WebSockets without opening an upstream connection and fails on unexpected API requests, socket commands and page errors. There is no model, agent CLI, PTY or application database in the test path.

See [the workflow audit](FEATURES.md) and [Vue source index](SOURCES.md). Regenerate the index from the repository root with `node ui/parity/inventory.mjs > ui/parity/SOURCES.md`.

## Run locally

Use Node 24, pnpm 11 and the Rune build prerequisites. In a disposable checkout with the root dependencies installed, build Vue and Rune first. The commands below direct Rune output away from the running preview. To use existing bundles instead, set `VUE_DIR` and `RUNE_DIR` to the absolute paths of their respective static directories and skip the builds.

```sh
pnpm run build:renderer
export RUNE_DIR="$(mktemp -d)"
RUNE_WEB_OUT="$RUNE_DIR" RUNE_SKIP_SIZES=1 bash ui/scripts/build-web.sh
cd ui/parity
pnpm --ignore-workspace install --frozen-lockfile --ignore-scripts
node node_modules/playwright-core/cli.js install chromium --only-shell
ARTIFACTS=artifacts node run.mjs
node explore.mjs
```

Dependency and Chromium installation require network access. The test cases run offline. Each browser context denies capture through a fake media device and replaces the WebRTC constructor before app scripts run. The voice case exercises denial and retry without a microphone or a peer. The nested package keeps the browser tooling out of the shipped application. Linux is the verified platform.

Pass case names to restrict a run, for example `node run.mjs tray tasks`. With `ARTIFACTS` set, failures save a PNG and JSON with the accessibility tree and simulated traffic. The task case also saves its successful crops. The runner exits non-zero on either client's assertion failure or a disagreement between their results.

## What Tear controls

The runner uses Tear's shared Chromium launcher, static file server and property generator. It uses Playwright to route simulated traffic and send pointer events at the actual coordinates of accessible controls. This exercises hit testing on Rune's canvas. The browser uses real time. Replay reproduces the action sequence, not exact network or frame timings. This suite does not use Tear's full virtual scheduler.

`node explore.mjs` generates short sequences over the bell, Add, Escape and an empty area of the desktop. It checks each frontend against the expected open surface after every step. Change the budget with `PBT_MAX_RUNS=10 PBT_SEED=157 node explore.mjs`. Tear tries up to five shrinking trials on a failure. Replay the printed token with `PBT_REPLAY=... node explore.mjs`.

## Regression evidence

On the saved pre-fix Rune bundle (SHA-256 `23b5d99661e998dfb0ac6062cc7c297f74c3fa4157fec7bd4b34a1bedafa6fe5`), the notification tray remained open after clicking Add. Seed 157 also reduced a failure to opening the bell then pressing empty space. The following replay passed on the fixed bundle.

```sh
PBT_REPLAY=tpbt1_VFBCVAEAM2V-u0U41XIFAAEAAAQAAAEAAwQAAAIABgAABQEABQIAAgMBAQICAgMDAQg_ZTE node explore.mjs
```

The task shelf contains five synthetic 45-line commands. The test measures the number of horizontal scanlines containing text in each 28-pixel row, excluding icons. The old Rune build filled 28 of 28 scanlines in all five rows. Vue and Rune at `120f0da5` each measured 12 in all five. The check rejects both blank rows and overlapping text. It assumes the fixture's default font size and dark palette.

Entering the conversation through Vue's landing page raised an uncaught error in a queued editor focus callback in three of three runs. Clearing the editor reference on unmount reduced that to zero of three. Direct thread URLs did not expose this error, so the suite retains a separate arrival case.


## Coverage and limits

The default run pairs eleven scenarios. Alongside the tray, task shelf and arrival checks, it covers sidebar menu dismissal, project and thread selection across reloads, grouped tool calls, multiline editing and attachments, mobile Back, restored conversation width, a lost send acknowledgement and the terminal drawer.

Navigation holds back the subscription reply on click and on reload. It checks the previous text is visible first and the new reply replaces it. Hovering over the inactive thread must request a conversation without subscribing. Rune waits 100 ms, skips paired hosts and ended sessions, and limits read-ahead to one pending HTTP read at a time. Automatic skips touch, cellular, slow and data-saving connections when detected. The web clients each keep up to four text previews in session storage for ten minutes. Settings → Conversations → Prefetch conversations → Never clears both clients’ stored previews for the same origin and tab.

The overlay case opens the command palette with Ctrl+K, filters it and presses Escape. It expands and folds subagents, cancels closing an agent by keyboard and button, and dismisses Project actions. The project switcher and the Worktrees, Todos, Scratchpads, Subagents and Add popovers must close on Escape and let a single click open notifications. Mobile Back goes from conversation to library to projects, then reopens the library.

The sidebar View options menu has one intentional difference. Vue consumes the first outside press because its dropdown is modal. Rune dismisses it and activates the underlying control immediately. The test asserts each behaviour separately. Both notification trays must allow a single press through to Add.

The delivery case drops the socket after receiving a synthetic send. It requires a lookup using the original message ID, an uncertain delivery indicator and no duplicate send through reconnect. The terminal case verifies that opening a command preserves the current conversation and that the subscribed grid shrinks and recovers on a width change. It caught Rune opening a full page even though its resize messages looked correct.

These checks cover the browser clients against simulated responses. They cannot establish real PTY rendering, provider delivery, native window behaviour, every overlay or every timing of a disconnect. The width check restores fixture settings. The prefetch check changes the local preference and verifies preview removal. The project action menus still offer different commands. Vue provides rename, logo, snooze and removal actions while Rune offers conversation, terminal and context shortcuts. The test only checks opening and dismissal of that menu. Native Rune tests cover more dialogs, selectors and keyboard navigation. There is no exhaustive browser coverage of every setting, shortcut or nested modal.

## Thread switching

After the setup above, run `node switch.mjs` inside `ui/parity` with no other builds or benchmarks running. The same fixture and network interception run in stock headless Chromium with its normal frame clock. The script alternates between two agents. Each configuration gets one first visit to a new thread and 20 return visits. Set `SAMPLES` to change the number of returns.

The configurations are 10 idle rows, 200 rows marked working and those same 200 rows with a 150 ms delay on the snapshot response. The subscription acknowledgement in Rune stays immediate. Each JSON line gives the first visit under `cold` and the median, p95 and maximum in milliseconds under `warm`, in that order. Each metric is ranked independently.

- `first` measures pointer down to a frame containing the destination thread's last message, including a cached preview.
- `fresh` requires the unique version of the new response. `nextFrame` allows one more browser frame.
- `request` measures from dispatching the click to the intercepted snapshot request. `fixture` measures preparing its reply, including the injected wait. These use the runner clock.

The browser samples the DOM, including Rune's accessibility mirror. This is a proxy for display latency. It does not measure physical presentation. Software rendering, machine load and font setup affect the results. A working snapshot is synthetic and does not simulate a continuous stream of events.

### Isolating the Rust path

From the repository root, run the existing scripted Codex driver against its fake app-server on a private Unix socket.

```sh
mbx test --locked -p patterm-harness --test codex_driver snapshot_reads
PATTERM_BENCH_SWITCH=1 mbx test --locked -p patterm-harness --test codex_driver snapshot_reads
```

The standard check asserts that text-only windows skip terminal discovery and a shell window still discovers a stoppable command. Benchmark mode adds 40 ms per terminal list request. It measures refresh, projection and JSON encoding in the test profile with one driver, reporting the first sample in each window and 20 warm samples. The refresh and projection breakdown is for the median total sample. This excludes the application server, its database and network transit.

For a separate diagnostic server build, `RUST_LOG=info,patterm::thread_load=debug` enables per-process timings in microseconds. The wake attempt, host or sleeping snapshot, archive fallback, limits and approvals, and queue and capabilities are logged separately. The assembly total excludes wake, response encoding and transport. Concurrent loads of the same process can interleave. No prompt or transcript text is included in these timing events.

### Reference run on Linux, 12 December 2026

Compared the Rune client at `ce9a4af7` with the preview change on the same machine, 20 returns per scenario. The following numbers are median / p95 / maximum in milliseconds. Use them for context, as concurrent build activity can substantially distort these measurements.

| Scenario | First text before | First text after | Fresh before | Fresh after |
| --- | --- | --- | --- | --- |
| 10 idle rows | 58 / 59 / 70 | 26 / 27 / 27 | 58 / 59 / 70 | 59 / 60 / 61 |
| 200 working rows | 60 / 79 / 95 | 26 / 38 / 39 | 60 / 79 / 95 | 71 / 94 / 99 |
| 200 working rows, 150 ms delay | 209 / 228 / 234 | 25 / 39 / 40 | 209 / 228 / 234 | 209 / 223 / 223 |

The preview trades some rendering work for earlier text. With no artificial delay the 200-row median for fresh content rose by 11 ms. A first visit has no preview. In the delayed case the single first visit took 220 ms before and 241 ms after. Vue already had a cache and showed first text at a median of 20 ms on delayed returns in the second run.

On the synthetic Rust path, 200 text rows went from 43.03 ms to 2.28 ms median with the 40 ms delay enabled. A shell window still cost about 43 ms. This isolates an unnecessary lookup. It cannot establish the real lookup latency or account for all intermittent delays on the live service.

## Thread subscription network checks

Build both clients and install the browser as above. From the repository root, capture the Rust encoder's synthetic replies and replay them in Chromium.

```sh
export WIRE_LOG="$(mktemp)"
PATTERM_NETWORK_SAMPLES=1 mbx test --locked -p patterm-server --lib agents::sync -- --nocapture > "$WIRE_LOG"
cd ui/parity
node network.mjs
```

The runner uses a real clock and delays subscription replies by the configured round trip plus the transfer time for the JSON reply. It tests 5 ms at 100 Mbit/s, 40 ms at 10 Mbit/s, 100 ms at 2 Mbit/s and 250 and 500 ms at 256 kbit/s. Other traffic, including the deliberate HTTP recovery, runs locally without shaping. The byte counts exclude framing and TLS. Timing starts at the click and ends when the marker appears in the DOM or Rune accessibility mirror. Initial page load is excluded. On unchanged returns a live event arrives before the acknowledgement, so the fresh marker checks that the buffered update survives.

Each client makes seven visits to two threads, with seven subscriptions and two session context reads. A deliberately invalid base must cause exactly one HTTP read and display the recovery marker. The normal parity suite also exercises legacy replies and disconnection during delivery.

One changed thread appends three rows. The other also extends a message containing Unicode text. The test requires both clients to opt in and render the original text joined to its suffix. At 250 ms in one synthetic run, Rune showed cached text in 34 and 40 ms, then fresh text in 329 and 319 ms. Vue showed cached text in 20 and 23 ms, then fresh text in 292 and 298 ms. The two replies were 791 and 907 bytes. These observations include simulated network delay and exclude live server processing.

The server still assembles the current snapshot before comparing digests. A matching prefix permits transferring just the suffix and row metadata. Other edits require the full changed row. Nested conversations and pending questions, permissions or forms keep their full window. Both clients can follow a history cursor over HTTP when the reader reaches the top. Older servers and paired hosts retain their existing read paths.


### Rune sync checks

Run the network replay above with a freshly built Rune bundle. The five return visits in each profile are paired cached and fresh observations. The cold visit is separate. With five samples the nearest-rank p95 is the maximum. These are accessibility or DOM timings under synthetic delays, not physical phone measurements. One malformed receipt deliberately exercises the unshaped HTTP fallback. Look for one fallback, seven subscriptions and two session context reads per client per profile.

The native debug client accepts `PATTERM_DEBUG_NET_TIMINGS=1` for connection, workbench, thread subscribe and conversation HTTP elapsed times. HTTP byte counts are decoded body sizes. The log excludes addresses, ids, cookies and text. Release builds omit the emitter.

The relay unit cases cover qualified windows, unchanged receipt bases, text prefixes and size fallback. A peer can reject the optional window and continue with the normal read. The owning host limits the optional read to two seconds after subscribing. Fabricating a successful subscription on a transport timeout was rejected because the browser would have no evidence of control. The peer link still carries an uncompressed window before the viewing host qualifies it. No live paired link was exercised.

### Build 9 evidence

On 13 December 2026 the native workspace passed 309 tests and the Rust server passed 27 filtered relay and sync tests. The offline Chromium runner passed all 15 scenarios on both clients. The mobile case measures hit targets after the 240 ms page slide because the accessibility mirror can expose the destination before it is painted. The navigation case holds the acknowledgement until it sees the saved text, checks it cannot show the other thread and then requires fresh text.

This repeat ran with the compiler and parity suite stopped. Each row has five return visits. All figures are milliseconds from the click.

| Simulated RTT | Cached median | Cached p95 | Fresh median | Fresh p95 |
| ---: | ---: | ---: | ---: | ---: |
| 5 | 50 | 126 | 153 | 171 |
| 40 | 39 | 40 | 94 | 153 |
| 100 | 38 | 86 | 145 | 213 |
| 250 | 39 | 54 | 329 | 382 |
| 500 | 67 | 78 | 577 | 645 |

An unchanged subscription reply was 231 bytes. The two changed replies were 791 and 907 bytes. Each profile recovered once from an intentionally invalid base. A separate run during compilation measured cached medians of 128 and 134 ms at 250 and 500 ms RTT. Host load matters. The 50 ms cached p95 target was met only at 40 ms RTT. The 150 ms workspace and 75 ms paired-host targets still need device and paired-host measurements.

Review decisions kept the active-read priority, atomic patch validation, reconnect generation guards and optimistic rollback. The offline checks cover interrupted sends, stale acknowledgement handling, wrong process and malformed cached data. A successful subscription survives a slow optional window. Local bot pins persist only for this client session. Server-wide pin changes, HTTP replay and full offline synchronisation are outside this pass.

### Build 10 review and evidence

The 13 December 2026 follow-up covers the Rune client at `30fbca64` and the server at `f70f69bb`. The latter changes only the server. The signed ARM64 development APK has SHA-256 `470510950f73e6edd3968fb65f88168f26b2e5a7ada096c7bda82130b4c70c16`.

The isolated runs passed 313 native workspace tests, 30 filtered server tests and all 15 scenarios on both clients. Reproduce the Rust checks from the repository root with these commands.

```sh
mbx test --locked --offline --manifest-path ui/Cargo.toml
mbx test --locked --offline -p patterm-server --lib -- agents::sync relay:: socket::tests pairing::
mbx test --locked --offline -p patterm-server --test contract the_socket_keeps_its_lanes_gate_and_bounds
```

- **Kept ordered control updates.** Two in-memory socket registries exercised a delayed window, a later loss, an explicit browser takeover racing its own grant push, and a delayed delivery batch. The test checks the write gate and final browser event. Both hosts need the new code for revision ordering.
- **Kept per-process membership checks.** The WebSocket contract delays opening while Back and an independent read arrive. Deferred cleanup and reconnect tests pause the turn, change the viewer and check that stale work is skipped. Different processes can still load together. On the same paired process, membership changes wait for the preceding acknowledgement, including up to two seconds of optional window assembly plus network time.
- **Kept passive navigation.** The mobile fixture checks conversation membership separately from the assistant subscription. Resizing from 390 to 1100 pixels and back binds and releases the same thread. Native tests cover project selection, Back, returning via a linked todo, and avoiding a subscription loop on a settled tablet layout.
- **Kept cancellation and reconciliation.** A synthetic upload loses its session during file preparation. A loopback server receives a DELETE and withholds the response across disconnect. Neither operation retries. An accepted write can still commit remotely. Workbench state wins over older rename and wake acknowledgements. A name may briefly show the previous value while a refresh catches up.
- **Kept bounded recovery.** A quiet failed workspace read retries with backoff. A burst of 100 tray invalidations produces one trailing fetch. Continuous invalidations can postpone a complete tray page until a quiet interval. Applying a known stale page was rejected because it can undo newer read and raised events.
- **Kept activity-bound session replacement.** An isolated Android 15 emulator ran the Kotlin store with synthetic overlapping launches on the same origin. Old expiry, login and rotation attempts failed while the new cookie and encrypted row survived. Forget and reopen also rejected the abandoned launch. The probe ran on a temporary source copy. Physical ARM64 testing and live cross-host timing remain outside this check.

The five-profile synthetic replay passed on both clients with one forced fallback per profile. Rune timings below are in milliseconds from the click. This repeat ran after the builds and parity suite stopped. The shared machine still had a one-minute load average of 15.22 shortly afterwards.

| Simulated RTT | Cached median | Cached p95 | Fresh median | Fresh p95 |
| ---: | ---: | ---: | ---: | ---: |
| 5 | 40 | 55 | 95 | 190 |
| 40 | 119 | 127 | 180 | 308 |
| 100 | 105 | 128 | 188 | 296 |
| 250 | 88 | 122 | 326 | 447 |
| 500 | 138 | 154 | 579 | 667 |

Cached p95 missed 50 ms in every profile. At 500 ms RTT the cached median was 138 ms versus 67 ms in the previous run. With just five return visits per profile and different host loads, these measurements show no reliable speed improvement. A controlled comparison on the same device remains outstanding.

### Build 11 transcript switch profile

Set `RUNE_PROFILE=1` on the existing `WIRE_LOG=… node network.mjs` command for just the 500 ms, 256 kbit/s Rune replay. Each visit includes browser-relative input timestamps, animation callback start and duration pairs, the first mutation containing the expected accessible text and the following animation frame. The clock starts immediately before Playwright dispatches the click. The regular `firstMs` includes driver overhead and polls once per frame. Neither clock measures canvas presentation.

Three alternating runs per build on the same host used the same synthetic receipts and excluded the first cold visit (15 cached samples per build). Against a501265d the change removed the 160 ms reading-pane fade and disabled growth for cached rows. The mobile page still slides, and live rows still use their growth animation.

| 500 ms RTT | Baseline p50 / p95 | Rendering change p50 / p95 |
| --- | ---: | ---: |
| Accessibility mutation | 102 / 139 ms | 23 / 46 ms |
| Regular firstMs | 108 / 160 ms | 30 / 58 ms |

The full final replay passed all five profiles. Rune cached p50 / p95 by RTT was 94 / 197 ms at 5 ms, 30 / 31 at 40 ms, 30 / 72 at 100 ms, 32 / 40 at 250 ms and 31 / 32 at 500 ms. At 500 ms fresh data took 579 ms median. With five samples per profile p95 is the maximum. Concurrent Android builds produced 66 / 89 ms at 500 ms RTT on an earlier run. The emulator was active during part of the final replay. The 50 ms target remains sensitive to host load and the measurement method.

## Paired-host wire checks

This test runs two in-process Rust servers, paired over loopback TCP through an in-process shaper. A scripted harness host on the owning server provides a 120-row synthetic thread. There are no agents, providers, PTYs, system network changes or live services. Run it from the repository root:

```sh
mbx test --locked --offline -p patterm-server --lib relay::conversations::tests::paired
PATTERM_PAIRED_SAMPLES=10 mbx test --locked --offline -p patterm-server --lib relay::conversations::tests::paired -- --nocapture | grep PAIRED_WIRE
```

The shaper delays each direction by half the round trip, serialises through a bottleneck and keeps delivery in order. If a chunk contains a lost 1460-byte segment, it waits a retransmission timeout of 200 ms or two round trips, whichever is larger, and everything behind it waits too. It counts TCP payload bytes on the peer link, including WebSocket framing. The browser hop to the viewing host is local and unshaped. Browser bytes are the reply's JSON text.

A browser on the viewing host makes visits of these kinds:

- **cold** has no receipt, and the viewing host's peer base for the thread is cleared first, so neither host holds a base.
- **cold browser** has no receipt, but the viewing host still holds its peer base. This is a new tab or device on a warm viewing server.
- **unchanged** sends the last receipt.
- **append** comes after two new rows.
- **extend** comes after 160 bytes are added to the last assistant row.
- **live** is an appended row sent as an event while the thread is open.

Every subscription reply is rebuilt from the browser's cached base, including runs, text prefixes and gzip. Its SHA-256 must equal the receipt token, and its last row must match the owner's. Every profile also asserts that unchanged revisits move a median of under 1 KiB from owner to viewer, and that a cold read moves more than 4 KiB. The default run uses one 20 ms profile with 2% loss and two samples. Before 99f0b9e2 there was no cold browser kind, and the peer-byte assertions would fail.

It ends with a cut. The owner holds a prompt, and the shaper then closes every link connection and refuses new ones. The owner adds a row while the link is down, and the browser sends again. After the link is restored, the browser must receive a resync and read the missed row through its receipt. The fake host must have exactly one prompt, the held one. No conversation event revision may reach the browser twice, and the event missed during the cut must never arrive.

### Baseline at 40318023, 14 December 2026

This is the paired path before the peer protocol carries deltas. Ten samples per kind ran in a debug test build, with a load average of about 10 from other agents' builds. Times are milliseconds from sending the subscription to its reply, given as median / p95. With ten samples p95 is the maximum. Bytes are medians.

| Profile | Cold | Unchanged | Append | Extend | Live event |
| --- | ---: | ---: | ---: | ---: | ---: |
| 5 ms, 100 Mbit/s | 58 | 14 / 23 | 19 / 39 | 19 / 37 | 4.6 / 5.8 |
| 40 ms, 10 Mbit/s | 69 | 68 / 70 | 73 / 75 | 73 / 107 | 22 / 23 |
| 100 ms, 2 Mbit/s | 214 | 212 / 220 | 220 / 225 | 217 / 225 | 55 / 59 |
| 250 ms, 256 kbit/s | 1051 | 1075 / 1127 | 1074 / 1122 | 1083 / 1127 | 141 / 182 |
| 100 ms, 10 Mbit/s, 2% loss | 131 | 130 / 330 | 138 / 337 | 140 / 341 | 53 / 253 |

| Bytes per visit | Cold | Unchanged | Append | Extend | Live event |
| --- | ---: | ---: | ---: | ---: | ---: |
| Browser reply | 5,457–5,619 (gzip) | 222–223 | 2,036–2,193 | 1,225–1,230 | — |
| Owner to viewer | 25,169–26,203 | 25,165–26,700 | 25,043–26,738 | 25,203–26,899 | 433–439 |
| Viewer to owner | 155–906 | 155–156 | 155–156 | 155–156 | 0 |

The browser hop already benefits from receipts. The peer link does not. Every visit, unchanged or not, moves the whole uncompressed 40-row window of about 25 KB from owner to viewer. At 256 kbit/s that is about 0.8 s of serialisation, so an unchanged switch costs as much as a cold one. Under 2% loss the p95 adds one retransmission timeout. Live events cost about 430 bytes each and need one one-way trip. The owner's harness host served 207 snapshot reads for 207 subscriptions. 55 of those reads were unchanged.

At the cut, with a 40 ms round trip, the held send failed with "The link closed." after 41 ms. The viewer noticed the closure at the same moment. The offline send was refused locally with "Take control of this terminal first", because control is revoked with the link. The link returned 2.0 s after restoration, which is the second dial backoff step, and the resync followed 0.1 s later. The re-read was a 1,122-byte delta in 86 ms. The owner received only the held prompt, and nothing was replayed.

These numbers come from a single debug build on a loaded shared machine. They exclude TLS, Tailscale and physical networks. The shaper models delay, bandwidth and retransmission per chunk rather than TCP congestion control. Treat the ratios between rows as the result, not the absolute times.

### Peer window deltas at 99f0b9e2, 14 December 2026

Since 99f0b9e2 the owning host bundles the raw window against the receipt the viewing host holds. The viewing host rebuilds the window, checks it and keeps it as the next base. Browser receipts are unchanged. Same test, same machine, ten samples, with a load average of about 6 at the start. Each cell is baseline → deltas, median ms or median owner-to-viewer bytes on the peer link.

| Profile | Unchanged ms | Append ms | Extend ms | Cold ms |
| --- | ---: | ---: | ---: | ---: |
| 5 ms, 100 Mbit/s | 14 → 12 | 19 → 17 | 19 → 17 | 58 → 60 |
| 40 ms, 10 Mbit/s | 68 → 47 | 73 → 56 | 73 → 54 | 69 → 58 |
| 100 ms, 2 Mbit/s | 212 → 109 | 220 → 126 | 217 → 121 | 214 → 148 |
| 250 ms, 256 kbit/s | 1075 → 276 | 1074 → 338 | 1083 → 313 | 1051 → 448 |
| 100 ms, 10 Mbit/s, 2% loss | 130 → 107 | 138 → 119 | 140 → 118 | 131 → 118 |

| Owner to viewer bytes | Baseline | Deltas |
| --- | ---: | ---: |
| Cold, neither host holds a base | 25,169–26,203 | 5,722–6,998 (gzip) |
| Cold browser, warm viewing host | — | 396–402 |
| Unchanged | 25,165–26,700 | 399–402 |
| Two appended rows | 25,043–26,738 | 2,203–2,360 |
| Extended text | 25,203–26,899 | 1,391–1,397 |
| Live event | 433–439 | 433–439 |

Browser reply sizes did not change. The peer hop now costs about 170 bytes more than the browser reply for appended and extended rows. Unchanged visits and cold browsers on a warm viewing host cost about 400 bytes, mostly the receipt and control fields. Viewer-to-owner requests grew from 156 to 237 bytes to carry the base. Under 2% loss the p95 still includes one retransmission timeout (321 ms for append). The cut repeated the baseline: the held send failed after 41 ms with "The link closed.", relink took 2.0 s, the resync followed 0.08 s later, and the re-read was a 1,122-byte delta in 85 ms. The owner received exactly one prompt, and no event was replayed.

The truly cold read is about a quarter of the baseline's size because the whole window is now gzip-compressed on the peer hop. At 256 kbit/s it still takes 448 ms. A cold browser on a warm viewing server costs the same as an unchanged revisit. The same caveats apply as for the baseline.
