import { once } from 'node:events';
import { spawn } from 'node:child_process';
import fs from 'node:fs';
import { createRequire, registerHooks } from 'node:module';
import { endianness, homedir } from 'node:os';
import { pathToFileURL, fileURLToPath } from 'node:url';
import { DatabaseSync } from 'node:sqlite';
import strict from 'node:assert/strict';

const repo = new URL('../../', import.meta.url);
const installed = process.env.PATTERM_NODE_ROOT ?? '/home/harry/Dev/patterm-desktop';
const requireInstalled = createRequire(installed + '/package.json');
const { transpileModule, ModuleKind, ScriptTarget } = requireInstalled('typescript');
const llamaEntry = pathToFileURL(requireInstalled.resolve('node-llama-cpp'));
registerHooks({
  resolve(specifier, context, next) {
    if (specifier === 'node-llama-cpp') {
      return next(llamaEntry.href, context);
    }
    if (context.parentURL?.startsWith(new URL('app/Services/SemanticSearch/', repo).href) && specifier.startsWith('./')) {
      if (!specifier.endsWith('.ts')) specifier += '.ts';
    }
    return next(specifier, context);
  },
  load(url, context, next) {
    if (url.startsWith(repo.href) && url.endsWith('.ts')) {
      return {
        format: 'module',
        shortCircuit: true,
        source: transpileModule(fs.readFileSync(fileURLToPath(url), 'utf8'), { compilerOptions: { module: ModuleKind.ESNext, target: ScriptTarget.ESNext } }).outputText,
      };
    }
    return next(url, context);
  },
});

const semantic = new URL('app/Services/SemanticSearch/', repo);
const { EMBEDDING_MODEL_KEY, DOCUMENT_PROMPT, QUERY_PROMPT, embeddingModelPath, blobToVector } = await import(new URL('EmbeddingModel.ts', semantic));
const { messagePassages } = await import(new URL('HistoryPassages.ts', semantic));
const { LlamaEmbedder } = await import(new URL('LlamaEmbedder.ts', semantic));
const appData = homedir() + '/.local/share/patterm-server';
const modelPath = embeddingModelPath(appData);
const threads = Number(process.env.EMBED_THREADS ?? 4);
const sampleSize = Number(process.env.SAMPLE_SIZE ?? 520);
strict.equal(endianness(), 'LE');
strict(Number.isInteger(threads) && threads >= 1 && threads <= 4);
strict(Number.isInteger(sampleSize) && sampleSize > 0);

const queries = [
  'Why do remote agents lose their saved tool permissions?',
  'Reconnect to running terminal sessions after the server restarts',
  'Fix stale review comments when a pull request changes',
  'Where does the desktop app store conversation history?',
  'Why did MCP authentication fail after refreshing a token?',
  'How to keep SQLite readers responsive during an import',
  'Restore terminal selection after a window resize',
  'Treat duplicate OpenCode sessions in history search',
  'Patterm agent asks for confirmation before ending its session',
  'Agents missing from the sidebar after switching projects',
  'Ways to reduce latency in semantic history search',
  'Tailnet-only access to the browser server',
  'Notification delivery when no browser tab is connected',
  'Which model was used for embedding history?',
  'Migrate conversation history while keeping native resume IDs',
  'Parallel code reviews with subagents',
  'Why did the development server stop when the browser disconnected?',
  'Sharing the Rust compiler cache across worktrees',
  'Where does Patterm redact secrets before storing a conversation?',
  'Rust rewrite plan for porting the terminal sidecar',
];

