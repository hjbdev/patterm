import assert from "node:assert/strict";

// A marker at the end of each thread's transcript, so the selected thread is
// observable from the rendered conversation rather than only from the URL.
const marker = (processId) => `Context thread ${processId}`;

function withMarker(conversation) {
  return {
    ...conversation,
    snapshot: {
      ...conversation.snapshot,
      messages: [
        ...conversation.snapshot.messages,
        {
          id: `ctx-${conversation.processId}`,
          role: "assistant",
          kind: "text",
          text: marker(conversation.processId),
          createdAt: "2026-12-10T12:00:00.000Z",
        },
      ],
    },
  };
}

export default async function navigation(app) {
  const { client, page, button, click, until, visible, backend } = app;

  // Vue names the switcher with aria-label; Rune derives the same name from
  // its label text, so match the accessible name rather than the attribute.
  const projectName = async () => {
    for (const name of ["patterm-desktop", "popdog-web"]) {
      if (await visible(button(new RegExp(`^${name}, switch project$`)))) return name;
    }
    return undefined;
  };

  // The marker may arrive as a rendered paragraph (Vue) or an accessibility
  // node with the text as its name (Rune), so accept either.
  async function showsMarker(processId) {
    const text = marker(processId);
    const candidates = [
      page.getByRole("paragraph", { name: text }),
      page.getByText(text, { exact: true }),
      page.locator(`[aria-label="${text}"]`),
    ];
    for (const candidate of candidates) {
      try {
        if (await candidate.first().isVisible()) return true;
      } catch {}
    }
    return false;
  }

  async function waitForMarker(processId) {
    await until(() => showsMarker(processId), `transcript for ${processId}`);
  }

  async function switchThread(title) {
    // Vue threads are buttons named after the thread. Rune renders the row
    // title as text and its only button is the trailing closer, so a
    // button-name match would click that instead.
    const row =
      client === "vue"
        ? page.getByRole("button", { name: new RegExp(title) }).first()
        : page.getByText(title, { exact: true }).first();
    await click(row);
  }

  async function switchProject(name) {
    const trigger = button(/switch project$/);
    await click(trigger);
    const option =
      client === "vue"
        ? page.getByRole("button", { name: new RegExp(`^${name}\\b`) }).first()
        : page.getByText(name, { exact: true }).first();
    await click(option);
    // The closing popover can still cover the thread list for a moment.
    await until(
      async () => (await trigger.getAttribute("aria-expanded")) === "false",
      "project picker closed",
    );
    await until(async () => (await projectName()) === name, `switch to ${name}`);
  }

  // Start in patterm-desktop's main thread, whichever client opened it.
  await until(async () => (await projectName()) === "patterm-desktop", "initial project");
  await waitForMarker("proc_main");
  assert.equal(await projectName(), "patterm-desktop");

  // Keep the authoritative response pending until the cached text is visible.
  const waiting = client === "vue"
    ? button(/Auth Token Migration/)
    : page.getByText("Auth Token Migration", { exact: true }).first();
  const box = await waiting.boundingBox();
  assert(box);
  await page.mouse.move(box.x + box.width / 2, box.y + box.height / 2);
  const ahead = () => backend.requests.filter(r => r.path === "/api/agents/proc_waiting/" + (client === "vue" ? "conversation" : "preview"));
  await until(() => ahead().length, "deliberate hover reads ahead");
  assert.equal(ahead().length, 1);
  assert(!backend.messages.some(m => m.args?.process_id === "proc_waiting" && m.args.subscribed));
  await page.waitForTimeout(150);
  for (const action of ["click", "reload"]) {
    const gate = Promise.withResolvers();
    let requested = false;
    backend.intercept = async (m, ws) => {
      if (m.channel === "patterm:agent:subscribe" && m.args.process_id === "proc_waiting" &&
          m.args.subscribed && typeof m.args.sync === "string") {
        requested = true;
        await gate.promise;
        const conversation = backend.conversation("proc_waiting");
        conversation.snapshot.messages.at(-1).text = marker("fresh-" + action);
        conversation.snapshot.revision += action === "click" ? 1 : 2;
        ws.send(JSON.stringify({ id: m.id, result: { controlling: true, conversation } }));
        return true;
      }
    };
    try {
      if (action === "click") await switchThread("Auth Token Migration");
      else await page.reload({ waitUntil: "domcontentloaded" });
      await until(() => requested, action + " subscription");
      await waitForMarker(action === "click" ? "proc_waiting" : "fresh-click");
      assert.equal(await showsMarker("proc_main"), false);
      assert.equal(await projectName(), "patterm-desktop");
    } finally {
      gate.resolve();
    }
    await waitForMarker("fresh-" + action);
    backend.intercept = undefined;
  }

  // Switch projects, open that project's thread, and keep it across a reload.
  await switchProject("popdog-web");
  await switchThread("Creator Summary Pipeline");
  await waitForMarker("proc_popdog");
  assert.equal(await projectName(), "popdog-web");
  assert.equal(await showsMarker("fresh-reload"), false, "previous project left the transcript");

  // The agent asks for help in its managed browser. The reload reads the request, which
  // opens the browser beside the conversation without acting in it.
  backend.browserHelp = true;
  await page.reload({ waitUntil: "domcontentloaded" });
  await waitForMarker("proc_popdog");
  assert.equal(await projectName(), "popdog-web");

  const browserCalls = () => backend.messages.filter(m => (m.channel ?? m.tool ?? "").startsWith("patterm:browser:"));
  const helpLine = page.getByText(/Sign in to the fixture account/).first();
  await until(() => visible(helpLine), "browser help request");
  await until(() => backend.requests.some(r => r.path === "/api/browser/proc_popdog/frame"), "browser frame read");
  await until(() => visible(page.getByLabel("The agent's browser").first()), "browser frame drawn");
  assert.deepEqual(browserCalls(), [], "opening the browser sends nothing to it");
  backend.intercept = async (m, ws) => {
    if (!(m.channel ?? m.tool ?? "").startsWith("patterm:browser:")) return;
    ws.send(JSON.stringify({ id: m.id, ok: true, result: { ok: true } }));
    return true;
  };
  await click(button(/^Done$/));
  await until(() => browserCalls().some(m => (m.channel ?? m.tool) === "patterm:browser:help-done"), "help done");
  const calls = browserCalls();
  const done = calls.filter(m => (m.channel ?? m.tool) === "patterm:browser:help-done");
  assert.equal(done.length, 1);
  assert.equal((done[0].args ?? done[0].arguments).process_id, "proc_popdog");
  assert(calls.every(m => ["patterm:browser:help-done", "patterm:browser:input"].includes(m.channel ?? m.tool)),
    "no navigation or tab change without the user");
  backend.browserHelp = false;
  // A sheet closes; a peek pinned beside the conversation has no close button.
  const close = button(/^Close peek$/);
  if (await visible(close)) {
    await click(close);
    await until(async () => !(await visible(close)), "browser peek closed");
  }
  backend.intercept = undefined;

  // Session thumbnails use this endpoint too. Only project-wide requests count.
  const path = "/api/projects/proj_popdog/media";
  const kinds = () => backend.requests.filter(r => r.path === path && !r.url.includes("session_id="))
    .map(r => new URL(r.url).searchParams.get("kind"));
  await click(button(/^Media$/));
  await until(() => kinds().includes(null), "project media");
  await until(() => backend.requests.some(r => r.path === path + "/" + digest), "thumbnail");
  const source = client === "vue" ? page.getByText("Fixture artwork", { exact: true }) : button(/red\.png · Fixture artwork/);
  await until(() => visible(source), "image source");
  for (const label of ["Pasted", "Viewed"]) {
    await click(page.getByRole("tab", { name: label, exact: true }));
    await until(() => kinds().at(-1) === label.toLowerCase(), label + " filter");
    const empty = label === "Pasted" ? "No pasted images." : "No images viewed by agents.";
    await until(() => visible(page.getByText(empty, { exact: true }).first()), empty);
  }

  return { media: true, browserHelp: true, project: "popdog-web", thread: "Creator Summary Pipeline", reloads: 2 };
}

