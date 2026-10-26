# Development

Use the compiler selected by [rust-toolchain.toml](../rust-toolchain.toml).
Read [Architecture](architecture.md) before moving code between crates and
[Contributing](../CONTRIBUTING.md) before changing execution or storage.

## Build and check

Run these commands from the repository root:

```sh
make check
make test-short
make view-test
```

`make check` checks formatting, crate dependencies, and strict clippy across
all workspace targets and features. `test-short` runs the installer fixtures
and workspace tests excluding all four viewer packages: `ev-view`,
`ev-view-document`, `ev-view-editor`, and `ev-view-ui`. `view-test` runs tests
for all four; `make view-check` runs their strict all-target, all-feature clippy
gate (plus workspace formatting).
`make test` combines the installer fixtures and all workspace tests.

For a focused change:

```sh
cargo test -p ev-session
cargo clippy -p ev-session --all-targets -- -D warnings
cargo fmt --all --check
```

Choose the package that owns the change. Tests should exercise failures,
cancellation, recovery, permissions, and ownership boundaries. Keep the default
suite independent of personal credentials, paid services, and desktop actions.

Keep each document at most 300 lines. Verify commands and defaults against the
current implementation, and update navigation when moving a topic. The
[contribution checks](../CONTRIBUTING.md#checks) cover documentation validation.

## Use private state

Do not install a branch over a running personal server to test a change.
Use a private directory and keep the socket path short on macOS:

```sh
scratch=$(mktemp -d /tmp/ev-dev.XXXXXX)
export EV_HOME="$scratch/home"
export EV_STATE="$scratch/state"
export CODEX_HOME="$scratch/codex"
mkdir -m 700 "$EV_HOME" "$EV_STATE" "$CODEX_HOME"
printf '%s\n' '{"tailscale":false}' > "$EV_HOME/settings.json"
chmod 600 "$EV_HOME/settings.json"
make install BINDIR="$scratch/bin" INSTALL_VIEW=
"$scratch/bin/ev" serve --tailscale=false
```

This starts a foreground server. Use the same environment variables in clients
that connect to it. Ctrl-C stops the server. Separate directories isolate ev's
state; tools still have the account's operating-system access. Model calls need
explicitly configured credentials and can incur provider charges.

For headless viewer tests, use private `EV_HOME`, `EV_STATE`, and `CODEX_HOME`,
set `TZ=UTC`, and run serially:

```sh
TZ=UTC cargo test -p ev-view -p ev-view-document -p ev-view-editor -p ev-view-ui -- --test-threads=1
```

For focused viewer iteration, select the package that owns the behavior:

```sh
cargo test -p ev-view-ui --lib -- --nocapture
cargo test -p ev-view-editor --lib -- --nocapture
cargo test -p ev-view-document --lib -- --nocapture
cargo test -p ev-view -- --nocapture
```

`cargo test -p ev-view` builds its dependencies but does not run their unit tests.
Use `make view-test` for the complete four-package viewer gate, and keep the
private-state and serial-execution setup above when needed. Headless server
checks must exclude all four packages, not just the application.

## Preserve ownership

Keep durable decisions in `ev-protocol` and session coordination in `ev-session`.
Persist an accepted transition before applying or publishing it. Keep retry bytes
owned until the journal outcome is known. Do not introduce a cache as another
source of truth.

Run network requests, subprocess waits, and slow discovery outside session state
locks. Bound queues and concurrent work. The component that starts a worker owns
its cancellation and cleanup. Closing an observer must not cancel the session.

Borrow immutable data when the lifetime permits. Use shared ownership when
independent queues must retain the same payload. Do not replace every value with
`Arc` or add a cache without identifying the lifetime or measured repeated work.
Name lifecycle states and policies with types rather than unexplained booleans.

## Measure performance

Choose a representative workload and define the metric before changing code.
Compare the same build profile and machine, alternate baseline and candidate
runs, and keep an independent confirmation. Include identical-code controls when
timing noise could hide the expected effect. Keep inputs and setup outside the
measured operation unless they are part of the question.

For durable writes, measure on persistent storage and include the actual sync
boundary. A faster JSON encoder does not establish faster durable appends.
Report unavailable counters, noisy controls, regressions, and unverified limits.
Keep raw samples and environment notes outside the tracked source tree unless
they are an intentional project artifact.

On a quiet macOS GUI session:

```sh
make view-perf
```

This builds the viewer in release mode with its `perf` feature and compares
cases against [perf-baseline.json](../perf-baseline.json). It measures frame
work, allocations, and available CPU counters. Read the emitted verification
status; headless tests do not measure real font shaping or desktop frame timing.
`make view` and `make install` build the viewer with the `release` profile.
For an optimized local install with debug info and incremental compilation disabled:

```sh
make dev-install
```

This installs the same binaries to the same `BINDIR` as `make install`
(default `~/.cargo/bin`), replacing the installed executables. Keep that directory
on `PATH`. It uses the existing release profile with
`CARGO_PROFILE_RELEASE_DEBUG=1` and `CARGO_INCREMENTAL=0`, not a separate profile.
Pass `CARGO_TARGET_DIR` to reuse a workspace's build cache, for example:

```sh
make dev-install CARGO_TARGET_DIR="$PWD/.agi.local/target"
```

`BINDIR`, `INSTALL_VIEW`, and other install options still apply.
`make macos-app` uses the separate `dist` profile with fat LTO and one codegen
unit for both binaries. Cross-crate LTO can still make distribution builds
expensive; splitting viewer crates does not establish a measured build-time or
runtime speedup. Measure the relevant profile rather than extrapolating from
focused package checks. Set
`VIEW_PROFILE=dist` or `CLI_PROFILE=dist` to install those builds.

Use `ev_view_ui::perf::animate` for viewer animations so instrumentation can account for them.
Keep blocking I/O and repeated full-history scans out of rendering. Allocation
sampling changes timing; use sampled runs to locate allocations, not to claim
latency improvements. See the [benchmark implementation](../crates/ev-view/src/bench.rs)
for case selection and measurement options.

Change a baseline only after explaining an intentional performance change:

```sh
make view-perf-baseline
```

Do not widen budgets to hide a regression.

To measure the server, run:

```sh
make server-perf
```

This runs the ignored `bench_server_` tests of `ev-session` and `ev-server`, except
the scale tests below, in
release mode, on one test thread, with the `perf` features. They generate
deterministic journals and print tables of minimum, median, and p90 times,
per-record cost, throughput, and allocations. The cases cover journal appends
with and without `sync_all`, session load, stream open, live fan-out to 1, 4,
and 16 subscribers, and the session listing route for 100 and 1000 sessions.
Requests go through the router in process, without sockets. The
`EV_BENCH` lines carry the same rows as JSON. Set `EV_PERF_DIR` to put the
scratch journals on a chosen disk; durable append results depend on that disk.

To measure many sessions and subagents in one `Manager`, run:

```sh
make server-scale
```

This runs the ignored `bench_server_scale_` tests of `ev-session`. The first
loads 100 and 1000 sessions of about 400 KB each, a few of 10k records, or
creates new ones. It reports load or create latency and resident memory, live
heap bytes, open descriptors, and threads added per loaded session. Then it
unloads them all and reports the heap and descriptors left. It also times the
steps of one create. The second test starts S parent turns at once with a
scripted provider. Each parent starts M children through the `subagent` tool.
It reports wall time, turn and child launch latency, journal syncs, and waits
for the manager's operation lock. It also reports peak threads, resident memory,
and heap, and the live heap per loaded session once the turns end and after
unloading. While the turns run, two threads time `Manager::list` and stream
opens. Counters exist only with the `perf` feature. Each case takes under a
minute, and syncs dominate on macOS.

## Platform checks

| Check | Required environment |
| --- | --- |
| Ignored browser integration test | Chrome/Chromium with a working sandbox; set `EV_BROWSER_TEST_CHROME` |
| Audio and computer helpers | macOS, Swift, usable desktop/audio devices, OS permissions |
| `make macos-app macos-test` | macOS packaging tools and native build prerequisites |
| Portable worker production | Docker or prepared cross-build artifacts; see [Install](install.md) |

A cross-build proves compilation for a target. It does not prove the target's
native UI, permissions, devices, or runtime behavior.
