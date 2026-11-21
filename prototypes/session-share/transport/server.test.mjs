import assert from 'node:assert/strict';
import { get as httpGet } from 'node:http';
import { test } from 'node:test';
import { createFixture } from './server.mjs';

const route = '/share/v1/sessions/demo';
function eventPath(generation, after) {
  return route + '/events?' + new URLSearchParams({ generation, after });
}
function historyPath(snapshot, before = snapshot.before) {
  return route + '/history?' + new URLSearchParams({ generation: snapshot.generation, at: snapshot.cursor, before });
}

async function boot(t, options) {
  const captured = new Set();
  const fixture = createFixture(options);
  t.after(async () => {
    for (const controller of captured) controller.abort();
    captured.clear();
    await fixture.close();
  });
  const origin = await fixture.listen();
  const get = (path, options) => fetch(origin + path, { signal: AbortSignal.timeout(3000), ...options });
  const snapshot = async () => (await get(route + '/snapshot')).json();
  const open = async (generation, after, headers) => {
    const controller = new AbortController();
    captured.add(controller);
    const response = await get(eventPath(generation, after), { headers,
      signal: AbortSignal.any([controller.signal, AbortSignal.timeout(3000)]) });
    assert.equal(response.status, 200);
    assert.match(response.headers.get('content-type'), /^text\/event-stream/);
    assert.equal(response.headers.get('x-accel-buffering'), 'no');
    assert.equal(response.headers.get('content-encoding'), null);
    assert.equal(response.headers.get('access-control-allow-origin'), null);
    const reader = response.body.getReader();
    const utf8 = new TextDecoder('utf-8', { fatal: true });
    let pending = '';
    return {
      async event() {
        while (!pending.includes('\n\n')) {
          const next = await reader.read();
          if (next.done) { assert.equal(pending + utf8.decode(), ''); return null; }
          pending += utf8.decode(next.value, { stream: true });
        }
        const end = pending.indexOf('\n\n');
        const lines = pending.slice(0, end).split('\n');
        pending = pending.slice(end + 2);
        const data = lines.find(line => line.startsWith('data: '));
        const id = lines.find(line => line.startsWith('id: '));
        return data ? { frame: JSON.parse(data.slice(6)), id: id?.slice(4) } : { comment: lines[0] };
      },
      abort() { captured.delete(controller); controller.abort(); },
    };
  };
  return { fixture, origin, get, snapshot, open };
}

async function expectFrame(stream, type, cursor) {
  let record = await stream.event();
  while (record?.comment) record = await stream.event();
  assert.equal(record?.frame?.type, type);
  if (cursor !== undefined) assert.equal(record.frame.cursor, cursor);
  assert.equal(record.id, type === 'delta' ? cursor : undefined);
  return record.frame;
}
async function expectCaughtUp(stream, cursor) {
  const baseline = await expectFrame(stream, 'active');
  assert.equal(baseline.at, cursor);
  assert.equal(baseline.serial, '0');
  assert.equal(baseline.value, null);
  await expectFrame(stream, 'caught_up', cursor);
}

