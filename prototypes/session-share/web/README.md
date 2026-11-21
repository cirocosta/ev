# EV read-only web viewer prototype

A runnable, local-only Vite/React/TypeScript slice for the EV browser guest. It consumes the same decoder and projection reducer in `../contract/src` that a network/native guest will use. The invented session demonstrates the invite, read-only feed, terminal and diff excerpts, provisional-to-durable text, an independent reading position, resume, and terminal end. The default demo makes no network requests. The separate loopback mode uses synthetic HTTP only. Neither issues invites or exposes write controls. The isolated bottom toolbar belongs to the fixture runner, not the guest product.

## Run

With Node 24 and npm:

```sh
npm ci
npm run dev
# Or:
npm run build
npm test
npm run preview
```

Click **Watch live**; scroll up to pause. While paused, **Next event** adds a durable event without moving your position. **Stream excerpt** first emits a replaceable provisional row; **Next event** commits the corresponding stable ID. Focus the activity viewport and press **End** (or click **Follow live**) to return to the tail. The individual fenced excerpts have a copy button; text remains selectable even when clipboard permission is unavailable. **Load earlier activity** applies a bounded fixture page. **Drop connection** retains the last good rows; retry now or let the fixture reconnect and replay. **End share** clears transcript and disables re-entry through the old invite; **Reset demo** creates a new local fixture trial.

For a single self-contained file after `npm run build`, run `node scripts/inline.mjs` and open `dist/ev-session-viewer.html`. This is the same compiled app, with its built JS and CSS inlined. The generated bundle and `node_modules` are not checked in.

## Implementation notes

- The four files under `src/ui` come from the official MIT shadcn/ui New York Radix registry. Only the `cn` path and combined Radix import were adapted to use the standalone Slot package. See `shadcn-provenance.json` and `SHADCN_LICENSE.md`.
- The local delivery adapter is `src/demo.ts`. It decodes even synthetic frames, sends the replaceable active baseline before caught-up, and resumes from the projection's applied cursor. The App owns local join/leave and Fixture controls; the Viewer owns keyboard focus, history anchoring, and whether this viewer follows the live edge.
- The loopback Fetch adapter uses the same reducer and Viewer reader state. It implements bounded synthetic replay, never owner API or invite exchange.
- Transcript strings go through React text nodes. The demo render subset recognizes only fenced terminal/diff excerpts; it doesn't interpret HTML. This is not EV's production rich renderer. The small fixture has no virtualization; it memoizes projected rows and scans DOM once for the earlier-page anchor. No sustained throughput, viewport geometry, accessibility-audit, or native-browser rendering claim.
- `npm test` executes the built bundle in an offline DOM harness. It covers fixture connection and reconnect, local scroll and keyboard scope, active-to-durable replacement, history, end and late retry. Browser layout and real scroll anchoring still need browser QA.

## Real loopback fixture

`npm run build && npm run loopback` prints a localhost-only URL. Open it and
click **Watch live** to use real same-origin Fetch/SSE rather than the local
controls above. The launcher serves only this build and three read-only
synthetic routes, binds to `127.0.0.1` on random ports, and has no real EV session,
auth, invitation, or tunnel. A second or third tab gets an independent applied
cursor and reader position. **Drop connection** → **Retry now** resumes after
the last transaction accepted by the reducer. For deterministic end/replay
checks, tests control the fixture in process, not over HTTP. Do not expose the
fixture beyond localhost.

The browser bounds bootstrap (snapshot and initial SSE catch-up) to 15 s and
a history request to 10 s. A live stream may go 45 s without a complete frame
or SSE keepalive comment (the local fixture and Iroh gateway send keepalives
every 15 s). These timeouts are not terminal authorization events. An expired
stream leaves the last applied activity and offers explicit Retry, with no
automatic retry loop; a history timeout leaves the live stream alone.

When the retained SSE cursor ages out, the viewer takes one fresh snapshot.
A paused viewer tries to keep its stable row and viewport offset within the
same share generation: first from the replacement, then using at most two
ordinary earlier pages. While checking, the refreshed feed is marked busy
and the reader can stop by scrolling, including moving the scrollbar. If the row still isn't found, an explicit message
explains the move to the earliest loaded activity; Follow stays paused.
For a much older position a production endpoint could load bounded history
around that row directly. The prototype deliberately does not walk history
unboundedly, and never carries the bookmark to a different share generation.

The same production bundle also runs against the real localhost fixtures inside
the DOM harness: build and run `npm test`. This verifies bytes → HTTP and
SSE parser → reducer → compiled React content, not native browser layout,
accessibility tooling, or frame rate. The standalone HTML keeps the no-network
mode. iOS Universal Links, React Native and real-host shares remain in #1237.
