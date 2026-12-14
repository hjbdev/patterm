import assert from "node:assert/strict";

// The sidebar heading opens its view options menu in both builds. These checks
// pin the dismissal behaviour around it: Escape closes it, a choice inside
// toggles without closing, and an outside press dismisses it.
export default async function overlays({ client, backend, page, button, click, until }) {
  const trigger = button(/: view options$/);
  const option = (name) => page.getByRole("menuitemcheckbox", { name }).first();
  const sort = option("Sort by recent activity");
  const region = page.getByRole("region", { name: "Background tasks" });

  const child = button(/^Close Penpot Design System Audit/);
  assert(!(await child.isVisible()));
  await click(button(/^Show 2 subagents/));
  await until(() => child.isVisible(), "expand subagents");
  await click(button(/^Hide 2 subagents/));
  await until(async () => !(await child.isVisible()), "collapse subagents");

  const actions = page.getByRole(client === "vue" ? "menu" : "dialog", {
    name: /^(Actions for patterm-desktop|Project actions)/,
  });
  await click(button(/^(Actions for patterm-desktop|Project actions)/));
  await until(() => actions.isVisible(), "project actions");
  await page.keyboard.press("Escape");
  await until(async () => !(await actions.isVisible()), "Escape closes project actions");

  const projectAction = async (choice) => {
    await click(button(/^(Actions for patterm-desktop|Project actions)/));
    await click(page.getByRole("menuitem", { name: choice }));
  };
  await projectAction(/^Remove/);
  const remove = page.getByRole("dialog", { name: /^Remove patterm-desktop/ });
  await click(remove.getByRole("button", { name: "Cancel" }));
  await until(async () => !(await remove.isVisible()), "cancel project removal");
  assert(!backend.requests.some(r => r.method === "DELETE"));

  await projectAction(/^Rename/);
  const rename = page.getByRole("dialog", { name: "Rename project" });
  await click(rename.getByRole("textbox", { name: "Project name" }));
  await page.keyboard.press("Control+a");
  await page.keyboard.type("  Fixture project  ");
  const path = "/api/projects/proj_patterm/name";
  const api = backend.api;
  backend.api = r => r.path === path
    ? { status: 409, json: { error: "Name already taken", message: "Name already taken" } }
    : api(r);
  await click(rename.getByRole("button", { name: "Save" }));
  await until(() => backend.requests.some(r => r.path === path), "rename submitted");
  await until(() => rename.getByText(/Name already taken/).isVisible(), "rename failure visible");
  const writes = backend.requests.filter(r => r.path === path);
  assert.deepEqual(writes.map(r => [r.method, r.body]), [["PUT", { name: "Fixture project" }]]);
  await page.keyboard.press("Escape");
  await until(async () => !(await rename.isVisible()), "Escape cancels rename");
  backend.api = api;

  const projectPath = "/api/projects/proj_patterm";
  backend.api = r => {
    if (r.path === projectPath + "/logo-candidates") return { json: { candidates: [] } };
    if (r.path === projectPath + "/logo") return {
      json: { id: "proj_patterm", kind: "workspace", path: "/fixture",
        name: "patterm-desktop", logo: r.body.logo },
    };
    return api(r);
  };
  await projectAction(/^Change logo/);
  await until(() => page.getByText(/^No favicon/).isVisible(), "empty logo candidates");
  const chooser = page.waitForEvent("filechooser");
  await click(button(/^Upload image/));
  await (await chooser).setFiles({
    name: "logo.svg", mimeType: "image/svg+xml",
    buffer: Buffer.from('<svg xmlns="http://www.w3.org/2000/svg" width="32" height="16"><rect width="32" height="16" fill="red"/></svg>'),
  });
  const put = await until(() => backend.requests.find(r => r.path === projectPath + "/logo"), "save raster logo");
  assert.equal(put.method, "PUT");
  assert(put.body.logo.startsWith("data:image/png;base64,"));
  const bytes = Buffer.from(put.body.logo.split(",")[1], "base64");
  assert.deepEqual([bytes.readUInt32BE(16), bytes.readUInt32BE(20)], [64, 64]);
  await until(async () => !(await button(/^Upload image/).isVisible()), "logo dialog closed");
  backend.api = api;

  const confirm = page.getByRole("dialog", { name: /^Close Rune Frontend Rewrite/ });
  const closeThread = button(/^Close Rune Frontend Rewrite/);
  for (const dismiss of ["Escape", "Cancel"]) {
    if (client === "vue") await button(/^Working.*Rune Frontend Rewrite/).hover();
    await click(closeThread);
    await until(() => confirm.isVisible(), "close confirmation");
    if (dismiss === "Escape") await page.keyboard.press("Escape");
    else await click(confirm.getByRole("button", { name: "Cancel" }));
    await until(async () => !(await confirm.isVisible()), dismiss + " leaves thread open");
    assert(await button(/^Background tasks/).isVisible());
  }

  const palette = page.getByRole("dialog", { name: "Search or jump to" });
  await page.keyboard.press("Control+k");
  await until(() => palette.isVisible(), "keyboard opens command palette");
  await page.keyboard.type("Auth Token");
  await until(() => palette.getByText(/Auth Token Migration/).first().isVisible(), "filter commands");
  await page.keyboard.press("ArrowDown");
  await page.keyboard.press("ArrowUp");
  await page.keyboard.press("Escape");
  await until(async () => !(await palette.isVisible()), "Escape closes command palette");

  const chips = [/^2 worktrees/, /^2 todos/, /^1 scratchpad/, /^2 subagents/, /^Add .*worktree/, /switch project$/];
  const expanded = async (chip) => await chip.getAttribute("aria-expanded") === "true";
  for (const name of chips) {
    const chip = button(name);
    await click(chip);
    await until(() => expanded(chip), "open " + name);
    await page.keyboard.press("Escape");
    await until(async () => !(await expanded(chip)), "Escape closes " + name);
    await click(chip);
    await until(() => expanded(chip), "reopen " + name);
    const bell = button(/^Notifications/);
    await click(bell);
    await until(async () => !(await expanded(chip)) && await button(/^Mark all read/).isVisible(),
      "one press switches to notifications from " + name);
    await page.keyboard.press("Escape");
    await until(async () => !(await button(/^Mark all read/).isVisible()), "close tray");
  }

  // Escape closes the menu and leaves its heading in place.
  await click(trigger);
  await until(() => sort.isVisible(), "view options open");
  await page.keyboard.press("Escape");
  await until(async () => !(await sort.isVisible()), "Escape dismisses view options");
  assert(await trigger.isVisible(), "the heading stays after Escape");

  // A choice inside toggles and leaves the menu open for another.
  await click(trigger);
  await until(() => sort.isVisible(), "view options reopen");
  const before = await sort.getAttribute("aria-checked");
  await click(sort);
  await until(
    async () => (await sort.getAttribute("aria-checked")) !== before,
    "inside choice toggles",
  );
  assert(await sort.isVisible(), "inside choice keeps the menu open");
  await page.keyboard.press("Escape");
  await until(async () => !(await sort.isVisible()), "Escape after inside choice");

  // Vue uses a modal DropdownMenu here. Rune deliberately permits one-click switching.
  // The target is located before opening because a menu makes the rest of the
  // page unavailable to role queries while it is open.
  const shelf = button(/^Background tasks/);
  const shelfBox = await shelf.boundingBox();
  assert(shelfBox?.width && shelfBox?.height, "missing Background tasks hit target");
  await click(trigger);
  await until(() => sort.isVisible(), "view options reopen for outside press");
  await page.waitForFunction(
    () =>
      new Promise((resolve) =>
        requestAnimationFrame(() => requestAnimationFrame(() => resolve(true))),
      ),
  );
  await page.mouse.click(shelfBox.x + shelfBox.width / 2, shelfBox.y + shelfBox.height / 2);
  await until(async () => !(await sort.isVisible()), "outside press dismisses view options");
  if (client === "vue") {
    await until(() => shelf.isVisible(), "underlying controls available after dismissal");
    assert.equal(
      await shelf.getAttribute("aria-expanded"),
      "false",
      "Vue modal consumed the first click",
    );
    await click(shelf);
  }
  await until(async () => (await region.boundingBox())?.height > 100, "task shelf opened");

  // The tray counts every unread record on the server, not just its first page,
  // pages older records in by cursor as the list scrolls, and a row reads itself
  // and opens the page its URL names.
  const bell = button(/^Notifications/);
  await until(() => button(/^Notifications, 45 unread$/).isVisible(), "server unread count");
  const row = (i) => button(new RegExp("^Fixture notice " + String(i).padStart(2, "0")));
  // Tray reads only: Vue's agent digests also list a project's notifications.
  const pages = () => backend.requests
    .filter((r) => r.method === "GET" && r.path === "/api/notifications")
    .map((r) => new URL(r.url).searchParams)
    .filter((q) => q.get("include_resolved") === "true");
  await click(bell);
  await until(() => row(0).isVisible(), "first notification page");
  assert(pages().length && pages().every((q) => q.get("limit") === "30" && !q.has("project_id")));
  const first = await row(0).boundingBox();
  await page.mouse.move(first.x + first.width / 2, first.y + first.height / 2);
  await until(async () => {
    await page.mouse.wheel(0, 1200);
    return pages().some((q) => q.get("cursor") === NOTICE_CURSOR);
  }, "older page requested by cursor");
  await until(async () => {
    await page.mouse.wheel(0, 1200);
    return row(44).isVisible();
  }, "older page shown");
  assert.equal(pages().filter((q) => q.get("cursor") === NOTICE_CURSOR).length, 1, "one request per page");

  const subscribed = () => backend.messages.filter((m) =>
    (m.channel ?? m.tool) === "patterm:agent:subscribe" && (m.args ?? m.arguments)?.process_id === "proc_waiting").length;
  const opened = subscribed();
  await click(row(44));
  await until(async () => !(await button(/^Mark all read/).isVisible()), "opening a row closes the tray");
  await until(() => backend.requests.some((r) => r.path === "/api/notifications/read"
    && JSON.stringify(r.body?.ids) === JSON.stringify(["fx_44"])), "row read");
  await until(() => subscribed() > opened, "row opens its agent");
  assert(backend.messages.some((m) => (m.channel ?? m.tool) === "patterm:presence:update"), "presence reported");

  await click(bell);
  await click(button(/^Mark all read/));
  await until(() => backend.requests.some((r) => r.path === "/api/notifications/read" && r.body?.all === true),
    "mark all read");
  await page.keyboard.press("Escape");

  return { escape: true, inside: true, outside: true, tray: true };
}

