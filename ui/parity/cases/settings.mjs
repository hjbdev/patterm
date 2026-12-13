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
  await click(page.getByRole(client === "vue" ? "button" : "tab", { name: "Harnesses", exact: true }));
  await until(() => page.getByText("Fixture profile", { exact: true }).first().isVisible(), "saved preset");
  await until(() => page.getByText(/Fixture model/).first().isVisible(), "catalogue name");
  assert(backend.requests.some(r => r.method === "GET" && r.path === "/api/harnesses/models"));
  assert(!backend.requests.some(r => r.path.includes("refresh") || r.path === "/api/agents"));
  if (client === "rune") {
    await click(button(/^Delete$/).first());
    const confirm = page.getByText("Delete Fixture profile?", { exact: true });
    await until(() => confirm.isVisible(), "confirm deleting the preset");
    await click(button(/^Cancel$/));
    await until(async () => !(await confirm.isVisible()), "cancel deleting the preset");
    assert(await page.getByText("Fixture profile", { exact: true }).first().isVisible());
    assert(!backend.requests.some(r => r.method !== "GET" && r.path === "/api/settings/harness-presets"));
  }
  return { change: wide - narrow, cleared: true, profile: true };
}
settings.options = {
  width: 1660, height: 800,
  setup(backend) {
    const api = backend.api;
    backend.api = r => {
      const response = api(r);
      if (r.path === "/api/harnesses/models") {
        response.json.providers.claude = {
          harness: "claude", source: "builtin", refreshedAt: null, error: null,
          models: [{ id: "fixture-model", label: "Fixture model", reasoning: ["low", "high"] }],
        };
      }
      if (r.path === "/api/settings/harness-presets") {
        response.json.presets = [{ id: "preset_fixture", name: "Fixture profile", harness: "claude",
          model: "fixture-model", reasoning: "low", serviceTier: null, look: null }];
        response.json.defaultPresetIdByHarness.claude = "preset_fixture";
      }
      return response;
    };
  },
};
