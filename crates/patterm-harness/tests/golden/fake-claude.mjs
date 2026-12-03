#!/usr/bin/env node
// Plays Claude Code from a fixture for capture-claude.ts. Answers
// `initialize` with the fixture's models and commands and every other
// control request with success, then replays one turn's frames for each
// prompt, with `$PROMPT` standing for the prompt's uuid. A `fixture_mark`
// frame, which Claude never sends, ends each turn so the capture knows the
// host has read everything. `{ "stderr": text }` writes to stderr and
// `{ "pause_ms": n }` waits, so stderr, a separate pipe, lands in order.
// The Rust golden test replays the same fixtures with its own fake.

import fs from 'node:fs';
import readline from 'node:readline';

const fixture = JSON.parse(fs.readFileSync(process.env.PATTERM_GOLDEN_FIXTURE, 'utf8'));
let turn = 0;
let queue = Promise.resolve();
const write = (frame) => process.stdout.write(`${JSON.stringify(frame)}\n`);

async function replay(frames, uuid) {
  for (const frame of frames) {
    if (typeof frame.stderr === 'string') process.stderr.write(`${frame.stderr}\n`);
    else if (typeof frame.pause_ms === 'number') await new Promise((resolve) => setTimeout(resolve, frame.pause_ms));
    else write(JSON.parse(JSON.stringify(frame).replaceAll('$PROMPT', uuid)));
  }
  write({ type: 'fixture_mark' });
}

readline.createInterface({ input: process.stdin }).on('line', (line) => {
  const message = JSON.parse(line);
  if (message.type === 'control_request') {
    const response = message.request?.subtype === 'initialize' ? fixture.initialize ?? {} : {};
    queue = queue.then(() => write({ type: 'control_response', response: { subtype: 'success', request_id: message.request_id, response } }));
  } else if (message.type === 'user') {
    const frames = fixture.turns[turn++]?.frames ?? [];
    queue = queue.then(() => replay(frames, message.uuid));
  }
});
