import assert from "node:assert/strict";
import { writeFile } from "node:fs/promises";

export async function tray({ page, button, click, until }) {
  const panel = button(/^Mark all read/);
  const add = button(/^Add .*worktree/);
  await click(button(/^Notifications/));
  await until(() => panel.isVisible(), "open notification tray");
  await click(add);
  await until(
    async () => (await add.getAttribute("aria-expanded")) === "true",
    "one-click switch to Add",
  );
  await until(async () => !(await panel.isVisible()), "notification tray dismissed", 1800);
  return { tray: false, add: true };
}

export async function tasks({ client, page, button, click, until }) {
  const trigger = button(/^Background tasks/);
  const region = page.getByRole("region", { name: "Background tasks" });
  await click(trigger);
  await until(async () => (await region.boundingBox())?.height >= 179, "five expanded tasks");
  // Wait for the shelf to finish its spring before sampling the raster.
  await page.waitForTimeout(400);
  const { x, y, width, height } = await region.boundingBox();
  assert(Math.abs(height - 181) <= 2, "five rows and trigger fit the shelf");
  const clip = { x: x + 115, y: Math.round(y), width: Math.floor(width - 215), height: 140 };
  const image = await page.screenshot({ clip });
  if (process.env.ARTIFACTS)
    await writeFile(process.env.ARTIFACTS + "/" + client + "-tasks.png", image);
  const bands = await page.evaluate(async (data) => {
    const bitmap = await createImageBitmap(
      new Blob([Uint8Array.from(atob(data), (c) => c.charCodeAt(0))], { type: "image/png" }),
    );
    const canvas = new OffscreenCanvas(bitmap.width, bitmap.height);
    const ctx = canvas.getContext("2d");
    ctx.drawImage(bitmap, 0, 0);
    const pixels = ctx.getImageData(0, 0, bitmap.width, bitmap.height).data;
    const bands = Array(5).fill(0);
    for (let y = 0; y < bitmap.height; y++) {
      let ink = 0;
      for (let x = 0; x < bitmap.width; x++) if (pixels[(y * bitmap.width + x) * 4] > 90) ink++;
      if (ink >= 4) bands[Math.floor(y / 28)]++;
    }
    return bands;
  }, image.toString("base64"));
  console.log(client, "task text heights", bands);
  assert(
    bands.every((n) => n >= 6 && n <= 16),
    "expected a single visible text line per 28px row: " + bands,
  );
  return { lines: bands.length };
}

// Start on the landing page to exercise Vue's hand-off between composer instances.
export async function arrival({ client, button, page, click, until }) {
  await click(
    client === "vue"
      ? button(/^Working,.*Rune Frontend Rewrite/)
      : page.getByText("Rune Frontend Rewrite", { exact: true }).first(),
  );
  await until(() => button(/^Background tasks/).isVisible(), "thread on arrival");
  await until(() => button(/^Attach files/).isVisible(), "composer on arrival");
  return { thread: true, composer: true };
}
arrival.options = { thread: false };