// Synthetic notifications past one page: 45 unread on the server, listed 30 at a time.
const NOTICE_CURSOR = "fixture-cursor-2";
const notice = (i) => ({
  id: "fx_" + i,
  project_id: "proj_patterm",
  process_id: "proc_waiting",
  session_id: "sess_waiting",
  source: "integrated",
  kind: i % 3 ? "turn_finished" : "attention",
  urgency: "normal",
  delivery: "in_app",
  held: false,
  audience: "user",
  routed_to_process_id: null,
  title: "Fixture notice " + String(i).padStart(2, "0"),
  body: "",
  occurrences: 1,
  created_at: "2026-12-10T12:00:00.000Z",
  updated_at: "2026-12-10T12:00:00.000Z",
  read_at: null,
  resolved_at: null,
  url: "/projects/proj_patterm/agents/sess_waiting",
  project_name: "patterm-desktop",
  process_name: "Auth Token Migration",
});

overlays.options = {
  setup(backend) {
    const base = backend.api;
    backend.api = (req) => {
      const query = new URL(req.url).searchParams;
      // The tray's list; project digests (`project_id`) keep the shared fixture.
      if (req.method === "GET" && req.path === "/api/notifications" && query.get("include_resolved") === "true") {
        const later = query.get("cursor") === NOTICE_CURSOR;
        const ids = later ? [30, 45] : [0, 30];
        const items = Array.from({ length: ids[1] - ids[0] }, (_, k) => notice(ids[0] + k));
        return { status: 200, json: { items, total: 45, next_cursor: later ? null : NOTICE_CURSOR } };
      }
      if (req.method === "GET" && req.path === "/api/notifications/state")
        return { status: 200, json: { unread: [{
          process_id: "proc_waiting", project_id: "proj_patterm", count: 45,
          urgency: "normal", snoozed: false, preview: null,
        }] } };
      return base(req);
    };
  },
};
