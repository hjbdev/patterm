// Measure normal Chromium frames. Tear's controlled compositor is for replay.
import assert from "node:assert/strict";
import { setTimeout as sleep } from "node:timers/promises";
import { chromium } from "playwright-core";
import { open } from "./driver.mjs";

const samples = Number(process.env.SAMPLES ?? 20);
assert(Number.isInteger(samples) && samples >= 2 && samples <= 100);
const targets = [
  ["proc_waiting", "Auth Token Migration"],
  ["proc_main", "Rune Frontend Rewrite"],
];

async function bench(browser, client, rows, delay) {
  let seq = 0,
    clicked,
    request,
    ready;
  function setup(b) {
    const conversation = b.conversation;
    function populate(c) {
      c.snapshot.revision = 100 + seq;
      c.snapshot.status = rows > 10 ? "working" : "idle";
      c.snapshot.messages = Array.from({ length: rows }, (_, i) => ({
        id: c.processId + "-" + i,
        role: i % 2 ? "assistant" : "user",
        kind: "text",
        text:
          i === rows - 1
            ? "Marker " + c.processId + " version " + seq + " end"
            : "Message " + i + " with some example text.",
        createdAt: "2026-12-10T12:00:00.000Z",
      }));
      ready = performance.now();
      return c;
    }
    b.conversation = (id) => populate(conversation(id));
    // Only the snapshot response is delayed. Rune's subscription ACK stays immediate.
    b.intercept = async (m) => {
      if (m.channel === "patterm:agent:subscribe" && m.args.subscribed && m.args.snapshot) {
        request = performance.now();
        await sleep(delay);
      }
    };
    const api = b.api;
    b.api = async (call) => {
      const response = api(call);
      if (
        client === "rune" &&
        call.path.endsWith("/conversation") &&
        targets.some(([id]) => response.json.processId === id)
      ) {
        request = performance.now();
        await sleep(delay);
        populate(response.json);
      }
      return response;
    };
  }
  const { page, backend, close } = await open(client, { setup, realtimeBrowser: browser });
  try {
    await page.getByText("Marker proc_main version 0 end", { exact: true }).first().waitFor();
    const results = [];
    for (seq = 1; seq <= samples + 1; seq++) {
      await sleep(120);
      const [id, title] = targets[(seq - 1) % 2];
      const row =
        client === "vue"
          ? page.getByRole("button", { name: new RegExp(title) })
          : page.getByText(title, { exact: true });
      const box = await row.first().boundingBox();
      assert(box);
      await page.evaluate(
        ({ id, seq }) => {
          window.measurement = new Promise((resolve, reject) => {
            const timeout = setTimeout(() => reject(Error("No fresh transcript for " + id)), 5000);
            window.addEventListener(
              "pointerdown",
              () => {
                const start = performance.now();
                let first;
                function frame() {
                  const text = document.body.textContent;
                  const elapsed = Math.round(performance.now() - start);
                  if (text.includes("Marker " + id + " version ")) first ??= elapsed;
                  if (!text.includes("Marker " + id + " version " + seq + " end"))
                    return requestAnimationFrame(frame);
                  requestAnimationFrame(() => {
                    clearTimeout(timeout);
                    resolve({
                      first,
                      fresh: elapsed,
                      nextFrame: Math.round(performance.now() - start),
                    });
                  });
                }
                requestAnimationFrame(frame);
              },
              { capture: true, once: true },
            );
          });
        },
        { id, seq },
      );
      request = ready = undefined;
      clicked = performance.now();
      await page.mouse.click(box.x + box.width / 2, box.y + box.height / 2);
      const sample = await page.evaluate(() => window.measurement);
      assert(request >= clicked && ready >= request, "snapshot requested after click");
      results.push({
        ...sample,
        request: Math.round(request - clicked),
        fixture: Math.round(ready - request),
      });
    }
    assert.deepEqual(backend.errors, []);
    const cold = results.shift();
    const warm = {};
    for (const key of Object.keys(cold)) {
      const values = results.map((r) => r[key]).sort((a, b) => a - b);
      warm[key] = [
        values[Math.ceil(samples / 2) - 1],
        values[Math.ceil(samples * 0.95) - 1],
        values.at(-1),
      ];
    }
    console.log(JSON.stringify({ client, rows, delay, samples, cold, warm }));
  } finally {
    await close();
  }
}

const browser = await chromium.launch({ args: ["--enable-unsafe-swiftshader"] });
try {
  for (const client of ["vue", "rune"]) {
    for (const [rows, delay] of [
      [10, 0],
      [200, 0],
      [200, 150],
    ])
      await bench(browser, client, rows, delay);
  }
} finally {
  await browser.close();
}
