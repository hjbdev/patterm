import assert from "node:assert/strict";

export default async function mobile({ client, button, click, until }) {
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
    await click(button(/^Project actions$/));
    await click(button(/^Snooze…/));
    await until(() => button(/^For 1 hour/).isVisible(), "phone snooze presets");
    await click(button(/^Close$/));
    await until(async () => !(await button(/^For 1 hour/).isVisible()), "cancel phone snooze");
  }
  return { thread: "Auth Token Migration", backToList: true };
}
mobile.options = { width: 390, height: 844, thread: false };
