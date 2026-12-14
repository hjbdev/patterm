import assert from "node:assert/strict";
import { writeFile } from "node:fs/promises";

export async function tray({ page, button, click, until }) {
  const panel = button(/^Mark all read/);
  const add = button(/^Add .*worktree/);
  await click(button(/^Notifications/));
  await until(() => panel.isVisible(), "open notification tray");
  await click(add);
  await until(
    async () => (await add.getAttribute("aria-expanded")) === "true",
    "one-click switch to Add",
  );
  await until(async () => !(await panel.isVisible()), "notification tray dismissed", 1800);
  return { tray: false, add: true };
}

export async function tasks({ client, page, button, click, until }) {
  const trigger = button(/^Background tasks/);
  const region = page.getByRole("region", { name: "Background tasks" });
  await click(trigger);
  await until(async () => (await region.boundingBox())?.height >= 179, "five expanded tasks");
  // Wait for the shelf to finish its spring before sampling the raster.
  await page.waitForTimeout(400);
  const { x, y, width, height } = await region.boundingBox();
  assert(Math.abs(height - 181) <= 2, "five rows and trigger fit the shelf");
  const clip = { x: x + 115, y: Math.round(y), width: Math.floor(width - 215), height: 140 };
  const image = await page.screenshot({ clip });
  if (process.env.ARTIFACTS)
    await writeFile(process.env.ARTIFACTS + "/" + client + "-tasks.png", image);
  const bands = await page.evaluate(async (data) => {
    const bitmap = await createImageBitmap(
      new Blob([Uint8Array.from(atob(data), (c) => c.charCodeAt(0))], { type: "image/png" }),
    );
    const canvas = new OffscreenCanvas(bitmap.width, bitmap.height);
    const ctx = canvas.getContext("2d");
    ctx.drawImage(bitmap, 0, 0);
    const pixels = ctx.getImageData(0, 0, bitmap.width, bitmap.height).data;
    const bands = Array(5).fill(0);
    for (let y = 0; y < bitmap.height; y++) {
      let ink = 0;
      for (let x = 0; x < bitmap.width; x++) if (pixels[(y * bitmap.width + x) * 4] > 90) ink++;
      if (ink >= 4) bands[Math.floor(y / 28)]++;
    }
    return bands;
  }, image.toString("base64"));
  console.log(client, "task text heights", bands);
  assert(
    bands.every((n) => n >= 6 && n <= 16),
    "expected a single visible text line per 28px row: " + bands,
  );
  return { lines: bands.length };
}

// Start on the landing page to exercise Vue's hand-off between composer instances.
export async function arrival({ client, button, page, click, until }) {
  await click(
    client === "vue"
      ? button(/^Working,.*Rune Frontend Rewrite/)
      : page.getByText("Rune Frontend Rewrite", { exact: true }).first(),
  );
  await until(() => button(/^Background tasks/).isVisible(), "thread on arrival");
  await until(() => button(/^Attach files/).isVisible(), "composer on arrival");
  return { thread: true, composer: true };
}
arrival.options = { thread: false };

export async function voice({ page, button, click, until, backend }) {
  const count = () => page.evaluate(() => window.fixtureMedia);
  assert.deepEqual(await count(), { capture: 0, peers: 0 });
  await click(button(/^Assistant/));
  await click(button(/^Voice call$/));
  await until(async () => (await count()).capture === 1, "permission request");
  await until(() => page.getByText(/microphone/i).last().isVisible(), "microphone error");
  assert.deepEqual(await count(), { capture: 1, peers: 0 });
  await click(button(/^Try again$/));
  await until(async () => (await count()).capture === 2, "one fresh permission request");
  await until(() => button(/^Try again$/).isVisible(), "retry after denial");
  assert.deepEqual(await count(), { capture: 2, peers: 0 });
  assert(!backend.requests.some(r => r.path !== "/api/bots/voice/stop" && r.method !== "GET" && /voice|realtime/.test(r.path)));
  assert(!backend.messages.some(m => /voice|realtime|:send$/.test(m.channel)));
  return { denied: true, connected: false };
}

voice.options = {
  setup(backend) {
    const api = backend.api;
    backend.api = r => {
      const response = api(r);
      if (r.path === "/api/bots/voice/stop") return { json: { ok: true } };
      if (r.path === "/api/bots/state") {
        response.json.bots.find(b => b.bot_id === "assistant").voice.available = true;
      }
      if (r.path === "/api/settings/bots") {
        const bot = response.json.bots.find(b => b.id === "assistant");
        bot.harness = "codex";
        bot.voice.enabled = true;
      }
      if (r.path === "/api/bots/assistant/state") response.json.voice.available = true;
      return response;
    };
  },
};

