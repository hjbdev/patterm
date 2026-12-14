import assert from "node:assert/strict";
import { mkdir, writeFile } from "node:fs/promises";
import { open, shutdown } from "./driver.mjs";
import { tray, tasks, arrival, voice, permission, waiting, earlier, bot } from "./pilot.mjs";

const cases = { tray, tasks, arrival, voice, permission, waiting, earlier, bot };
const selected = process.argv.slice(2);
const defaults = [
  ...Object.keys(cases),
  "overlays",
  "navigation",
  "conversation",
  "composer",
  "mobile",
  "settings",
  "delivery",
  "terminal",
];
const artifacts = process.env.ARTIFACTS;
if (artifacts) await mkdir(artifacts, { recursive: true });

async function run(name, client, test) {
  const app = await open(client, test.options);
  try {
    const result = await test(app);
    if (process.env.DEBUG)
      console.log({
        client,
        name,
        requests: [...new Set(app.backend.requests.map((r) => r.path))],
        sockets: [...new Set(app.backend.messages.map((m) => m.channel))],
      });
    assert.deepEqual(app.backend.errors, [], "Browser errors or unmatched requests");
    assert(result !== undefined, "Case must return an observable result");
    return result;
  } catch (error) {
    if (artifacts) {
      const prefix = artifacts + "/" + name + "-" + client;
      await app.page.screenshot({ path: prefix + ".png" }).catch(() => {});
      await writeFile(
        prefix + ".json",
        JSON.stringify(
          {
            accessibility: await app.page
              .locator("body")
              .ariaSnapshot()
              .catch(() => null),
            requests: app.backend.requests,
            messages: app.backend.messages,
            errors: app.backend.errors,
          },
          null,
          2,
        ),
      );
    }
    throw error;
  } finally {
    await app.close();
  }
}

try {
  for (const name of selected.length ? selected : defaults) {
    assert(/^[a-z]+$/.test(name), "Invalid case name");
    const test = Object.hasOwn(cases, name)
      ? cases[name]
      : (await import("./cases/" + name + ".mjs")).default;
    const results = [];
    for (const client of ["vue", "rune"]) {
      try {
        results.push(await run(name, client, test));
        console.log("PASS", name, client);
      } catch (error) {
        console.error("FAIL", name, client, error);
        process.exitCode = 1;
      }
    }
    if (results.length === 2) {
      try {
        assert.deepEqual(results[0], results[1], name);
      } catch (error) {
        console.error("DIVERGED", name, error);
        process.exitCode = 1;
      }
    }
  }
} finally {
  await shutdown();
}
