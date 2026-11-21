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

function manualClock() {
  let serial = 0;
  const armed = new Map();
  return {
    schedule(ms, fire) {
      const key = ++serial;
      armed.set(key, {ms,fire});
      return () => { armed.delete(key); };
    },
    timers: () => [...armed].map(([key,{ms}]) => ({key,ms})),
    expire(ms) {
      const entry = [...armed].find(([,timer]) => timer.ms === ms);
      assert.ok(entry, 'deadline armed: ' + ms);
      armed.delete(entry[0]);
      entry[1].fire();
    },
  };
}

const abortableWait = signal => new Promise((_,reject) => {
  signal.addEventListener('abort', () => reject(signal.reason), {once:true});
});
function heldResponse(signal, contentType) {
  let controller;
  return {
    response: new Response(new ReadableStream({
      start(sink) {
        controller = sink;
        signal.addEventListener('abort', () => sink.error(signal.reason), {once:true});
      },
    }), {headers:{'Content-Type':contentType}}),
    send(raw) { controller.enqueue(bytes(raw)); },
  };
}

test('absolute bootstrap expiry includes stalled headers/body and a stream never caught up', async () => {
  for (const stop of ['headers','snapshot-body','catch-up']) {
    const clock = manualClock();
    const events = [];
    let connection, fetched = false, snapshotApplied = false;
    connection = createDemoConnection({
      schedule:clock.schedule,
      fetch: async (path,{signal}) => {
        fetched = true;
        if (stop === 'headers') return abortableWait(signal);
        if (path.endsWith('/snapshot')) {
          if (stop === 'snapshot-body') return heldResponse(signal,'application/json').response;
          return json(snapshot);
        }
        const stream = heldResponse(signal,'text/event-stream');
        stream.send(': heartbeat\n\n'); // Cannot turn a stalled replay into Live.
        return stream.response;
      },
      onStatus:status => events.push(status),
      onFrame:frame => {
        assert.equal(frame.type,'snapshot');
        snapshotApplied = true;
        connection.setApplied({generation:frame.generation,cursor:frame.cursor});
      },
    });
    const running = connection.connect();
    await waitFor(() => fetched && (stop !== 'catch-up' || snapshotApplied), 'stall reached');
    assert.deepEqual(clock.timers().map(timer => timer.ms),[15_000]);
    clock.expire(15_000);
    await running;
    assert.deepEqual(events,['connecting','offline']);
    assert.deepEqual(clock.timers(),[]);
  }
});

test('complete gateway heartbeat resets only live inactivity; explicit retry resumes durable cursor', async () => {
  const clock = manualClock();
  const health = [];
  let wire = empty(), epoch = 'one', stream, connection;
  const requests = [];
  const sampleRow = {id:'kept',turn:'turn',order:'1',rev:'1',kind:'message',role:'assistant',text:'last durable row'};
  connection = createDemoConnection({
    schedule: clock.schedule,
    fetch: async (path,{signal}) => {
      requests.push(path);
      if (path.endsWith('/snapshot')) return json({...snapshot,rows:[sampleRow]});
      stream = heldResponse(signal,'text/event-stream');
      stream.send(data(baseline) + data(caughtUp));
      return stream.response;
    },
    onStatus(value) { health.push(value); },
    onFrame(frame) {
      if (wire.generation === null) wire = reduce(wire,{type:'connect',generation:frame.generation,attempt:epoch});
      wire = reduce(wire,{type:'frame',attempt:epoch,frame});
      if (wire.cursor !== null) connection.setApplied({generation:wire.generation,cursor:wire.cursor});
    },
  });
  let running = connection.connect();
  await waitFor(() => clock.timers()[0]?.ms === 45_000,'live deadline');
  assert.deepEqual(health,['connecting','live']);
  const old = clock.timers()[0].key;
  stream.send('id: 1000\n: keep');
  await new Promise(setImmediate);
  assert.equal(clock.timers()[0].key,old,'no complete heartbeat/frame yet');
  stream.send('-alive\n\n');
  await waitFor(() => clock.timers()[0]?.key !== old,'heartbeat renews live deadline');
  clock.expire(45_000);
  await running;
  assert.equal(health.at(-1),'offline');
  assert.equal(wire.cursor,'1');
  assert.equal(wire.rows[0].text,'last durable row');

  epoch = 'two';
  wire = reduce(wire,{type:'connect',attempt:epoch,generation:wire.generation});
  running = connection.connect({generation:wire.generation,cursor:wire.cursor});
  await waitFor(() => health.at(-1) === 'live','explicit retry caught up');
  assert.equal(requests.filter(path => path.endsWith('/snapshot')).length,1);
  assert.match(requests.at(-1),/after=1$/);
  stream.send(data(ended));
  await running;
  assert.equal(health.at(-1),'ended');
  assert.equal(wire.cursor,null);
  assert.deepEqual(wire.rows,[]);
  assert.deepEqual(clock.timers(),[]);
});

test('history deadline is absolute, retryable, and does not retire a healthy stream', async () => {
  const clock = manualClock();
  const events = [];
  let connection, historySignal;
  connection = createDemoConnection({
    schedule:clock.schedule,
    fetch:async (path,{signal}) => {
      if (path.endsWith('/snapshot')) return json({...snapshot,before:'earlier'});
      if (path.includes('/history?')) {
        historySignal = signal;
        return heldResponse(signal,'application/json').response;
      }
      const live = heldResponse(signal,'text/event-stream');
      live.send(data(baseline) + data(caughtUp));
      return live.response;
    },
    onStatus:next => events.push(next),
    onFrame:frame => {
      if (frame.type === 'snapshot') connection.setApplied({generation:frame.generation,cursor:frame.cursor});
    },
  });
  const running = connection.connect();
  await waitFor(() => events.at(-1) === 'live','healthy stream');
  const page = connection.history({generation:'share_A',at:'1',before:'earlier'});
  await waitFor(() => historySignal,'history body held');
  clock.expire(10_000);
  assert.equal(await page,'retry');
  assert.equal(historySignal.aborted,true);
  assert.deepEqual(events,['connecting','live']);
  assert.deepEqual(clock.timers().map(timer=>timer.ms),[45_000]);
  connection.close();
  await running;
  assert.deepEqual(clock.timers(),[]);
});