export async function permission({ client, page, button, click, until, backend }) {
  const replies = () => backend.messages.filter(m => m.channel === "patterm:agent:permission");
  const deny = button(/^Deny$/);
  await until(() => deny.isVisible(), "approval card");
  assert(await button(/^Allow once$/).isVisible());
  assert(!(await button(/^Always allow$/).isVisible()), "no persistent grant offered");
  await page.keyboard.press("Escape");
  assert(await deny.isVisible());
  assert.equal(replies().length, 0);
  if (client === "vue") await deny.click({ trial: true });
  await click(deny);
  await until(() => replies().length, "denial sent");
  assert.equal(replies().length, 1);
  const { process_id, request_id, reply } = replies()[0].args;
  assert.deepEqual([process_id, request_id, reply], ["proc_main", "fixture-permission", "reject"]);
  assert(!backend.messages.some(m => m.channel === "patterm:agent:send"));
  return { denied: true };
}

permission.options = {
  setup(backend) {
    const original = backend.conversation;
    let answered = false;
    function withPermission(conversation) {
      if (conversation.processId !== "proc_main") return conversation;
      if (answered) {
        conversation.snapshot.revision++;
        return conversation;
      }
      conversation.snapshot.permissions = [{
        id: "fixture-permission", action: "read", resources: ["fixture.txt"], once: true, always: false,
      }];
      return conversation;
    }
    backend.conversation = id => withPermission(original(id));
    const api = backend.api;
    backend.api = r => {
      const response = api(r);
      if (r.path === "/api/agents/proc_main/conversation") withPermission(response.json);
      return response;
    };
    backend.intercept = (m, ws) => {
      if (m.channel !== "patterm:agent:permission") return false;
      answered = true;
      ws.send(JSON.stringify({ id: m.id, ok: true, result: { ok: true } }));
      return true;
    };
  },
};

export async function waiting(app) {
  const { button, click, until, backend } = app;
  const thread = app.client === "vue" ? button(/Rune Frontend Rewrite/) : app.page.getByText("Rune Frontend Rewrite", { exact: true }).first();
  await until(async () => (await thread.isVisible()) || (await button(/patterm-desktop/).isVisible()), "phone home");
  if (!(await thread.isVisible())) await click(button(/patterm-desktop/));
  await click(thread);
  await permission(app);
  await click(button(/^Next waiting: Auth Token Migration/));
  await until(() => backend.messages.some(m => m.channel === "patterm:agent:subscribe" &&
    m.args.process_id === "proc_waiting" && m.args.subscribed), "next waiting subscription");
  await until(async () => !(await button(/^Next waiting/).isVisible()), "next thread clears answered state");
  return { next: "proc_waiting" };
}
waiting.options = { ...permission.options, width: 390, height: 844, thread: false };

const cursor = "fixture:older/1?test";
const olderPath = "/api/agents/proc_main/older";

export async function earlier({ page, backend, until, click, button }) {
  const calls = () => backend.requests.filter(r => r.path === olderPath);
  await until(async () => calls().length || await button("Load earlier messages").isVisible(), "history cursor");
  if (!calls().length) await click(button("Load earlier messages"));
  await until(async () => await page.getByText("Earlier fixture turn").isVisible(), "earlier row");
  assert.deepEqual(calls().map(r => new URL(r.url).searchParams.get("cursor")), [cursor]);
  assert.equal(await page.getByText("Align the Rune sidebar hover").count(), 1);
  return { earlier: true, requests: 1 };
}
earlier.options = {
  setup(backend) {
    const { conversation, api } = backend;
    function paged(c) {
      if (c.processId === "proc_main") c.snapshot.historyCursor = cursor;
      return c;
    }
    backend.conversation = id => paged(conversation(id));
    backend.api = r => {
      if (r.path === olderPath) {
        const first = conversation("proc_main").snapshot.messages[0];
        return { json: { messages: [{ ...first, id: "old-1", text: "Earlier fixture turn" }, first], cursor: null } };
      }
      const response = api(r);
      if (r.path === "/api/agents/proc_main/conversation") paged(response.json);
      return response;
    };
  },
};

