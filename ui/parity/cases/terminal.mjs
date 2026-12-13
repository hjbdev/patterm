import assert from "node:assert/strict";

export default async function terminal({ client, page, resize, button, click, until, backend }) {
  const grids = () =>
    backend.messages
      .filter(
        (m) =>
          m.args?.process_id === "pty_vite" &&
          (m.channel === "patterm:terminal:resize" ||
            (m.channel === "patterm:terminal:subscribe" && m.args.subscribed)),
      )
      .map((m) => m.args);
  assert.equal(grids().length, 0);
  await click(button(/^Open vite-dev terminal/));
  await page.mouse.move(900, 350);
  await until(() => grids()[0]?.subscribed, "attach vite-dev terminal");
  if (client === "vue")
    await until(
      () => backend.messages.some((m) => m.channel === "patterm:terminal:configure"),
      "terminal control granted",
    );
  await page.waitForTimeout(500);
  assert(await button(/^Background tasks/).isVisible(), "conversation stays visible");
  assert(await button("Hide terminals").isVisible(), "terminal opens in drawer");
  const initial = grids().at(-1);
  await resize({ width: 1060, height: 800 });
  const smaller = await until(() => {
    const grid = grids().at(-1);
    return grid.cols < initial.cols && grid.resize_seq > initial.resize_seq && grid;
  }, "narrower terminal");
  await resize({ width: 1280, height: 800 });
  await until(() => {
    const grid = grids().at(-1);
    return (
      grid.cols === initial.cols &&
      grid.rows === initial.rows &&
      grid.resize_seq > smaller.resize_seq
    );
  }, "original grid restored");
  console.log(
    "terminal grids",
    grids().map((g) => [g.resize_seq, g.cols, g.rows]),
  );
  assert(
    grids().every(
      (g, i, all) => g.cols > 0 && g.rows > 0 && (!i || g.resize_seq > all[i - 1].resize_seq),
    ),
  );
  if (client === "rune") {
    const pane = page.getByRole("region", { name: "Interactive terminal surface" });
    const box = await pane.boundingBox();
    assert(box?.height > 0);
    await page.mouse.move(box.x + box.width / 2, box.y + box.height / 2);
    await page.mouse.wheel(0, -120);
    const wheel = await until(() => backend.messages.find(m => m.channel === "patterm:terminal:wheel"), "scrollback wheel");
    assert.equal(wheel.args.process_id, "pty_vite");
    assert(wheel.args.lines < 0);
    // The in-pane find bar is Rune-only: Vue leaves terminal search to the
    // browser. It must open over the drawer, accept a query and close on Escape.
    await click(button("Find in terminal"));
    const find = page.getByRole("textbox", { name: "Find in terminal" });
    await until(() => find.isVisible(), "terminal find bar");
    await click(find);
    await page.keyboard.type("vite");
    const bar = page.getByRole("search", { name: "Find in terminal" });
    await until(() => bar.getByRole("status", { name: "No matches" }).isVisible(), "search empty grid");
    assert.equal(await page.evaluate(() => document.activeElement?.value), "vite");
    await page.keyboard.press("Escape");
    await until(async () => !(await bar.isVisible()), "find bar closes on Escape");
  }
  return { terminal: "vite-dev", restored: true };
}
