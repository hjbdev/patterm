import assert from "node:assert/strict";

export default async function mobile({ client, button, click, until, backend, resize }) {
  const thread = button(/^(Has a question )?Auth Token Migration/);
  const projects = button(/^Back to Projects$/);
  const back = button(/^Back to (home|agents.*)$/);
  const project = button(/patterm-desktop/);
  // Vue starts at the project list. Rune restores the selected project.
  await until(
    async () => (await thread.isVisible()) || (await project.isVisible()),
    "mobile landing",
  );
  if (!(await thread.isVisible())) await click(project);
  await until(
    async () => (await projects.isVisible()) && (await thread.isVisible()),
    "project threads",
  );
  assert(!(await back.isVisible()));
  await click(thread);
  await until(
    async () =>
      (await back.isVisible()) &&
      !(await projects.isVisible()) &&
      (await button(/^Background tasks/).isVisible()),
    "single-pane conversation",
  );
  if (client === "vue") await back.click({ trial: true });
  await click(back);
  await until(
    async () => (await projects.isVisible()) && (await thread.isVisible()),
    "back to project threads",
  );
  assert(!(await back.isVisible()));
  if (client === "vue") await projects.click({ trial: true });
  await click(projects);
  await until(async () => (await project.isVisible()) && !(await projects.isVisible()), "back to projects");
  await click(project);
  await until(async () => (await thread.isVisible()) && (await projects.isVisible()), "reopen library");
  if (client === "rune") {
    const membership = () => backend.messages.filter(m => m.channel === "patterm:agent:subscribe" && m.args.process_id !== "proc_assistant").map(m => m.args);
    assert.deepEqual(membership().map(m => m.subscribed), [true, false]);
    const before = membership().length;
    await resize({ width: 1100, height: 844 });
    await until(() => membership()[before]?.subscribed, "desktop binds the selected conversation");
    await resize({ width: 390, height: 844 });
    await until(() => membership()[before + 1]?.subscribed === false, "phone library releases control");
    assert.equal(membership()[before + 1].process_id, membership()[before].process_id);
    await until(() => button(/^Project actions$/).isVisible(), "phone library restored");
    await click(button(/^Project actions$/));
    await click(button(/^Snooze…/));
    await until(() => button(/^For 1 hour/).isVisible(), "phone snooze presets");
    await click(button(/^Close$/));
    await until(async () => !(await button(/^For 1 hour/).isVisible()), "cancel phone snooze");
  }
  return { thread: "Auth Token Migration", backToList: true };
}
mobile.options = { width: 390, height: 844, thread: false };
