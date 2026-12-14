import assert from "node:assert/strict";

// A small synthetic file with a size both UIs render identically.
const FILE = {
  name: "parity-composer.txt",
  mimeType: "text/plain",
  buffer: Buffer.from("hello parity"),
};

/**
 * Composer editing and attachment parity, with no message sent.
 *
 * The draft is typed as two lines, a file is picked through the real file
 * chooser and uploaded through the fixture, the chip is removed, and the
 * draft must survive each step. Empty and filled drafts must gate Send the
 * same way in both clients.
 *
 * Then slash commands: a known `/name args` goes out once as
 * `patterm:agent:command` with its arguments literal, never as a prompt. Its
 * draft stays and Send is held until the agent answers. An unknown `/name`
 * goes out as an ordinary prompt with its text unchanged. Every reply comes
 * from this case's intercept; nothing reaches a real agent.
 *
 * Last, `/resume parity` opens the resume picker without sending anything. It
 * searches only this harness's resumable conversations in this project, and
 * choosing one resumes it from history, replacing this tab.
 */
export default async function test(app) {
  const { client, page, backend, button, click, until } = app;
  // Vue's Tiptap editor and Rune's mirrored textbox are addressed separately;
  // both expose the draft as their text. Rune switches between an a11y mirror
  // (unfocused) and the bridge's real textarea (focused), and clears the
  // textarea when focus moves to the attach button, so read whichever match
  // still carries the draft.
  const editor =
    client === "vue"
      ? page.locator("[data-patterm-integrated-input]")
      : page.locator('[data-rune-a11y] [aria-label="Message composer"]').first();
  const send = page.getByRole("button", { name: /^(Send message|Queue prompt)$/ }).first();

  await editor.waitFor({ state: "visible" });

  async function draft() {
    if (client === "vue") {
      return editor.evaluate((el) =>
        String(el.innerText ?? el.textContent ?? "")
          .replace(/\r/g, "")
          .trim(),
      );
    }
    const values = await page
      .locator(
        '[data-rune-a11y] [aria-label="Message composer"], textarea[aria-label="Message composer"], input[aria-label="Message composer"]',
      )
      .evaluateAll((els) =>
        els
          .map((el) =>
            String(el.value ?? el.textContent ?? "")
              .replace(/\r/g, "")
              .trim(),
          )
          .filter(Boolean),
      );
    return values[0] ?? "";
  }
  async function lines() {
    return (await draft())
      .split("\n")
      .map((line) => line.trim())
      .filter(Boolean);
  }
  async function sendBlocked() {
    return send.evaluate(
      (el) => el.disabled === true || el.getAttribute("aria-disabled") === "true",
    );
  }

  assert.equal(await draft(), "", `${client}: composer starts empty`);
  assert.equal(await sendBlocked(), true, `${client}: Send is disabled while the draft is empty`);

  const box = await editor.boundingBox();
  assert(box && box.width > 0 && box.height > 0, `${client}: composer has a hit target`);
  await page.mouse.click(box.x + box.width / 2, box.y + box.height / 2);
  await page.keyboard.type("parity line one");
  await page.keyboard.press("Shift+Enter");
  await page.keyboard.type("parity line two");
  await until(async () => (await lines()).length === 2, `${client}: two typed draft lines`);
  assert.deepEqual(
    await lines(),
    ["parity line one", "parity line two"],
    `${client}: Shift+Enter keeps both lines`,
  );
  await until(
    async () => !(await sendBlocked()),
    `${client}: Send is enabled once there is a draft`,
  );
  assert.equal(await sendBlocked(), false, `${client}: Send is enabled once there is a draft`);
  const staged = await draft();

  const [chooser] = await Promise.all([
    page.waitForEvent("filechooser"),
    click(button(/^Attach files/)),
  ]);
  await chooser.setFiles(FILE);

  const chip = page.getByText(FILE.name, { exact: true }).first();
  await until(() => chip.isVisible(), `${client}: attachment chip appears`);
  await until(
    () => backend.requests.some((call) => call.path === "/api/upload"),
    `${client}: file uploads`,
  );
  assert.equal(
    backend.requests.filter((call) => call.path === "/api/upload").length,
    1,
    `${client}: one file uploaded`,
  );
  await until(
    () => page.getByText("12 B", { exact: true }).first().isVisible(),
    `${client}: ready chip shows the file size`,
  );
  assert.equal(
    await page.getByText("12 B", { exact: true }).first().isVisible(),
    true,
    `${client}: ready chip shows the file size`,
  );
  assert.equal(await draft(), staged, `${client}: attaching keeps the typed draft`);
  assert.equal(await sendBlocked(), false, `${client}: Send stays enabled with a ready attachment`);

  await click(page.getByRole("button", { name: `Remove ${FILE.name}` }).first());
  await until(
    async () => (await page.getByText(FILE.name, { exact: true }).count()) === 0,
    `${client}: attachment chip removed`,
  );
  assert.deepEqual(
    await lines(),
    ["parity line one", "parity line two"],
    `${client}: removing the file keeps the draft`,
  );

  // Nothing may be sent: no agent send over the socket and no send request.
  const sends = backend.messages.filter((message) =>
    /agent:send/.test(message.channel ?? message.tool ?? ""),
  );
  assert.deepEqual(sends, [], `${client}: no message sent`);
  assert.equal(
    backend.requests.some((call) => call.method === "POST" && /\/send$/.test(call.path)),
    false,
    `${client}: no send request`,
  );

  // Answer commands and prompts here. A command's reply waits for `release`.
  const commands = [];
  const prompts = [];
  let release = null;
  backend.intercept = (msg, ws) => {
    const channel = msg.channel ?? msg.tool;
    const args = msg.args ?? msg.arguments ?? {};
    if (channel === "patterm:agent:command") {
      commands.push(args);
      release = () =>
        ws.send(JSON.stringify({ id: msg.id, ok: true, result: { delivery: "accepted" } }));
      return true;
    }
    if (channel === "patterm:agent:send") {
      prompts.push(args);
      ws.send(
        JSON.stringify({
          id: msg.id,
          ok: true,
          result: { delivery: "accepted", message_id: args.message_id },
        }),
      );
      return true;
    }
    return false;
  };

  // Rune's a11y mirror drops the composer's textbox while it is focused (its real text
  // input serves it), so reuse the box measured before the first focus. The composer
  // grows upward from a fixed bottom, so that centre stays inside the editor.
  async function retype(text) {
    await page.mouse.click(box.x + box.width / 2, box.y + box.height / 2);
    await page.keyboard.press("ControlOrMeta+a");
    await page.keyboard.press("Backspace");
    await until(async () => (await draft()) === "", `${client}: draft cleared before typing`);
    await page.keyboard.type(text);
    await until(async () => (await draft()) === text, `${client}: typed ${text}`);
  }

  const COMMAND = "/compact keep the parity notes";
  await retype(COMMAND);
  await page.keyboard.press("Enter");
  await until(() => commands.length === 1, `${client}: /compact reaches the socket`);
  assert.equal(commands[0].name, "compact", `${client}: command name`);
  assert.equal(commands[0].text, "keep the parity notes", `${client}: arguments stay literal`);
  assert.equal(typeof commands[0].process_id, "string", `${client}: command names its agent`);
  assert.equal(prompts.length, 0, `${client}: a command is not sent as a prompt`);

  // Held reply: the draft stays and Send waits.
  await page.waitForTimeout(300);
  assert.equal(await draft(), COMMAND, `${client}: draft kept while the command is pending`);
  const sending = page.getByRole("button", { name: /^(Sending|Send message|Queue prompt)$/ }).first();
  assert.equal(
    await sending.evaluate(
      (el) => el.disabled === true || el.getAttribute("aria-disabled") === "true",
    ),
    true,
    `${client}: Send is held while the command is pending`,
  );
  await page.keyboard.press("Enter");
  await page.waitForTimeout(300);
  assert.equal(commands.length, 1, `${client}: Enter while pending sends nothing more`);

  release();
  await until(async () => (await draft()) === "", `${client}: acceptance clears the draft`);
  assert.equal(commands.length, 1, `${client}: the command went out once`);

  // An unknown name is an ordinary prompt with its text unchanged.
  const LITERAL = "/compactly keep this literal";
  await retype(LITERAL);
  await page.keyboard.press("Enter");
  await until(() => prompts.length === 1, `${client}: unknown slash text is sent as a prompt`);
  assert.equal(prompts[0].text, LITERAL, `${client}: prompt text is literal`);
  assert.equal(commands.length, 1, `${client}: no command for an unknown name`);

  // `/resume parity`: Patterm's own command opens a scoped picker; the agent gets nothing.
  await until(async () => (await draft()) === "", `${client}: the prompt left the draft`);
  await retype("/resume parity");
  await page.keyboard.press("Enter");
  const searches = () =>
    backend.requests.filter((call) => call.path === "/api/projects/proj_patterm/history/search");
  await until(() => searches().length >= 1, `${client}: /resume searches history`);
  for (const call of searches()) {
    const params = new URL(call.url).searchParams;
    assert.equal(params.get("provider"), "claude", `${client}: search keeps to this harness`);
    assert.equal(params.get("resumable"), "true", `${client}: search keeps to resumable conversations`);
  }
  assert.equal(
    new URL(searches().at(-1).url).searchParams.get("query"),
    "parity",
    `${client}: /resume's argument is the query`,
  );
  assert.equal(commands.length, 1, `${client}: /resume is not sent to the agent`);
  assert.equal(prompts.length, 1, `${client}: /resume is not a prompt`);
  const target = page.getByRole("option", { name: /Parity resume target/ }).first();
  await until(() => target.isVisible(), `${client}: the match is listed`);
  await click(target);
  const resumes = () =>
    backend.requests.filter((call) => call.method === "POST" && call.path === "/api/history/resume");
  await until(() => resumes().length === 1, `${client}: choosing a conversation resumes it`);
  const [resumed] = resumes();
  assert.equal(resumed.body?.conversation_id, "conv_parity_resume", `${client}: resumes the chosen conversation`);
  assert.equal(resumed.body?.project_id, "proj_patterm", `${client}: resumes in this project`);
  assert.equal(resumed.body?.replace_process_id, "proc_main", `${client}: replaces this tab`);
  await until(async () => !(await target.isVisible()), `${client}: the picker closes`);
  backend.intercept = undefined;

  return {
    lines: 2,
    attachment: "ready",
    removed: true,
    sendBlockedWhenEmpty: true,
    command: { name: "compact", text: "keep the parity notes", held: true, once: true },
    literalPrompt: true,
    resume: { scoped: true, replaced: "proc_main" },
  };
}

