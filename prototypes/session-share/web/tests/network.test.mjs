import assert from 'node:assert/strict';
import { test } from 'node:test';
import { createFixture } from '../../transport/server.mjs';
import { empty, reduce } from '../../contract/src/reducer.ts';
import { MAX_FRAME_BYTES } from '../../contract/src/protocol.ts';
import { createDemoConnection } from '../src/network.ts';

const base = '/share/v1/sessions/demo';
const bytes = raw => new TextEncoder().encode(raw);
const envelope = type => ({v: 1, generation: 'share_A', type});
const snapshot = {...envelope('snapshot'), cursor: '1', rows: [], before: null};
const ended = {...envelope('ended'), reason: 'expired'};
const caughtUp = {...envelope('caught_up'), cursor: '1'};
const baseline = {...envelope('active'), at: '1', serial: '0', value: null};
const json = frame => new Response(JSON.stringify(frame), {headers:{'Content-Type':'application/json; charset=utf-8'}});
const sse = chunks => new Response(new ReadableStream({
  pull(controller) { (chunks.length ? controller.enqueue(chunks.shift()) : controller.close()); },
}), {headers:{'Content-Type':'text/event-stream; charset=utf-8'}});
const data = (frame, nl = '\n') => 'data: ' + JSON.stringify(frame) + nl + nl;
const waitFor = async (condition, hint) => {
  for (let i = 0; i < 250; i++) {
    if (condition()) return;
    await new Promise(resolve => setTimeout(resolve, 8));
  }
  assert.fail(hint);
};

test('fixture loopback + shared reducer: live, history, reconnect from applied rather than received, and ended', async t => {
  const fixture = createFixture();
  const origin = await fixture.listen();
  t.after(() => fixture.close());
  const urls = [];
  const status = [];
  const seen = [];
  let skipDelta = false;
  let state = empty();
  let attempt = 'first';
  const network = createDemoConnection({
    fetch: (url, init) => {
      assert.ok(url.startsWith(base + '/'));
      urls.push(url);
      return fetch(origin + url, init);
    },
    onStatus: next => status.push(next),
    onFrame: frame => {
      seen.push(frame);
      if (!state.generation) state = reduce(state, {type:'connect', attempt, generation:frame.generation});
      if (skipDelta && frame.type === 'delta') return;
      state = reduce(state, {type:'frame', attempt, frame});
      if (state.cursor !== null) network.setApplied({generation: frame.generation, cursor: state.cursor});
    },
  });
  let running = network.connect();
  await waitFor(() => state.status === 'following', 'initial fixture follow');
  assert.deepEqual(status, ['connecting', 'live']);
  assert.deepEqual(seen.slice(0,3).map(x => x.type), ['snapshot','active','caught_up']);
  let {generation, cursor, history} = state;
  state = reduce(state, {type:'page_begin', attempt, before:history.before});
  assert.equal(await network.history({generation, at:history.at, before:history.before}), 'delivered');
  assert.ok(state.rows.length > seen[0].rows.length);
  skipDelta = true;
  const missed = fixture.append('Split-worthy ♡ 🧪');
  await waitFor(() => seen.some(x => x.cursor === missed), 'fixture delta arrived');
  assert.equal(state.cursor, cursor);
  network.close();
  await running;
  skipDelta = false;
  attempt = 'second';
  state = reduce(state, {type:'connect', attempt, generation});
  running = network.connect({generation,cursor});
  await waitFor(() => state.status === 'following' && state.cursor === missed, 'explicit applied replay');
  assert.equal(new URL(urls.at(-1),origin).searchParams.get('after'), cursor);
  assert.equal(state.rows.at(-1).text, 'Split-worthy ♡ 🧪');
  fixture.end('revoked');
  await running;
  assert.equal(state.status, 'ended');
  assert.equal(status.at(-1), 'ended');
  assert.deepEqual(state.rows, []);
  assert.equal(state.cursor, null);
});

test('stale fixture generation bootstraps once, and a terminal snapshot never opens events', async t => {
  const fixture = createFixture();
  const origin = await fixture.listen();
  t.after(() => fixture.close());
  const paths = [];
  const network = createDemoConnection({
    fetch: (url, init) => { paths.push(url); return fetch(origin+url, init); },
    onFrame(frame) {
      if (frame.type === 'snapshot') network.setApplied(frame);
      if (frame.type === 'caught_up') fixture.end('expired');
    },
  });
  await network.connect({generation:'not_current', cursor:'0'});
  assert.equal(paths.length, 3);
  assert.match(paths[0], /events\?/);
  assert.equal(paths[1], base + '/snapshot');
  assert.match(paths[2], /events\?/);
  paths.length = 0;
  await network.connect();
  assert.deepEqual(paths, [base + '/snapshot']);
});

test('a repeated 409 ends the attempt instead of looping', async () => {
  const paths = [];
  const status = [];
  const network = createDemoConnection({
    async fetch(url) { paths.push(url); return url.endsWith('/snapshot') ? json(snapshot) : new Response(null,{status:409}); },
    onFrame(frame) { network.setApplied(frame); },
    onStatus: s => status.push(s),
  });
  await network.connect({generation:'old', cursor:'0'});
  assert.equal(paths.length, 3);
  assert.deepEqual(status, ['connecting','offline']);
});

