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
and workspace tests except the viewer. `view-test` runs the viewer suite.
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
TZ=UTC cargo test -p ev-view -- --test-threads=1
```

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
`make macos-app` uses the separate `dist` profile with fat LTO and one codegen
unit for both binaries. It renders frames 3-10% faster and makes the server
retire about 4% fewer instructions, but takes minutes to build. Set
`VIEW_PROFILE=dist` or `CLI_PROFILE=dist` to install those builds.

Use `perf::animate` for viewer animations so instrumentation can account for them.
Keep blocking I/O and repeated full-history scans out of rendering. Allocation
sampling changes timing; use sampled runs to locate allocations, not to claim
latency improvements. See the [benchmark implementation](../crates/ev-view/src/bench.rs)
for case selection and measurement options.

Change a baseline only after explaining an intentional performance change:

```sh
make view-perf-baseline
```

Do not widen budgets to hide a regression.

## Platform checks

| Check | Required environment |
| --- | --- |
| Ignored browser integration test | Chrome/Chromium with a working sandbox; set `EV_BROWSER_TEST_CHROME` |
| Audio and computer helpers | macOS, Swift, usable desktop/audio devices, OS permissions |
| `make macos-app macos-test` | macOS packaging tools and native build prerequisites |
| Portable worker production | Docker or prepared cross-build artifacts; see [Install](install.md) |

A cross-build proves compilation for a target. It does not prove the target's
native UI, permissions, devices, or runtime behavior.
