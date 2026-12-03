#!/usr/bin/env node
// Plays `agy acp` from a fixture for capture-acp.ts. Answers initialize and
// session/new from the fixture, applies set_config_option, then for each
// session/prompt replays one turn: `{ "update": … }` is a session/update,
// `{ "request": … }` a request to the client, and `{ "echo": true }` agy's
// echo of the prompt, which confirms it. A turn with a `stopReason` ends
// with the prompt's reply; one without stays open. Each turn ends with a
// `session_info_update` titled `mark-<n>`, so the capture knows the host has
// read everything. The Rust golden test replays the same fixtures with its
// own fake.

import fs from 'node:fs';
import readline from 'node:readline';

const fixture = JSON.parse(fs.readFileSync(process.env.PATTERM_GOLDEN_FIXTURE, 'utf8'));
const SESSION = fixture.sessionId;
let options = structuredClone(fixture.configOptions ?? []);
let turn = 0;
const write = (frame) => process.stdout.write(`${JSON.stringify({ jsonrpc: '2.0', ...frame })}\n`);
const update = (value) => write({ method: 'session/update', params: { sessionId: SESSION, update: value } });

readline.createInterface({ input: process.stdin }).on('line', (line) => {
  const message = JSON.parse(line);
  const reply = (result) => write({ id: message.id, result });
  switch (message.method) {
    case 'initialize':
      reply({ protocolVersion: 1, agentCapabilities: { loadSession: true, _meta: { antigravity: { systemPrompt: { append: true } } } } });
      break;
    case 'session/new':
      reply({ sessionId: SESSION, configOptions: options });
      break;
    case 'session/set_config_option':
      options = options.map((option) => option.id === message.params.configId ? { ...option, currentValue: message.params.value } : option);
      reply({ configOptions: options });
      break;
    case 'session/prompt': {
      const index = turn++;
      const current = fixture.turns[index] ?? { frames: [] };
      const text = message.params.prompt[0]?.text ?? '';
      for (const frame of current.frames) {
        if (frame.echo) update({ sessionUpdate: 'user_message_chunk', content: { type: 'text', text } });
        else if (frame.update) update(frame.update);
        else if (frame.request) write(frame.request);
      }
      if (current.stopReason) reply({ stopReason: current.stopReason, ...(current.usage ? { usage: current.usage } : {}) });
      update({ sessionUpdate: 'session_info_update', title: `mark-${index + 1}` });
      break;
    }
    default:
      if (message.method && message.id !== undefined) write({ id: message.id, error: { code: -32601, message: 'unknown' } });
  }
});
