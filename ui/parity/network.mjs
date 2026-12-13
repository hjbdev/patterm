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
const profiles = [
  [5, 100000],
  [40, 10000],
  [100, 2000],
  [250, 256],
];

async function measure(browser, client, [rtt, kbps]) {
  const replies = [];
  const fallback = [];
  function setup(b) {
    const api = b.api;
    b.api = (call) => {
      const match = call.path.match(/^\/api\/agents\/(proc_main|proc_waiting)\/conversation$/);
      if (!match) return api(call);
      fallback.push(match[1]);
      const json = structuredClone(windows.get(match[1]).full);
      json.snapshot.messages.at(-1).text = "Recovered " + match[1];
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
          phase: record.phase,
          firstMs,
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
    console.log(JSON.stringify({ client, rtt, kbps, times, context: context.length }));
  } finally {
    await close();
  }
}

const browser = await chromium.launch({ args: ["--enable-unsafe-swiftshader"] });
try {
  for (const profile of profiles)
    for (const client of ["vue", "rune"]) await measure(browser, client, profile);
} finally {
  await browser.close();
}
