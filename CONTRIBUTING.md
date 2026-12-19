# Contributing

This guide explains how to change ev, a coding agent whose sessions run on
the ev server, and how to verify the change. A session is one unit of agent
work. This guide applies to human and agent contributors. Read the
[README](README.md) first for what ev is and how to build it. Run commands
from the repository root.

Read [ev-desk architecture](docs/ev-desk/README.md) for the viewer's crate
boundaries; [check-crates.sh](scripts/check-crates.sh) enforces the protocol,
client, and viewer dependency rules.

## Approach a change

Describe the problem, intended behavior, and verification before implementation.
For large changes, write a plan and have an independent reviewer critique it.
Get an independent implementation review and resolve its findings before
merging.

Use [Google's Rust style
guide](https://google.github.io/styleguide/rustguide.html) for API and
readability guidance. Apply its application-code guidance to this workspace:
favor direct designs, name lifecycle and policy choices, and borrow data when
its lifetime permits. Shared ownership must serve independently owned work.
Rules specific to Chromium or Fuchsia infrastructure do not define this Cargo
workspace's build or concurrency model.

Prefer existing crates and standard library facilities. Add dependencies for a
concrete capability. Keep types and ownership explicit, use narrow interfaces,
and remove abstractions that do not justify their cost. Use short lowercase
comments that explain why, preserving proper names.

Keep commits focused. Use lowercase `area: summary` subjects of at most 50
characters, and wrap bodies at 72 characters.

## Computer tool documentation contract

For every computer-use change, check these surfaces in the same commit and
update each affected surface:

1. The `spec("computer", ...)` description sentences in
   `crates/ev-tools/src/integrations.rs`.
2. `Request::schema()` field descriptions in
   `crates/ev-computer/src/desktop/request.rs`, including action-conditioned
   constraints in the flat schema.
3. The operations table and the relevant prose in
   [Computer control](docs/computer.md), and results, refs, bounds, and platform
   setup in [Computer control reference](docs/computer-reference.md). Together,
   these pages form the guide. Delivery semantics belong in the guide, not the
   tool description.
4. The verbs in [tools.rs](crates/ev-live/src/row/tools.rs) when adding or
   renaming an action.
5. A contradiction sweep across all these surfaces. No surviving sentence may
   contradict the new behavior. For example, replace "verify focus yourself"
   when expected-focus window guards land; do not leave the old instruction
   beside the new contract.

The computer documentation check in `ev-tools` enforces operations-table
coverage. Native behavior tests and schema checks cover implementation
contracts; neither replaces the manual contradiction sweep above.

## Ownership and execution

A session is its journal: the server's append-only, durable record of the
session's events. Durable transitions belong to the authoritative fold in
`ev-protocol`: the code that applies journaled events to build session state
in [authority.rs](crates/ev-protocol/src/authority.rs). The viewer derives
its display from these events through `Transcript` in
[transcript.rs](crates/ev-protocol/src/transcript.rs); its local presentation
state is not another authority. Do not add snapshots as another source of
truth. A successful journal append precedes state publication and execution.
Recovery must account for interrupted work.

Each session has one owner: the server component that serializes the
session's journal writes and state changes behind a mutex. Run model
calls, subprocesses, network requests, and slow discovery outside that
mutex. Bound concurrency and queues; do not spawn one unbounded worker per
input. Keep cancellation and cleanup with the component that starts the
work. Do not change process cwd, environment, or umask for a session. Pass
them explicitly.

Clients present events and submit requests. Closing a client does not
archive its session. Share wire types in `ev-protocol` and transport in
`ev-client`; neither may depend on server implementation or GUI crates.
Server components may use the client for genuine outbound operations, such
as remote child sessions.

A wait treats state as the truth and a wake as a hint. The waiter reads
the state before it sleeps and again after every wake. Bound a wait whose
wake can be lost, as `RECHECK` (250 ms) bounds the approval and question
waits. The bound covers a lost wake, not normal operation. Prefer an event
to a poll where a poll would be the only wake source.

Request acceptance differs from execution completion. A lost response does not
prove a mutation failed. Retry only operations whose identity makes that safe.

Tools execute with the server account's access. Check permissions before
effects, keep resources session-owned, and preserve evidence when
cancellation leaves an external effect uncertain. Managed workspaces are
not OS sandboxes. Keep optional browser, desktop, Model Context Protocol
(MCP), voice, and remote integrations lazy.

## Build and scratch verification

Install the prerequisites in the [README](README.md#build-and-install). The root
[rust-toolchain.toml](rust-toolchain.toml) selects Rust, rustfmt, and clippy.
A C compiler and CMake build bundled audio dependencies. The viewer runs on macOS.
Linux supports headless tests and an [experimental X11 viewer](perf/linux-desk/README.md).

For local iteration, `cargo build` builds `target/debug/ev`, and
`cargo build -p ev-desk` builds `target/debug/ev-view` on macOS. Run those
binaries with private scratch state to check a change without rebuilding an
installed release. The release and packaging profiles remain available for
checks of the artifacts people run.

Use private scratch paths for branch builds. Do not replace an installation or
state directory used by a running personal or shared server.

```sh
# install ev into a scratch directory; empty INSTALL_VIEW skips the viewer app
make install BINDIR=/tmp/ev-check/bin INSTALL_VIEW=
export EV_STATE=/tmp/ev-check/state
export EV_HOME=/tmp/ev-check/home
mkdir -p "$EV_HOME"
chmod 700 "$EV_HOME"
# keep the scratch server off the tailnet (Tailscale network)
printf '%s\n' '{"tailscale": false}' > "$EV_HOME/settings.json"
chmod 600 "$EV_HOME/settings.json"
# the flag overrides settings; disable Tailscale explicitly for this launch too
/tmp/ev-check/bin/ev serve --tailscale=false
```

Use distinct paths for concurrent experiments. Keep `EV_STATE` short on
macOS so the server's Unix socket path, `$EV_STATE/ev.sock`, fits the
platform's path-length limit; see
[Reach the server](docs/http-api.md#reach-the-server). In another terminal,
export the same `EV_STATE` and `EV_HOME` to connect to that server. Isolate
`CODEX_HOME` too when tests must not use personal provider credentials.
Configure provider access ([First session](README.md#first-session)) only
for deliberate live model checks.

To compare prompts without a rebuild, set `EV_PROMPT_LAB` to a directory when
starting the server. `system.md`, `codemode.md` and `memory.md` there replace
those system prompt sections, `codemode-tool.md` replaces the tool
description, and `consolidate.txt` replaces the memory consolidation prompt.

## Checks

Aim for at most 300 lines in each document in `docs/`. A document may
reach 500 lines, the limit the check enforces, when important information
needs the room. Describe current behavior from source and tests, and
update links when moving a topic. Run `make docs-check` after changing
guides or navigation. This optional check needs uv and Python
3.10 or later. It runs a pinned Markdown parser to check lengths, local files,
and heading links. It does not fetch link targets. The first run may download
the parser dependency.

For Desk changes, also run `cargo build --locked --release -p ev-desk`
on macOS. Tests and profiling enable additional features, so they do not
replace a default-feature release build.

Run `make server-perf-compare BASE=<rev>` after changing a server hot path.
It builds `<rev>` and the working tree, runs the server bench binaries of
both with the same flags as `make server-perf`, and flags slower rows and
changed allocation counts. One extra run per revision measures sync and
system call counts, and the command compares them only when both revisions
report them. A case that only one revision has, such as a new one, is
listed with its counts. Its result is advice: times move with machine
load, so repeat a flagged row before acting. A cost stated in a code
comment names the bench case that produced it, so it can be measured
again.

Run the subscriber drop benchmark separately on a quiet machine with at
least two available CPUs so the publisher and teardown threads can run
concurrently. Each `EV_FANOUT_DROP` row reports p95 and p99 teardown
latency in nanoseconds. The teardown thread waits for the publisher's
start marker before starting its timer. The `walk_observed` row covers
drops whose phase check still sees an active sender walk. The check's
atomic read occurs within the timer, before teardown can attempt the
registry lock. The publisher can finish the walk in that interval.
The idle row uses controls from the same accepted pairs, with the same
watcher count and a queued frame. Both rows count all attempted pairs
after warmup, including misses where the phase check did not see the walk.

```sh
cargo test --release -p ev-session --features perf --lib -- \
  --ignored --nocapture --exact session_perf::bench_subscriber_drop
```

The `ev-protocol` and `ev-mermaid` integration tests also use one binary per
crate. Add a module under `tests/protocol/` or `tests/mermaid/`, and register
it in that directory's `main.rs`. Select a module with, for example,
`cargo test -p ev-protocol --test protocol goals::`.

A new integration test of `ev-desk` is a new module of the combined binary:
`crates/ev-desk/tests/desk/<name>.rs` plus one `mod <name>;` line in
`crates/ev-desk/tests/desk/main.rs`, in alphabetical order. The same holds for
`ev-live` (`tests/live/`). Only a test that needs
its own process (a global allocator, an allocation trap, a re-run of the test
binary) is a separate target, and it says why in its first lines.

```sh
make fmt check test
make test-short
make view-check view-test
```

`make check` runs formatting, crate-boundary checks, and strict clippy
across all targets and features. `make test` covers the entire workspace.
`test-short` skips the five crates selected by `view-check` and `view-test`
(`ev-desk`, `ev-live`, `ev-raster`, `ev-visuals`, and `ev-edit`).
Run the toolkit tests in the [ev-ui repository](https://github.com/cirocosta/ev-ui).
Keep all five toolkit dependencies on one revision when upgrading.
Focused iteration uses Cargo.

```sh
cargo test -p ev-session
cargo test -p ev-client
cargo test -p ev-voice
cargo test -p ev-live --lib -- --nocapture
cargo test -p ev-desk -- --nocapture
cargo test -p ev-desk --all-features --test desk composer::   # one module
cargo test -p ev-desk --all-features --test desk composer::NAME -- --exact   # one test
```

The integration tests of `ev-desk` and `ev-live` are one binary per
crate (`crates/ev-desk/tests/desk/main.rs` and
`crates/ev-live/tests/live/main.rs`), with one module per former file. A test
binary links the whole crate stack, so one per file cost gigabytes of disk.
Add a test as a module and one `mod` line, in alphabetical order. The test
name is `module::name`: `cargo test -p ev-desk --all-features --test desk
composer::`. A test that installs a global allocator, or that needs a process
to itself, stays a target of its own and says why in its first lines.

For the native computer helper and the Swift test fixtures, use [SwiftFormat
0.64.4](https://github.com/nicklockwood/SwiftFormat/releases/tag/0.64.4). These
targets leave the voice helper, `crates/ev-voice/assets/duplex.swift`,
unchanged. Set `SWIFTFORMAT` to a local executable if it is not on `PATH`:

```sh
make swift-fmt swift-check SWIFTFORMAT=/path/to/swiftformat
```

`make shell-fmt` formats the shell scripts with shfmt; `make shell-check`
reports unformatted scripts without changing them.

`cargo test -p ev-desk` does not run dependency unit tests. Run `make view-test`
for the complete viewer gate. Follow the one-way dependencies in
[ev-desk architecture](docs/ev-desk/README.md#crates): `ev-live` never
draws, `ev-draw` and `ev-host` do not know each other, and `ev-ui` joins
them. Keep session and card policy in the application, not reusable
components.

When changing feed rows, cards, or styling, use the synthetic showcase on
macOS with `cargo run -p ev-desk -- showcase` (`make view` builds the same
binary as `ev-view`, so `ev-view showcase` also works). It helps compare
states, widths, and appearances without running tools or models, and
`showcase --auto` takes numbered poses; see
[ev-desk architecture](docs/ev-desk/README.md#status). Use it alongside
headless tests.

Test what can break: durable state, recovery, authorization, concurrency,
cancellation, resource cleanup, and client and server integration. Prefer
deterministic fixtures and local loopback services. Test failures rather than
duplicating the implementation in assertions. Do not use personal credentials or
paid services in the default suite.

Platform integration checks are separate from pure tests:

- Browser live tests need Chrome or Chromium with a usable sandbox. Set
  `EV_BROWSER_TEST_CHROME` to its absolute path and run
  `cargo test -p ev-browser -- --ignored`.
- Docker pod live tests need Docker and a static Linux worker from
  `make workers`. They use the `default` context; set `EV_DOCKER_TEST_CONTEXT`
  for another, such as `colima`. Set `EV_POD_WORKER` to the worker's
  `linux-amd64/ev` or `linux-arm64/ev` and run
  `cargo test -p ev-session --lib live_docker -- --ignored --test-threads 1`.
- macOS audio and desktop helpers need Swift, a usable desktop, and OS
  permissions. Desktop actions move the pointer and take focus; use a disposable
  test session.
- `make macos-app macos-test` checks native packaging on macOS.

Report the platform and behavior actually exercised. Mocks, headless tests, and
cross-compilation do not prove live behavior on another OS.

## Performance

Keep UI rendering responsive and idle clients idle. Do not perform blocking I/O
or repeatedly scan full histories in rendering paths. Caches are derived data, never an
independent authority.

Compare the same workload before and after on the same machine and build
profile. Measure relevant latency, allocation, and resource use. Do not
infer a speedup from fewer lines, a new crate, or one noisy run. Keep
evidence for complexity introduced to optimize a hot path. Splitting code
into more crates is not a speedup by itself. The `dist` profile in
[Cargo.toml](Cargo.toml) uses fat link-time optimization (LTO) across crates,
which can make distribution builds expensive.

```sh
make view-perf
```

Real frame benchmarks require a quiet macOS GUI session. Linux headless tests do
not establish real font or frame performance. Frame execution time also does not
establish delivery cadence: for scrolling complaints, capture consecutive frame
start times during continuous wheel input in a visible window. Compare the same
input rate, display, window geometry, and feed position; check missed refresh
slots even when individual frames are fast. Keep post-input clock activity
bounded, and do not present unchanged scenes on fixed-refresh displays merely to
keep the clock running.

Include the performance table in the PR. The harness is `ev-gauge`; the
cases are in [perf.rs](crates/ev-desk/src/perf.rs) and in the `perf.rs` of
each viewer crate (for example [ev-live](crates/ev-live/src/perf.rs) and
[ev-ui](https://github.com/cirocosta/ev-ui/blob/main/crates/ev-ui/src/perf.rs)). Do not raise budgets to hide a
regression. `make view-perf-baseline` changes the expected baseline only
for an intentional, explained change. The baseline is
[desk-baseline.json](perf/desk-baseline.json); [perf/README.md](perf/README.md)
keeps the old viewer's numbers as a historical record.
