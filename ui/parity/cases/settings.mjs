import assert from "node:assert/strict";
import { deflateSync } from "node:zlib";

// A 16x9 PNG the tool row declares as 1600x900, so both clients size its frame from the
// declared shape before and after it loads.
const IMAGE_SHA = "c".repeat(64);
function png(width, height) {
  const crc = (buf) => {
    let c = ~0;
    for (const byte of buf) {
      c ^= byte;
      for (let k = 0; k < 8; k++) c = (c >>> 1) ^ (0xedb88320 & -(c & 1));
    }
    return ~c >>> 0;
  };
  const chunk = (type, data) => {
    const out = Buffer.alloc(12 + data.length);
    out.writeUInt32BE(data.length, 0);
    out.write(type, 4, "latin1");
    data.copy(out, 8);
    out.writeUInt32BE(crc(out.subarray(4, 8 + data.length)), 8 + data.length);
    return out;
  };
  const header = Buffer.alloc(13);
  header.writeUInt32BE(width, 0);
  header.writeUInt32BE(height, 4);
  header.set([8, 2, 0, 0, 0], 8);
  const rows = Buffer.alloc((width * 3 + 1) * height, 0x60);
  for (let y = 0; y < height; y++) rows[y * (width * 3 + 1)] = 0;
  return Buffer.concat([
    Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]),
    chunk("IHDR", header),
    chunk("IDAT", deflateSync(rows)),
    chunk("IEND", Buffer.alloc(0)),
  ]);
}

export default async function settings({ page, backend, button, click, until, client }) {
  const api = backend.api;
  async function measure(width, breakout = "off") {
    backend.api = (call) => {
      const response = api(call);
      if (call.path === "/api/settings/appearance" && call.method === "GET")
        Object.assign(response.json, { conversationWidth: width, conversationBreakout: breakout });
      return response;
    };
    await page.reload({ waitUntil: "domcontentloaded" });
    const trigger = button(/^Background tasks/);
    await until(() => trigger.isVisible(), "restored thread");
    // Compare the button itself. Vue's outer shelf includes the page gutters.
    const box = await trigger.boundingBox();
    assert(box, "missing shelf");
    const image = button("View breakout.png");
    await until(() => image.isVisible(), "collapsed group image");
    const frame = await until(async () => {
      const first = await image.boundingBox();
      await page.waitForTimeout(150);
      const next = await image.boundingBox();
      return first && next && first.width === next.width && first.x === next.x && next;
    }, "settled image frame");
    // The fixture reply's paragraph spans the reading column in both clients.
    const prose = await page.getByText(/^Found the mismatch/).first().boundingBox();
    assert(prose, "missing reply paragraph");
    const centre = (r) => r.x + r.width / 2;
    return {
      trigger: Math.round(box.width),
      image: [Math.round(frame.width), Math.round(frame.height)],
      // Image centre against the reading column's centre, and its left edge against the
      // column's left edge.
      centred: Math.abs(centre(frame) - centre(prose)) < 2,
      left: Math.round(frame.x - prose.x),
    };
  }
  const narrow = (await measure("narrow")).trigger;
  const wide = (await measure("wide")).trigger;
  console.log(client, "task trigger widths", narrow, wide);
  assert.equal(wide - narrow, 360);
  // Two 16px page gutters, two 12px shelf margins and up to 2px of borders.
  assert(narrow >= 622 && narrow <= 624);
  // Wide tables and media. Off keeps a lone tool image to 280x160 at the column's left;
  // Wider lets it grow to 1120x480 and centres it across the breakout column; Full to
  // 2400x640. Each value arrives on reload from the stubbed settings.
  const off = await measure("default", "off");
  const wider = await measure("default", "wider");
  const full = await measure("narrow", "full");
  console.log(client, "breakout images", off, wider, full);
  assert.deepEqual(off.image, [280, 158]);
  assert(Math.abs(off.left) <= 1, "Off image starts at the column edge: " + off.left);
  assert.deepEqual(wider.image, [853, 480]);
  assert(wider.centred, "Wider image centres on the reading column");
  assert(wider.trigger === off.trigger, "the reading column keeps its width");
  assert.deepEqual(full.image, [1138, 640]);
  assert(full.centred, "Full image centres on the reading column");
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
  return {
    change: wide - narrow,
    breakout: [off.image, wider.image, full.image],
    cleared: true,
    profile: true,
  };
}
settings.options = {
  width: 1660, height: 800,
  setup(backend) {
    const conversation = backend.conversation;
    backend.conversation = (id) => {
      const value = conversation(id);
      value.snapshot.messages.push({
        id: "m_breakout",
        role: "assistant",
        kind: "tool",
        text: "",
        title: "Read",
        tool: {
          name: "Read",
          input: { file_path: "breakout.png" },
          state: "completed",
          images: [{ type: "image", sha256: IMAGE_SHA, mime: "image/png", size: 100,
            name: "breakout.png", width: 1600, height: 900 }],
        },
        createdAt: value.snapshot.messages.at(-1).createdAt,
        completedAt: value.snapshot.messages.at(-1).completedAt,
      });
      return value;
    };
    const image = png(16, 9).toString("base64");
    const api = backend.api;
    backend.api = r => {
      if (r.path === "/api/transcript-images/" + IMAGE_SHA)
        return { status: 200, json: { sha256: IMAGE_SHA, mime: "image/png", data: image } };
      const read = r.path.match(/^\/api\/agents\/([^/]+)\/(?:conversation|preview)$/);
      if (read) return { status: 200, json: backend.conversation(decodeURIComponent(read[1])) };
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
