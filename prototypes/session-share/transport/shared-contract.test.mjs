import assert from 'node:assert/strict';
import { test } from 'node:test';
import { decodeFrame } from '../contract/src/protocol.ts';
import { empty, reduce } from '../contract/src/reducer.ts';
import { createFixture } from './server.mjs';

const path = '/share/v1/sessions/demo';
const decode = raw => {
  const result = decodeFrame(raw);
  assert.equal(result.ok, true, JSON.stringify(result));
  return result.frame;
};

// Compare exact wire bytes against the sibling production-candidate codec,
// not a second implementation of the wire DTO in the fixture test.
test('HTTP fixture frames feed the shared codec/reducer across reconnect and end', async t => {
  const fixture = createFixture();
  const signal = AbortSignal.timeout(3000);
  const origin = await fixture.listen();
  t.after(() => fixture.close());

  const fetchRoute = (route, query) => fetch(origin + path + route +
    (query ? '?' + new URLSearchParams(query) : ''), { signal });

  async function follow(generation, after, action) {
    const response = await fetchRoute('/events', { generation, after });
    assert.equal(response.status, 200);
    const reader = response.body.getReader();
    const decoder = new TextDecoder('utf-8', { fatal: true });
    let buffer = '';
    try {
      for (;;) {
        const next = await reader.read();
        if (next.done) { assert.equal(buffer + decoder.decode(), ''); return; }
        buffer += decoder.decode(next.value, { stream: true });
        let end;
        while ((end = buffer.indexOf('\n\n')) >= 0) {
          const record = buffer.slice(0, end);
          buffer = buffer.slice(end + 2);
          const data = record.split('\n').find(line => line.startsWith('data: '));
          if (data && action(decode(data.slice(6))) === false) return;
        }
      }
    } finally { await reader.cancel(); }
  }

  const snapshot = decode(await (await fetchRoute('/snapshot')).text());
  let attempt = 'first';
  let state = reduce(empty(), { type: 'connect', attempt, generation: snapshot.generation });
  const apply = frame => { state = reduce(state, { type: 'frame', attempt, frame }); };
  apply(snapshot);

  const first = fixture.append('Synthetic first durable update');
  await follow(snapshot.generation, state.cursor, frame => {
    apply(frame);
    return frame.type !== 'caught_up';
  });
  assert.equal(state.status, 'following');
  assert.equal(state.cursor, first);
  assert.equal(state.liveAt, first);

  state = reduce(state, { type: 'page_begin', attempt, before: snapshot.before });
  apply(decode(await (await fetchRoute('/history', {
    generation: snapshot.generation, at: snapshot.cursor, before: snapshot.before,
  })).text()));
  assert.equal(state.history.at, snapshot.cursor);
  assert.equal(state.rows.length, 17);

  const second = fixture.append('Synthetic interrupted update 🧪');
  attempt = 'second';
  state = reduce(state, { type: 'connect', attempt, generation: snapshot.generation });
  await follow(snapshot.generation, state.cursor, frame => {
    apply(frame);
    return frame.type !== 'caught_up';
  });
  assert.equal(state.status, 'following');
  assert.equal(state.cursor, second);
  assert.equal(state.liveAt, second);
  assert.equal(state.rows.length, 18);
  assert.equal(state.rows.at(-1).text, 'Synthetic interrupted update 🧪');

  attempt = 'third-no-replay';
  state = reduce(state, { type: 'connect', attempt, generation: snapshot.generation });
  const noReplay = [];
  await follow(snapshot.generation, state.cursor, frame => {
    noReplay.push(frame.type);
    apply(frame);
    return frame.type !== 'caught_up';
  });
  assert.deepEqual(noReplay, ['active', 'caught_up']);
  assert.equal(state.status, 'following');
  assert.equal(state.cursor, second);

  fixture.end('revoked');
  await follow(snapshot.generation, state.cursor, frame => { apply(frame); });
  assert.equal(state.status, 'ended');
  assert.deepEqual(state.rows, []);
  assert.equal(state.cursor, null);
});