const digest = "a".repeat(64);
// A synthetic 16 × 12 JPEG. No real Chrome, CDP or page is involved.
const frame = "/9j/4AAQSkZJRgABAgAAAQABAAD//gAPTGF2YzYzLjEuMTAyAP/bAEMACBQUFxQXGxsbGxsbIB4gISEhICAgICEhISQkJCoqKiQkJCEhJCQoKCoqLi8uKysqKy8vMjIyPDw5OUZGSFZWZ//EAEwAAQEAAAAAAAAAAAAAAAAAAAAGAQEBAAAAAAAAAAAAAAAAAAAFBhABAAAAAAAAAAAAAAAAAAAAABEBAAAAAAAAAAAAAAAAAAAAAP/AABEIAAwAEAMBIgACEQADEQD/2gAMAwEAAhEDEQA/AJsBRAX/2Q==";
const browserState = (help) => ({
  running: true,
  headed: false,
  version: "140.0.0.0",
  install: { status: "installed", version: "140.0.0.0" },
  tabs: [
    { targetId: "tab_fixture", url: "https://fixture.invalid/sign-in", title: "Fixture sign-in" },
    { targetId: "tab_docs", url: "https://fixture.invalid/docs", title: "Fixture docs" },
  ],
  activeTargetId: "tab_fixture",
  help: help ? { reason: "Sign in to the fixture account", requestedAt: "2026-12-14T10:00:00.000Z" } : null,
});
navigation.options = {
  setup(backend) {
    const conversation = backend.conversation;
    backend.conversation = (processId) => withMarker(conversation(processId));

    const api = backend.api;
    backend.api = (request) => {
      const path = "/api/projects/proj_popdog/media";
      if (request.path === path && !new URL(request.url).search) throw Error("missing page");
      if (request.path === path && !/session_id=|kind=/.test(request.url)) {
        const image = { conversationId: "conv_fixture", conversationTitle: "Fixture artwork",
          sha256: digest, name: "red.png", mime: "image/png", kind: "pasted", occurredAt: "2026-12-10T12:00:00Z" };
        return { json: { items: [image], total: 1 } };
      }
      if (request.path === path + "/" + digest) {
        return { json: { mime: "image/png", data: "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8DwHwAFBQIAX8jx0gAAAABJRU5ErkJggg==" } };
      }
      if (request.path === "/api/browser/proc_popdog/state") return { json: browserState(backend.browserHelp) };
      if (request.path === "/api/browser/proc_popdog/frame") {
        const after = Number(new URL(request.url).searchParams.get("after") ?? 0);
        if (after < 1) return { json: { seq: 1, data: frame, width: 1280, height: 960, targetId: "tab_fixture" } };
        // Nothing newer: answer late, as the server's long poll does.
        return new Promise(resolve => setTimeout(() => resolve({ json: { seq: after, data: null } }), 1500));
      }
      const response = api(request);
      if (!request.path.match(/^\/api\/agents\/[^/]+\/(?:conversation|preview)$/)) return response;
      return { ...response, json: withMarker(response.json) };
    };
  },
};
