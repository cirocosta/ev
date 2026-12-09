# Contributing

This guide is for human and agent contributors. Read the [README](README.md)
first for what ev is and its prerequisites. Run commands from the repository
root.

## Build and run

Cargo builds the `dev` profile, which you iterate with. Make builds
`release`, which you install, package and measure. There are no other
profiles. `make install` builds release incrementally, for rebuilds about
3x faster and a slightly slower local build; `make macos-app` and the perf
targets build it in full.

```sh
cargo build                          # target/debug/ev
cargo build -p ev-desk               # target/debug/ev-view (macOS)
cargo run -p ev-desk -- showcase     # the viewer's synthetic states
make install                         # release ev, and ev.app on macOS (incremental)
```

An edit rebuilds a dev binary in seconds; a release rebuild takes tens of
seconds. Check a change on a scratch server built with Cargo, and never
reuse the installation or state directory of a running personal or shared
server:

```sh
cargo build
export EV_STATE=/tmp/ev-check/state EV_HOME=/tmp/ev-check/home
mkdir -p "$EV_HOME" && chmod 700 "$EV_HOME"
# keep the scratch server off the tailnet; the flag overrides settings
printf '%s\n' '{"tailscale": false}' > "$EV_HOME/settings.json"
target/debug/ev serve --tailscale=false
```

