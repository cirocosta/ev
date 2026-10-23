# Rust migration checkpoint

The unreleased Go implementation has been removed. The backend, terminal client,
viewer, and helpers now build from one root Cargo workspace. This checkpoint
favors Rust ownership and shared contracts over historical byte compatibility.

## Design

`ev-protocol` shares provider messages, configuration types, and transition rules.
The backend retains authoritative state; the viewer retains presentation state.
`PreparedEvent` validates and decodes a transition once before journal admission.
Successful persistence precedes committing it to the fold.

Native tools, provider adapters, stores, and optional integrations have dedicated
crates. Execution owns its resources and cancellation. Independent reads, queues,
streams, and retained subprocesses have explicit limits. HTTP streams use async
receivers, so idle followers do not occupy the shared blocking pool. The shared
client also supervises remote sessions instead of duplicating that transport.

### Agave reference

The migration examined Anza's Agave at commit
[`7a5b868c406d5720236a74e5aba81b5aa7e2444d`](https://github.com/anza-xyz/agave/tree/7a5b868c406d5720236a74e5aba81b5aa7e2444d).
Two concrete patterns informed event admission:

- [Transaction view construction](https://github.com/anza-xyz/agave/blob/7a5b868c406d5720236a74e5aba81b5aa7e2444d/runtime-transaction/src/runtime_transaction/transaction_view.rs)
  validates through borrowed views and retains prepared metadata.
- [Sanitization configuration](https://github.com/anza-xyz/agave/blob/7a5b868c406d5720236a74e5aba81b5aa7e2444d/runtime-transaction/src/sanitize_config.rs)
  keeps validation limits in one place. ev similarly shares read-only transition
  checks with the mutating viewer fold.

The first Rust admission implementation cloned growing history indexes for each
event. The replacement borrows those indexes and retains the decoded event.
The following measurements compare those two Rust implementations, not Go and Rust:

| Prior turns | Clone-based message admission | Borrowed admission |
| ---: | ---: | ---: |
| 1 | 1.014 us | 0.809 us |
| 100 | 5.373 us | 0.823 us |
| 1,000 | 47.734 us | 0.818 us |
| 10,000 | 977.422 us | 0.827 us |

Linux, Rust 1.99.1, release profile; five rounds of 500 validations for each case.
Both versions used the same host and history fixtures. Other migration builds were
active, so these are local evidence of scaling, not stable platform budgets.
The benchmark excludes journal writes, model calls, and UI frames. Reproduce the
current side with `cargo bench -p ev-protocol --bench admission`.

### Nanocodex reference

The supplied `gakonst/nanocodex` URL redirects to `gakonst/nanocode`. The review used
commit [`5cad5395e181adce7daeaa83326af92239ffa8e3`](https://github.com/gakonst/nanocode/tree/5cad5395e181adce7daeaa83326af92239ffa8e3).
Its [crate boundaries](https://github.com/gakonst/nanocode/blob/5cad5395e181adce7daeaa83326af92239ffa8e3/crates/README.md),
[typed tool contracts](https://github.com/gakonst/nanocode/blob/5cad5395e181adce7daeaa83326af92239ffa8e3/crates/core/tool-contracts/src/lib.rs),
and [admission guards](https://github.com/gakonst/nanocode/blob/5cad5395e181adce7daeaa83326af92239ffa8e3/crates/runtime/tool-host/src/runtime/admission.rs)
are useful references for smaller follow-up work. No source was copied and no
nanocode dependency was added.

## Verification scope

The Rust suite exercises strict event folding, journal failure/recovery, ownership,
controller permissions, native model streams, provider replay, token refresh,
MCP/OAuth, file tools, retained shells, managed Git workspaces, remote protocol
fixtures, terminal interaction, HTTP cursors, and bounded asynchronous streams.

Local integration checks include a real scratch daemon with a scripted Chat SSE
provider, terminal approval/question/queue/steering/interruption controls, actual
WebRTC/Opus and dictation loopback exchanges, and an HTTP stress test with 64 idle
streams sharing only two blocking workers. They use isolated state and fake
credentials. They do not establish production model or cross-platform behavior.

Live Chromium startup was blocked by the host's `No usable sandbox!` error. The
sandbox was not disabled. macOS desktop/audio helpers, actual remote machines,
production provider calls, macOS packaging, and real GUI frame performance remain
unverified on the Linux migration host.

## Deliberate follow-up work

- Transcript-assisted bug investigation and publication (`report_bug`) is deferred.
  The tool is not advertised; it does not return placeholder success.
- Background memory consolidation remains deferred. Fact storage, recall, editing,
  scopes, history, and proposals are implemented.
- Machine process-group CPU/RSS totals are omitted rather than fabricated.
- Remote voice detaches when its transport is lost. Session execution continues;
  automatic voice reattachment needs a focused follow-up.
- Portable worker installation now consumes explicitly supplied target artifacts.
  Native installation does not automatically cross-compile four platforms.
- Typed prepared tool calls and narrower typed outcomes can further reduce dynamic
  JSON decoding in the agent loop. They do not require another broad migration.

The existing viewer crate remains together where it owns GPUI presentation.
Further extraction should follow reusable responsibilities or measured build/runtime
benefits, rather than a target crate count.
