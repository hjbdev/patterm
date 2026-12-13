import assert from "node:assert/strict";

export default async function settings({ page, backend, button, click, until, client }) {
  const api = backend.api;
  async function measure(width) {
    backend.api = (call) => {
      const response = api(call);
      if (call.path === "/api/settings/appearance" && call.method === "GET")
        response.json.conversationWidth = width;
      return response;
    };
    await page.reload({ waitUntil: "domcontentloaded" });
    const trigger = button(/^Background tasks/);
    await until(() => trigger.isVisible(), "restored thread");
    // Compare the button itself. Vue's outer shelf includes the page gutters.
    const box = await trigger.boundingBox();
    assert(box, "missing shelf");
    return Math.round(box.width);
  }
  const narrow = await measure("narrow");
  const wide = await measure("wide");
  console.log(client, "task trigger widths", narrow, wide);
  assert.equal(wide - narrow, 360);
  // Two 16px page gutters, two 12px shelf margins and up to 2px of borders.
  assert(narrow >= 622 && narrow <= 624);
  const previews = () => page.evaluate(() =>
    Object.keys(sessionStorage).filter(key => key.includes("thread-previews")).length);
  await until(() => previews(), "this tab saved a text preview");
  await click(button(/^Settings$/));
  await click(page.getByRole(client === "vue" ? "button" : "tab", { name: "Conversations", exact: true }));
  const choices = page.getByRole("radiogroup", { name: "Prefetch conversations" });
  for (const mode of ["Always", "Never"]) {
    const option = choices.getByRole("radio", { name: mode });
    if (client === "vue") await option.click({ trial: true });
    await click(option);
    await until(async () => await option.getAttribute("aria-checked") === "true", "select " + mode);
    assert.equal(await page.evaluate(() => localStorage.getItem("patterm.prefetch.conversations")),
      mode.toLowerCase());
  }
  assert.equal(await previews(), 0, "Never clears the reload preview");
  return { change: wide - narrow, cleared: true };
}
settings.options = { width: 1660, height: 800 };