test('snapshot is bounded; replay joins live exactly once at the captured cut', async t => {
  const { fixture, get, snapshot, open } = await boot(t);
  const initial = await snapshot();
  assert.equal(initial.v, 1);
  assert.equal(initial.cursor, '9007199254740991');
  assert.deepEqual(initial.rows.map(row => row.order), ['17', '18', '19', '20', '21', '22', '23', '24']);
  const disconnected = fixture.append('first \u{1f310}');
  const replayed = fixture.append('second\nnot another SSE frame');
  const stream = await open(initial.generation, initial.cursor, { 'Last-Event-ID': replayed });
  // Headers are flushed and the replay cut captured before consumers read.
  const whileJoining = fixture.append('live before caught-up consumed');
  assert.equal(disconnected, '9007199254740992');
  assert.equal((await expectFrame(stream, 'delta', disconnected)).after, initial.cursor);
  assert.equal((await expectFrame(stream, 'delta', replayed)).after, disconnected);
  await expectCaughtUp(stream, replayed);
  assert.equal((await expectFrame(stream, 'delta', whileJoining)).after, replayed);
  stream.abort();

  const next = fixture.append('after disconnect');
  const resumed = await open(initial.generation, whileJoining, { 'Last-Event-ID': initial.cursor });
  assert.equal((await expectFrame(resumed, 'delta', next)).after, whileJoining);
  await expectCaughtUp(resumed, next);
  resumed.abort();
  const noReplay = await open(initial.generation, next);
  await expectCaughtUp(noReplay, next);

  const page = await (await get(historyPath(initial))).json();
  assert.equal(page.at, initial.cursor);
  assert.equal(page.for_before, initial.before);
  assert.deepEqual(page.rows.map(row => row.order), ['9', '10', '11', '12', '13', '14', '15', '16']);
  const oldest = await (await get(historyPath(initial, page.before))).json();
  assert.equal(oldest.before, null);
  assert.equal(oldest.rows[0].order, '1');
  assert.equal(oldest.rows.at(-1).order, '8');
});

test('retention requests reset; read-only and fixture generation boundaries', async t => {
  const { fixture, origin, get, snapshot } = await boot(t, { replayFrames: 2, rowRetention: 24 });
  const initial = await snapshot();
  const latest = Array.from({ length: 9 }, (_, i) => fixture.append('change ' + i)).at(-1);
  for (const request of [
    eventPath(initial.generation, initial.cursor),
    eventPath(initial.generation, (BigInt(latest) + 1n).toString()),
    eventPath('wrong_generation', latest),
    historyPath(initial),
  ]) {
    const res = await get(request);
    assert.equal(res.status, 409);
    assert.deepEqual(await res.json(), { error: 'resnapshot' });
  }
  for (const invalid of ['01', '-1', '18446744073709551616']) {
    assert.equal((await get(eventPath(initial.generation, invalid))).status, 400);
  }
  assert.equal((await get(eventPath(initial.generation, latest) + '&after=0')).status, 400);
  assert.equal((await get(route + '/snapshot', { method: 'POST' })).status, 405);
  assert.equal((await get('/v1/events')).status, 404);
  const unexpectedHost = await new Promise((resolve, reject) => {
    httpGet(origin + route + '/snapshot', { headers: { Host: 'example.test' } }, res => {
      res.resume();
      resolve(res.statusCode);
    }).on('error', reject);
  });
  assert.equal(unexpectedHost, 400);
  assert.throws(() => fixture.append('\u0000'.repeat(1500)), /invalid fixture text/);
  assert.throws(() => fixture.append('\ud800'), /invalid fixture text/);
  assert.equal((await snapshot()).cursor, latest);
});