test('chunk boundaries including every UTF-8 byte, CRLF and incomplete final frame', async () => {
  const frames = [];
  const status = [];
  const active = {...baseline, value:{turn:'turn_1', id:'message_1', text:'❄🧪é'}};
  const wire = ': heartbeat\r\n\r\nid: ignored\r\n' + data(active,'\r\n') + data(caughtUp,'\r\n') + data(ended).slice(0,-1);
  const network = createDemoConnection({
    async fetch(url) { return url.endsWith('/snapshot') ? json(snapshot) : sse(Array.from(bytes(wire), byte => Uint8Array.of(byte))); },
    onFrame(frame) { frames.push(frame); if (frame.type === 'snapshot') network.setApplied(frame); },
    onStatus: s => status.push(s),
  });
  await network.connect();
  assert.deepEqual(frames, [snapshot, active, caughtUp]);
  assert.deepEqual(status, ['connecting','live','offline']);
});

test('overlong JSON, overlong line, malformed UTF-8, and wrong media type cannot commit', async () => {
  for (const [mode, payload] of [
    ['snapshot', new Response(new Uint8Array(MAX_FRAME_BYTES + 1), {headers:{'Content-Type':'application/json'}})],
    ['snapshot', new Response(JSON.stringify(snapshot), {headers:{'Content-Type':'text/plain'}})],
    ['events', sse([new Uint8Array(MAX_FRAME_BYTES + 8)])],
    ['events', sse([Uint8Array.of(255,10,10)])],
    ['events', sse([bytes(': a\n'.repeat(9))])],
  ]) {
    const seen = [];
    const status = [];
    const network = createDemoConnection({
      async fetch(url) { return mode === 'snapshot' || !url.endsWith('/snapshot') ? payload : json(snapshot); },
      onFrame(frame) { seen.push(frame); if (frame.type === 'snapshot') network.setApplied(frame); },
      onStatus: s => status.push(s),
    });
    await network.connect();
    assert.deepEqual(seen, mode === 'snapshot' ? [] : [snapshot]);
    assert.deepEqual(status, ['connecting','offline']);
  }
});

test('replacement fences late headers (even if fetch ignored abort), leave aborts stream', async () => {
  let slow;
  let released = false;
  const seen = [];
  const status = [];
  let calls = 0;
  let streamSignal;
  const network = createDemoConnection({
    async fetch(url, init) {
      if (++calls === 1) return new Promise(resolve => { slow = resolve; });
      if (url.endsWith('/snapshot')) return json(snapshot);
      streamSignal = init.signal;
      return sse([bytes(data(baseline)+data(caughtUp))]);
    },
    onFrame(frame) { seen.push(frame); if (frame.type === 'snapshot') network.setApplied(frame); },
    onStatus: s => { status.push(s); if (s === 'live') network.close(); },
  });
  const old = network.connect();
  await network.connect();
  slow(new Response(new ReadableStream({cancel() { released = true; }}),
    {headers:{'Content-Type':'application/json'}}));
  await old;
  assert.equal(released, true);
  assert.equal(streamSignal.aborted, true);
  assert.deepEqual(seen, [snapshot,baseline,caughtUp]);
  assert.deepEqual(status, ['connecting','connecting','live']);
});

test('history checks original page anchor and rejects a late replaced request', async () => {
  let delayed;
  let historyCalls = 0;
  const seen = [];
  let eventStream;
  const network = createDemoConnection({
    async fetch(url, init) {
      if (url.endsWith('/snapshot')) return json(snapshot);
      if (url.includes('/history?')) {
        if (++historyCalls === 1) return new Promise(resolve => { delayed = resolve; });
        return json({...envelope('page'), at:'1', for_before:'wrong_anchor', before:null, rows:[]});
      }
      return new Response(new ReadableStream({
        start(controller) {
          eventStream = controller;
          controller.enqueue(bytes(data(baseline)+data(caughtUp)));
          init.signal.addEventListener('abort', () => controller.close(), {once:true});
        },
      }), {headers:{'Content-Type':'text/event-stream'}});
    },
    onFrame(frame) { seen.push(frame); if (frame.type === 'snapshot') network.setApplied(frame); },
  });
  const run = network.connect();
  await waitFor(() => eventStream, 'history test stream');
  const request = {generation:snapshot.generation, at:snapshot.cursor, before:'history_anchor'};
  const first = network.history(request);
  assert.equal(await network.history(request), 'retry');
  delayed(json({...envelope('page'), at:'1', for_before:'history_anchor', before:null, rows:[]}));
  assert.equal(await first, 'cancelled');
  network.close();
  await run;
  assert.deepEqual(seen,[snapshot,baseline,caughtUp]);
});

test('history 409 performs one fresh bootstrap, not an unbounded reset loop', async t => {
  const fixture = createFixture();
  const origin = await fixture.listen();
  t.after(() => fixture.close());
  const snapshots = [];
  let attempts = 0;
  let live = 0;
  const network = createDemoConnection({
    fetch(url, init) {
      if (url.endsWith('/snapshot')) attempts++;
      return fetch(origin + url, init);
    },
    onFrame(frame) { if (frame.type === 'snapshot') { snapshots.push(frame); network.setApplied(frame); } },
    onStatus(status) { if (status === 'live') live++; },
  });
  const first = network.connect();
  await waitFor(() => live === 1, 'first live attempt');
  const request = {generation:snapshots[0].generation, at:snapshots[0].cursor, before:'stale_anchor'};
  assert.equal(await network.history(request), 'reset');
  await first;
  await waitFor(() => live === 2, 'fresh replay after history 409');
  assert.equal(snapshots[0].generation, snapshots[1].generation);
  assert.equal(await network.history(request), 'retry');
  assert.equal(attempts, 2);
  network.close();
});
