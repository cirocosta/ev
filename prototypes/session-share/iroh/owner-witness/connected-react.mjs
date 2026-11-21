import assert from 'node:assert/strict';
import { readFile, readdir } from 'node:fs/promises';
import { createRequire } from 'node:module';
import { resolve } from 'node:path';
import { pathToFileURL } from 'node:url';
import { setTimeout as sleep } from 'node:timers/promises';

// This is a headless DOM runtime, not native Chromium/layout. The HTTP
// and SSE underneath the production bundle are real TCP network requests.
const url = new URL(process.argv[2]);
assert.equal(url.hostname, '127.0.0.1');
assert.equal(url.protocol, 'http:');
const dist = resolve(process.env.EV_GUEST_BROWSER_DIST);
const require = createRequire(resolve(dist, '..', 'package.json'));
const { Window } = require('happy-dom');
const browser = new Window({ url: url.href });
const nativeFetch = globalThis.fetch;
const requests = [];
const globals = ['window', 'document', 'navigator', 'HTMLElement', 'HTMLIFrameElement',
  'Element', 'Node', 'Event', 'MouseEvent', 'KeyboardEvent', 'MutationObserver'];
const old = new Map(globals.map(name => [name, Object.getOwnPropertyDescriptor(globalThis, name)]));
for (const name of globals) Object.defineProperty(globalThis, name,
  { value: name === 'window' ? browser : browser[name], configurable: true });
globalThis.fetch = async (target, options) => {
  assert.match(target, /^\/share\/v1\/sessions\/demo\//, 'only relative fixture URL');
  const response = await nativeFetch(url.origin + target, options);
  requests.push({target, status: response.status, type: response.headers.get('content-type')});
  return response;
};
const content = () => browser.document.querySelector('main')?.textContent ?? '';
const button = label => Array.from(browser.document.querySelectorAll('button'))
  .find(node => node.textContent.includes(label));
async function until(condition, name) {
  for (let i = 0; i < 250; ++i) {
    const result = condition();
    if (result) return result;
    await sleep(10);
  }
  assert.fail(name + ': ' + content().slice(0, 180));
}
try {
  const response = await nativeFetch(url.href);
  assert.equal(response.status, 200);
  assert.equal(response.headers.get('referrer-policy'), 'no-referrer');
  const html = await response.text();
  assert.match(html, /<div id="root"><\/div>/);
  const asset = (await readdir(resolve(dist, 'assets'))).find(name => name.endsWith('.js'));
  assert.ok(asset, 'package the React browser frontend before this test');
  const assetResponse = await nativeFetch(url.origin + '/assets/' + asset);
  assert.equal(assetResponse.status, 200);
  assert.deepEqual(Buffer.from(await assetResponse.arrayBuffer()),
    await readFile(resolve(dist, 'assets', asset)), 'served and exercised build bytes identical');
  browser.document.body.innerHTML = '<div id="root"></div>';
  await import(pathToFileURL(resolve(dist, 'assets', asset)).href);
  const watch = await until(() => button('Watch session') || button('Watch live'), 'approved invitation display');
  assert.equal(requests.length, 0, 'no share request before deliberately joining');
  watch.click();
  await until(() => content().includes('Can you show the approved transcript?') &&
    content().includes('This reply came from a real EV session.') &&
    content().includes('A new approved message after the snapshot.'), 'initial and post-cut rows rendered');
  assert.equal(browser.document.querySelectorAll('[data-row]').length, 3);
  assert.doesNotMatch(content(), /private fixture reply|Private subsequent prompt/);
  assert.ok(requests.some(r => r.target.endsWith('/snapshot') && r.status === 200 && r.type.includes('application/json')));
  assert.ok(requests.some(r => r.target.includes('/events?generation=real_owner_fixture&after=2') &&
    r.status === 200 && r.type.includes('text/event-stream')));
  console.log('Packaged React rendered approved initial and post-cut EV rows over real loopback HTTP/SSE (Happy DOM; no native browser/layout evidence).');
} finally {
  globalThis.fetch = nativeFetch;
  for (const [name, descriptor] of old) {
    if (descriptor) Object.defineProperty(globalThis, name, descriptor);
    else delete globalThis[name];
  }
  await browser.happyDOM.close();
}
