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
