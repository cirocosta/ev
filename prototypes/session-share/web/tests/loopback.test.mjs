import assert from 'node:assert/strict';
import { mkdtemp, mkdir, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';
import { launchViewer } from '../loopback.mjs';

test('static viewer and actual SSE use the same restricted loopback origin', async t => {
  const root = await mkdtemp(join(tmpdir(), 'ev-viewer-test-'));
  await mkdir(join(root, 'assets'));
  await writeFile(join(root, 'index.html'), '<script type="module" src="./assets/index-abc.js"></script>');
  await writeFile(join(root, 'assets/index-abc.js'), 'export {};');
  const viewer = await launchViewer({dist: root, intervalMs: 0});
  t.after(async () => { await viewer.close(); await rm(root, {recursive: true, force: true}); });
  const controller = new AbortController();
  const timer = setTimeout(() => controller.abort(), 3000);
  t.after(() => { clearTimeout(timer); controller.abort(); });
  const fetchRoute = (path, opts) => fetch(viewer.origin + path, {signal: controller.signal, ...opts});

  const home = await fetchRoute('/?transport=loopback');
  assert.equal(home.status, 200);
  assert.match(home.headers.get('Content-Security-Policy'), /default-src 'self'/);
  assert.match(await home.text(), /index-abc/);
  assert.match(await (await fetchRoute('/assets/index-abc.js')).text(), /export/);
  assert.equal((await fetchRoute('/assets/missing.js')).status, 404);
  assert.equal((await fetchRoute('/etc/passwd')).status, 404);
  assert.equal((await fetchRoute('/test-controls', {method: 'POST'})).status, 405);
  const base = '/share/v1/sessions/demo';
  const snap = await (await fetchRoute(base + '/snapshot')).json();
  assert.equal(snap.type, 'snapshot');
  const delta = viewer.append('Same-origin replay, not browser memory');
  const events = await fetchRoute(base + '/events?' + new URLSearchParams({generation:snap.generation,after:snap.cursor}));
  assert.match(events.headers.get('Content-Type'), /text\/event-stream/);
  assert.equal(events.headers.get('X-Accel-Buffering'), 'no');
  const reader = events.body.getReader();
  let got = '';
  while (!got.includes('"type":"caught_up"')) {
    const part = await reader.read();
    assert.equal(part.done, false, 'stream ended before replay caught up');
    got += new TextDecoder().decode(part.value);
  }
  viewer.end('sharing_ended');
  while (true) {
    const part = await reader.read();
    if (part.done) break;
    got += new TextDecoder().decode(part.value);
  }
  assert.match(got, new RegExp('id: ' + delta));
  assert.match(got, /"type":"caught_up"/);
  assert.match(got, /"type":"ended"/);
});