Export the same `EV_STATE` and `EV_HOME` in another terminal to reach that
server, and use distinct paths for concurrent experiments. On macOS keep
`EV_STATE` short so `$EV_STATE/ev.sock` fits the socket path limit
([Reach the server](docs/http-api.md#reach-the-server)). Set `CODEX_HOME`
to a scratch directory when a check must not see your provider
credentials, and configure a provider
([First session](README.md#first-session)) only for deliberate live model
checks. To try prompts without a rebuild, start the server with
`EV_PROMPT_LAB` set to a directory: `system.md`, `codemode.md`,
`memory.md`, `codemode-tool.md` and `consolidate.txt` there replace the
built-in text.

## Check and test

```sh
make fmt check test       # before every commit
cargo test -p ev-session  # one crate while iterating
```

`make check` runs rustfmt, the crate-boundary check and strict clippy over
all targets and features. `make test` runs the install recipe tests and
every crate's tests; `cargo test -p` does not run a dependency's tests.
After changing documentation, run `make docs-check` (needs uv): it checks
lengths, local links and heading anchors, and runs the Python script tests.
Aim for at most 300 lines per page in `docs/`; the check fails above 500.

Other checks, when you touch what they cover:

- `make macos-test` (and `make macos-app`): macOS packaging and the app
  install.
- `make swift-fmt swift-check` (SwiftFormat 0.64.4; set `SWIFTFORMAT` if it
  is not on `PATH`) and `make shell-fmt shell-check` (shfmt).
- Browser live tests: set `EV_BROWSER_TEST_CHROME` to Chrome or Chromium and
  run `cargo test -p ev-browser -- --ignored`.
- Docker pod live tests: build a Linux worker with `make workers`, set
  `EV_POD_WORKER` to its `linux-amd64/ev` or `linux-arm64/ev` (and
  `EV_DOCKER_TEST_CONTEXT` for a context other than `default`), and run
  `cargo test -p ev-session --lib live_docker -- --ignored --test-threads 1`.
- macOS audio and desktop helpers need Swift, a desktop and OS permissions.
  Desktop actions move the pointer and take focus; use a disposable session.

Test what can break: durable state, recovery, authorization, concurrency,
cancellation, cleanup, and client and server integration. Use deterministic
fixtures and loopback services; never personal credentials or paid services.
Assert failures, not a copy of the implementation. Report the platform and
behavior you exercised: mocks, headless runs and cross-compilation do not
prove live behavior elsewhere.

The integration tests of `ev-desk`, `ev-ui` and `ev-live` are one binary per
crate, because each binary links the whole stack. Add a test as a module in
`tests/desk/`, `tests/ui/` or `tests/live/` plus one `mod` line in that
directory's `main.rs`, in alphabetical order, and select it as
`cargo test -p ev-desk --all-features --test desk composer::`. Only a test
that needs its own process, such as one with a global allocator, is a
separate target, and its first lines say why.

## Make a change

Describe the problem, the intended behavior and how you will verify it before
implementing. Have an independent reviewer critique the plan of a large
change, and review the implementation of any change before it merges.

Follow [Google's Rust style guide](https://google.github.io/styleguide/rustguide.html)
for API and readability, using its application-code guidance: direct
designs, named lifecycle and policy choices, borrowed data where lifetimes
allow, and shared ownership only for independently owned work. Prefer the
standard library and existing crates, and add a dependency only for a
concrete capability. Keep types and ownership explicit and interfaces narrow.
Comments are short, lowercase except proper names, and explain why.

Keep commits focused, with lowercase `area: summary` subjects of at most 50
characters and bodies wrapped at 72.

## Design rules

- A session is its journal, the server's append-only record of its events.
  Durable transitions belong to the fold in
  [authority.rs](crates/ev-protocol/src/authority.rs); the viewer derives its
  display through `Transcript` in
  [transcript.rs](crates/ev-protocol/src/transcript.rs). Do not add
  snapshots or local state as another source of truth. A successful journal
  append precedes publication and execution, and recovery accounts for
  interrupted work.
- Each session has one owner that serializes its journal writes and state
  changes behind a mutex. Run model calls, subprocesses, network requests and
  slow discovery outside it. Bound concurrency and queues. Cancellation and
  cleanup stay with the component that started the work. Never change the
  process cwd, environment or umask for a session; pass them explicitly.
- Clients present events and submit requests; closing one does not archive
  its session. Wire types live in `ev-protocol` and transport in `ev-client`,
  and neither depends on server or GUI crates. Server components may use the
  client for genuine outbound work, such as remote child sessions.
- A wait trusts state, not wakes: read the state before sleeping and after
  every wake, and bound waits whose wake can be lost (`RECHECK`, 250 ms,
  bounds the approval and question waits). Prefer an event to a poll.
- Accepting a request is not completing it, and a lost response does not
  prove a mutation failed. Retry only operations whose identity makes that
  safe.
- Tools run with the server account's access. Check permissions before
  effects, keep resources session-owned, and preserve evidence when
  cancellation leaves an external effect uncertain. Managed workspaces are
  not sandboxes. Keep browser, desktop, MCP, voice and remote integrations
  lazy.
- Viewer crates depend one way, as [ev-desk architecture](docs/ev-desk/README.md#crates)
  describes and [check-crates.sh](scripts/check-crates.sh) enforces: `ev-live`
  never draws, `ev-draw` and `ev-host` do not know each other, and `ev-ui`
  joins them. Session and card policy stay in `ev-desk`. Compare feed and
  styling changes in the showcase alongside headless tests.
- A computer-use change updates, in the same commit: the `spec("computer",
  ...)` text in `crates/ev-tools/src/integrations.rs`, the field descriptions
  of `Request::schema()` in `crates/ev-computer/src/desktop/request.rs`,
  [Computer control](docs/computer.md) and its
  [reference](docs/computer-reference.md), and the verbs in
  [tools.rs](crates/ev-live/src/row/tools.rs) for a new or renamed action.
  Then sweep those surfaces so no sentence contradicts the new behavior; the
  `ev-tools` documentation check only covers the operations table.

## Performance

Keep rendering responsive and idle clients idle: no blocking I/O or full
history scans on rendering paths, and caches are derived data, never an
authority. Compare the same workload before and after on the same machine in
release. Do not infer a speedup from fewer lines, more crates or one noisy
run, and keep the evidence for complexity added to a hot path.

- `make view-perf` runs the viewer's frame cases in a quiet macOS GUI
  session against [desk-baseline.json](perf/desk-baseline.json). Put its
  table in the pull request. Never raise a budget to hide a regression;
  `make view-perf-baseline` is for an intentional, explained change. See
  [perf/README.md](perf/README.md).
- `make server-perf-compare BASE=<rev>` compares the server benchmarks of
  `<rev>` and the working tree after a server hot-path change. Treat it as
  advice and repeat a flagged row; a cost quoted in a code comment names
  the bench case that measured it.
- Frame time is not delivery cadence. For a scrolling complaint, record
  consecutive frame start times during continuous wheel input in a visible
  window, and check missed refresh slots even when frames are fast.
