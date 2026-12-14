import { launch, shutdown } from "./browser.mjs";
import assert from "node:assert/strict";
export { shutdown };

export async function until(fn, label, timeout = 8000) {
  const end = Date.now() + timeout;
  do {
    const value = await fn();
    if (value) return value;
    await new Promise((r) => setTimeout(r, 45));
  } while (Date.now() < end);
  throw Error("Timed out waiting for " + label);
}

export async function open(client, options = {}) {
  const app = await launch(client, options);
  const { page, backend } = app;
  page.setDefaultTimeout(4000);
  const button = (name) => page.getByRole("button", { name }).first();
  const visible = (locator) => locator.isVisible();
  async function click(locator) {
    await locator.waitFor({ state: "visible" });
    // A Rune phone page slides for up to 240 ms while the accessibility
    // mirror already exposes its final target. Measure after that transition.
    if (client === "rune" && options.width < 640) await page.waitForTimeout(250);
    // Re-check the hit target as the menu or composer animates into place. Rune's
    // accessibility mirror coalesces updates (250 ms cadence, up to about 1 s while
    // anything animates), so an unchanged box there is only settled after it has
    // held for longer than one flush. Vue's DOM boxes are current every frame.
    const hold = client === "rune" ? 600 : 0;
    let previous, since;
    const box = await until(
      async () => {
        await page.waitForFunction(
          () => new Promise((resolve) => requestAnimationFrame(() => resolve(true))),
        );
        const current = await locator.boundingBox();
        const same =
          current &&
          previous &&
          ["x", "y", "width", "height"].every((k) => Math.abs(current[k] - previous[k]) < 0.5);
        if (!same) since = Date.now();
        previous = current;
        return same && Date.now() - since >= hold && current;
      },
      "stable hit target " + locator,
      4000,
    );
    assert(box && box.width && box.height, "missing hit target " + locator);
    await page.mouse.click(box.x + box.width / 2, box.y + box.height / 2);
  }
  try {
    if (options.thread !== false) {
      await until(() => visible(button(/^Background tasks/)), client + " task shelf");
    }
    return { ...app, button, visible, click, until };
  } catch (e) {
    await app.close();
    throw Error(e.message + " " + backend.errors, { cause: e });
  }
}
