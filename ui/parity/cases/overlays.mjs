import assert from "node:assert/strict";

// The sidebar heading opens its view options menu in both builds. These checks
// pin the dismissal behaviour around it: Escape closes it, a choice inside
// toggles without closing, and an outside press dismisses it.
export default async function overlays({ client, page, button, click, until }) {
  const trigger = button(/: view options$/);
  const option = (name) => page.getByRole("menuitemcheckbox", { name }).first();
  const sort = option("Sort by recent activity");
  const region = page.getByRole("region", { name: "Background tasks" });

  // Escape closes the menu and leaves its heading in place.
  await click(trigger);
  await until(() => sort.isVisible(), "view options open");
  await page.keyboard.press("Escape");
  await until(async () => !(await sort.isVisible()), "Escape dismisses view options");
  assert(await trigger.isVisible(), "the heading stays after Escape");

  // A choice inside toggles and leaves the menu open for another.
  await click(trigger);
  await until(() => sort.isVisible(), "view options reopen");
  const before = await sort.getAttribute("aria-checked");
  await click(sort);
  await until(
    async () => (await sort.getAttribute("aria-checked")) !== before,
    "inside choice toggles",
  );
  assert(await sort.isVisible(), "inside choice keeps the menu open");
  await page.keyboard.press("Escape");
  await until(async () => !(await sort.isVisible()), "Escape after inside choice");

  // Vue uses a modal DropdownMenu here. Rune deliberately permits one-click switching.
  // The target is located before opening because a menu makes the rest of the
  // page unavailable to role queries while it is open.
  const shelf = button(/^Background tasks/);
  const shelfBox = await shelf.boundingBox();
  assert(shelfBox?.width && shelfBox?.height, "missing Background tasks hit target");
  await click(trigger);
  await until(() => sort.isVisible(), "view options reopen for outside press");
  await page.waitForFunction(
    () =>
      new Promise((resolve) =>
        requestAnimationFrame(() => requestAnimationFrame(() => resolve(true))),
      ),
  );
  await page.mouse.click(shelfBox.x + shelfBox.width / 2, shelfBox.y + shelfBox.height / 2);
  await until(async () => !(await sort.isVisible()), "outside press dismisses view options");
  if (client === "vue") {
    await until(() => shelf.isVisible(), "underlying controls available after dismissal");
    assert.equal(
      await shelf.getAttribute("aria-expanded"),
      "false",
      "Vue modal consumed the first click",
    );
    await click(shelf);
  }
  await until(async () => (await region.boundingBox())?.height > 100, "task shelf opened");

  return { escape: true, inside: true, outside: true };
}
