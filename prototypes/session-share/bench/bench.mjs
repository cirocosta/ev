import assert from 'node:assert/strict';
import { cpus, availableParallelism } from 'node:os';
import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { createHash } from 'node:crypto';
import { spawnSync } from 'node:child_process';
import { parseArgs } from 'node:util';

const argv = parseArgs({ options: {
  workload: { type: 'string', default: 'all' },
  frames: { type: 'string', default: '512' },
  warmup: { type: 'string', default: '6' },
  batches: { type: 'string', default: '15' },
  contract: { type: 'string' },
} }).values;

const profiles = {
  typical: { rows: 128, durableEvery: 4, replacementEvery: 16 },
  heavy: { rows: 1800, durableEvery: 3, replacementEvery: 8 },
};
assert.match(argv.workload, /^(?:all|typical|heavy)$/);
function count(key, min, max) {
  const text = argv[key];
  assert.match(text, /^[1-9]\d*$/, 'invalid --' + key);
  const n = Number(text);
  assert.ok(n >= min && n <= max, '--' + key + ' outside ' + min + '–' + max);
  return n;
}
const frameCount = count('frames', 96, 4096);
const warmup = count('warmup', 1, 100);
const batches = count('batches', 2, 100);

// Run each distribution in its own process so JIT/heap history of one does
// not pollute the other. Exiting the child keeps test memory bounded.
if (argv.workload === 'all') {
  for (const workload of Object.keys(profiles)) {
    const output = spawnSync(process.execPath, [fileURLToPath(import.meta.url),
      '--workload=' + workload, '--frames=' + frameCount, '--warmup=' + warmup, '--batches=' + batches,
      ...(argv.contract ? ['--contract=' + argv.contract] : []),
    ], { stdio: 'inherit' });
    if (output.error) throw output.error;
    if (output.status !== 0) process.exit(output.status ?? 1);
  }
  process.exit(0);
}

const selected = new URL(argv.contract ? pathToFileURL(resolve(argv.contract) + '/') :
  '../contract/', import.meta.url);
const sourceUrl = name => new URL('src/' + name + '.ts', selected);
const { decodeFrame, MAX_FRAME_BYTES } = await import(sourceUrl('protocol'));
const { empty, reduce, REORDER_WINDOW } = await import(sourceUrl('reducer'));
const profile = profiles[argv.workload];
const rssBeforeFixture = process.memoryUsage.rss();
const generation = 'benchmark_share';
const attempt = 'benchmark_attempt';
const utf8 = new TextDecoder('utf-8', { fatal: true });
const firstCursor = 9007199254740991n;
const f = (type, fields) => ({ v: 1, type, generation, ...fields });
const upsert = row => ({ op: 'upsert', row });

function text(target, key, excerpt) {
  const prefix = 'Synthetic ' + key + ' 🧪 → ';
  const sample = excerpt ? '12:00Z phase="render" duration=12.1ms\n+ retained line\n' : 'a projected code explanation ';
  const body = sample.repeat(Math.ceil(target / sample.length)).slice(0, target);
  return excerpt ? prefix + '\n```diff\n' + body + '\n```' : prefix + body;
}

function sizeFor(n) {
  if (argv.workload === 'heavy') {
    if (n % 43 === 0) return 24 * 1024;
    if (n % 17 === 0) return 12 * 1024;
    return 320 + n * 11 % 1152;
  }
  return n % 16 === 0 ? 1200 : 72 + n * 13 % 240;
}

function makeRow(order, rev, contents) {
  return { id: 'r_' + order, order: String(order), rev: String(rev), turn: 'turn_' + Math.ceil(order / 4),
    kind: 'message', role: order % 4 === 1 ? 'human' : 'assistant', text: contents };
}

function wire(frame) {
  const bytes = Buffer.from(JSON.stringify(frame));
  assert.ok(bytes.length <= MAX_FRAME_BYTES, 'generated frame exceeds contract bytes');
  return bytes;
}

function apply(state, bytes) {
  const decoded = decodeFrame(utf8.decode(bytes));
  if (!decoded.ok) throw new Error('fixture violates codec: ' + JSON.stringify(decoded));
  return reduce(state, { type: 'frame', attempt, frame: decoded.frame });
}

const seedRows = Array.from({ length: profile.rows }, (_, i) =>
  makeRow(i + 1, 1, text(sizeFor(i + 1), 'row-' + (i + 1), sizeFor(i + 1) >= 1200)));
const pageSize = 64;
const bootstrap = [];
const { seed, seedPages } = (() => {
  const cut = String(firstCursor);
  let before = seedRows.length - pageSize;
  const snap = wire(f('snapshot', { cursor: cut, rows: seedRows.slice(-pageSize),
    before: before > 0 ? 'before_' + before : null }));
  bootstrap.push(snap);
  let state = reduce(empty(), { type: 'connect', attempt, generation });
  state = apply(state, snap);
  state = apply(state, wire(f('active', { at: cut, serial: '0', value: null })));
  state = apply(state, wire(f('caught_up', { cursor: cut })));
  let pages = 0;
  while (before > 0) {
    const token = 'before_' + before;
    const from = Math.max(0, before - pageSize);
    state = reduce(state, { type: 'page_begin', attempt, before: token });
    const bytes = wire(f('page', { at: cut, for_before: token, before: from > 0 ? 'before_' + from : null,
      rows: seedRows.slice(from, before) }));
    bootstrap.push(bytes);
    state = apply(state, bytes);
    before = from;
    pages++;
  }
  assert.equal(state.status, 'following');
  assert.equal(state.rows.length, profile.rows);
  return { seed: state, seedPages: pages };
})();

