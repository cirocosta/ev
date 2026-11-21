# EV read-only web viewer prototype

A runnable, local-only Vite/React/TypeScript slice for the EV browser guest. It consumes the same decoder and projection reducer in `../contract/src` that a network/native guest will use. The invented session demonstrates the invite, read-only feed, terminal and diff excerpts, provisional-to-durable text, an independent reading position, resume, and terminal end. It does not contact a server, issue invites, or expose any write controls. The isolated bottom toolbar belongs to the fixture runner, not the guest product.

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

Click **Watch live**; scroll up to pause. While paused, **Next event** adds a durable event without moving your position. **Stream excerpt** first emits a replaceable provisional row; **Next event** commits the corresponding stable ID. Focus the activity viewport and press **End** (or click **Follow live**) to return to the tail. **Load earlier activity** applies a bounded fixture page. **Drop connection** retains the last good rows; retry now or let the fixture reconnect and replay. **End share** clears transcript and disables re-entry through the old invite; **Reset demo** creates a new local fixture trial.

For a single self-contained file after `npm run build`, run `node scripts/inline.mjs` and open `dist/ev-session-viewer.html`. This is the same compiled app, with its built JS and CSS inlined. The generated bundle and `node_modules` are not checked in.

## Implementation notes

- The four files under `src/ui` come from the official MIT shadcn/ui New York Radix registry. Only the `cn` path and combined Radix import were adapted to use the standalone Slot package. See `shadcn-provenance.json` and `SHADCN_LICENSE.md`.
- The local delivery adapter is `src/demo.ts`. It decodes even synthetic frames, sends the replaceable active baseline before caught-up, and resumes from the projection's applied cursor. The App owns local join/leave and Fixture controls; the Viewer owns keyboard focus, history anchoring, and whether this viewer follows the live edge.
- A network adapter should provide the same reducer action path for watch, replay/caught-up, earlier-page and terminal events. Replace the fixture actions and timer, not Viewer reader state. No transport or invite exchange is implemented in this slice.
- Transcript strings go through React text nodes. The demo render subset recognizes only fenced terminal/diff excerpts; it doesn't interpret HTML. This is not EV's production rich renderer. The small fixture has no virtualization; it memoizes projected rows and scans DOM once for the earlier-page anchor. No sustained throughput, viewport geometry, accessibility-audit, or native-browser rendering claim.
- `npm test` executes the built bundle in an offline DOM harness. It covers fixture connection and reconnect, local scroll and keyboard scope, active-to-durable replacement, history, end and late retry. Browser layout and real scroll anchoring still need browser QA.