function readSample() {
  const db = new DatabaseSync(pathToFileURL(appData + '/history.db').href + '?mode=ro', { readOnly: true, timeout: 1000 });
  try {
    const { lo, hi } = db.prepare('select (select min(id) from history_embedding_passages) as lo, (select max(id) from history_embedding_passages) as hi').get();
    const page = db.prepare('select id, model_key from history_embedding_passages where id > ? and id <= ? order by id limit 2048');
    // Seeded xorshift32 reservoir over occupied IDs. Each .all() closes its read cursor.
    let seed = 0xc36aef31;
    const random = () => {
      seed ^= seed << 13;
      seed ^= seed >>> 17;
      seed ^= seed << 5;
      return (seed >>> 0) / 2 ** 32;
    };
    let seen = 0;
    let cursor = lo - 1;
    let longestPageMs = 0;
    const keys = new Map();
    const reservoir = [];
    while (cursor < hi) {
      const start = performance.now();
      const rows = page.all(cursor, hi);
      longestPageMs = Math.max(longestPageMs, performance.now() - start);
      if (rows.length === 0) break;
      cursor = rows.at(-1).id;
      for (const { id, model_key: key } of rows) {
        keys.set(key, (keys.get(key) ?? 0) + 1);
        if (key !== EMBEDDING_MODEL_KEY) continue;
        seen++;
        if (reservoir.length < sampleSize) reservoir.push(id);
        else {
          const index = Math.floor(random() * seen);
          if (index < sampleSize) reservoir[index] = id;
        }
      }
    }
    const passages = [];
    const skipped = { missing: 0, hashMismatch: 0, invalidVector: 0 };
    for (let i = 0; i < reservoir.length; i += 32) {
      const ids = reservoir.slice(i, i + 32);
      const start = performance.now();
      const rows = db.prepare(`
        select p.id as passage_id, p.chunk, p.content_hash, m.id, m.seq, substr(m.text, 1, 4000) as text,
               v.vector, c.provider, m.role, m.kind
        from history_embedding_passages p
        join history_embedding_vectors v on v.model_key = p.model_key and v.content_hash = p.content_hash
        join conversation_messages m on m.id = p.message_id
        join conversations c on c.id = p.conversation_id
        where p.id in (${ids.map(() => '?').join(',')})
        and p.model_key = ?
      `).all(...ids, EMBEDDING_MODEL_KEY);
      longestPageMs = Math.max(longestPageMs, performance.now() - start);
      skipped.missing += ids.length - rows.length;
      const byId = new Map(rows.map(row => [row.passage_id, row]));
      for (const id of ids) {
        const row = byId.get(id);
        if (!row) continue;
        const passage = messagePassages(row)[row.chunk];
        if (passage?.contentHash !== row.content_hash) {
          skipped.hashMismatch++;
          continue;
        }
        const vector = blobToVector(row.vector);
        if (vector.length !== 512 || !vector.every(Number.isFinite)) {
          skipped.invalidVector++;
          continue;
        }
        passages.push({ text: passage.text, vector, provider: row.provider, role: row.role, kind: row.kind, chunk: row.chunk, hash: row.content_hash });
      }
    }
    const countBy = field => Object.fromEntries(Map.groupBy(passages, row => row[field]).entries().map(([key, rows]) => [key, rows.length]));
    console.log(JSON.stringify({ sample: {
      requested: sampleSize, used: passages.length, uniqueHashes: new Set(passages.map(row => row.hash)).size,
      lo, hi, keys: Object.fromEntries(keys), longestPageMs, skipped, providers: countBy('provider'),
      roles: countBy('role'), kinds: countBy('kind'), chunks: countBy('chunk'),
    }}));
    strict(passages.length >= Math.min(500, sampleSize), 'insufficient hash-matched passage sample');
    return passages;
  } finally {
    db.close();
  }
}

function percentile(values, p) {
  const sorted = values.toSorted((a, b) => a - b);
  const position = (sorted.length - 1) * p;
  const lower = Math.floor(position);
  return sorted[lower] + (sorted[Math.ceil(position)] - sorted[lower]) * (position - lower);
}

function stats(values) {
  return Object.fromEntries([['min', 0], ['p1', .01], ['p50', .5], ['p95', .95], ['max', 1]].map(([key, p]) => [key, percentile(values, p)]));
}

function dot(a, b) {
  let total = 0;
  for (let i = 0; i < a.length; i++) total += a[i] * b[i];
  return total;
}

function compare(rows, references) {
  const cosine = [];
  let maxAbs = 0;
  let sameVectors = 0;
  let sameComponents = 0;
  for (let i = 0; i < rows.length; i++) {
    const a = rows[i];
    const b = references[i];
    cosine.push(dot(a, b) / Math.sqrt(dot(a, a) * dot(b, b)));
    let same = 0;
    for (let j = 0; j < a.length; j++) {
      if (Object.is(a[j], b[j])) same++;
      maxAbs = Math.max(maxAbs, Math.abs(a[j] - b[j]));
    }
    sameVectors += Number(same === a.length);
    sameComponents += same;
  }
  return { cosine: stats(cosine), sameVectors, sameComponents, maxAbs };
}

function quantize(vector) {
  const max = Math.max(...vector.map(Math.abs));
  const inv = 127 / max;
  const quantized = Int8Array.from(vector, v => Math.max(-127, Math.min(127, Math.round(v * inv))));
  return { vector: quantized, scale: Math.fround(max / 127) };
}

