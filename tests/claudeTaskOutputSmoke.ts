import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { readClaudeTaskOutput } from '../app/Services/ClaudeTaskOutput';

import { removeTree } from './fixtures/TempTree';
const root = fs.mkdtempSync(path.join(os.tmpdir(), 'patterm-task-output-'));
try {
  const cwd = '/home/example/Dev/project';
  const sessionId = '11111111-2222-3333-4444-555555555555';
  const env = { CLAUDE_CONFIG_DIR: path.join(root, 'config'), CLAUDE_CODE_TMPDIR: path.join(root, 'tmp') };
  const location = { cwd, sessionId, env };
  const project = cwd.replace(/[^a-zA-Z0-9]/g, '-');
  // Claude Code appends claude-<uid> on POSIX and plain claude on Windows.
  const tasks = path.join(root, 'tmp', process.platform === 'win32' ? 'claude' : `claude-${os.userInfo().uid}`, project, sessionId, 'tasks');
  const subagents = path.join(root, 'config', 'projects', project, sessionId, 'subagents');
  fs.mkdirSync(tasks, { recursive: true });
  fs.mkdirSync(subagents, { recursive: true });

  // A background agent's output links to its transcript.
  const transcript = path.join(subagents, 'agent-a1b2c3.jsonl');
  fs.writeFileSync(transcript, [
    { type: 'user', sessionId, isSidechain: true, agentId: 'a1b2c3', message: { role: 'user', content: 'Review the diff' } },
    { type: 'assistant', sessionId, isSidechain: true, agentId: 'a1b2c3', message: { role: 'assistant', content: [{ type: 'text', text: 'No findings.' }] } }
  ].map((row) => JSON.stringify(row)).join('\n'));
  // Without symlink rights, as on a default Windows account, Claude Code leaves
  // the output file empty instead; the transcript is found beside it.
  if (process.platform === 'win32') fs.writeFileSync(path.join(tasks, 'a1b2c3.output'), '');
  else fs.symlinkSync(transcript, path.join(tasks, 'a1b2c3.output'));
  const agent = readClaudeTaskOutput(location, 'a1b2c3');
  assert.equal(agent.format, 'messages');
  assert.ok(agent.format === 'messages' && agent.version);
  assert.deepEqual(agent.messages.map((message) => message.text), ['Review the diff', 'No findings.']);
  assert.equal(agent.cursor, null, 'a short transcript has no earlier page');
  assert.equal(readClaudeTaskOutput(location, 'a1b2c3', agent.version).format, 'unchanged');

  // A long transcript pages backwards by message index.
  const longTranscript = path.join(subagents, 'agent-longagent.jsonl');
  fs.writeFileSync(longTranscript, Array.from({ length: 450 }, (_, index) => JSON.stringify({ type: 'assistant', sessionId, message: { role: 'assistant', content: [{ type: 'text', text: `step ${index}` }] } })).join('\n'));
  const texts = (output: ReturnType<typeof readClaudeTaskOutput>) => output.format === 'messages' ? output.messages.map((message) => message.text) : [];
  const newest = readClaudeTaskOutput(location, 'longagent');
  assert.ok(newest.format === 'messages' && newest.cursor === '250');
  assert.deepEqual([texts(newest).length, texts(newest)[0], texts(newest).at(-1)], [200, 'step 250', 'step 449']);
  // New messages do not move a cursor already handed out.
  fs.appendFileSync(longTranscript, `\n${JSON.stringify({ type: 'assistant', sessionId, message: { role: 'assistant', content: [{ type: 'text', text: 'step 450' }] } })}`);
  const middle = readClaudeTaskOutput(location, 'longagent', newest.version, newest.cursor);
  assert.ok(middle.format === 'messages' && middle.cursor === '50');
  assert.deepEqual([texts(middle)[0], texts(middle).at(-1)], ['step 50', 'step 249']);
  const oldest = readClaudeTaskOutput(location, 'longagent', null, middle.cursor);
  assert.ok(oldest.format === 'messages' && oldest.cursor === null);
  assert.deepEqual([texts(oldest).length, texts(oldest)[0]], [50, 'step 0']);
  assert.throws(() => readClaudeTaskOutput(location, 'longagent', null, 'x'), /Invalid task output cursor/);

  // After a reboot clears the temporary directory, the transcript remains.
  fs.rmSync(path.join(tasks, 'a1b2c3.output'));
  assert.equal(readClaudeTaskOutput(location, 'a1b2c3').format, 'messages');

  // A background shell that has not printed yet is an empty file, not a missing one.
  fs.writeFileSync(path.join(tasks, 'bquiet1.output'), '');
  assert.deepEqual(readClaudeTaskOutput(location, 'bquiet1').format, 'text');

  // A background shell writes plain text.
  fs.writeFileSync(path.join(tasks, 'bshell1.output'), 'building\ndone\n');
  const shell = readClaudeTaskOutput(location, 'bshell1');
  assert.ok(shell.format === 'text');
  assert.equal(shell.text, 'building\ndone\n');
  assert.equal(shell.truncated, false);

  // Long output keeps its tail.
  fs.writeFileSync(path.join(tasks, 'blong.output'), `${'x'.repeat(300 * 1024)}END`);
  const long = readClaudeTaskOutput(location, 'blong');
  assert.ok(long.format === 'text' && long.truncated && long.text.endsWith('END'));

  // A project directory Claude shortened is found by the session id.
  const moved = { ...location, cwd: '/somewhere/else' };
  assert.equal(readClaudeTaskOutput(moved, 'bshell1').format, 'text');

  assert.equal(readClaudeTaskOutput(location, 'unknown').format, 'missing');
  assert.throws(() => readClaudeTaskOutput(location, '../agent-a1b2c3'), /Invalid background task id/);

  // Workflow `.output` JSON files project into the structured `workflow` format.
  fs.writeFileSync(path.join(tasks, 'wjson1.output'), JSON.stringify({
    summary: 'Audit repo',
    agentCount: 1,
    logs: ['[phase] Audit', 'done'],
    result: 'All checks passed',
    totalTokens: 1200,
    totalToolCalls: 2,
    workflowProgress: [
      { type: 'workflow_phase', index: 1, title: 'Audit' },
      { type: 'workflow_agent', index: 1, label: 'auditor', phaseIndex: 1, phaseTitle: 'Audit', agentId: 'a777', model: 'claude-haiku-5-5', state: 'done', tokens: 1200, toolCalls: 2, durationMs: 350, resultPreview: 'clean' }
    ]
  }));
  const jsonWf = readClaudeTaskOutput(location, 'wjson1');
  assert.equal(jsonWf.format, 'workflow');
  if (jsonWf.format === 'workflow') {
    assert.equal(jsonWf.workflow.status, 'completed');
    assert.equal(jsonWf.workflow.phases[0]?.title, 'Audit');
    assert.equal(jsonWf.workflow.agents[0]?.label, 'auditor');
    assert.equal(jsonWf.workflow.result, 'All checks passed');
    assert.equal(jsonWf.workflow.agents[0]?.inspectable, false);
  }

  // Persisted workflows/<runId>.json and subagents/workflows/<runId>/agent-<id>.jsonl
  // survive temp-dir cleanup and support agent transcript drill-down.
  const workflowsDir = path.join(root, 'config', 'projects', project, sessionId, 'workflows');
  const wfSubagentsDir = path.join(subagents, 'workflows', 'wf_disk_1');
  fs.mkdirSync(workflowsDir, { recursive: true });
  fs.mkdirSync(wfSubagentsDir, { recursive: true });
  fs.writeFileSync(path.join(wfSubagentsDir, 'agent-a999.jsonl'), [
    { type: 'user', sessionId, isSidechain: true, agentId: 'a999', message: { role: 'user', content: 'Inspect files' } },
    { type: 'assistant', sessionId, isSidechain: true, agentId: 'a999', message: { role: 'assistant', content: [{ type: 'text', text: 'Looks good' }] } }
  ].map((row) => JSON.stringify(row)).join('\n'));
  fs.writeFileSync(path.join(workflowsDir, 'wf_disk_1.json'), JSON.stringify({
    runId: 'wf_disk_1',
    taskId: 'wdisk1',
    workflowName: 'disk-wf',
    summary: 'Persisted workflow',
    status: 'completed',
    phases: [{ index: 1, title: 'Verify' }],
    workflowProgress: [
      { type: 'workflow_agent', index: 1, label: 'verifier', phaseIndex: 1, phaseTitle: 'Verify', agentId: 'a999', model: 'claude-sonnet-5', state: 'done', durationMs: 500, resultPreview: 'Looks good' }
    ],
    logs: ['verified'],
    result: 'OK',
    durationMs: 500,
    totalTokens: 900,
    totalToolCalls: 1
  }));
  const diskWf = readClaudeTaskOutput(location, 'wdisk1');
  assert.equal(diskWf.format, 'workflow');
  if (diskWf.format === 'workflow') {
    assert.equal(diskWf.workflow.title, 'disk-wf');
    assert.equal(diskWf.workflow.agents[0]?.inspectable, true);
    assert.equal(diskWf.workflow.agents[0]?.taskId, 'wf-agent:wf_disk_1:a999');
  }
  const drill = readClaudeTaskOutput(location, 'wf-agent:wf_disk_1:a999');
  assert.equal(drill.format, 'messages');
  if (drill.format === 'messages') {
    assert.deepEqual(drill.messages.map((message) => message.text), ['Inspect files', 'Looks good']);
  }
  assert.throws(() => readClaudeTaskOutput(location, 'wf-agent:../bad:a999'), /Invalid background task id/);
} finally {
  removeTree(root);
}
console.log('claude task output smoke passed');