// A bot's approval and choice form, answered only after an explicit Take control.
export async function bot({ page, button, click, until, backend }) {
  const sent = (channel) => backend.messages.filter((m) => m.channel === channel);
  await click(button(/^Assistant/));
  const take = button(/^Take control$/);
  const deny = button(/^Deny$/);
  await until(() => take.isVisible(), "observer banner");
  await until(() => deny.isVisible(), "bot approval card");
  assert(await button(/^Allow once$/).isVisible());
  assert(!(await button(/^Always allow$/).isVisible()), "no persistent grant offered");
  assert(await deny.isDisabled(), "an observer cannot answer");
  assert.equal(sent("patterm:terminal:take-control").length, 0, "no automatic claim");
  await click(take);
  await until(async () => !(await take.isVisible()), "control taken");
  assert.equal(sent("patterm:terminal:take-control").length, 1);
  assert.equal(sent("patterm:terminal:take-control")[0].args.process_id, "proc_assistant");
  await click(deny);
  await until(() => sent("patterm:agent:permission").length, "denial sent");
  const { process_id, request_id, reply } = sent("patterm:agent:permission")[0].args;
  assert.deepEqual([process_id, request_id, reply], ["proc_assistant", "bot-permission", "reject"]);
  await until(async () => !(await deny.isVisible()), "approval answered");
  await click(page.getByRole("radio", { name: "Blue" }).first());
  await click(button(/^Send answer$/));
  await until(() => sent("patterm:agent:form").length, "form sent");
  const form = sent("patterm:agent:form")[0].args;
  assert.deepEqual(
    [form.process_id, form.form_id, form.action, form.answer],
    ["proc_assistant", "bot-form", "accept", { colour: "blue" }],
  );
  assert.equal(sent("patterm:agent:permission").length, 1, "one reply, never replayed");
  assert.equal(sent("patterm:terminal:take-control").length, 1);
  assert(!backend.messages.some((m) => /:(interrupt|restart)$/.test(m.channel)));
  return { claimed: 1, denied: true, form: "blue" };
}

bot.options = {
  setup(backend) {
    const answered = new Set();
    let controlling = false;
    function withRequests(conversation) {
      if (conversation.processId !== "proc_assistant") return conversation;
      const snapshot = conversation.snapshot;
      snapshot.queue ??= [];
      snapshot.permissions = answered.has("bot-permission") ? [] : [{
        id: "bot-permission", action: "Run the fixture script", resources: ["fixture.sh"],
        command: "sh fixture.sh", once: true, always: false,
      }];
      snapshot.forms = answered.has("bot-form") ? [] : [{
        id: "bot-form", title: "Colour", declinable: true,
        fields: [{
          key: "colour", type: "string", title: "Colour", description: "Which colour should the bot use?",
          required: true, custom: false, when: [],
          options: [{ value: "red", label: "Red" }, { value: "blue", label: "Blue" }],
        }],
      }];
      return conversation;
    }
    const original = backend.conversation;
    backend.conversation = (id) => withRequests(original(id));
    const api = backend.api;
    backend.api = (r) => {
      const response = api(r);
      if (r.path === "/api/agents/proc_assistant/conversation") withRequests(response.json);
      return response;
    };
    const ack = (ws, m, result) => ws.send(JSON.stringify({ id: m.id, ok: true, result }));
    backend.intercept = (m, ws) => {
      const args = m.args ?? m.arguments ?? {};
      if (args.process_id !== "proc_assistant") return false;
      switch (m.channel) {
        case "patterm:agent:subscribe":
          ack(ws, m, {
            controlling: args.subscribed && controlling,
            conversation: args.snapshot === false || !args.subscribed ? undefined : backend.conversation(args.process_id),
          });
          return true;
        case "patterm:terminal:subscribe":
          ack(ws, m, { ok: true, process_id: args.process_id, controlling: args.subscribed && controlling });
          return true;
        case "patterm:terminal:take-control":
          controlling = true;
          ws.send(JSON.stringify({ event: "terminal-control", payload: { processId: args.process_id, controlling: true } }));
          ack(ws, m, { ok: true });
          return true;
        case "patterm:agent:permission":
          answered.add(args.request_id);
          ack(ws, m, { ok: true });
          return true;
        case "patterm:agent:form":
          answered.add(args.form_id);
          ack(ws, m, { ok: true });
          return true;
        default:
          return false;
      }
    };
  },
};