// The fixture has no upload store, so answer the one upload this case makes.
test.options = {
  setup(backend) {
    const api = backend.api;
    backend.api = async (call) => {
      if (call.path === "/api/upload")
        return { status: 200, json: { path: "/uploads/parity-composer.txt" } };
      // The resume picker's synthetic history: one resumable Claude conversation.
      if (
        call.path === "/api/projects/proj_patterm/history" ||
        call.path === "/api/projects/proj_patterm/history/search"
      )
        return {
          status: 200,
          json: {
            semantic: false,
            conversations: [
              {
                id: "conv_parity_resume",
                provider: "claude",
                providerConversationId: "native_parity",
                processId: "proc_parity_old",
                title: "Parity resume target",
                cwd: "/srv/parity",
                updatedAt: "2026-12-01T10:00:00.000Z",
                importedAt: "2026-12-01T10:00:00.000Z",
                messageCount: 3,
                status: "completed",
                match: { messageId: null, preview: "parity notes", semantic: false },
              },
            ],
          },
        };
      if (call.method === "POST" && call.path === "/api/history/resume")
        return {
          status: 200,
          json: {
            session_id: "sess_main",
            process_id: "proc_main",
            harness: "claude",
            name: "Main",
            replaced_process_id: null,
          },
        };
      return api(call);
    };
  },
};
