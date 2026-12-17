import { computed, watch, watchEffect } from 'vue';
import { useRoute, useRouter } from 'vue-router';
import { harnessApi } from '../api/client';
import type { LaunchAgent, LaunchedAgent } from '../api/generated/agents';
import { harnessLaunches, type HarnessLaunchInput } from '../lib/harnessLaunches';
import { useWorkbench } from './useWorkbench';

export function useHarnessLaunch() {
  const router = useRouter();
  const { projects, refresh } = useWorkbench();
  function hasSession(projectId: string, sessionId: string): boolean {
    return projects.value.some((project) => project.project.id === projectId
      && project.projectSessions.some((session) => session.id === sessionId));
  }
  // A launch response can arrive just before the workbench patch or read that
  // lists its session. Wait for whichever arrives first, so a slow workbench
  // read does not hold the launch screen after the agent exists.
  async function awaitSession(projectId: string, sessionId: string): Promise<void> {
    if (hasSession(projectId, sessionId)) return;
    await new Promise<void>((resolve) => {
      let settled = false;
      let stop = () => {};
      const finish = () => {
        if (settled) return;
        settled = true;
        stop();
        resolve();
      };
      stop = watch(projects, () => {
        if (hasSession(projectId, sessionId)) finish();
      }, { flush: 'sync' });
      // A read failure does not turn a successful native launch into a failed
      // one. The live workbench will catch up after reconnection.
      void refresh().catch(() => {}).finally(finish);
    });
  }
  function launchHarness(input: HarnessLaunchInput): void {
    // The desktop app's IPC serves launches until cutover. The browser's
    // typed route names the linked peer explicitly; the body still carries
    // the qualified target project and the reply's session ID is qualified.
    const launch = harnessLaunches.start(input, window.patterm.runtime === 'desktop'
      ? (args) => window.patterm.call('harness_launch', args) as Promise<LaunchedAgent>
      : (args) => harnessApi.launch(args as unknown as LaunchAgent, input.host));
    const from = router.currentRoute.value.fullPath;
    const opened = router.push({ name: 'launch', params: { projectId: input.projectId, launchId: launch.id } })
      .then((failure) => !failure, () => false);
    void launch.finished.then(async (sessionId) => {
      if (!sessionId) return;
      await awaitSession(input.projectId, sessionId);
      const shown = await opened;
      const route = router.currentRoute.value;
      const agent = { name: 'agent', params: { projectId: input.projectId, sessionId } };
      if (route.name === 'launch' && route.params.projectId === input.projectId && route.params.launchId === launch.id) {
        await router.replace(agent);
      } else if (!shown && route.fullPath === from) {
        // The launch view never opened, as when a redeploy removed its code
        // from under an open tab. Open the agent unless the user moved on.
        await router.push(agent);
      }
    }).catch(() => { /* Navigation failures never retry native launches. */ });
  }
  return { launchHarness };
}

export function useSelectedHarnessLaunch() {
  const route = useRoute();
  return computed(() => route.name === 'launch' ? harnessLaunches.launches.find((launch) =>
    launch.id === route.params.launchId && launch.input.projectId === route.params.projectId
  ) ?? null : null);
}

export function useProjectHarnessLaunches(projectId: () => string | null) {
  return useHarnessLaunchesFor(() => { const id = projectId(); return id ? [id] : []; });
}

// Launches still starting in any of these projects, in launch order.
export function useHarnessLaunchesFor(projectIds: () => readonly string[]) {
  const { projects } = useWorkbench();
  return computed(() => {
    const ids = new Set(projectIds());
    const sessions = new Set(projects.value.filter((project) => ids.has(project.project.id)).flatMap((project) => project.projectSessions.map((session) => session.id)));
    return harnessLaunches.launches.filter((launch) => ids.has(launch.input.projectId)
      && !(launch.state === 'ready' && launch.sessionId && sessions.has(launch.sessionId)));
  });
}

// Mounted once by the workbench. A successful launch can be observed only
// after reconnection; retire it then so an aged-out session cannot revive it.
export function useHarnessLaunchCleanup(): void {
  const route = useRoute();
  const { projects } = useWorkbench();
  watchEffect(() => {
    for (const launch of harnessLaunches.launches.slice()) {
      if (launch.state !== 'ready') continue;
      // Keep the selected placeholder until its navigation handoff finishes.
      if (route.name === 'launch' && route.params.launchId === launch.id) continue;
      if (projects.value.some((project) => project.project.id === launch.input.projectId
        && project.projectSessions.some((session) => session.id === launch.sessionId))) harnessLaunches.dismiss(launch.id);
    }
  });
}
