// Run against captured Rust replies. No test points at a Patterm service.
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { setTimeout as sleep } from "node:timers/promises";
import { chromium } from "playwright-core";
import { until } from "./driver.mjs";
import { launch } from "./browser.mjs";

const log = await readFile(process.env.WIRE_LOG ?? "wire.log", "utf8");
const windows = new Map(
  log
    .split("\n")
    .filter((line) => line.startsWith("WIRE "))
    .map((line) => {
      const sample = JSON.parse(line.slice(5));
      return [sample.process, sample];
    }),
);
assert.equal(windows.size, 2, "Generate WIRE_LOG with the Rust browser_windows test first");
const thread = ["proc_main", "proc_waiting"];
const titles = ["Rune Frontend Rewrite", "Auth Token Migration"];
// Synthetic shaping for the replay. These are not measurements of a live relay.
const profiles = [
  [5, 100000],
  [40, 10000],
  [100, 2000],
  [250, 256],
  [500, 256],
];

function percentile(values, q) {
  const sorted = [...values].sort((a, b) => a - b);
  return sorted[Math.max(0, Math.ceil(q * sorted.length) - 1)];
}

function summarise(values) {
  const present = values.filter((value) => value != null);
  if (!present.length) return { count: 0, p50: null, p95: null, max: null };
  return {
    count: present.length,
    p50: percentile(present, 0.5),
    p95: percentile(present, 0.95),
    max: Math.max(...present),
  };
}

function byteSummary(entries, key) {
  const total = entries.reduce((sum, entry) => sum + entry[key], 0);
  return { total, mean: entries.length ? Math.round(total / entries.length) : null };
}

