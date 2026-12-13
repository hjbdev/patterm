import { gen, property } from "@anomaly/tear/pbt";
import assert from "node:assert/strict";
import { open, shutdown } from "./driver.mjs";

const actions = gen.array(gen.constantFrom("bell", "add", "escape", "outside"), {
  minLength: 2,
  maxLength: 6,
});
async function run(client, steps) {
  const { page, button, click, backend, close, until } = await open(client);
  const add = button(/^Add .*worktree/);
  const bell = button(/^Notifications/);
  const mark = button(/^Mark all read/);
  try {
    let expected = null;
    for (const action of steps) {
      await page.waitForFunction(
        () =>
          new Promise((resolve) =>
            requestAnimationFrame(() => requestAnimationFrame(() => resolve(true))),
          ),
      );
      if (action === "escape") await page.keyboard.press("Escape");
      else if (action === "outside") await page.mouse.click(1278, 2);
      else await click(action === "bell" ? bell : add);
      expected = ["bell", "add"].includes(action) && expected !== action ? action : null;
      await until(
        async () => {
          const tray = await mark.isVisible();
          const adding = (await add.getAttribute("aria-expanded")) === "true";
          return tray === (expected === "bell") && adding === (expected === "add");
        },
        client + " " + action + " expected " + (expected ?? "closed"),
        1800,
      );
    }
    assert.deepEqual(backend.errors, []);
  } finally {
    await close();
  }
}
try {
  const plan = property(actions, async (steps) => {
    console.log("trial", JSON.stringify(steps));
    for (const client of ["vue", "rune"]) await run(client, steps);
  });
  const report = await plan.check({
    testId: "desktop-overlays",
    seed: 157,
    maxRuns: 3,
    maxShrinkTrials: 5,
    slowCaseMs: null,
    testCommand: "node explore.mjs",
  });
  console.log("PASS generated overlays", report.runs, "seed", String(report.seed));
} finally {
  await shutdown();
}