// A deterministic trajectory of fresh frames; each batch restarts at the same
// immutable seed. Generate / serialize once so timed work is client-side only.
const expected = [...seedRows];
const records = [];
let serial = 0, cursor = firstCursor, durable = 0, liveOrder = profile.rows;
let replacements = 0;
for (let event = 1; event <= frameCount; event++) {
  if (event % profile.durableEvery !== 0) {
    const activeSize = argv.workload === 'heavy' && event % 11 === 1 ? 14 * 1024 : 180 + 13 * event % 640;
    const value = (event % 29 === 1) ? null :
      { turn: 'turn_in_progress', id: 'active_draft', text: text(activeSize, 'active-' + event, activeSize >= 1200) };
    records.push({ kind: 'active', bytes: wire(f('active', { at: String(cursor), serial: String(++serial), value })) });
    continue;
  }

  durable++;
  const offset = (event * 1439) % expected.length;
  const previous = expected[offset];
  const changes = [];
  const excerptBytes = sizeFor(event);
  if (durable % profile.replacementEvery === 0) {
    changes.push({ op: 'remove', id: previous.id, rev: String(event + 1) });
    const added = makeRow(++liveOrder, event + 1, text(excerptBytes, 'append-' + event, excerptBytes >= 1200));
    expected[offset] = added;
    changes.push(upsert(added));
    replacements++;
  } else {
    const width = argv.workload === 'heavy' && durable % 7 === 0 ? 4 : 1;
    for (let i = 0; i < width; i++) {
      const at = (offset + i) % expected.length;
      const old = expected[at];
      const updated = { ...old, rev: String(event + 1), text: text(excerptBytes, 'edit-' + event + '-' + i, excerptBytes >= 1200) };
      expected[at] = updated;
      changes.push(upsert(updated));
    }
  }
  const after = String(cursor++);
  records.push({ kind: 'durable', bytes: wire(f('delta', { after, cursor: String(cursor), changes })) });
}

function run(sampleBuffers) {
  let state = seed;
  const start = sampleBuffers && process.hrtime.bigint();
  for (const { kind, bytes } of records) {
    const before = sampleBuffers && process.hrtime.bigint();
    state = apply(state, bytes);
    if (sampleBuffers) {
      const elapsed = Number(process.hrtime.bigint() - before) / 1000;
      sampleBuffers.all.push(elapsed);
      sampleBuffers[kind].push(elapsed);
    }
  }
  if (sampleBuffers) sampleBuffers.batch.push(Number(process.hrtime.bigint() - start) / 1e6);
  // Verify end state outside the sampled region; every batched result must
  // have the right cursor, rows and tombstones, not just avoid throwing.
  assert.equal(state.status, 'following');
  assert.equal(state.cursor, String(cursor));
  assert.equal(state.rows.length, profile.rows);
  assert.equal(state.pending.size, 0);
  assert.equal(state.deleted.size, replacements);
  return state;
}

for (let batch = 0; batch < warmup; batch++) run(null);
const rssAfterWarmup = process.memoryUsage.rss();
const samples = { all: [], active: [], durable: [], batch: [] };
let state;
for (let batch = 0; batch < batches; batch++) state = run(samples);
for (const row of expected) assert.deepEqual(state.byId.get(row.id), row);

function summary(values) {
  const ordered = [...values].sort((a, b) => a - b);
  const percentile = p => +ordered[Math.ceil(p * ordered.length) - 1].toFixed(3);
  return { samples: ordered.length, p50: percentile(.5), p95: percentile(.95),
    p99: percentile(.99), max: percentile(1) };
}
const sizes = kind => records.filter(record => !kind || kind === record.kind).map(({ bytes }) => bytes.length);
const sum = list => list.reduce((a, b) => a + b, 0);
const retainedText = rows => sum(rows.map(row => Buffer.byteLength(row.text)));
const hash = name => createHash('sha256').update(readFileSync(sourceUrl(name))).digest('hex');

console.log(JSON.stringify({
  workload: argv.workload,
  runtime: { node: process.version, v8: process.versions.v8, arch: process.arch, platform: process.platform,
    cpu: cpus()[0]?.model, availableParallelism: availableParallelism(), pid: process.pid },
  source: { protocolSha256: hash('protocol'), reducerSha256: hash('reducer') },
  config: { seededRows: profile.rows, seedPages, frameCount, warmupBatches: warmup, measuredBatches: batches,
    activePerBatch: frameCount - durable, durablePerBatch: durable, replacementsPerBatch: replacements },
  latencyUs: { all: summary(samples.all), active: summary(samples.active), durable: summary(samples.durable) },
  measuredBatchWallMs: summary(samples.batch),
  wireBytes: { perBatch: sum(sizes()), active: summary(sizes('active')), durable: summary(sizes('durable')),
    snapshot: bootstrap[0].length, seededHistory: sum(bootstrap.slice(1).map(bytes => bytes.length)),
    largestBootstrapOrFrame: Math.max(...sizes(), ...bootstrap.map(bytes => bytes.length)), maxFrameLimit: MAX_FRAME_BYTES },
  boundedData: { seedTextUtf8: retainedText(seed.rows), retainedTextUtf8AtEnd: retainedText(state.rows),
    retainedRowsAtEnd: state.rows.length, pendingAtEnd: state.pending.size, tombstonesAtEnd: state.deleted.size,
    maxReorderWindowFromContract: REORDER_WINDOW, lastAppliedCursor: state.cursor,
    liveTextUtf8AtEnd: Buffer.byteLength(state.active?.text ?? '') },
  processMemoryNotAllocation: { rssBeforeFixture: rssBeforeFixture, rssAfterWarmup, rssAtEnd: process.memoryUsage.rss(),
    maxRssKiB: process.resourceUsage().maxRSS },
}));
