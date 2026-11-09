# Developing the viewer

The viewer is ev's native macOS client for sessions, the server-owned units
of agent work. This page explains how to build, run, test, measure, and
package it. Read the [Viewer overview](README.md) and
[CONTRIBUTING.md](../../CONTRIBUTING.md) first, and install the
[build prerequisites](../../README.md#build-and-install).

## Platform and crates

The viewer draws with ev-gui, ev's user interface framework; read the
[ev-gui overview](../ev-gui/README.md) first. Its platform layers provide real
macOS windows or headless tests. Linux supports viewer builds and headless
tests, not native windows. `current_platform` in
[platform.rs](../../crates/ev-gui/src/platform.rs) panics outside macOS.

`VIEW_CRATES` in the [Makefile](../../Makefile) lists the five viewer crates.
`ev-view` is the application; it depends on `ev-view-ui`, `ev-view-editor`,
`ev-view-document`, and `ev-view-terminal`. `ev-view-document` depends on
`ev-view-editor` and `ev-view-ui`; `ev-view-editor` and `ev-view-terminal`
depend only on `ev-view-ui`. Keep application policy out of these component
crates. [The crate map](README.md#the-crate-map) explains what each owns.

```mermaid
flowchart TD
    app["ev-view"] -->|uses| document["ev-view-document"]
    app -->|uses| editor["ev-view-editor"]
    app -->|uses| terminal["ev-view-terminal"]
    app -->|uses| ui["ev-view-ui"]
    document -->|uses| editor & ui
    editor & terminal -->|uses| ui
```

Implementation: [ev-view/Cargo.toml](../../crates/ev-view/Cargo.toml),
[ev-view-document/Cargo.toml](../../crates/ev-view-document/Cargo.toml),
[ev-view-editor/Cargo.toml](../../crates/ev-view-editor/Cargo.toml), and
[ev-view-terminal/Cargo.toml](../../crates/ev-view-terminal/Cargo.toml).

## Build and run

```sh
# run from the repository root
make view                         # build the viewer with the release profile
make view VIEW_PROFILE=dist        # build with distribution optimizations
```

`VIEW_PROFILE` defaults to `release`. Output goes to `target/debug` for `dev`
and `test`, or `target/<profile>` otherwise; override with `CARGO_TARGET_DIR`.
The `dist` profile in [Cargo.toml](../../Cargo.toml) inherits `release` with
fat link-time optimization (LTO) and one codegen unit. Packaging uses `dist`.

Start a private ev server with `ev serve` using the scratch-install recipe
in [CONTRIBUTING.md](../../CONTRIBUTING.md#build-and-scratch-verification).
In another terminal, export the same `$EV_STATE` (state directory) and
`$EV_HOME` (configuration directory), then start your branch build:

```sh
export EV_STATE=/tmp/ev-check/state EV_HOME=/tmp/ev-check/home
target/release/ev-view
```

That recipe omits viewer installation; run the branch binary, not an
installed viewer. Private `$EV_STATE` keeps test and everyday viewer records
apart. Records are small JSON files, such as `view-seen.json`, that
[record.rs](../../crates/ev-view/src/record.rs) stores beside the server socket.
For installed launches, read [Launch the viewer](README.md#launch-the-viewer).

`make dev-install` enables release debug information, disables incremental
compilation, and runs `make install`. `BINDIR` (default `~/.cargo/bin`) sets
the binary install directory; `APPDIR` (default `~/Applications`) sets the
macOS app directory. Point both at scratch directories to avoid replacing a
running server's installation. Set `INSTALL_VIEW=` to skip the app.

## The `ev-view` command line

[main.rs](../../crates/ev-view/src/main.rs) accepts these commands. A machine
is a reachable host running an ev server. Read
[Machines](../remote.md#machines) for how the viewer finds them.

| Command | Effect |
| --- | --- |
| `ev-view` | Open or activate the main window. |
| `ev-view open SESSION` | Open the first session whose ID matches the prefix across discovered machines. Use a distinctive prefix or full ID. |
| `ev-view open --local ID` | Open a full 32-character lowercase hexadecimal session ID on the local server. |
| `ev-view settings` | Open the settings window. |
| `ev-view sessions` | Print sessions from discovered machines and exit. |
| `ev-view dump FILE` | Print a session journal (the server's append-only durable record of a session, one JSON event per line) as text and exit. |
| `ev-view dump --live SESSION` | Print the session as text, from the events so far, for a session found by ID or unambiguous prefix and exit. |
| `ev-view dump --help` or `ev-view dump -h` | Print dump usage and exit successfully. |
| `ev-view sound-test` | Play each sound cue through the production path. |
| `ev-view dictation-preview` | Show synthetic dictation panel states without a microphone or hotkey on macOS; elsewhere, print a notice and exit. |
| `ev-view showcase` | Open synthetic feed scenarios without a server; use [Feed showcase](showcase.md) for styling work. |
| `ev-view perf` | Run named benchmarks; requires the `perf` feature. |

Invalid forms print usage and exit with status 2. Invalid `dump` arguments
instead print an error and dump-specific usage, also with status 2.

## Inspect a session without a window

A dump renders session metadata, messages, and tool calls from a journal.
The server keeps journals at `$EV_STATE/sessions/ID.jsonl` (full session ID).
`dump FILE` reads one JSON event per line. `dump --live SESSION` follows the
session's event stream. The server first sends replay, the events so far,
then a live marker, and the dump stops at that marker. A lost connection is
an error rather than a successful partial dump.

Without `--full`, message bodies, question prompts, and tool results
collapse to one line, keeping the first 160 characters and appending `...`
when cut. That limit does not cover every field: tool arguments and question
replies remain untruncated. Add `--full` to preserve visible multiline text;
attachments are then counted, not exported. Neither mode includes session
instructions, model reasoning, or recalled memory contents. Visible text,
including tool arguments and results, is not redacted, so a dump can contain
secrets. Put `--` before a literal filename or session that starts with `-`.

`ev-view sessions` prints machine, the first 12 characters of the session
ID, status, update time, working directory, and title, with child-session
and unreachable-machine markers. Use the short ID as a prefix for `open`
and `dump --live`; the latter requires an unambiguous match. `open --local`
needs the full ID. Implementation: [cli.rs](../../crates/ev-view/src/cli.rs),
[open.rs](../../crates/ev-view/src/root/open.rs), and
[dump.rs](../../crates/ev-view/src/dump.rs).

## Environment variables

| Variable | Effect | Source |
| --- | --- | --- |
| `EV_VIEW_THEME` | `light` or `dark` overrides the system appearance. | [theme.rs](../../crates/ev-view-ui/src/theme.rs) |
| `EV_VIEW_TRACE` | Select frame tracing outputs; use [Perf instrumentation](components.md#perf-instrumentation) for the complete list. | [perf.rs](../../crates/ev-view-ui/src/perf.rs) |
| `EV_VIEW_SOUNDS` | `0` turns off notification sounds. | [sound.rs](../../crates/ev-view/src/sound.rs) |
| `EV_VIEW_DICTATION` | `0` disables the dictation keyboard tap, useful when stopping under a debugger. | [dictate.rs](../../crates/ev-view/src/dictate.rs) |
| `EV_DICTATION_INPUT` | A 16-bit pulse-code modulation (PCM) mono 24 kHz WAV file replaces the microphone; read [Dictation](dictation.md). | [config.rs](../../crates/ev-dictation/src/config.rs) |
| `EV_DICTATION_DEBUG` | When set, add gesture, update-kind, and delivery-delay diagnostics to `~/Library/Logs/ev-dictation.log`. | [log.rs](../../crates/ev-dictation/src/log.rs) |
| `EV_DICTATION_PREVIEW_STEADY` | When set, use steady synthetic peaks in `dictation-preview` for frame-cadence checks. | [native.rs](../../crates/ev-dictation/src/overlay/native.rs) |
| `EV_VIEW_PERF_HISTORY` | Override the performance run history path. | [history.rs](../../crates/ev-view/src/bench/history.rs) |
| `EV_PERF_QOS` | When set, skip requesting the user-interactive thread class for performance runs. | [ev-view/bench.rs](../../crates/ev-view/src/bench.rs) |
| `EV_ALLOC_SITES` | A positive integer `N` samples every Nth allocation's stack; requires `alloc-sites`. | [sites.rs](../../crates/ev-view-ui/src/bench/sites.rs) |

## Tests

```sh
make view-check   # workspace formatting check, then strict clippy on all five packages
make view-test    # tests for all five packages
```

Cargo tests selected packages, not dependencies, so `cargo test -p ev-view`
skips component unit tests. `VIEW_CRATES` in the [Makefile](../../Makefile)
selects all five for `make view-test`. `make test-short` excludes all five
viewer crates; `make test` tests the whole workspace.

```sh
cargo test -p ev-view-ui --lib -- --nocapture
cargo test -p ev-view-editor --lib -- --nocapture
cargo test -p ev-view-document --lib -- --nocapture
cargo test -p ev-view-terminal --lib -- --nocapture
```

[Testing](../ev-gui/testing.md) explains the headless platform and its limits.
For an idle-window assertion, read [A real example: the idle
check](../ev-gui/testing.md#a-real-example-the-idle-check). Use
[Feed showcase](showcase.md) on macOS to inspect visual states too.

## Performance runs

`ev-view perf` times named viewer workloads and checks for regressions.
It requires the `perf` feature and a logged-in macOS desktop.

```sh
make view-perf            # release build with perf, then run all cases
make view-perf-baseline   # the same with --write-baseline
```

A performance case is a named benchmark (`area.what`, such as `window.open`)
returning one `Sample` per frame or unit of work. The baseline,
[perf-baseline.json](../../perf-baseline.json), stores machine information,
per-case timings, and heap allocation and retired processor instruction
counts on the timed thread. Each budget limits p95, the 95th-percentile
sample time, independently of the baseline. Provisional (`--provisional`)
entries are temporary timing references until replaced by firm measurements.
Render cases draw real views in a hidden 1440 by 900 px window with CoreText
shaping; read [Bench primitives](components.md#bench-primitives).
The runner in [ev-view/bench.rs](../../crates/ev-view/src/bench.rs) warms up,
then runs 5 timed rounds by default, keeping each case's best-p95 timings.
It independently keeps each count's lowest per-sample median across rounds.

```mermaid
flowchart TD
    lock["Acquire /tmp/ev-perf.lock: wait up to 300 s"] -->|acquired| quiet["Wait up to 30 s for 1-minute load at or below 3.0"]
    quiet -->|ready or wait expired| rounds["Warmup, then timed rounds"]
    rounds -->|measurement complete| load["Recheck load: above 4.0 marks a quiet-start run loaded"]
    load -->|apply load status| compare["Compare with baseline and budgets"]
    compare -->|results| report["Print table and append run history"]
    report -->|timing warnings under load| unverified["Print UNVERIFIED cases and rerun command"]
```

Only one timing run holds `/tmp/ev-perf.lock`; another waits up to 300 s.
The runner removes locks left by dead processes and fails on timeout.

The runner waits up to 30 s for the 1-minute load average to fall to 3.0 or
below. A run is loaded if the load average still exceeds 3.0 when the wait
ends, or exceeds 4.0 in the post-run check after a quiet start; otherwise,
it is quiet. Under load, timing checks only warn, including the budget. An
`UNVERIFIED` block names cases with load warnings and their rerun command.
Against a provisional entry, timing regressions only warn, but the budget
still fails on a quiet run. Count gates apply under load and against
provisional entries.

In measurement-only runs, failed gates cause exit status 1. Baseline-writing
runs return the write result instead: a successful write is not a passing
gate. On a quiet measurement-only run against a non-provisional baseline, a
case fails if:

- Its p95 exceeds the baseline by both the timing tolerance (30% by default,
  overridden by the case's `tolerance`) and 50 us.
- Its p95 exceeds its own budget, even without a baseline entry.
- Its maximum time exceeds both twice the baseline maximum and the baseline
  maximum plus 1 ms, with at least 20 samples in both run and baseline.
- Its allocations per sample exceed the baseline by both the allocation
  tolerance (1% by default, adjustable with `allocs_vary`) and 4 allocations.
- Its instructions per sample exceed the baseline by both the larger of the
  allocation tolerance and 10%, and 50,000 instructions.

Count gates need baseline counts; `allocs_ungated()` disables both gates.
At each case definition, set the `tolerance` field or use the `allocs_vary`
and `allocs_ungated` builders on `Case`, defined in
[ev-view-ui/bench.rs](../../crates/ev-view-ui/src/bench.rs).

Only make explained, intentional baseline changes; do not raise budgets to
hide regressions. Include the table and any `UNVERIFIED` in your pull request.

Times are milliseconds: `p50`, `p95`, and `p99` are percentiles; `max` is the
slowest sample. `>8/16ms` counts samples over a frame at 120 Hz and 60 Hz.
`base p95` is the baseline; `budget` is the limit. Each `change` compares
a timing or count to its baseline in percent. Per-sample medians are:
`allocs`, allocation count; `KB`, KiB requested; and `kinstr`, thousands of
instructions. Scaled counts round up. `E%` is the efficiency-core cycle share;
high shares make timings incomparable. `gpu` is median graphics-processor
time for rendering. `result` shows `ok`, `ALLOCS`, `INSTR`, or other outcomes.

After `make view-perf` builds it, run `target/release/ev-view perf` with:

| Argument | Effect |
| --- | --- |
| `CASE_PREFIX` | Run only cases whose names start with any supplied prefix, for example `target/release/ev-view perf window. --rounds=10`. |
| `--rounds=N` | Set the number of timed rounds after warmup; `N` must be positive. |
| `--write-baseline` | Replace selected baseline entries with measured results; refuse a loaded run unless forced. |
| `--force` | Allow a baseline write despite high load. |
| `--provisional` | With `--write-baseline`, fill only missing or provisional entries, at any load, and mark them provisional. Preserve firm entries. |
| `--write-counts` | Update only allocations and instructions for selected entries already in the baseline. |
| `--history` | Print past runs instead of measuring; apply any case prefixes. |

History lives at `~/.local/state/ev-view/perf-history.jsonl` unless overridden
by `EV_VIEW_PERF_HISTORY`. With `--features alloc-sites` and `EV_ALLOC_SITES=N`,
the runner prints sampled allocation call sites instead of timing gates.

Fast frames do not prove smooth scrolling or even delivery to the display.
Capture consecutive frame start times during continuous wheel input in a
visible window, keeping input rate, display, geometry, and feed position
fixed; use [Perf instrumentation](components.md#perf-instrumentation).

## macOS packaging

```sh
make macos-icon   # generate ev.icns; needs rsvg-convert and iconutil
make macos-app    # build ev-view and ev with dist, then assemble the bundle
make macos-test   # shell syntax, plist, launcher, and rejected-input checks
```

[bundle.sh](../../packaging/macos/bundle.sh) installs the CLI into private
staging. It checks that both binaries contain only the native architecture,
declare a minimum macOS version (deployment target) no later than 13.0, and
link only system libraries. It assembles `ev.app`, signs and verifies it,
then writes `dist/ev.app` and `dist/ev-VERSION-macos-ARCH.zip`. The bundle
executable, `ev-launch`, runs `ev view --exec`. These packaging checks do not
launch the graphical app.

Worker binaries are platform-specific `ev` builds. The server runs one as
`ev worker` inside a [pod](../remote.md#pods). When you connect a machine over
Secure Shell (SSH) from the viewer, the server can install one there,
where it runs as that machine's server with `ev serve`. Bundled workers let
the server provision pods and install ev on SSH machines. Without them, pods
need `EV_POD_WORKER` and SSH machines need an existing compatible installation.
To bundle workers, run `make macos-app INSTALL_WORKERS=1` (requires Docker),
or set `WORKER_ARTIFACTS` to a prebuilt directory. Either way, the bundle
needs `linux-amd64/ev`, `linux-arm64/ev`, `darwin-amd64/ev`, and
`darwin-arm64/ev`. [scripts/install.sh](../../scripts/install.sh) checks the
artifacts; the bundle stores workers under `Contents/Resources/ev-workers`.

Run `make signing-setup` once per macOS user account to create a stable local
identity. Installs discover `ev Local Code Signing` in Keychain across clones;
no per-checkout setup is needed. The ignored `.signing.local.mk` optionally pins
its fingerprint. `SIGN_IDENTITY` selects an explicit name or fingerprint, and
`SIGN_IDENTITY=-` forces ad-hoc signing. A missing default signs ad hoc with a
warning; ambiguous defaults, failed lookups, and invalid overrides stop the
install. Stable signing preserves privacy grants across rebuilds; see
[Permissions](dictation.md#permissions). Setup changes Keychain and trust.

`MACOS_VERSION` sets the three-part numeric bundle version (default `0.1.0`);
`MACOS_BUILD` sets a positive integer build number (default `1`). The bundle
is not notarized and is for local use.
