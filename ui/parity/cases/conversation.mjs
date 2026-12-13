import assert from "node:assert/strict";

// Vue renders the transcript as DOM, Rune mirrors it through its a11y layer.
// Both expose the same role/label pairs and the same text runs, so this case
// reads the rendered transcript, expands the folded tool calls, and checks
// that collapsing them restores the row rhythm.
export default async function conversation({ page, click, until, visible }) {
  const seen = (text) => page.getByText(text, { exact: false }).last().isVisible();
  const reply = () => page.getByText("Found the mismatch", { exact: false }).last();
  const group = page.getByRole("button", { name: /Used Read, Edit, Bash/ }).first();
  const step = (name) => page.getByRole("button", { name }).first();

  // 1. Rendered transcript text: the prompt, the reply, and its closing line.
  await until(() => seen("Align the Rune sidebar hover"), "user prompt text");
  await until(() => seen("Found the mismatch"), "assistant reply text");
  await until(() => seen("Ready to update"), "reply closing text");

  // 2. The three completed calls fold into one collapsed group.
  await until(() => visible(group), "collapsed tool group");
  const gap = async () => {
    const [header, message] = await Promise.all([group.boundingBox(), reply().boundingBox()]);
    assert(header && message, "tool group and reply have bounds");
    return Math.round(message.y - header.y);
  };
  await page.waitForTimeout(250);
  const closedGap = await gap();
  assert(
    closedGap > 0 && closedGap < 140,
    "collapsed group leaves the reply directly beneath it: " + closedGap,
  );

  // 3. Expanding the group reveals its calls and pushes the reply down.
  await click(group);
  // Vue appends each call's duration to its accessible name; Rune keeps the
  // bare "Title target" label, so match the shared prefix and target only.
  const steps = [
    step(/^Read\b.*\bmod\.rs/),
    step(/^Edit\b.*\bmod\.rs/),
    step(/^Bash\b.*mbx test --manifest-path ui\/Cargo\.toml/),
  ];
  for (const row of steps) await until(() => visible(row), "expanded tool call");
  await until(async () => (await gap()) > closedGap + 40, "expanded group pushes the reply down");
  // Let the fold finish before sampling the settled gap.
  await page.waitForTimeout(500);
  const openGap = await gap();

  await click(steps[2]);
  await until(() => seen("62 passed"), "expanded Bash output");
  // The group collapses back to the closed rhythm.
  await click(group);
  await until(
    async () => Math.abs((await gap()) - closedGap) <= 2,
    "collapsed group restores the reply",
    6000,
  );

  // Stored image bytes come exclusively from the intercepted fixture.
  const media = await (async () => {
    const tile = page
      .getByRole("button", { name: /^View (image|.+\.(png|jpe?g|gif|webp))$/i })
      .first();
    await until(() => tile.isVisible(), "image tile");
    await click(tile);
    const dialog = page.getByRole("dialog").last();
    await until(() => visible(dialog), "image viewer");
    const close = page.getByRole("button", { name: /^Close( image viewer)?$/ }).last();
    await click(close);
    await until(async () => !(await visible(dialog)), "image viewer closes");
    return { present: true, opened: true, closed: true };
  })();

  return {
    transcript: { prompt: true, reply: true, closing: true },
    group: true,
    steps: steps.length,
    expanded: openGap > closedGap + 40,
    collapsed: Math.abs((await gap()) - closedGap) <= 2,
    media,
  };
}

conversation.options = {
  setup(backend) {
    const sha256 = "b".repeat(64);
    function withImage(c) {
      c.snapshot.messages.find(m => m.role === "user").attachments = [
        { type: "image", name: "red.png", mime: "image/png", size: 70, sha256 },
      ];
      return c;
    }
    const original = backend.conversation;
    backend.conversation = id => withImage(original(id));
    const api = backend.api;
    backend.api = r => {
      if (r.path === "/api/transcript-images/" + sha256) {
        return { json: { mime: "image/png", data: "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8DwHwAFBQIAX8jx0gAAAABJRU5ErkJggg==" } };
      }
      const response = api(r);
      if (r.path === "/api/agents/proc_main/conversation") withImage(response.json);
      return response;
    };
  },
};
