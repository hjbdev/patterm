import assert from 'node:assert/strict';
import { lastProjectLocation, rememberProjectLocation } from '../resources/js/lib/projectLocations';
import { newConversationDraftKey } from '../resources/js/lib/newConversation';
import { buildAgentTabFamilies } from '../resources/js/lib/agentTabs';
import { activeProcesses } from '../resources/js/lib/processTabs';
import { buildStripTabs } from '../resources/js/lib/tabStrip';
import { tabSnoozed } from '../resources/js/lib/snooze';
import type { ProjectWorkbench } from '../resources/js/types';

const projects: ProjectWorkbench[] = [{
  project: { id: 'project-a', name: 'Example', path: '/server/example' },
  projectSessions: [], processes: [], worktrees: [], timers: []
}];
rememberProjectLocation({ name: 'agent', fullPath: '/projects/project-a/agents/session-a', params: { projectId: 'project-a', sessionId: 'session-a' } });
assert.equal(lastProjectLocation('project-a')?.fullPath, '/projects/project-a/agents/session-a', 'stores the last agent route');
rememberProjectLocation({ name: 'project', fullPath: '/projects/project-a', params: { projectId: 'project-a' } });
assert.equal(lastProjectLocation('project-a')?.fullPath, '/projects/project-a', 'updates remembered route to project composer');
rememberProjectLocation({ name: 'todos', fullPath: '/projects/project-a/todos', params: { projectId: 'project-a' } });
assert.equal(lastProjectLocation('project-a')?.fullPath, '/projects/project-a/todos', 'stores non-terminal views');

// New conversation drafts are scoped per project when a project is open.
assert.equal(newConversationDraftKey(null), 'new-conversation');
assert.equal(newConversationDraftKey('project-a'), 'new-conversation:project-a');
assert.notEqual(newConversationDraftKey('project-a'), newConversationDraftKey('project-b'));

const snoozedOldest: ProjectWorkbench = {
  ...projects[0]!,
  projectSessions: [
    { id: 'session-snoozed', processId: 'proc-snoozed', exitedAt: null, snooze: { snoozedAt: '2026-11-24T00:00:00.000Z', reminder: null } } as ProjectWorkbench['projectSessions'][number]
  ],
  processes: [{ id: 'proc-shell', kind: 'command', name: 'shell', status: 'running', ptyProcessId: 'pty-1' } as ProjectWorkbench['processes'][number]]
};
const stripTabs = buildStripTabs(
  buildAgentTabFamilies(snoozedOldest.projectSessions, {}),
  activeProcesses(snoozedOldest.processes),
  { order: [], folders: [], filed: {} }
);
const displayedWithoutSnoozed = stripTabs.filter((tab) => !tabSnoozed(tab));
assert.equal(displayedWithoutSnoozed.length, 1);
assert.equal(displayedWithoutSnoozed[0]?.kind, 'process');