function rankingComparison(a, b, corpusA, corpusB, minScore = -Infinity) {
  const rank = (query, corpus) => corpus.map(({vector, scale}, i) => ({ i, score: dot(query, vector) * scale }))
    .filter(row => row.score >= minScore).sort((a, b) => b.score - a.score).slice(0, 10).map(row => row.i);
  const matched = a.map((vector, i) => {
    const left = rank(vector, corpusA);
    const right = rank(b[i], corpusB);
    return { topK: left.length, overlap: left.filter(id => right.includes(id)).length, sameOrder: JSON.stringify(left) === JSON.stringify(right) };
  });
  return { overlap: matched.map(row => row.overlap), tsTopK: matched.map(row => row.topK), identicalOrder: matched.filter(row => row.sameOrder).length };
}

function frame(kind, text) {
  const bytes = Buffer.from(text);
  const header = Buffer.alloc(5);
  header[0] = kind.charCodeAt(0);
  header.writeUInt32LE(bytes.length, 1);
  return Buffer.concat([header, bytes]);
}

async function startRust(flashAuto, slidingWindow) {
  const before = performance.now();
  const child = spawn('./target/release/m0-2-embeddings', [modelPath, threads, flashAuto, slidingWindow].map(String),
    { stdio: ['pipe', 'pipe', 'inherit'] });
  console.error(`Rust PID ${child.pid}`);
  const finished = once(child, 'close');
  child.stdin.on('error', () => { /* Child status or truncated output reports failure. */ });
  const reader = child.stdout[Symbol.asyncIterator]();
  let pending = Buffer.alloc(0);
  async function take(bytes) {
    while (pending.length < bytes) {
      const { value, done } = await reader.next();
      strict(!done, 'truncated Rust output');
      pending = Buffer.concat([pending, value]);
    }
    const result = pending.subarray(0, bytes);
    pending = pending.subarray(bytes);
    return result;
  }
  try {
    strict.equal((await take(6)).toString(), 'READY\n');
  } catch (error) {
    child.stdin.end();
    await finished;
    throw error;
  }
  return {
    loadMs: performance.now() - before,
    async embedBatch(kind, texts) {
      child.stdin.write(Buffer.concat(texts.map(text => frame(kind, text))));
      const vectors = [], lengths = [];
      for (const _ of texts) {
        const data = await take(2052);
        lengths.push(data.readUInt32LE(0));
        vectors.push(blobToVector(data.subarray(4)));
      }
      return { vectors, lengths };
    },
    async stop() {
      child.stdin.end();
      const [code, signal] = await finished;
      strict.equal(code, 0, `Rust exit signal: ${signal}`);
    },
  };
}

function timingSummary(samples) {
  return {
    batches: samples, medianPerSecond: percentile(samples.map(row => row.perSecond), .5),
    p95Ms: percentile(samples.map(row => row.ms), .95),
    totalPerSecond: samples.reduce((sum, row) => sum + row.passages, 0) / (samples.reduce((sum, row) => sum + row.ms, 0) / 1000),
  };
}

