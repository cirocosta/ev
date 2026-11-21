// Built viewer + synthetic SSE, same origin and IPv4 loopback only.
import { readFile } from 'node:fs/promises';
import { createServer, request } from 'node:http';
import { pipeline } from 'node:stream';
import { resolve } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { createFixture } from '../transport/server.mjs';

const routes = new Set(['/snapshot', '/events', '/history']
  .map(path => '/share/v1/sessions/demo' + path));
const assets = /^\/assets\/[A-Za-z0-9_-]+\.(?:js|css|ttf)$/;
const csp = "default-src 'self'; object-src 'none'; base-uri 'none'; frame-ancestors 'none'";

export async function launchViewer({
  dist = fileURLToPath(new URL('./dist/', import.meta.url)),
  intervalMs = 2000,
  fixtureOptions, // Trusted in-process harness only; no CLI or HTTP inputs.
} = {}) {
  const index = await readFile(resolve(dist, 'index.html')); // Build first.
  const fixture = createFixture(fixtureOptions);
  const target = new URL(await fixture.listen());
  const server = createServer(async (req, res) => {
    res.setHeader('X-Content-Type-Options', 'nosniff');
    res.setHeader('Cache-Control', 'no-store');
    res.setHeader('Referrer-Policy', 'no-referrer');
    res.setHeader('Content-Security-Policy', csp);
    if (req.headers.host !== '127.0.0.1:' + server.address()?.port ||
        !req.url?.startsWith('/') || req.url.startsWith('//')) {
      res.writeHead(400).end();
      return;
    }
    if (req.method !== 'GET') {
      res.writeHead(405, { Allow: 'GET' }).end();
      return;
    }
    const path = req.url.split('?', 1)[0];
    if (routes.has(path)) {
      const upstream = request(target, { method: 'GET', path: req.url }, incoming => {
        const headers = {};
        for (const key of ['content-type', 'cache-control', 'x-accel-buffering']) {
          if (incoming.headers[key]) headers[key] = incoming.headers[key];
        }
        res.writeHead(incoming.statusCode ?? 502, headers);
        res.flushHeaders(); // Do not wait for a heartbeat or buffer SSE.
        pipeline(incoming, res, () => {});
      });
      res.once('close', () => upstream.destroy());
      upstream.on('error', () => {
        if (!res.headersSent) res.writeHead(502).end();
        else res.destroy();
      });
      upstream.end();
      return;
    }
    try {
      if (path === '/') res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' }).end(index);
      else if (assets.test(path)) {
        const content = await readFile(resolve(dist, path.slice(1)));
        res.writeHead(200, { 'Content-Type': path.endsWith('.js') ? 'text/javascript; charset=utf-8' : path.endsWith('.css') ? 'text/css; charset=utf-8' : 'font/ttf' }).end(content);
      } else res.writeHead(404).end();
    } catch (error) {
      res.writeHead(error.code === 'ENOENT' ? 404 : 500).end();
    }
  });
  try {
    await new Promise((ok, fail) => {
      server.once('error', fail);
      server.listen(0, '127.0.0.1', () => {
        server.off('error', fail);
        ok();
      });
    });
  } catch (error) {
    await fixture.close();
    throw error;
  }

  let serial = 0;
  const timer = intervalMs > 0
    ? setInterval(() => fixture.append('Synthetic live update ' + ++serial), intervalMs)
    : null;
  timer?.unref();
  return {
    origin: 'http://127.0.0.1:' + server.address().port,
    // Test controls only, never HTTP endpoints.
    append: fixture.append,
    end(reason) { clearInterval(timer); fixture.end(reason); },
    async close() {
      clearInterval(timer);
      const stopped = new Promise(ok => server.close(ok));
      server.closeAllConnections();
      await Promise.all([stopped, fixture.close()]);
    },
  };
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const viewer = await launchViewer();
  const stop = () => viewer.close();
  process.once('SIGINT', stop);
  process.once('SIGTERM', stop);
  console.log('Synthetic same-origin demo: ' + viewer.origin + '/?transport=loopback');
}
