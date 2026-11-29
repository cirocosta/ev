# Post-update session catalogue burst (#1873)

This measures the cold same-hint contention left open by #1901, not
its completed dense-rejection cache. Baseline: `cb34791f5165ee05a8196ee2c74dfa1b4d9225ce`,
Linux x86-64, Rust 1.99.1, `cargo build --locked -p ev-cli --bin ev`.

## Reproduction recipe

Use a private, short `EV_STATE` path and private `EV_HOME`. Before starting
`ev serve --tailscale=false --listen 127.0.0.1:<port>`, write 9,000 journals in
`$EV_STATE/sessions`. Journal `n` is named `<id>.jsonl`, where `<id>` is the
16-digit hex of `n * 0x9e3779b97f4a7c15` (wrapping at 64 bits) followed by the
16-digit hex of `n`. Use one `session` record with `seq: 1`, `time:
2026-10-01T00:00:00Z`, its ID, empty `instructions`, `instruction_sources` and
`skills`, null `parent`, and settings `codex`, `gpt-5.5`, `full-access`, `high`.
Use the same synthetic `cwd` for each: `/tmp/ev-catalogue-fixture/` followed by
`source-` eighteen times. The resulting full body is 5.48 MB, compared to
5.21 MB in #1901. This is a comparable reconstruction, not the original driver.

Use `POST /v1/sessions/<first-id>/commands` (`meta.change`) to load the first
session, then warm an ordinary `GET /v1/sessions`. For each of three blocks of
30 rounds per transport:

1. Change that session's title to `catalogue round BB-RRR` and verify the ACK.
2. Connect five clients before a common start barrier. Start four unconditional
   `GET /v1/sessions?last=8` requests and one unconditional full GET, rotating
   submission order once per round. Read the entire response on each client.
3. Check that the full tag changes and the full response contains the updated
   `meta.title.text`. A hinted response with the full tag must have exactly the
   full decoded bytes. Otherwise compare its rows to the eight newest in the
   full response (ties by ascending ID), and check bytes and tag against a
   separate warm projection. Reuse that tag to measure a projected 304.

Measure Unix identity and loopback TCP gzip separately. TCP uses the isolated
owner's bearer token. Count payload bytes before decompression and exclude HTTP
framing. Time each request from the send after the barrier through headers or
the complete payload, excluding decoding/verification. Header time is a client
measurement, not server-handler time. Percentiles use nearest rank.

## Unmodified main

| Transport | Full fallbacks per 120 hints | Fallback payload per block | Full p95 / p99, complete (ms), by block |
| --- | ---: | ---: | --- |
| Unix identity | 90 / 90 / 90 | 493.30 MB | 73.61 / 96.59; 36.30 / 50.92; 37.49 / 37.64 |
| TCP gzip | 90 / 90 / 90 | 23.44 MB | 81.40 / 88.04; 56.41 / 61.35; 60.79 / 112.25 |

Both arms decoded 493.30 MB of full fallbacks per block. First projected
response p95 ranged from 65.53 to 94.80 ms on Unix and 60.35 to 83.68 ms on TCP;
warm 304 p95 ranged from 0.81 to 0.83 ms and 0.63 to 0.78 ms respectively.
The fallback count matches #1901's 90/120 on every block; the byte difference
tracks the reconstructed body size. Ordinary-reader tails varied substantially
between baseline blocks, so the prototype comparison used paired controls.

## Bounded same-hint wait: no transfer win

On the same 9,000-session fixture, interleave three 30-round debug blocks per
transport for unchanged main and the prototype. The prototype lets up to three
same-generation, same-hint followers wait asynchronously for the first scan,
with a 20 ms deadline and no catalogue admission or blocking-handler permit
held during the wait.

| Transport | Full fallbacks, main / prototype | Fallback payload, main / prototype |
| --- | ---: | ---: |
| Unix identity | 270/360 / 270/360 | 1,479,903,624 B / 1,479,903,624 B |
| TCP gzip | 270/360 / 270/360 | 70,305,522 B / 70,305,444 B |

The 78-byte gzip difference did not eliminate a full response. All 540
followers timed out; p95 elapsed wait including wakeup scheduling was 21.83 ms
on Unix and 21.62 ms on TCP. Aggregate handler mean increased in every paired
block. The optimized `ev sessions --last 8` runs matched the exact eight-column
TSV from the full-only oracle and had lower burst p95 with the prototype, but
that CLI arm did not attribute wire bytes. It does not establish a transfer
win. Keep the production path unchanged.

First projected response p95 was about 60–63 ms in the paired debug runs. That
is end-to-end request time, not scan time. To investigate further, separate
admission and rebuild from scan, encoding, and result publication before
considering any change to the wait bound.
