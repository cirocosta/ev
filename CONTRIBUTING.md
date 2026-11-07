# Contributing

This guide applies to human and agent contributors. Read the
[viewer overview](docs/ev-view/README.md) for the viewer's crate boundaries;
[the crate check](scripts/check-crates.sh) enforces the protocol, client,
viewer, and ev-gui dependency rules. Run commands from the repository root.

## Approach a change

Describe the problem, intended behavior, and verification before implementation.
For large changes, write a plan and have an independent reviewer critique it.
Get an independent implementation review and resolve its findings before merging.

Use [Google's Rust style guide](https://google.github.io/styleguide/rustguide.html)
for API and readability guidance. Apply its application-code guidance to this
workspace: favor direct designs, name lifecycle and policy choices, and borrow
data when its lifetime permits. Shared ownership must serve independently owned
work. Rules specific to Chromium or Fuchsia infrastructure do not define this
Cargo workspace's build or concurrency model.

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
3. The operations table and the relevant prose in [the computer guide](docs/computer.md).
   Delivery semantics belong in the guide, not the tool description.
4. The verbs in `crates/ev-view/src/tools/labels.rs` when adding or renaming an
   action.
5. A contradiction sweep across all these surfaces. No surviving sentence may
   contradict the new behavior. For example, replace "verify focus yourself"
   when expected-focus window guards land; do not leave the old instruction
   beside the new contract.

The computer documentation check in `ev-tools` enforces operations-table
coverage. Native behavior tests and schema checks cover implementation contracts;
neither replaces the manual contradiction sweep above.

## Ownership and execution

A session is its event log. Durable transitions belong to the authoritative fold
in `ev-protocol`; the viewer projection retains only presentation state. Do not
add snapshots as another source of truth. A successful journal append precedes
state publication and execution. Recovery must account for interrupted work.

Session owners coordinate mutable state. Run model calls, subprocesses, network
requests, and slow discovery outside the state mutex. Bound concurrency and queues;
do not spawn one unbounded worker per input. Keep cancellation and cleanup with
the component that starts the work. Do not change process cwd, environment, or
umask for a session. Pass them explicitly.

Clients present events and submit requests. Closing a client does not close its
session. Share wire types in `ev-protocol` and transport in `ev-client`; neither
may depend on server implementation or GUI crates. Server components may use the
client for genuine outbound operations, such as remote child sessions.

Request acceptance differs from execution completion. A lost response does not
prove a mutation failed. Retry only operations whose identity makes that safe.

Tools execute with the server account's access. Check permissions before effects,
keep resources session-owned, and preserve evidence when cancellation leaves an
external effect uncertain. Project workspaces are not OS sandboxes. Keep optional
browser, desktop, MCP, voice, and remote integrations lazy.

## Build and scratch verification

Install the prerequisites in the [README](README.md#build-and-install). The root
[rust-toolchain.toml](rust-toolchain.toml) selects Rust, rustfmt, and clippy.
A C compiler and CMake build bundled audio dependencies. The viewer runs only
on macOS; its headless tests also run on Linux.

Use private scratch paths for branch builds. Do not replace an installation or
state directory used by a running personal or shared server.

```sh
make install BINDIR=/tmp/ev-check/bin INSTALL_VIEW=
export EV_STATE=/tmp/ev-check/state
export EV_HOME=/tmp/ev-check/home
mkdir -p "$EV_HOME"
chmod 700 "$EV_HOME"
printf '%s\n' '{"tailscale": false}' > "$EV_HOME/settings.json"
chmod 600 "$EV_HOME/settings.json"
/tmp/ev-check/bin/ev serve --tailscale=false
```

Use distinct paths for concurrent experiments. Keep socket paths short for macOS.
In another terminal, use the same state and settings variables to connect. Isolate
`CODEX_HOME` too when tests must not use personal provider credentials. Configure
provider access ([first session](README.md#first-session)) only for deliberate
live model checks.

To compare prompts without a rebuild, set `EV_PROMPT_LAB` to a directory when
starting the server. `system.md` and `codemode.md` there replace those system
prompt sections, and `codemode-tool.md` replaces the tool description.

## Checks

Keep each document in `docs/` at most 300 lines. Describe current behavior from
source and tests, and update links when moving a topic. Run `make docs-check`
after changing guides or navigation. This optional check needs uv and Python
3.10 or later. It runs a pinned Markdown parser to check lengths, local files,
and heading links. It does not fetch link targets. The first run may download
the parser dependency.

```sh
make fmt check test
make test-short
make view-check view-test
```

`make check` runs formatting, crate-boundary checks, and strict clippy across all
targets and features. `make test` covers the entire workspace. `test-short` skips
all four viewer packages (`ev-view`, `ev-view-document`, `ev-view-editor`, and
`ev-view-ui`); it does not replace the full gate. `view-check` and `view-test`
select all four packages. Focused iteration uses Cargo:

```sh
cargo test -p ev-session
cargo test -p ev-client
cargo test -p ev-voice
cargo test -p ev-view-ui --lib -- --nocapture
cargo test -p ev-view-editor --lib -- --nocapture
cargo test -p ev-view-document --lib -- --nocapture
```

For the native computer helper and its Swift fixtures, use
[SwiftFormat 0.64.4](https://github.com/nicklockwood/SwiftFormat/releases/tag/0.64.4).
These targets deliberately leave the unrelated viewer Swift sources unchanged.
Set `SWIFTFORMAT` to a local executable if it is not on `PATH`:

```sh
make swift-fmt swift-check SWIFTFORMAT=/path/to/swiftformat
```

`make shell-fmt` and `make shell-check` format the shell scripts with shfmt.

`cargo test -p ev-view` does not run dependency unit tests. Run `make view-test`
for the complete viewer gate. Follow the one-way viewer dependencies in the
[viewer overview](docs/ev-view/README.md#viewer-dependency-direction): application to
document/editor/UI, document to editor/UI, and editor to UI. Keep session and
card policy in the application, not reusable components.

When changing feed rows, cards, or styling, use the
[synthetic feed showcase](docs/ev-view/showcase.md) on macOS with
`cargo run -p ev-view -- showcase`. It helps compare states, widths, and
appearances without running tools or models. Use it alongside headless tests.

Test what can break: durable state, recovery, authorization, concurrency,
cancellation, resource cleanup, and client/server integration. Prefer deterministic
fixtures and local loopback services. Test failures rather than duplicating the
implementation in assertions. Do not use personal credentials or paid services in
the default suite.

Platform integration checks are separate from pure tests:

- Browser live tests need Chrome or Chromium with a usable sandbox. Set
  `EV_BROWSER_TEST_CHROME` to its absolute path and run the ignored browser test.
- Docker pod live tests need Docker and a static Linux worker from
  `make workers`. They use the `default` context; set `EV_DOCKER_TEST_CONTEXT`
  for another, such as `colima`. Set `EV_POD_WORKER` to the worker's
  `linux-amd64/ev` or `linux-arm64/ev` and run
  `cargo test -p ev-session --lib live_docker -- --ignored --test-threads 1`.
- macOS audio and desktop helpers need Swift, a usable desktop, and OS permissions.
  Desktop actions move the pointer and take focus; use a disposable test session.
- `make macos-app macos-test` checks native packaging on macOS.

Report the platform and behavior actually exercised. Mocks, headless tests, and
cross-compilation do not prove live behavior on another OS.

## Performance

Keep UI rendering responsive and idle clients idle. Do not perform blocking I/O
or repeatedly scan full histories in rendering paths. Route viewer animations
through `ev_view_ui::perf::animate`. Caches are derived data, never an independent authority.

Compare the same workload before and after on the same machine and build profile.
Measure relevant latency, allocation, and resource use. Do not infer a speedup
from fewer lines, a new crate, or one noisy run. Keep evidence for complexity
introduced to optimize a hot path. The viewer crate split is not a measured
speedup claim; `dist` fat LTO still optimizes across crates and can make final
distribution builds expensive.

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

Include the performance table and any `UNVERIFIED` result in the PR. Do not raise
budgets to hide a regression.
`make view-perf-baseline` changes the expected baseline only for an intentional,
explained change. The baseline remains at [perf-baseline.json](perf-baseline.json).
