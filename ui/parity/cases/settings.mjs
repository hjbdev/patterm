import assert from "node:assert/strict";

export default async function settings({ page, backend, button, until, client }) {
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
  return { change: wide - narrow };
}
settings.options = { width: 1660, height: 800 };
