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
  const { client, page, button, click, until, visible } = app;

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

  // Switch threads inside the project and keep the project selection.
  await switchThread("Auth Token Migration");
  await waitForMarker("proc_waiting");
  assert.equal(await projectName(), "patterm-desktop");
  assert.equal(await showsMarker("proc_main"), false, "previous thread left the transcript");

  // The chosen thread survives a reload.
  await page.reload({ waitUntil: "domcontentloaded" });
  await waitForMarker("proc_waiting");
  assert.equal(await projectName(), "patterm-desktop");

  // Switch projects, open that project's thread, and keep it across a reload.
  await switchProject("popdog-web");
  await switchThread("Creator Summary Pipeline");
  await waitForMarker("proc_popdog");
  assert.equal(await projectName(), "popdog-web");
  assert.equal(await showsMarker("proc_waiting"), false, "previous project left the transcript");

  await page.reload({ waitUntil: "domcontentloaded" });
  await waitForMarker("proc_popdog");
  assert.equal(await projectName(), "popdog-web");

  return { project: "popdog-web", thread: "Creator Summary Pipeline", reloads: 2 };
}

navigation.options = {
  setup(backend) {
    const conversation = backend.conversation;
    backend.conversation = (processId) => withMarker(conversation(processId));

    const api = backend.api;
    backend.api = (request) => {
      const response = api(request);
      if (!request.path.match(/^\/api\/agents\/[^/]+\/conversation$/)) return response;
      return { ...response, json: withMarker(response.json) };
    };
  },
};
