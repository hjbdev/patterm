import { shallowReactive } from 'vue';
import { harnessLabel } from './harnessLabels';
import type { ComposerChip } from './composerDocument';
import type { LaunchAgent, LaunchedAgent } from '../api/generated/agents';
import type { HarnessId } from '../api/generated/harnesses';

export interface HarnessLaunchInput {
  projectId: string;
  targetProjectId: string;
  harness: string;
  preset?: string;
  // Override the preset's model and reasoning for this launch only.
  model?: string;
  reasoning?: string;
  worktreeId?: string;
  host?: string;
  // Sent as the agent's first message once it is ready.
  initialPrompt?: string;
  // Uploaded files sent with the first message.
  initialAttachments?: Array<{ path: string; name: string; mime: string }>;
  // The composer draft and storage key the first message came from, with its
  // mention chips, which dismissing a failed launch puts back. Never sent to the backend.
  initialDraft?: { text: string; chips: ComposerChip[] };
  initialDraftKey?: string;
}

export interface HarnessLaunch {
  id: string;
  input: HarnessLaunchInput;
  state: 'starting' | 'ready' | 'failed';
  sessionId?: string;
  error?: string;
}

export function harnessLaunchLabel(launch: HarnessLaunch): string {
  const name = harnessLabel(launch.input.harness);
  return launch.state === 'failed' ? `${name} · Launch failed` : `Starting ${name}…`;
}

// Temporary renderer records, not processes or sessions. Native launch and
// registration still belong to the backend. Never persist or replay requests.
const launches = shallowReactive<HarnessLaunch[]>([]);
// Agents launched with a first message. Their conversation is about to start,
// so they skip the empty conversation's centred composer.
const promptedSessions = new Set<string>();
let sequence = 0;
function update(id: string, fields: Partial<HarnessLaunch>): void {
  const index = launches.findIndex((launch) => launch.id === id);
  if (index >= 0) launches[index] = { ...launches[index]!, ...fields };
}
function start(input: HarnessLaunchInput, call: (args: LaunchAgent) => Promise<LaunchedAgent>) {
  const launch: HarnessLaunch = { id: `launch_${++sequence}`, input: { ...input }, state: 'starting' };
  launches.push(launch);
  const finished = Promise.resolve().then(() => call({
    harness: launch.input.harness as HarnessId,
    project_id: launch.input.targetProjectId,
    ...(launch.input.preset ? { preset: launch.input.preset } : {}),
    ...(launch.input.model ? { model: launch.input.model } : {}),
    ...(launch.input.reasoning ? { reasoning: launch.input.reasoning } : {}),
    ...(launch.input.worktreeId ? { worktree_id: launch.input.worktreeId } : {}),
    ...(launch.input.initialPrompt ? { initial_prompt: launch.input.initialPrompt } : {}),
    ...(launch.input.initialAttachments?.length ? { initial_attachments: launch.input.initialAttachments } : {})
  })).then((result) => {
    const sessionId = result?.session_id;
    if (!sessionId) throw new Error('The launch returned no session. Check the project’s agents before launching again.');
    if (launch.input.initialPrompt) promptedSessions.add(sessionId);
    update(launch.id, { state: 'ready', sessionId });
    return sessionId;
  }).catch((error: unknown) => {
    update(launch.id, { state: 'failed', error: error instanceof Error ? error.message : 'Could not launch the agent.' });
    return null;
  });
  return { id: launch.id, finished };
}
function dismiss(id: string): void {
  const index = launches.findIndex((launch) => launch.id === id);
  if (index >= 0 && launches[index]?.state !== 'starting') launches.splice(index, 1);
}

export const harnessLaunches = { launches, start, dismiss, promptedSessions };
