import { randomUUID } from 'node:crypto';
import { createServer } from 'node:http';
import { pathToFileURL } from 'node:url';

const base = '/share/v1/sessions/demo';
const maxCursor = 18446744073709551615n;
const start = 9007199254740991n;
const allowedEnd = new Set(['revoked', 'expired', 'sharing_ended']);
const defaults = Object.freeze({
  tailRows: 8, pageRows: 8, replayFrames: 64, rowRetention: 256,
  maxViewers: 32, heartbeatMs: 15_000,
});
const seedRows = 24;
const maxFixtureTextBytes = 8 * 1024;
const streamQuantum = 16;

function parseCursor(value) {
  if (value === null || value.length < 1 || value.length > 20 ||
      /[^0-9]/.test(value) || (value.length > 1 && value.startsWith('0'))) return null;
  const result = BigInt(value);
  return result <= maxCursor ? result : null;
}

function row(order, text) {
  return { id: 'row_' + order, turn: 'turn_demo', order: String(order), rev: '1',
    kind: 'message', role: 'assistant', text };
}

function json(res, status, data) {
  return res.writeHead(status, {
    'Content-Type': 'application/json; charset=utf-8',
    'Cache-Control': 'no-store',
    'X-Content-Type-Options': 'nosniff',
  }).end(JSON.stringify(data));
}

function sse(payload) {
  const id = payload.type === 'delta' ? 'id: ' + payload.cursor + '\n' : '';
  return id + 'data: ' + JSON.stringify(payload) + '\n\n';
}

function validQuery(params, keys) {
  return [...params].length === keys.length && keys.every(key => params.getAll(key).length === 1);
}