test('three independent slow viewers never block two fast readers; behind-retention viewers reset', async t => {
  const gates = [];
  const blocked = new Set();
  const { fixture, get, snapshot, open } = await boot(t, {
    replayFrames: 4,
    write(res, chunk) {
      const accepted = res.write(chunk);
      if (chunk.includes('"type":"caught_up"') && gates.length < 3 && !blocked.has(res)) {
        blocked.add(res);
        gates.push(res);
        return false; // deterministic downstream backpressure, not a socket timing proxy
      }
      return accepted;
    },
  });
  const initial = await snapshot();
  const sleepers = [];
  for (let i = 0; i < 3; i++) {
    const stream = await open(initial.generation, initial.cursor);
    await expectCaughtUp(stream, initial.cursor);
    sleepers.push(stream);
  }

  const fast = await Promise.all(Array.from({ length: 2 },
    () => open(initial.generation, initial.cursor)));
  await Promise.all(fast.map(stream => expectCaughtUp(stream, initial.cursor)));
  const one = fixture.append('fast readers do not wait for sleepers');
  await Promise.all(fast.map(stream => expectFrame(stream, 'delta', one)));
  gates[0].emit('drain');
  await expectFrame(sleepers[0], 'delta', one);
  for (let i = 0; i < 4; i++) {
    const next = fixture.append('roll exact retained journal ' + i);
    await Promise.all([...fast, sleepers[0]].map(stream => expectFrame(stream, 'delta', next)));
  }
  assert.equal(fixture.viewerCount, 3);
  for (const stream of sleepers.slice(1)) await assert.rejects(stream.event(), { name: 'TypeError' });
  assert.equal((await get(eventPath(initial.generation, initial.cursor))).status, 409);

  // Closing a viewer only changes that viewer's membership.
  sleepers[0].abort();
  const final = fixture.append('still independent');
  await Promise.all(fast.map(stream => expectFrame(stream, 'delta', final)));
  fixture.end('revoked');
  for (const stream of fast) {
    assert.equal((await expectFrame(stream, 'ended')).reason, 'revoked');
    assert.equal(await stream.event(), null);
  }
  assert.equal(fixture.viewerCount, 0);
  assert.deepEqual(await snapshot(), { v: 1, type: 'ended', generation: initial.generation, reason: 'revoked' });
  assert.throws(() => fixture.append('must never leak'), /already ended/);
  const closed = await open(initial.generation, initial.cursor);
  await expectFrame(closed, 'ended');
  assert.equal(await closed.event(), null);
});

test('a native HTTP writable high-water mark drains and preserves all replay IDs', async t => {
  let backpressure = 0;
  const { fixture, snapshot, open } = await boot(t, {
    write(res, chunk) {
      const accepted = res.write(chunk);
      if (!accepted) backpressure++;
      return accepted;
    },
  });
  const initial = await snapshot();
  const body = 'synthetic replay: ' + 'x'.repeat(7600);
  const cursors = Array.from({ length: 35 }, () => fixture.append(body));
  const stream = await open(initial.generation, initial.cursor);
  for (const cursor of cursors) {
    const data = await expectFrame(stream, 'delta', cursor);
    assert.equal(data.changes[0].row.text, body);
  }
  await expectCaughtUp(stream, cursors.at(-1));
  assert.ok(backpressure > 0, 'exercise real ServerResponse.write() false');
});

test('caught-up and live delivery wait for drain on the preceding active baseline', async t => {
  let gate;
  const writes = [];
  const { fixture, snapshot, open } = await boot(t, {
    write(res, chunk) {
      const accepted = res.write(chunk);
      writes.push(chunk);
      if (chunk.includes('"type":"active"')) {
        gate = res;
        return false;
      }
      return accepted;
    },
  });
  const initial = await snapshot();
  const stream = await open(initial.generation, initial.cursor);
  assert.equal((await expectFrame(stream, 'active')).at, initial.cursor);
  const next = fixture.append('live during a blocked baseline');
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(writes.length, 1);
  gate.emit('drain');
  await expectFrame(stream, 'caught_up', initial.cursor);
  await expectFrame(stream, 'delta', next);
});

test('heartbeats do not advance the durable ID; terminal state disconnects a blocked viewer', async t => {
  const { fixture, snapshot, open } = await boot(t, {
    heartbeatMs: 15,
    write(res, chunk) {
      const accepted = res.write(chunk);
      return chunk.startsWith('id: ') ? false : accepted;
    },
  });
  const initial = await snapshot();
  const stream = await open(initial.generation, initial.cursor);
  await expectCaughtUp(stream, initial.cursor);
  assert.deepEqual(await stream.event(), { comment: ': heartbeat' });
  const next = fixture.append('last accepted write');
  await expectFrame(stream, 'delta', next);
  fixture.end('expired');
  assert.equal(fixture.viewerCount, 0);
  await assert.rejects(stream.event(), { name: 'TypeError' });
  const resumed = await open(initial.generation, next);
  assert.equal((await expectFrame(resumed, 'ended')).reason, 'expired');
  assert.equal(await resumed.event(), null);
});
