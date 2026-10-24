# Rust migration

The unreleased Go implementation has been removed. The backend, terminal client,
viewer, and helpers now build from one root Cargo workspace. The port includes
the original execution, background, integration, and client workflows. Its
contracts are observable behavior and resource ownership; unreleased Go file
formats are not a byte-for-byte compatibility promise.

The comparison source is Go commit
[`0a343a9cb0dc354a69d04f4c0aff268fc1fbadd0`](https://github.com/cirocosta/ev/tree/0a343a9cb0dc354a69d04f4c0aff268fc1fbadd0).
Review used its workflows and failure tests, including capabilities absent from
the first Rust checkpoint. The evidence below identifies the implemented
boundaries and meaningful checks. Passing test counts alone does not establish
functional parity or validate every deployed host.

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

The [architecture](architecture.md) describes the crate responsibilities.
Shared visual validation serves the viewer and native diagram repair. Provider
messages, protocol folds, client transport, files, and scoped stores are reused
across interfaces. GPUI presentation stays in `ev-view`; further extraction needs
a reusable responsibility or measured build/runtime benefit.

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

## Capability and evidence map

The first checkpoint's deferred bug reports, memory consolidation, process
telemetry, remote voice reconnect, and automatic portable worker production now
have implementations. The audit also restored planning and explicit skill
context, diagram repair, answer annotations, peer memory synchronization,
notification aggregation, terminal interaction, and transport behavior.

The links below point to maintained code and tests. Most integration fixtures use
private scratch state, loopback servers, fake credentials, and scripted providers.
They exercise real persistence, subprocess, HTTP, and codec boundaries without
requiring paid inference or public mutations.

| Capability | Implementation and acceptance evidence |
| --- | --- |
| Durable session authority and recovery | [Journal tests](../crates/ev-session/src/journal.rs) cover uncertain writes, torn tails and writer exclusion. [Admission tests](../crates/ev-protocol/tests/admission.rs) compare borrowed validation with the fold and reject stale prepared events. [Authority fixtures](../crates/ev-protocol/src/authority.rs) retain Go acceptance/projection cases. |
| Native and hosted turns | [Runtime tests](../crates/ev-session/src/tests.rs) exercise input identity, steering, approval/question admission, per-turn prompt persistence, usage recovery, goals and compaction. [Ownership tests](../crates/ev-session/tests/ownership_review.rs) cover bounded reads, steering retirement and resource shutdown. Hosted Claude uses native Claude tools with mediated approvals and recorded round boundaries. |
| Planning, skills and annotations | [Context tests](../crates/ev-session/src/context.rs) preserve requested skill bodies through source deletion/compaction and reset inherited planning policy after a real fork. [Mark tests](../crates/ev-session/src/marks.rs) bind answer references to visible shell results. [CLI executable tests](../crates/ev-cli/tests/executable.rs) exercise enabled annotations through the backend. |
| Managed projects and history lifecycle | [Project integration tests](../crates/ev-store/tests/project.rs) cover catalog CAS, pinned selection, independent checkout, non-UTF-8 Git paths and safe removal. [Lifecycle tests](../crates/ev-session/src/lifecycle.rs) cover immutable fork retry, blobs, managed discovery, reviewed archive and deletion ownership. |
| Native tools and retained shells | [Tool lifecycle tests](../crates/ev-tools/tests/lifecycle.rs) exercise process groups and partial startup cleanup. [Runner fixtures](../crates/ev-tools/tests/test_runs.rs) retain original test-output evidence. [Skill tests](../crates/ev-tools/src/skills.rs) verify immutable discovery and confined resource reads. |
| Provider streams, replay and credentials | [Provider fixtures](../crates/ev-provider/src/integration_tests.rs), [Claude protocol tests](../crates/ev-provider/src/claude/protocol.rs) and [audit evidence](../crates/ev-provider/src/audit.rs) cover request/replay formats, fragmented streams, errors, context limits, accepted-input provenance and credential boundaries. |
| Memory versions, recall and consolidation | [Store tests](../crates/ev-store/tests/memory.rs) cover moves, tombstones, recall and peer convergence. [Session memory tests](../crates/ev-session/tests/memory_parity.rs) cover serialized moves and recall after compaction. [Atomic consolidation](../crates/ev-store/src/memory/consolidate.rs) compares captured facts before durable batch mutation; [scheduler tests](../crates/ev-session/src/background/consolidate/tests.rs) protect pinned/newer facts and use proposals for session changes. |
| Background audits, workflows and peer sync | [Background tests](../crates/ev-session/src/background/tests.rs) cover shared quotas, dynamic disable, accepted-input objectives, committed-input recovery, source version/reversion queues and failed-workflow isolation. [Peer fixtures](../crates/ev-session/src/background/memory_sync/tests.rs) cover admitted project-only history, rejected-version caching, cancellation and slow-peer isolation. [Source fixtures](../crates/ev-session/src/background/sources/pagination_tests.rs) exercise paginated GitHub/Jira polling. |
| Bug reports and visual repair | [Bug transaction tests](../crates/ev-session/src/bugs/tests.rs) cover private evidence receipts, duplicate candidates, durable publication intent, lost-response reconciliation and deletion/cancellation. [Diagram tests](../crates/ev-session/src/diagrams/tests.rs) use the shared validator, bound repair attempts, reject returned tools and preserve paid usage. See [bug reports](bug-reports.md) for publication behavior. |
| HTTP, notifications and machine telemetry | [API tests](../crates/ev-server/src/api.rs) retain HTTP contract fixtures and real routes. [Transport](../crates/ev-server/src/transport.rs) and [gzip tests](../crates/ev-server/src/gzip.rs) cover header/write bounds, live-stream continuity and replay compressor release. [Notifications](../crates/ev-server/src/notifications.rs) cover child aggregation and machine transitions. [Process fixtures](../crates/ev-server/src/procs.rs) and [HTTP telemetry](../crates/ev-server/src/machine_tests.rs) measure owned process groups. |
| Remote supervision and portable workers | [Child transport](../crates/ev-client/src/children.rs) and [supervision tests](../crates/ev-session/src/remote_children.rs) cover replay cursors, lost responses, task identity and human takeover. [Private sshd acceptance](../crates/ev-remote/tests/live_ssh.rs) exercises forwarding/reconnect. [Worker tests](../crates/ev-remote/tests/worker_cli.rs) verify binary format and immutable bundles. [Automatic production](../scripts/build-workers.sh) builds one source snapshot for all four worker targets before installation publishes its manifest. |
| Browser and MCP | [Sandboxed browser acceptance](../crates/ev-browser/tests/live.rs) covers real pages, references, navigation, tabs, waits, screenshots and cancellation. [Browser fault tests](../crates/ev-browser/src/runtime.rs) preserve partial frames and retry cleanup ownership. [MCP catalog tests](../crates/ev-mcp/tests/catalog.rs), [transport](../crates/ev-mcp/src/transport.rs) and [OAuth fixtures](../crates/ev-mcp/src/oauth.rs) cover per-dispatch trust, login changes, token rotation and lazy resource cleanup. |
| Voice and desktop helpers | [Raw follow tests](../crates/ev-client/src/raw_follow.rs) and [server voice tests](../crates/ev-server/src/voice_tests.rs) cover reconnect cursors, partial frames and joined cancellation. [Voice ownership](../crates/ev-voice/src/owner.rs), [realtime sessions](../crates/ev-voice/src/realtime/session.rs) and [dictation tests](../crates/ev-voice/src/dictate.rs) cover loopback media, transcript ordering, completion, overflow and native process shutdown. [Computer adapter](../crates/ev-computer/src/native.rs) owns the macOS helper boundary. |
| Terminal client and existing viewer | [CLI executable acceptance](../crates/ev-cli/tests/executable.rs) uses an actual private daemon for streamed turns, file revisions, memory, project/routine APIs and annotations. [Terminal modules](../crates/ev-cli/src/terminal) test editing, bounded asynchronous requests, control handoff and draft recovery. The existing [viewer tests](../crates/ev-view/src) continue to cover GPUI state, rendering and interaction. |

## State and cutover

The executable still uses the configured `EV_STATE` and `EV_HOME` paths. Installing
Rust binaries does not move credentials or private state to another machine.
Worker bundles contain executables and a verified manifest; each executing host
owns its credentials and files. Follow [installation](install.md) and
[remote machine setup](remote.md) for the supported build and deployment paths.

Migration acceptance includes a Linux Rust server reading 68 existing session
journals and the installed viewer's live dump reading that server. A separate
read-only Mac snapshot accepted all 327 journals, containing 29,179 events, while
the Go service continued running. That check found a valid Go compaction-start
record with an explicit zero-valued usage object. The Rust admission fix accepts
only recognized usage fields with valid zero values; malformed or nonzero
outcomes still fail without advancing state. The [compaction admission
regressions](../crates/ev-protocol/src/authority.rs) preserve both cases.

These checks validate the observed corpora, not every historical private sidefile
or future mixed version deployment. The Mac snapshot check does not establish a
Mac Rust daemon cutover. Matching CLI/viewer/backend and worker binaries still
need verification on the host where they run.

The root [checks](../CONTRIBUTING.md#checks) cover the workspace. Plain `make install`
installs native `ev` and `ev-view` without Docker. Portable worker production is
explicit through `make workers` or `make install INSTALL_WORKERS=1` and requires
Docker and the pinned cross toolchain. Prebuilt `WORKER_ARTIFACTS` can be supplied
without Docker. ELF/Mach-O and manifest checks verify target identity and
bytes. The four-target production build and complete bundle verification passed.
Private release smoke tests also ran on Linux x86-64, Linux ARM64, and macOS ARM64:
scripted model turns, actual shell CPU/RSS measurements, durable event replay,
and shutdown cleanup passed. The macOS x86-64 artifact was built and inspected,
but was not executed on an Intel Mac.

## Verification limits

- Sandboxed Chrome live workflows were exercised on macOS. The Linux migration
  host could not start Chrome's sandbox; its CDP fault tests use private pipes.
  The implementation does not disable Chrome's sandbox.
- Native helper compilation and protocol/media loopbacks do not prove physical
  microphone, speaker, Accessibility, Screen Recording or interactive GUI behavior.
  Those require the corresponding macOS permissions and a suitable test session.
- Commercial provider services, live OAuth accounts, actual public GitHub issue
  creation, every tailnet/SSH deployment and every worker architecture are not
  established by local protocol fixtures. The opt-in tests and installation
  checks remain necessary for those environments.
- Linux and macOS process checks measured actual owned groups. These observations
  cover the tested hosts and workloads; they do not establish every deployment.
- Managed checkouts use independent Git object copies without hardlinks. The
  original Darwin clonefile acceleration is not retained; no equivalent APFS
  throughput claim has been measured. Cold listing and GUI frame performance
  also need workload-specific measurement. The admission benchmark above covers
  only event validation.