const sample = readSample();
const groups = [];
for (let i = 0; i < sample.length; i += Math.ceil(sample.length / 10)) groups.push(sample.slice(i, i + Math.ceil(sample.length / 10)).map(row => row.text));
const warmup = ['Patterm history search and local CPU inference.'];
const limitFixtures = [
  ['D', '! @ # $ % ^ & * '.repeat(150)],
  ['Q', 'How do I restore project history and cached vectors after a failed migration? '.repeat(75)],
];
const ts = new LlamaEmbedder(modelPath, threads);
const tsPassages = [], tsTimes = [], tsFixtures = [], tsDocTokenLengths = [];
let tsQueries, flashAuto, slidingWindow, tsLoadMs, tsFirstMs, firstVector;
try {
  const before = performance.now();
  await ts.load();
  tsLoadMs = performance.now() - before;
  const first = performance.now();
  [firstVector] = await ts.embedDocuments(warmup.map(text => DOCUMENT_PROMPT + text));
  tsFirstMs = performance.now() - first;
  flashAuto = ts.documents._llamaContext.flashAttention === 'auto';
  strict(flashAuto || ts.documents._llamaContext.flashAttention === false, 'unhandled attention setting');
  slidingWindow = ts.model.fileInsights.swaSize > 0 && !ts.model.defaultContextSwaFullCache;
  const modelDetails = {
    nodeLlamaCpp: JSON.parse(fs.readFileSync(new URL('../package.json', llamaEntry), 'utf8')).version, cpp: ts.llama.llamaCppRelease,
    vocab: ts.model.vocabularyType, bos: ts.model.tokens.bos, eos: ts.model.tokens.eos, addBos: ts.model.tokens.shouldPrependBosToken, addEos: ts.model.tokens.shouldAppendEosToken,
    trainLength: ts.model.trainContextSize, flashAuto, slidingWindow,
    swaSize: ts.model.fileInsights.swaSize, contexts: [ts.documents._llamaContext.contextSize, ts.queries._llamaContext.contextSize],
    rawWidth: (await ts.documents.getEmbeddingFor(ts.model.tokenize(DOCUMENT_PROMPT + warmup[0]))).vector.length,
  };
  console.log(JSON.stringify({ modelDetails, threads }));
  for (const group of groups) {
    const prompted = group.map(text => DOCUMENT_PROMPT + text);
    const start = performance.now();
    const vectors = await ts.embedDocuments(prompted);
    const ms = performance.now() - start;
    tsTimes.push({ passages: group.length, ms, perSecond: group.length * 1000 / ms });
    tsPassages.push(...vectors);
    for (const text of prompted) tsDocTokenLengths.push(ts.documents.calculateInputLength(ts.model.tokenize(text).slice(0, 1020)));
  }
  tsQueries = [];
  for (const text of queries) tsQueries.push(await ts.embedQuery(text));
  for (const [kind, text] of limitFixtures) {
    const context = kind === 'D' ? ts.documents : ts.queries;
    const limit = kind === 'D' ? 1024 : 512;
    const tokens = ts.model.tokenize((kind === 'D' ? DOCUMENT_PROMPT : QUERY_PROMPT) + text);
    const length = context.calculateInputLength(tokens.slice(0, limit - 4));
    const vector = kind === 'D' ? (await ts.embedDocuments([DOCUMENT_PROMPT + text]))[0] : await ts.embedQuery(text);
    tsFixtures.push({ vector, length, untruncated: tokens.length });
  }
  console.log(JSON.stringify({ ts: { loadMs: tsLoadMs, firstMs: tsFirstMs, ...timingSummary(tsTimes) } }));
} finally {
  await ts.dispose();
}

const rust = await startRust(flashAuto, slidingWindow);
try {
  const rustFirst = performance.now();
  const rustWarmup = await rust.embedBatch('D', warmup);
  const rustFirstMs = performance.now() - rustFirst;
  const rustTimes = [], rustPassages = [], rustDocTokenLengths = [];
  for (const group of groups) {
    const start = performance.now();
    const { vectors, lengths } = await rust.embedBatch('D', group);
    const ms = performance.now() - start;
    rustTimes.push({ passages: group.length, ms, perSecond: group.length * 1000 / ms });
    rustPassages.push(...vectors);
    rustDocTokenLengths.push(...lengths);
  }
  const { vectors: rustQueries } = await rust.embedBatch('Q', queries);
  console.log(JSON.stringify({ rust: { loadMs: rust.loadMs, firstMs: rustFirstMs, ...timingSummary(rustTimes) } }));
  console.log(JSON.stringify({ warmup: compare(rustWarmup.vectors, [firstVector]) }));
  const stored = sample.map(row => row.vector);
  console.log(JSON.stringify({
    passageVsStoredRust: compare(rustPassages, stored),
    passageVsStoredTs: compare(tsPassages, stored),
    passageRustVsTs: compare(rustPassages, tsPassages),
    queryRustVsTs: compare(rustQueries, tsQueries),
    tokenLengths: { stats: stats(rustDocTokenLengths), mismatch: rustDocTokenLengths.filter((value, i) => value !== tsDocTokenLengths[i]).length },
  }));
  const raw = stored.map(vector => ({ vector, scale: 1 }));
  const quantized = stored.map(quantize);
  console.log(JSON.stringify({
    rawStoredTop10: rankingComparison(tsQueries, rustQueries, raw, raw),
    int8StoredTop10: rankingComparison(tsQueries, rustQueries, quantized, quantized),
    int8StoredFloor065: rankingComparison(tsQueries, rustQueries, quantized, quantized, .65),
    int8FreshVsStoredTop10: rankingComparison(tsQueries, rustQueries, quantized, rustPassages.map(quantize)),
  }));
  for (const [i, [kind, text]] of limitFixtures.entries()) {
    const { vectors, lengths } = await rust.embedBatch(kind, [text]);
    const reference = tsFixtures[i];
    console.log(JSON.stringify({ fixture: kind, untruncated: reference.untruncated, tsTokens: reference.length, rustTokens: lengths[0], ...compare(vectors, [reference.vector]) }));
  }
} finally {
  await rust.stop();
}
