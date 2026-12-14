import assert from "node:assert/strict";

// Vue renders the transcript as DOM, Rune mirrors it through its a11y layer.
// Both expose the same role/label pairs and the same text runs, so this case
// reads the rendered transcript, expands the folded tool calls, and checks
// that collapsing them restores the row rhythm.
export default async function conversation({ page, click, until, visible, backend }) {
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

  // Background task drawer: a workflow, drilling into one of its agents (a
  // paged transcript), breadcrumbs back, then a running shell's tail refresh.
  const tasks = await (async () => {
    const outputReads = (task) =>
      backend.requests.filter((r) => r.path === "/api/agents/proc_main/tasks/" + task + "/output");
    const dialog = page.getByRole("dialog", { name: /^Background task:/ }).last();
    const region = page.getByRole("region", { name: "Background tasks" });
    // Rune's accessibility mirror trails the shelf's spring, so a row's box is only
    // trustworthy once the shelf is fully open (as pilot.mjs `tasks` waits).
    const expanded = () =>
      until(async () => (await region.boundingBox())?.height >= 179, "expanded shelf");
    await click(page.getByRole("button", { name: /^Background tasks/ }).first());
    await expanded();
    await click(page.getByRole("button", { name: /^Open Command 3 start/ }).first());
    await until(() => visible(dialog), "task drawer");
    await until(() => seen("Review swarm"), "workflow title");
    await until(() => seen("Phase 1 · Review"), "workflow phase");
    await until(() => seen("Waiting on review"), "unphased agent");

    await click(page.getByRole("button", { name: /Reviewer/ }).first());
    await until(() => visible(page.getByRole("button", { name: "Back to previous task" })), "drilled Back");
    await until(() => seen("Subagent newest reply"), "agent transcript page");
    // Vue loads older pages on its own only after the reader scrolls; a short page
    // offers the button instead.
    await click(dialog.getByRole("button", { name: "Load earlier messages" }).first());
    await until(() => seen("Subagent first prompt"), "earlier transcript page");
    const older = outputReads("wf_agent_1").some((r) => new URL(r.url).searchParams.get("cursor") === "1");

    await click(page.getByRole("button", { name: /^Command 3 start/ }).first());
    await until(() => seen("Review swarm"), "breadcrumb back to the workflow");
    await click(page.getByRole("button", { name: "Back to conversation" }).first());
    await until(async () => !(await visible(dialog)), "drawer closes");

    await expanded();
    await click(page.getByRole("button", { name: /^Open Command 4 start/ }).first());
    await until(() => seen("tail line 1"), "shell output");
    await until(() => seen("Showing the end of the output."), "truncated note");
    // A running task rereads with the version it has until the output moves on.
    await until(() => seen("tail line 2"), "tail refresh", 9000);
    const since = outputReads("task_4").some((r) => new URL(r.url).searchParams.get("since") === "tail-v1");
    await click(page.getByRole("button", { name: "Back to conversation" }).first());
    await until(async () => !(await visible(dialog)), "drawer closes again");
    return { workflow: true, drilled: true, older, crumb: true, tail: true, since };
  })();

  return {
    tasks,
    transcript: { prompt: true, reply: true, closing: true },
    group: true,
    steps: steps.length,
    expanded: openGap > closedGap + 40,
    collapsed: Math.abs((await gap()) - closedGap) <= 2,
    media,
  };
}

// Synthetic task output in the server's `TaskOutput` shapes.
const taskRow = (id, role, text) => ({ id, role, kind: "text", text, createdAt: "2026-12-08T17:00:00Z" });
function taskOutput(r) {
  const match = /^\/api\/agents\/proc_main\/tasks\/([^/]+)\/output$/.exec(r.path);
  if (!match) return null;
  const query = new URL(r.url).searchParams;
  switch (decodeURIComponent(match[1])) {
    case "task_3":
      return {
        format: "workflow",
        version: "wf-v1",
        workflow: {
          title: "Review swarm",
          status: "completed",
          phases: [{ index: 1, title: "Review", status: "completed" }],
          agents: [
            { id: "a1", label: "Reviewer", phaseIndex: 1, state: "completed", tokens: 1200,
              taskId: "wf_agent_1", inspectable: true, result: "Looks right" },
            { id: "a2", label: "Fixer", state: "pending", prompt: "Waiting on review" },
          ],
        },
      };
    case "wf_agent_1":
      if (query.get("cursor") === "1")
        return { format: "messages", version: "agent-v1", messages: [taskRow("s1", "user", "Subagent first prompt")] };
      if (query.get("since") === "agent-v1") return { format: "unchanged", version: "agent-v1" };
      return {
        format: "messages",
        version: "agent-v1",
        cursor: "1",
        messages: [taskRow("s2", "assistant", "Subagent newest reply")],
      };
    case "task_4": {
      const since = query.get("since");
      if (since === "tail-v2") return { format: "unchanged", version: "tail-v2" };
      if (since === "tail-v1")
        return { format: "text", version: "tail-v2", text: "tail line 1\ntail line 2", truncated: true };
      return { format: "text", version: "tail-v1", text: "\u001b[32mtail line 1\u001b[0m", truncated: true };
    }
    default:
      return { format: "missing" };
  }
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
      const output = taskOutput(r);
      if (output) return { json: output };
      const response = api(r);
      if (r.path === "/api/agents/proc_main/conversation") withImage(response.json);
      return response;
    };
  },
};