// Always bind to IPv4 loopback; the transport has no auth, EV access, or owner routes.
export function createFixture(options = {}) {
  const limits = { ...defaults, ...options };
  for (const [key, maximum] of Object.entries({
    tailRows: 24, pageRows: 24, replayFrames: 256, rowRetention: 512,
    maxViewers: 64, heartbeatMs: 60_000,
  })) {
    if (!Number.isSafeInteger(limits[key]) || limits[key] < 1 || limits[key] > maximum) {
      throw new RangeError('invalid fixture limit: ' + key);
    }
  }
  if (limits.rowRetention < seedRows || Math.max(limits.tailRows, limits.pageRows) * (maxFixtureTextBytes + 512) > 240_000) {
    throw new RangeError('invalid fixture row/frame budget');
  }

  const generation = 'localhost_' + randomUUID();
  const frame = (type, fields) => ({ v: 1, type, generation, ...fields });

  // Journal is shared, not replicated per viewer. A blocked viewer holds only
  // its cursor and one Node Writable buffer, not another copy of the replay.
  const rows = new Map();
  for (let i = 1n; i <= BigInt(seedRows); i++) rows.set(i, row(i, 'Synthetic earlier message ' + i));
  let order = BigInt(seedRows);
  let cursor = start;
  let terminal;
  const journal = new Map();
  const viewers = new Set();
  const acceptedWrite = options.write ?? ((res, chunk) => res.write(chunk));

  const firstOrder = () => rows.keys().next().value;
  const replayFloor = () => journal.size ? journal.keys().next().value - 1n : cursor;
  const token = (at, end) => 'history_' + at + '_' + end;
  function windowAt(end, count, floor = firstOrder()) {
    const selected = [];
    for (let n = end; n >= floor && selected.length < count; n--) selected.push(rows.get(n));
    return selected.reverse();
  }

  function snapshot() {
    const selected = windowAt(order, limits.tailRows);
    const beforeOrder = BigInt(selected[0].order) - 1n;
    return frame('snapshot', { cursor: String(cursor), rows: selected,
      before: beforeOrder >= firstOrder() ? token(cursor, beforeOrder) : null });
  }

  function history(at, before) {
    // Fixture rows are immutable/append-only. The token identifies the last
    // included row of the next page, fixed at the snapshot cut.
    // It is neither a credential nor a production token design.
    const match = /^history_([0-9]{1,20})_([0-9]{1,20})$/.exec(before);
    if (!match || match[1] !== String(at) || at < start || at > cursor) return null;
    const end = parseCursor(match[2]);
    const cutOrder = BigInt(seedRows) + (at - start);
    const offset = end === null ? -1n : cutOrder - BigInt(limits.tailRows) - end;
    const retainedAtCut = cutOrder - BigInt(limits.rowRetention) + 1n;
    const cutFloor = retainedAtCut > 1n ? retainedAtCut : 1n;
    if (end === null || token(at, end) !== before || end < cutFloor || offset < 0n || offset % BigInt(limits.pageRows) !== 0n) return null;
    const requestedFirst = end - BigInt(limits.pageRows) + 1n;
    if ((requestedFirst < cutFloor ? cutFloor : requestedFirst) < firstOrder()) return null;
    const selected = windowAt(end, limits.pageRows, cutFloor);
    const previous = BigInt(selected[0].order) - 1n;
    return frame('page', { at: String(at), for_before: before,
      before: previous >= cutFloor ? token(at, previous) : null, rows: selected });
  }

  function discard(viewer) {
    viewers.delete(viewer);
    clearImmediate(viewer.task);
    viewer.task = undefined;
    viewer.res.off('drain', viewer.drain);
  }

  function drop(viewer) {
    discard(viewer);
    viewer.res.destroy();
  }

  function write(viewer, encoded) {
    // false means Node accepted this write but its own buffer filled. Do not
    // write or retain additional output until drain. The browser still replays
    // from its applied cursor, not this transport cursor.
    if (!acceptedWrite(viewer.res, encoded)) viewer.blocked = true;
  }

  function schedule(viewer) {
    if (!viewers.has(viewer) || viewer.blocked || viewer.task) return;
    viewer.task = setImmediate(() => {
      viewer.task = undefined;
      for (let i = 0; i < streamQuantum && !viewer.blocked && viewers.has(viewer); i++) {
        if (viewer.after < replayFloor()) {
          drop(viewer); // next explicit reconnect gets a clear resnapshot
          return;
        }
        if (viewer.cut !== null && viewer.after === viewer.cut) {
          if (!viewer.baselineSent) {
            // This fixture has no active producer; still send a fresh explicit
            // empty baseline at the cut, even when replay contained no deltas.
            viewer.baselineSent = true;
            write(viewer, sse(frame('active', { at: String(viewer.cut), serial: '0', value: null })));
          } else {
            write(viewer, sse(frame('caught_up', { cursor: String(viewer.cut) })));
            viewer.cut = null;
          }
        } else if (viewer.after < cursor) {
          // There is no await between journal lookup, write and cursor advance.
          const next = viewer.after + 1n;
          write(viewer, journal.get(next));
          viewer.after = next;
        } else {
          return;
        }
      }
      if (viewer.after < cursor || viewer.cut !== null) schedule(viewer);
    });
  }

  const heartbeat = setInterval(() => {
    for (const viewer of viewers) {
      if (!viewer.blocked && viewer.cut === null && viewer.after === cursor) {
        write(viewer, ': heartbeat\n\n');
      }
    }
  }, limits.heartbeatMs);
  heartbeat.unref();

  const server = createServer((req, res) => {
    if (req.method !== 'GET') {
      res.setHeader('Allow', 'GET');
      return json(res, 405, { error: 'read_only' });
    }
    const host = req.headers.host;
    if (host !== '127.0.0.1:' + server.address()?.port) {
      return json(res, 400, { error: 'loopback_only' });
    }
    // Reject absolute-form input rather than interpreting it as a relative path.
    if (!req.url?.startsWith('/') || req.url.startsWith('//')) return json(res, 400, { error: 'invalid' });
    let url;
    try { url = new URL(req.url, 'http://127.0.0.1'); }
    catch { return json(res, 400, { error: 'invalid' }); }
    const route = url.pathname;
    const params = url.searchParams;
    if (route === base + '/snapshot') {
      if (!validQuery(params, [])) return json(res, 400, { error: 'invalid' });
      return json(res, 200, terminal ?? snapshot());
    }
    if (route !== base + '/history' && route !== base + '/events') {
      return json(res, 404, { error: 'not_found' });
    }

    const isEvents = route === base + '/events';
    if (!validQuery(params, isEvents ? ['generation', 'after'] : ['generation', 'at', 'before'])) {
      return json(res, 400, { error: 'invalid' });
    }
    const at = parseCursor(params.get(isEvents ? 'after' : 'at'));
    if (at === null) return json(res, 400, { error: 'invalid' });
    if (params.get('generation') !== generation) return json(res, 409, { error: 'resnapshot' });
    if (!isEvents) {
      if (terminal) return json(res, 200, terminal);
      const page = history(at, params.get('before'));
      return page ? json(res, 200, page) : json(res, 409, { error: 'resnapshot' });
    }

    if (!terminal && (at < replayFloor() || at > cursor)) return json(res, 409, { error: 'resnapshot' });
    if (!terminal && viewers.size >= limits.maxViewers) return json(res, 503, { error: 'busy' });
    res.writeHead(200, {
      'Content-Type': 'text/event-stream; charset=utf-8',
      'Cache-Control': 'no-store, no-transform',
      'X-Accel-Buffering': 'no',
      'X-Content-Type-Options': 'nosniff',
    });
    if (terminal) return res.end(sse(terminal));
    res.flushHeaders();

    // Capture the replay boundary and register in one synchronous turn. A
    // newly appended record cannot fall between the replay and follow.
    const viewer = { res, after: at, cut: cursor, baselineSent: false, blocked: false, task: undefined };
    viewer.drain = () => { viewer.blocked = false; schedule(viewer); };
    viewers.add(viewer);
    res.on('drain', viewer.drain);
    res.once('close', () => discard(viewer));
    schedule(viewer);
  });

  function append(text) {
    if (terminal) throw new Error('fixture already ended');
    if (typeof text !== 'string' || !text.isWellFormed() || text.length > maxFixtureTextBytes ||
        Buffer.byteLength(JSON.stringify(text)) > maxFixtureTextBytes) {
      throw new RangeError('invalid fixture text');
    }
    if (cursor === maxCursor) throw new RangeError('fixture cursor exhausted');
    const previous = cursor;
    cursor++;
    const next = row(++order, text);
    rows.set(order, next);
    if (rows.size > limits.rowRetention) rows.delete(firstOrder());
    const encoded = sse(frame('delta', { after: String(previous), cursor: String(cursor),
      changes: [{ op: 'upsert', row: next }] }));
    journal.set(cursor, encoded);
    if (journal.size > limits.replayFrames) journal.delete(journal.keys().next().value);
    for (const viewer of viewers) {
      if (viewer.after < replayFloor()) drop(viewer);
      else schedule(viewer);
    }
    return String(cursor);
  }

  function end(reason = 'sharing_ended') {
    if (!allowedEnd.has(reason)) throw new RangeError('invalid ended reason');
    if (terminal) return;
    terminal = frame('ended', { reason });
    journal.clear();
    rows.clear();
    for (const viewer of viewers) {
      if (viewer.blocked) drop(viewer);
      else {
        discard(viewer);
        viewer.res.end(sse(terminal));
      }
    }
  }

  function listen() {
    return new Promise((resolve, reject) => {
      server.once('error', reject);
      server.listen(0, '127.0.0.1', () => {
        server.off('error', reject);
        resolve('http://127.0.0.1:' + server.address().port);
      });
    });
  }

  async function close() {
    clearInterval(heartbeat);
    for (const viewer of viewers) drop(viewer);
    await new Promise((resolve, reject) => {
      server.close(error => {
        if (error && error.code !== 'ERR_SERVER_NOT_RUNNING') reject(error);
        else resolve();
      });
      server.closeAllConnections(); // only synthetic test sockets, after admission closes
    });
  }
  return { listen, close, append, end, get viewerCount() { return viewers.size; } };
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const fixture = createFixture();
  const origin = await fixture.listen();
  const timer = setInterval(() => fixture.append('Synthetic live update ' + new Date().toISOString()), 2000);
  const stop = async () => { clearInterval(timer); await fixture.close(); };
  process.once('SIGINT', stop);
  process.once('SIGTERM', stop);
  console.log(`Synthetic, unauthenticated loopback fixture: ${origin}${base}/snapshot`);
}