async function measure(browser, client, [rtt, kbps]) {
  const replies = [];
  const fallback = [];
  const fallbackReads = [];
  function setup(b) {
    const api = b.api;
    b.api = (call) => {
      const match = call.path.match(/^\/api\/agents\/(proc_main|proc_waiting)\/conversation$/);
      if (!match) return api(call);
      fallback.push(match[1]);
      const json = structuredClone(windows.get(match[1]).full);
      json.snapshot.messages.at(-1).text = "Recovered " + match[1];
      fallbackReads.push({
        request: call.body == null ? 0 : Buffer.byteLength(JSON.stringify(call.body)),
        reply: Buffer.byteLength(JSON.stringify(json)),
      });
      return { status: 200, json };
    };
    b.intercept = async (m, ws) => {
      if (
        m.channel !== "patterm:agent:subscribe" ||
        !m.args.subscribed ||
        typeof m.args.sync !== "string"
      )
        return;
      const id = m.args.process_id;
      const sample = windows.get(id);
      const n = replies.filter((r) => r.id === id).length;
      const phase = ["cold", "same", id === thread[1] ? "suffix" : "delta", "invalid"][n];
      if (!m.args.text_deltas) b.errors.push("Missing text delta opt-in");
      const result = structuredClone(sample[phase] ?? sample.delta);
      if (phase === "invalid") result.sync.base = "expired";
      const packet = JSON.stringify({ id: m.id, ok: true, result });
      const bytes = Buffer.byteLength(packet);
      const record = {
        id,
        phase,
        bytes,
        request: Buffer.byteLength(JSON.stringify(m)),
        token: m.args.sync,
        wake: m.args.snapshot,
        sent: false,
      };
      replies.push(record);
      if (phase === "same")
        ws.send(
          JSON.stringify({
            event: "conversation-events",
            payload: {
              processId: id,
              epoch: "e",
              resync: false,
              events: [
                {
                  revision: 8,
                  kind: "append",
                  id: "race",
                  delta: "Buffered " + id,
                  messageKind: "text",
                },
              ],
            },
          }),
        );
      await sleep(rtt + (bytes * 8) / kbps);
      ws.send(packet);
      record.sent = true;
      return true;
    };
  }
  const profile = process.env.RUNE_PROFILE === "1" && client === "rune";
  const { page, backend, close } = await launch(client, { setup, realtimeBrowser: browser });
  try {
    const times = [];
    for (let i = 0; i < 7; i++) {
      const index = i % 2;
      const id = thread[index];
      const marker =
        i === 6
          ? "Recovered " + id
          : i < 2
            ? "Loaded " + id
            : i < 4
              ? "Buffered " + id
              : i === 5
                ? "Unicode ✓  streamed fragment"
                : "New " + id + " 202";
      const row =
        client === "vue"
          ? page.getByRole("button", { name: new RegExp(titles[index]) })
          : page.getByText(titles[index], { exact: true });
      const box = i ? await row.first().boundingBox() : null;
      if (i) assert(box);
      if (profile && box) await page.evaluate((marker) => {
        const start = performance.now();
        const timings = (window.switchTimings = { start, frames: [] });
        const mark = (key) => { timings[key] = Math.round(performance.now() - start); };
        for (const event of ["pointerdown", "pointerup", "click"]) {
          window.addEventListener(event, () => mark(event), { capture: true, once: true });
        }
        const observer = new MutationObserver(() => {
          if (!document.body.textContent.includes(marker)) return;
          observer.disconnect();
          mark("accessible");
          requestAnimationFrame(() => mark("nextFrame"));
        });
        observer.observe(document.body, { childList: true, characterData: true, subtree: true });
      }, "Loaded " + id);
      const start = performance.now();
      if (box) await page.mouse.click(box.x + box.width / 2, box.y + box.height / 2);
      const waitForText = (text) =>
        page.evaluate(async (marker) => {
          const start = performance.now();
          while (!document.body.textContent.includes(marker)) {
            if (performance.now() - start > 5000) throw Error("missing " + marker);
            await new Promise((resolve) => requestAnimationFrame(resolve));
          }
        }, text);
      await waitForText("Loaded " + id);
      const firstMs = Math.round(performance.now() - start);
      await waitForText(marker);
      const freshMs = Math.round(performance.now() - start);
      await until(() => replies[i]?.sent, "server reply " + i);
      const record = replies[i];
      const sample = windows.get(id);
      assert.equal(record.id, id);
      assert.equal(record.wake, client === "vue", "restoring Rune must not wake a sleeping agent");
      assert.equal(
        record.token,
        i < 2 ? "" : i < 6 ? sample.cold.sync.token : sample.delta.sync.token,
      );
      if (i === 6) await until(() => fallback.length > 0, "invalid receipt falls back to HTTP");
      await page.waitForTimeout(100);
      if (record.phase === "same")
        await until(
          () => page.evaluate((text) => document.body.textContent.includes(text), "Buffered " + id),
          "event during pending subscription",
        );
      if (i >= 4)
        assert(
          await page.evaluate((text) => document.body.textContent.includes(text), "Loaded " + id),
          "delta preserves the old row",
        );
      if (i > 0)
        times.push({
          ...(profile ? { browserMs: await page.evaluate(() => window.switchTimings) } : {}),
          phase: record.phase,
          firstMs,
          // A cold first visit has no preview. Later phases can show one.
          cached: record.phase !== "cold",
          freshMs,
          replyBytes: record.bytes,
          requestBytes: record.request,
        });
    }
    assert.deepEqual(fallback, ["proc_main"], "one HTTP fallback and no routine transcript GETs");
    const context = backend.requests.filter(
      (r) =>
        r.path.endsWith("/context/session_context") &&
        ["sess_main", "sess_waiting"].includes(r.body?.session_id),
    );
    assert.equal(context.length, 2, "one context read per thread");
    const subscribes = backend.messages.filter(
      (m) =>
        m.channel === "patterm:agent:subscribe" &&
        m.args.subscribed &&
        thread.includes(m.args.process_id),
    );
    assert.equal(subscribes.length, 7, "one subscription per visit");
    assert.deepEqual(backend.errors, []);
    // Compare cached and fresh on the same return visits; a cold visit has no preview.
    const returns = times.filter((sample) => sample.cached);
    const cold = times.filter((sample) => !sample.cached);
    const byPhase = {};
    for (const sample of times) {
      const bucket = (byPhase[sample.phase] ??= { visits: 0, request: 0, reply: 0 });
      bucket.visits++;
      bucket.request += sample.requestBytes;
      bucket.reply += sample.replyBytes;
    }
    console.log(
      JSON.stringify({
        client,
        rtt,
        kbps,
        visits: times.length,
        cached: summarise(returns.map((sample) => sample.firstMs)),
        fresh: summarise(returns.map((sample) => sample.freshMs)),
        cold: summarise(cold.map((sample) => sample.freshMs)),
        bytes: {
          request: byteSummary(times, "requestBytes"),
          reply: byteSummary(times, "replyBytes"),
          fallback: {
            request: byteSummary(fallbackReads, "request"),
            reply: byteSummary(fallbackReads, "reply"),
          },
          byPhase,
        },
        fallbacks: fallbackReads.length,
        context: context.length,
        times,
      }),
    );
  } finally {
    await close();
  }
}

const browser = await chromium.launch({ args: ["--enable-unsafe-swiftshader"] });
try {
  const profiling = process.env.RUNE_PROFILE === "1";
  for (const profile of profiling ? [profiles.at(-1)] : profiles)
    for (const client of profiling ? ["rune"] : ["vue", "rune"]) await measure(browser, client, profile);
} finally {
  await browser.close();
}
