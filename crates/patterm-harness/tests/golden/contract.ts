// Shared by the capture scripts: fixture loading, the client contract shape
// of a TypeScript adapter snapshot, and the masking the Rust tests repeat.

import fs from 'node:fs';
import path from 'node:path';
import { normaliseForms, normalisePermissions, normaliseQuestions, normaliseTasks } from '../../../../app/Services/TranscriptProjection';

type JsonRecord = Record<string, unknown>;

// Captures run from the repository root.
export const crate = path.resolve('crates/patterm-harness');

// `$SCRATCH` in a fixture is the capture's scratch directory, where the
// fixture's `scratchFiles` (base64) are written.
export function loadFixture(file: string, scratch: string): JsonRecord {
  const fixture = JSON.parse(fs.readFileSync(file, 'utf8').replaceAll('$SCRATCH', scratch)) as JsonRecord;
  for (const [name, data] of Object.entries((fixture.scratchFiles ?? {}) as Record<string, string>)) {
    fs.writeFileSync(path.join(scratch, name), Buffer.from(data, 'base64'));
  }
  return fixture;
}

// The adapter snapshot as the Rust `Snapshot` carries it. Rows stay as the
// adapter projected them; permissions, questions, forms and tasks go through
// the client's own normalisers, whose output the Rust views produce
// directly. `revision` counts each implementation's own events, so it is
// left out.
export function contractSnapshot(snapshot: JsonRecord, controls: unknown): JsonRecord {
  const usage = snapshot.usage && Object.keys(snapshot.usage).length ? snapshot.usage : undefined;
  const cursor = (snapshot.history_cursor as JsonRecord | null)?.next;
  return plain({
    status: snapshot.status ?? 'unknown',
    statusDetail: snapshot.status_detail,
    messages: (snapshot.messages as JsonRecord).data,
    historyCursor: cursor,
    permissions: normalisePermissions(snapshot.permissions),
    questions: normaliseQuestions(snapshot.questions),
    forms: normaliseForms(snapshot.forms),
    usage,
    // The Rust task omits `stoppable` when false.
    tasks: normaliseTasks(snapshot.tasks).map(({ stoppable, ...task }) => (stoppable ? { ...task, stoppable } : task)),
    queue: snapshot.queue ?? [],
    goal: snapshot.goal ?? undefined,
    controls
  });
}

// Host times (anything from mid-2026 on; fixtures use earlier native
// times), random ids and opaque versions differ run to run.
export function mask(value: unknown, scratch: string): unknown {
  const text = JSON.stringify(value).replaceAll(scratch, '$SCRATCH');
  return JSON.parse(text, (key, field: unknown) => {
    if (key === 'version' && typeof field === 'string') return '<version>';
    if (key === 'revision' && typeof field === 'string') return '<revision>';
    if (typeof field !== 'string') return field;
    if (/^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}\.\d{3}Z$/.test(field) && field >= '2026-06') return '<now>';
    return field.replace(/[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}/g, '<uuid>');
  });
}

export function writeGolden(file: string, value: unknown): void {
  fs.mkdirSync(path.dirname(file), { recursive: true });
  fs.writeFileSync(file, `${JSON.stringify(value, null, 2)}\n`);
}

function plain(value: unknown): JsonRecord {
  return JSON.parse(JSON.stringify(value)) as JsonRecord;
}
