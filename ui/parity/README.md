# Vue and Rune browser parity

Run the two real frontends in fresh Chromium contexts with the same synthetic workbench. The test runner never opens the preview. It answers page requests in memory, blocks service workers, intercepts WebSockets without opening an upstream connection and fails on unexpected API requests, socket commands and page errors. There is no model, agent CLI, PTY or application database in the test path.

## Run locally

Use Node 24, pnpm 11 and the Rune build prerequisites. In a disposable checkout with the root dependencies installed, build Vue and Rune first. The web build replaces the checkout's preview assets. To use existing bundles instead, set `VUE_DIR` and `RUNE_DIR` to the absolute paths of their respective static directories and skip the builds.

```sh
pnpm run build:renderer
bash ui/scripts/build-web.sh
cd ui/parity
pnpm --ignore-workspace install --frozen-lockfile --ignore-scripts
node node_modules/playwright-core/cli.js install chromium --only-shell
ARTIFACTS=artifacts node run.mjs
node explore.mjs
```

Dependency and Chromium installation require network access. The test cases run offline. The nested package keeps the browser tooling out of the shipped application. Linux is the verified platform.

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

The sidebar View options menu has one intentional difference. Vue consumes the first outside press because its dropdown is modal. Rune dismisses it and activates the underlying control immediately. The test asserts each behaviour separately. Both notification trays must allow a single press through to Add.

The delivery case drops the socket after receiving a synthetic send. It requires a lookup using the original message ID, an uncertain delivery indicator and no duplicate send through reconnect. The terminal case verifies that opening a command preserves the current conversation and that the subscribed grid shrinks and recovers on a width change. It caught Rune opening a full page even though its resize messages looked correct.

These checks cover the browser clients against simulated responses. They cannot establish real PTY rendering, provider delivery, native window behaviour, every overlay or every timing of a disconnect. The width check loads saved settings from the fixture and does not test saving them.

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

The runner uses a real clock and delays subscription replies by the configured round trip plus the transfer time for the JSON reply. It tests 5 ms at 100 Mbit/s, 40 ms at 10 Mbit/s, 100 ms at 2 Mbit/s and 250 ms at 256 kbit/s. Other traffic, including the deliberate HTTP recovery, runs locally without shaping. The byte counts exclude framing and TLS. Timing starts at the click and ends when the marker appears in the DOM or Rune accessibility mirror. Initial page load is excluded. On unchanged returns a live event arrives before the acknowledgement, so the fresh marker checks that the buffered update survives.

Each client makes seven visits to two threads, with seven subscriptions and two session context reads. A deliberately invalid base must cause exactly one HTTP read and display the recovery marker. The normal parity suite also exercises legacy replies and disconnection during delivery.

In a local run the two repetitive 200-row fixtures were 78,475 and 79,078 bytes as raw JSON. The first 40-row compressed subscription reply for the second thread was 1,059 bytes. Unchanged replies took 231–232 bytes and three new messages took 791–803 bytes, reusing 37 rows. At 250 ms the changed threads showed cached text in 21–22 ms in Vue and 33–35 ms in Rune. New text appeared in 295–296 ms and 327–329 ms respectively. These are two observations per client on synthetic data. Production compression ratios, server read time and latency can differ substantially.

The server still assembles the current snapshot before comparing digests. Edited rows are sent in full. Nested conversations and pending questions, permissions or forms keep their full window. Rune loads the original window over HTTP on demand, while Vue follows the history cursor. Older servers and paired hosts retain their existing read paths.
