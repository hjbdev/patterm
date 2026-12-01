import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';

const MAX_READ_BYTES = 1024 * 1024;
const POLL_MS = 250;

// agy streams output without a live user_message_chunk. Its native transcript
// records explicit input as soon as it receives it, before the model responds.
// Inline images land in the record's media list, one entry each, in order.
// During a turn, agy files the input in the session inbox at once and writes
// the transcript row only after the current step, which can take minutes.
export function watchAntigravityPrompt(sessionId: string, text: string, imageTypes: readonly string[], received: () => void): (() => void) | null {
  if (!/^[A-Za-z0-9_-]+$/.test(sessionId) || !text) return null;
  const logs = path.join(os.homedir(), '.gemini', 'antigravity-cli', 'brain', sessionId, '.system_generated');
  const file = path.join(logs, 'logs', 'transcript.jsonl');
  const inbox = path.join(logs, 'messages');
  const open = () => fs.openSync(file, fs.constants.O_RDONLY | fs.constants.O_NONBLOCK);
  let offset = 0;
  let identity: fs.Stats | undefined;
  let skipPartial = false;
  try {
    const fd = open();
    try {
      identity = fs.fstatSync(fd);
      if (!identity.isFile()) return null;
      offset = identity.size;
      if (offset > 0) {
        const last = Buffer.alloc(1);
        if (fs.readSync(fd, last, 0, 1, offset - 1) !== 1) return null;
        skipPartial = last[0] !== 10;
      }
    } finally { fs.closeSync(fd); }
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code !== 'ENOENT') return null;
  }
  // The inbox record carries no media list, so it can only confirm text.
  const seen = imageTypes.length ? null : inboxNames(inbox);

  // agy timestamps the receipt to the second, not the millisecond. A newly
  // created file can contain replayed history, so its byte offset isn't enough.
  const sentSecond = Math.floor(Date.now() / 1000) * 1000;
  // Start at the pre-dispatch EOF, so resending the same words in a resumed
  // conversation cannot match old history. Only the first current explicit user
  // record can be a receipt. Background output and tool activity never count.
  const timer = setInterval(() => {
    const stop = () => clearInterval(timer);
    if (seen) {
      const verdict = inboxReceipt(inbox, seen, sessionId, text, sentSecond);
      if (verdict !== null) { stop(); if (verdict) received(); return; }
    }
    try {
      const fd = open();
      try {
        const stat = fs.fstatSync(fd);
        if (!stat.isFile() || stat.size < offset || (identity && (stat.dev !== identity.dev || stat.ino !== identity.ino))) { stop(); return; }
        identity ??= stat;
        if (stat.size === offset) return;
        const bytes = Buffer.allocUnsafe(Math.min(stat.size - offset, MAX_READ_BYTES));
        const read = fs.readSync(fd, bytes, 0, bytes.length, offset);
        const last = bytes.subarray(0, read).lastIndexOf(10);
        if (last < 0) {
          if (read === MAX_READ_BYTES) stop();
          return;
        }
        offset += last + 1;
        const lines = bytes.toString('utf8', 0, last).split('\n');
        if (skipPartial) { lines.shift(); skipPartial = false; }
        for (const line of lines) {
          let row;
          try { row = JSON.parse(line); } catch { continue; }
          if (row?.source !== 'USER_EXPLICIT' || row.type !== 'USER_INPUT') continue;
          const created = typeof row.created_at === 'string' ? Date.parse(row.created_at) : NaN;
          if (!Number.isFinite(created) || created < sentSecond) continue;
          stop();
          const content = row.content;
          const start = '<USER_REQUEST>\n';
          const end = '\n</USER_REQUEST>';
          if (typeof content === 'string' && content.startsWith(start) && content.lastIndexOf(end) === start.length + text.length
            && content.slice(start.length, start.length + text.length) === text
            && (content.endsWith(end) || content[start.length + text.length + end.length] === '\n')
            && sameMedia(row.media, imageTypes)) received();
          return;
        }
      } finally { fs.closeSync(fd); }
    } catch (error) {
      // New sessions need not have a transcript until the first input.
      if (identity || (error as NodeJS.ErrnoException).code !== 'ENOENT') stop();
    }
  }, POLL_MS);
  return () => clearInterval(timer);
}

