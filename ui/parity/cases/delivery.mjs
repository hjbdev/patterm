import assert from "node:assert/strict";

// A prompt whose acknowledgement never arrives: the simulated socket drops the
// reply and then closes. The client cannot know whether the agent admitted the
// prompt, so it must keep it flagged, ask the (stubbed) delivery endpoint, and
// never replay the mutating send when it reconnects on its own.
const TEXT = "parity interrupted send";

export default async function test(app) {
  const { client, page, backend, click, until } = app;
  const editor =
    client === "vue"
      ? page.locator("[data-patterm-integrated-input]")
      : page.locator('[data-rune-a11y] [aria-label="Message composer"]').first();
  const send = page.getByRole("button", { name: /^(Send message|Queue prompt)$/ }).first();
  const uncertain = page
    .getByText(client === "vue" ? "Delivery uncertain" : "Unconfirmed", { exact: false })
    .first();
  const disabled = (locator) =>
    locator.evaluate((el) => el.disabled === true || el.getAttribute("aria-disabled") === "true");

  await editor.waitFor({ state: "visible" });
  const box = await editor.boundingBox();
  assert(box && box.width > 0 && box.height > 0, `${client}: composer has a hit target`);
  await page.mouse.click(box.x + box.width / 2, box.y + box.height / 2);
  await page.keyboard.type(TEXT);
  await until(async () => !(await disabled(send)), `${client}: Send enabled for the draft`);

  // Drop the ack for the send only and sever the transport. Every other socket
  // message still goes through the fixture's normal replies.
  const sends = [];
  backend.intercept = (msg, ws) => {
    if ((msg.channel ?? msg.tool) !== "patterm:agent:send") return false;
    sends.push(msg.args ?? msg.arguments ?? {});
    ws.close();
    return true;
  };
  const socketsBefore = backend.sockets.length;

  await click(send);
  await until(() => sends.length === 1, `${client}: send reaches the socket`);
  const [outgoing] = sends;
  assert.equal(
    typeof outgoing.message_id,
    "string",
    `${client}: send carries a retry-safe message id`,
  );
  assert.equal(outgoing.text, TEXT, `${client}: send carries the draft text`);

  // The lost reply is ambiguous: the prompt stays visible and flagged rather
  // than becoming a retryable failure.
  await until(
    () => uncertain.isVisible(),
    `${client}: interrupted send stays delivery uncertain`,
    4000,
  );
  const checks = () => backend.requests.filter((call) => call.path.endsWith("/delivery"));
  await until(() => checks().length >= 1, `${client}: uncertain send checks its delivery`, 6000);
  assert(
    checks().every(
      (call) => new URL(call.url).searchParams.get("message_id") === outgoing.message_id,
    ),
    `${client}: delivery check names this message`,
  );
  assert.equal(
    await uncertain.isVisible(),
    true,
    `${client}: unknown delivery keeps the prompt flagged`,
  );

  // The transport reconnects on its own, and reconnecting must not replay the
  // send that the server may already have admitted.
  await until(
    () => backend.sockets.length > socketsBefore,
    `${client}: reconnects after the dropped socket`,
    10000,
  );
  await page.waitForTimeout(700);
  assert.equal(sends.length, 1, `${client}: reconnect does not resend the prompt`);
  assert.equal(
    backend.messages.filter((msg) => (msg.channel ?? msg.tool) === "patterm:agent:send").length,
    1,
    `${client}: exactly one send over the socket`,
  );
  assert.equal(
    await uncertain.isVisible(),
    true,
    `${client}: unknown delivery still visible after reconnect`,
  );

  return { sends: 1, uncertain: true, reconnected: true, delivery: "unknown", duplicates: 0 };
}

test.options = {
  setup(backend) {
    const api = backend.api;
    backend.api = async (call) => {
      // Absence of evidence: the stubbed server cannot confirm admission.
      if (call.path.endsWith("/delivery")) return { status: 200, json: { state: "unknown" } };
      return api(call);
    };
  },
};
