# EV guest protocol v1 experiment

A transport-free TypeScript decoder and pure reducer for projected data shared by a browser client and a future React Native iOS client. No dependencies, React, sockets, Iroh, browser globals, credential handling, or owner API. This is an experiment, not a deployed protocol. The host authenticates each grant and applies its allowlist before emission. Exact schemas reject unknown fields; version incompatible changes. Render projected text as inert content; no automatic links, image requests, markup privileges or implicit storage.

## Wire

Each frame is a single bounded JSON string with `v:1`, `generation` (opaque audience lineage), and `type`. IDs and row order/version are share-local, not owner IDs or raw journal sequence numbers. Durable cursors, ranks, revisions and transient serials are canonical unsigned decimal strings capped at uint64; neither client converts them to JS Number. Active text snapshots avoid UTF-16/UTF-8 offset confusion. Opaque history tokens are not forward event cursors. The protocol does not describe grants or URLs.

| Frame | Fields beyond envelope | Contract |
| --- | --- | --- |
| `snapshot` | `cursor`, `rows`, `before` | Atomic newest bounded page and cut. Strict ascending row order; `before:null` means no older page. At most one per attach, when resuming does not suffice. |
| `delta` | `after`, `cursor`, `changes` | One ordered durable transaction and cursor step. Atomic row upserts or removes `{id,rev}`; identity, row rank/order, kind and turn stay stable. |
| `active` | `at`, `serial`, `value` | Replaceable active text for that durable cut and this connection. Null clears active. ID is the future committed message’s ID; serial increases independently of the forward cursor. |
| `caught_up` | `cursor` | Replay through that exact cut is complete. Every attach sends a fresh `active` sample at the cut before this marker, using `value:null` if inactive, even when no records were replayed. Missing records or baseline require resnapshot. |
| `page` | `at`, `for_before`, `before`, `rows` | Older rows frozen at initial cut, only in response to the matching request. Merge by revision; never advance forward cursor or resurrect tombstones. |
| `ended` | `reason` | Revoked, expired or share ended. Current in-memory state clears; already downloaded data cannot be recalled. |

Rows can be explicit human/assistant/system messages, tool status with fixed generic categories, or turn status. No decoder accepts command args/results, attachments, private paths, owner-event shapes or hidden metadata. The Rust projection starter emits only approved message rows with no backpaging; there is no production Watch/resume service. Limits are 256 KiB/frame, 32 KiB/text, 128 rows/page or snapshot, and 32 changes/transaction. The transport must enforce the byte cap while buffering too.

## Adapter

1. Start each connection with a never-reused local `attempt` and the generation from the grant. Offer the previous cursor only if its matching durable state and generation survive together. EventSource receipt or a download's cut is not an applied cursor. A generation change clears old state. The reducer fences the most recently ended generation even after switching views; the adapter must still retire retries from old selections and validate grants independently.
2. Invoke `decodeFrame`, then `reduce(state, {type:'frame', attempt, frame})`. For invalid transport payloads dispatch `invalid_frame` without echoing raw bytes; set `unsupportedVersion` when the decoder identifies it. Incompatible protocols terminate without an infinite retry. Ignore frames from retired attempts. React Native should retire an attempt on suspension as appropriate and ask for an active baseline on foreground.
3. Transport owns timers and retries. Start the gap timer only while buffered durable transactions or a future active baseline are unresolved. Reducer accepts eight near-future transactions and requests a fresh snapshot for larger, timed or conflicting gaps. `cursor` advances after an accepted durable transaction, never on transient delivery, paging, or receipt alone.
4. For history, call `page_begin` with the current `before` token, request it at `history.at`, and route the response through the same attempt. `page_failed` allows retry. Anchor the actual viewport by row ID outside the reducer. The experiment retains up to 2,048 rows and 2,048 deletions; accepted backward pages are capped at 64 per snapshot. Refresh/performance policy is not final. Resnapshot retries need a finite attempt budget and backoff; after exhausting it, surface a recoverable error instead of spinning. Active frames share the current durable row array.
5. On terminal grant loss clear cached state for that grant and do not automatically reconnect. Persistence policy is separate from this reducer. Do not persist raw owner responses or invite secrets.

## Run

```sh
# From this directory after integration in the EV checkout:
node --experimental-strip-types --test test/*.test.mjs
# For separated staging, point to the Rust projection’s emitted fixture:
EV_GUEST_RUST_FIXTURE=/absolute/path/guest-snapshot-v1.json node --experimental-strip-types --test test/*.test.mjs
# Optional static check with TypeScript 5.7+ installed on the host:
tsc -p tsconfig.json
```

The interop test exercises the Rust prototype's golden snapshot, not a second hand-authored copy. Node's type stripping executes runtime TypeScript; it does not type-check or verify a browser/native bundle.