function inboxNames(inbox: string): Set<string> {
  try { return new Set(fs.readdirSync(inbox)); } catch { return new Set(); }
}

// Returns null until a new user record appears in the inbox. The earliest one
// is the receipt: true when its step is explicit user input with exactly this
// text, false otherwise.
function inboxReceipt(inbox: string, seen: Set<string>, sessionId: string, text: string, sentSecond: number): boolean | null {
  let names: string[];
  try { names = fs.readdirSync(inbox); } catch { return null; }
  const records: Array<{ at: number; payload: unknown }> = [];
  for (const name of names) {
    if (seen.has(name) || !name.endsWith('.json')) continue;
    let record;
    try {
      const stat = fs.statSync(path.join(inbox, name));
      if (!stat.isFile() || stat.size > MAX_READ_BYTES) { seen.add(name); continue; }
      record = JSON.parse(fs.readFileSync(path.join(inbox, name), 'utf8'));
    } catch { continue; }
    seen.add(name);
    if (record?.sender !== 'user' || record.recipient !== sessionId) continue;
    const at = typeof record.timestamp === 'string' ? Date.parse(record.timestamp) : NaN;
    if (!Number.isFinite(at) || at < sentSecond) continue;
    records.push({ at, payload: record.stepPayload });
  }
  if (!records.length) return null;
  records.sort((a, b) => a.at - b.at);
  return inboxText(records[0]!.payload) === text;
}

// The inbox step is a protobuf: field 1 is the step type (14, user input),
// field 4 its source (3, explicit), and field 19 the user input, whose field 2
// holds the text as typed.
function inboxText(payload: unknown): string | null {
  if (typeof payload !== 'string') return null;
  const step = protoFields(Buffer.from(payload, 'base64'));
  if (!step || step.get(1)?.[0] !== 14 || step.get(4)?.[0] !== 3) return null;
  const input = step.get(19)?.[0];
  const fields = Buffer.isBuffer(input) ? protoFields(input) : null;
  const value = fields?.get(2)?.[0];
  return Buffer.isBuffer(value) ? value.toString('utf8') : null;
}

function protoFields(bytes: Buffer): Map<number, Array<number | Buffer>> | null {
  const fields = new Map<number, Array<number | Buffer>>();
  let index = 0;
  const varint = (): number | null => {
    let value = 0;
    for (let shift = 0; shift < 49 && index < bytes.length; shift += 7) {
      const byte = bytes[index++]!;
      value += (byte & 127) * 2 ** shift;
      if (byte < 128) return value;
    }
    return null;
  };
  while (index < bytes.length) {
    const key = varint();
    if (key === null || key < 8) return null;
    const field = Math.floor(key / 8);
    const wire = key % 8;
    let value: number | Buffer;
    if (wire === 0) {
      const read = varint();
      if (read === null) return null;
      value = read;
    } else if (wire === 2) {
      const length = varint();
      if (length === null || index + length > bytes.length) return null;
      value = bytes.subarray(index, index + length);
      index += length;
    } else if (wire === 1 || wire === 5) {
      index += wire === 1 ? 8 : 4;
      if (index > bytes.length) return null;
      continue;
    } else return null;
    const list = fields.get(field);
    if (list) list.push(value); else fields.set(field, [value]);
  }
  return fields;
}

function sameMedia(media: unknown, imageTypes: readonly string[]): boolean {
  const entries = media === undefined || media === null ? [] : media;
  return Array.isArray(entries) && entries.length === imageTypes.length
    && entries.every((entry, index) => sameImageType(entry?.mime_type, imageTypes[index]));
}

// agy may transcode an inline PNG to JPEG before recording it, and sometimes
// keeps the PNG. No other conversion has been seen.
function sameImageType(recorded: unknown, sent: string | undefined): boolean {
  return recorded === sent || (sent === 'image/png' && recorded === 'image/jpeg');
}
