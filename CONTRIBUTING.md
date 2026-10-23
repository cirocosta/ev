# Contributing

## Checks

Install Go 1.27.1 or newer (see `go.mod`) and
[golangci-lint v2](https://golangci-lint.run/docs/welcome/install/), built
with a Go version that supports this module. Both `make fmt` and
`make check` require `golangci-lint` on `PATH`; they do not install it.

```sh
make fmt check test
make view-check view-test   # after changes under view/
make view-perf              # after changes under view/: timings and allocations against the baseline
```

Commit subjects are lowercase `area: summary`, at most 50 characters; wrap
bodies at 72.

## Diagram repair integration

Build a scratch helper and exercise the real Go/Rust protocol and HTTP
model streaming against local fixtures, without provider credentials:

```sh
GOBIN=/tmp/ev-check/bin make validate-install
EV_VISUAL_TEST_HELPER=/tmp/ev-check/bin/ev-validate \
  go test -v ./internal/agent -run TestDiagramRepairWithInstalledHelper
```

Ordinary Go tests skip this opt-in check when the helper is not explicitly
supplied. `cd view && cargo test -p ev-validate -p ev-visuals` checks fence
recognition, diagnostics, and the shared SVG security boundary without GUI
libraries.

## Browser integration

The optional browser backend runs inside ev and controls installed Chrome
or Chromium through a persistent Chrome DevTools Protocol pipe. Follow the
[browser setup](docs/browser-and-computer.md#browser) on the executing machine;
installing ev does not install Chrome. The integration uses only the
standard library, adds no Go dependencies, and needs no Node.js runtime,
separate daemon, socket, or browser download. The runtime supports macOS
and Linux; live verification on one does not establish that the other works.
Keep browser startup lazy and the 21-action tool surface in one schema;
ordinary sessions must not pay for browser processes or background work.

Run the browser package tests from the checkout:

```sh
go test -v ./internal/browser
```

The default suite requires no installed browser and skips live browser
tests. To opt into live checks, supply an explicit absolute path to an
installed Chrome or Chromium executable:

```sh
EV_BROWSER_TEST_CHROME=/absolute/path/to/chrome go test -v ./internal/browser
```

The live tests pass this path as `EV_BROWSER_CHROME` in the browser's
environment and serve fixture pages on loopback. Chrome's sandbox must work;
the backend does not add `--no-sandbox`.

Use local fixture pages, not public sites or personal login profiles.
Check isolation across sessions, state across turns, lazy startup, invalid
URLs and arguments, explicit viewport screenshots, and cleanup after
close, cancellation, and session shutdown. Exercise both successful calls
and interrupted mutations whose outcome is unknown; never retry a
mutation just because its response was lost. Verify screenshot blob
storage and image attribution through a real vision-model session, not
only a backend test.

Browser performance checks are opt-in, separate from the default test
suite. Measure warmed read, snapshot, and interaction calls against the
same local fixture page and browser version when comparing backends.
Report the workload, timings, and allocations; do not infer a speedup from
avoiding Node or per-action processes alone. For end-to-end
verification, install the changed ev binary and exercise a browser session
locally and on another executing machine with private `EV_STATE` as
shown in [Experiments](#experiments).

## Computer integration

The macOS computer backend loads native APIs lazily through the existing
`purego` dependency. Production use needs no Swift compiler. Follow the
[computer setup](docs/browser-and-computer.md#computer) on the executing machine;
permissions and a usable GUI session belong to that machine, not its viewer.

Normal package tests use fakes and do not post OS input or take desktop
screenshots. One macOS test harmlessly loads the native bindings without
observing or controlling the desktop. Run the standard checks and focused
race tests, and check cross-platform builds:

```sh
make fmt check test
go test -race -v ./internal/computer ./internal/tool
GOOS=linux GOARCH=amd64 go build -o /tmp/ev-computer-linux ./cmd/ev
GOOS=darwin GOARCH=arm64 go build -o /tmp/ev-computer-darwin ./cmd/ev
```

The live fixture test is opt-in. It moves the real pointer and steals focus;
run it only when nobody is using the desktop. It creates a disposable native
fixture, not a personal app window, and requires `/usr/bin/swiftc` and the
macOS SDK to compile that test fixture only. Grant the permissions described
in the README before running:

```sh
EV_COMPUTER_TEST_LIVE=1 go test -v ./internal/computer -run '^TestComputerLiveFixture$'
```

Do not infer live capture or input behavior from fake-backend tests or a
successful cross-build. Report live results separately, including failures;
inspect the fixture before retrying input with an uncertain outcome.

## Machines

The machines are in the Tailscale network and run `ev serve` in the tmux
session `ev`; each finds the others by name (`ev machines`).

| Machine | Tailscale | Access | Checkout | Server directory |
|---|---|---|---|---|
| `ciros-macbook-air` (macOS, arm64) | 100.109.2.81 | local | your checkout | `~/workspace/cirocosta` |
| `xps` (Linux, x86_64, 16 CPUs) | 100.70.24.49 | `ssh cirocosta@xps` | `~/dev/claude/ev` | `~/dev` |
| `gcp-tokyo-01` (Linux, arm64, 1 CPU, 2 GB) | 100.89.193.87 | `ssh tokyo` | none | `~` |

To restart a server after `make install`:

```sh
tmux send-keys -t ev C-c && tmux send-keys -t ev 'ev serve' Enter
```

On xps, Go is in `/usr/local/go/bin` and `ev` in `~/go/bin`; SSH commands
do not load `~/.bashrc`, so use full paths. Lint there does not support
this Go version: run `make check` on the Mac. Do not touch other checkouts
in `~/dev`.

To deploy to Tokyo without building on its small host, cross-compile on
the Mac and copy the binary, which Tokyo's login shells find in
`~/.local/bin`:

```sh
GOOS=linux GOARCH=arm64 go build -trimpath -ldflags "-X main.version=$(git describe --always)" -o /tmp/ev ./cmd/ev
scp /tmp/ev tokyo:.local/bin/ev
```

## ev-view

Install Rust with [rustup](https://rustup.rs) and add
`. "$HOME/.cargo/env"` to your shell profile; `make` needs `cargo` on
`PATH`. On macOS, `make install` builds ev-view with the `dist` profile
(fat LTO) and installs it beside `ev`; the first build takes about four
minutes. Elsewhere `make install` skips the viewer; run `make view-install`
to add it there. The headless validator can build on either platform.
`make install INSTALL_VIEW=` skips the viewer on macOS. Automatic diagram
repair also needs the headless Rust `ev-validate` helper beside the backend's
`ev` executable. `make build` builds both; `make install` builds and installs
the helper when Cargo is available, on macOS and Linux, without requiring
GUI libraries. Install Rust and run `make validate-install` to add it to a
Go-only installation. `INSTALL_VALIDATE=` explicitly skips the helper;
missing or mismatched helpers show validation unavailable, not a diagram
syntax error. Deploy matching binaries to each backend host; SSH tool
workers and connected viewers do not supply backend validation.

On Linux's default native Rust target, even headless builds need a system
C linker (`cc` on `PATH`); installing Rust with rustup does not install it.
Alternate targets or explicit linker configurations may use another linker.
On Debian/Ubuntu, install `build-essential` before building `ev-validate`
with the default toolchain. Without `cc`, even a minimal Rust program using
that configuration fails with ``error: linker `cc` not found``. Go's
`-race` tests also require cgo and a C compiler. For a Go-only installation
while these prerequisites are unavailable, use
`make install INSTALL_VIEW= INSTALL_VALIDATE=` even if Cargo is on `PATH`.

Before running viewer build or test targets, install the GUI system prerequisites
in the [installation guide](docs/install.md#prerequisites).

### Small Linux hosts

On a one-CPU, 2 GB host such as Tokyo, limit Go package parallelism and Rust
build jobs. To check Go without building the viewer or Rust helper:

```sh
GOMAXPROCS=1 go test -v -p 1 ./...
```

This does not replace the race-enabled `make test` required before merging.
Once a C compiler is available, run the race suite with
`GOMAXPROCS=1 CGO_ENABLED=1 go test -race -v -p 1 ./...`. For headless Rust checks, use
`CARGO_BUILD_JOBS=1 cargo test --manifest-path view/Cargo.toml -p ev-validate -p ev-visuals -- --test-threads=1`;
`CARGO_BUILD_JOBS` limits compilation jobs, while `--test-threads` limits
parallel tests within each test binary. There is no need to build the GUI
on these hosts.

### Rust build disk usage

Development and test builds keep backtrace line numbers but omit full
variable/type debug information. For an LLDB session that needs it, use
`CARGO_PROFILE_DEV_DEBUG=2 cargo build --manifest-path view/Cargo.toml`.
Incremental compilation stays enabled for fast local edits; disposable
review builds can use `CARGO_INCREMENTAL=0` to avoid incremental caches.
Release and dist profiles are unchanged. These settings do not remove old
artifacts; changing debug settings causes a rebuild.

For concurrent agents, keep the default checkout-local target directories
on both Linux and macOS. Remove targets from retired scratch workspaces
when no build is using them; source files do not depend on those artifacts.

For sequential work across ev checkouts, optionally reuse compatible build
artifacts with one absolute target directory:

```sh
CARGO_TARGET_DIR="$HOME/.cache/ev-cargo-target" make view-check view-test
```

Use the same directory from each checkout. Cargo fingerprints artifacts
and rebuilds when inputs change; different paths, toolchains, features,
and flags can still produce extra artifacts. Builds sharing the directory
wait on Cargo's build lock, but that lock does not cover subsequent binary
installation or execution. Do not overlap build/install/test/performance
workflows across checkouts sharing a target; use separate targets for
parallel work. `cargo clean` clears shared artifacts for every checkout;
only clean when none is using them. This is not a size-bounded cache.
Cargo's registry/download cache is already shared independently of targets.

Some performance and tracing examples below invoke `./target/...` directly;
when using a shared target, invoke the binary under `$CARGO_TARGET_DIR`
instead. The Make targets resolve `CARGO_TARGET_DIR` for you.

## Local macOS bundle

`make install` keeps installing the raw CLI and viewer beside each other.
To build a Finder-launchable app without changing your installed copies:

```sh
make macos-app MACOS_VERSION=0.1.0 MACOS_BUILD=1
make macos-test
open dist/ev.app
```

This produces an ad-hoc signed `dist/ev.app` and a native-architecture ZIP.
It does not sign with Developer ID, notarize, publish a release, or update a
Homebrew tap. The checked-in icon needs no extra build tool; to edit its SVG
and regenerate the ICNS, install librsvg and run `make macos-icon`.

See [local macOS packaging](docs/install.md#local-macos-app-bundle) and
`packaging/macos/cask.sh` for the bundle and local cask generator. Keep packaging
checks separate from signed-download testing on a clean Mac.

## ev-view performance

Speed is the viewer's first feature. Every change under `view/` runs
`make view-perf` on a quiet machine and pastes its table into the PR
body. The command:

- times each case in release and counts what each sample allocates on
  the thread that runs it: model work per event, Markdown tables,
  Mermaid layouts, and frames of real views (the transcript, the
  sidebar with its hover card and breathing dots, a streaming answer,
  the timeline) drawn through GPUI's macOS platform in a hidden
  window, with CoreText shaping text but no GPU. macOS draws a
  window's first frame as it opens, so a first-frame case includes
  opening the window, which `window.open` times alone;
- runs every case once to warm up, then five rounds over all cases, and
  keeps each case's best p95, so a burst of other work spoils a round of
  a few cases rather than every run of one;
- fails when a case's median allocations per sample rise more than 1%
  and 4 allocations over `view/perf-baseline.json`, at any load and for
  provisional entries too: the counts repeat exactly from run to run
  (10 runs at loads of 14 to 44 differed by at most 7 allocations in a
  round, and by none in each run's fewest). Each case keeps its fewest
  allocations over the rounds. A case whose work a time budget splits
  into frames sets its own tolerance (`allocs_vary`, the timeline open)
  or reports without a gate (`allocs_ungated`, each frame of that open);
- fails when a case's median instructions per sample (`kinstr`, read
  from the kernel's counters for the thread that runs the case) rise
  more than 10% and 50,000 instructions over the baseline, at any load:
  5 full runs at loads of 2.5 to 13 differed by under 1% for most cases;
  cases that allocate a lot while other threads free memory
  (`session.open`, `model.update.open`) moved by up to 5%, as malloc
  waits on its locks. Cases with their own allocation tolerance use it
  here too, if larger, and `allocs_ungated` cases report without a
  gate. Instructions compare two builds on a busy machine where timings
  cannot: compare the `kinstr` columns of both;
- runs the drawing thread at the user-interactive QoS class, as a
  window's main thread is, so a busy machine keeps it on the
  performance cores: at loads of 6 to 17, the p95 of 7 cases varied by
  about 9% between runs instead of about 25% (`EV_PERF_QOS=default`
  turns this off). The `E%` column is the share of a case's cycles on
  the efficiency cores; timings with a high share are not comparable;
- fails when a case's p95 is more than 30% (or the case's own
  tolerance) and 50 us over `view/perf-baseline.json`, when its max
  more than doubles and grows by more than 1 ms, with at least 20 samples
  in both runs (a new class of slow frames), or when its
  p95 is over the case's absolute budget;
- waits up to 30 s when the 1-minute load (`sysctl vm.loadavg`) is over
  3, then only warns about regressions and budgets, as it does when the
  load rises over 4 during the run: other builds make the numbers
  meaningless. Such a run ends with an `UNVERIFIED` footer that names
  the cases that only warned and the command that reruns them; rerun
  them on a quiet machine before you merge;
- only warns about baseline p95/max regressions for entries marked
  `provisional`: those were recorded on a busy machine. Absolute budgets
  still fail on a quiet machine;
- holds `/tmp/ev-perf.lock` (the directory holds its pid) so that two
  runs on one machine, from any checkout, never overlap. Scripts that
  time the viewer some other way take the same lock.

`make view-perf-baseline` rewrites the baseline from this machine; run it
on a quiet machine to firm up provisional entries. Change it only on
purpose, in a commit whose message says why the numbers moved. A new
case that cannot wait for a quiet machine gets a provisional entry with
`./view/target/release/ev-view perf --write-baseline --provisional
CASE_PREFIX`, which records only missing or provisional entries. `ev-view perf CASE_PREFIX` runs only some cases, for example
`./view/target/release/ev-view perf sidebar` after `make view-perf`.
A change that allocates or computes more on purpose re-records only
the allocations and instructions, at any load, with
`./view/target/release/ev-view perf --write-counts CASE_PREFIX`; say
why in the commit message.

To profile a case, keep it running with more rounds and sample it:

```sh
./view/target/release/ev-view perf --force --rounds=1000 transcript.scroll &
sleep 5 && sample $! 10 -file /tmp/transcript.scroll.txt; kill %1
```

Every run appends its numbers, with the commit and the checkout, to
`~/.local/state/ev-view/perf-history.jsonl` (`EV_VIEW_PERF_HISTORY`
moves it); `./view/target/release/ev-view perf --history CASE_PREFIX`
prints the last 20 runs of each matching case, to see a trend across
commits and checkouts. The file stays out of the repository.

The counting allocator (`bench/alloc.rs`; it and the counter reads in
`bench/cpu.rs` are the only modules that may use unsafe code) is
installed only with the `perf` feature, which
`make view-perf` builds; `make view` and `make view-test` keep the
system allocator.

To add a case, write a function `fn(&mut App) -> Vec<bench::Sample>`
that returns one sample per frame or unit of work, timed with
`bench::Timer` (samples add up and divide, for work timed in parts or
in batches), and list it with a budget in the
`CASES` of the module whose views it builds (`session/perf.rs`,
`root/perf.rs`, or a new `perf.rs` added to `bench::cases`).
`bench::window`, `bench::draw` and `bench::first_frames` open a
hidden window and time its frames;
`root/fixture.rs` lists 300 sessions for the sidebar.

`make view-test` also checks that an idle window asks for no frames.
Animate only through `perf::animate`, so that this check counts the
frames an animation asks for; a test rejects `with_animation` elsewhere.

### Tracing the real app

`EV_VIEW_TRACE=1 ev-view` prints a line a second: frames, the worst
frame, frames over 8.3 ms (120 Hz), animation frames, the GPU time the
process used, and the time of each frame phase and render part.
`EV_VIEW_TRACE=json` writes the same as JSON lines. The variable takes
a comma-separated list, so outputs combine:

- `chrome:PATH` writes a Chrome trace event file: one event per frame
  (with the instructions and cycles the main thread retired), per phase
  (`layout`, `prepaint`, `paint`), per render span (`root`, `row`,
  `apply`, `relayout`, `summarize`, `flame build`, `diagram layout`, and
  others), and a `gpu` counter a second. Open it in
  <https://ui.perfetto.dev> or `chrome://tracing` to see frame pacing
  and long frames over a real session.
- `signpost` emits the same intervals as `os_signpost` intervals
  (subsystem `dev.ev.view`, category `PointsOfInterest`), which
  Instruments shows in its Points of Interest track.

A frame's phases come from the root view: `layout` runs from its render
until the first element prepaints (nested views render while they are
laid out), `prepaint` until the last element prepaints (a `gpui::list`
lays out and renders its rows here, so scrolling costs show here), and
`paint` covers the paint of all elements. Build with `--features trace`
to add GPUI's own spans: `gpui draw` (the whole frame), `gpui present`
(encoding the scene for Metal and waiting for a drawable), and `gpui
event` (dispatching an input). The feature is off in shipped builds,
because the spans add 0.3% to 1.3% to the instructions of a frame even
with no trace. Without `EV_VIEW_TRACE`, a frame pays one thread-local
check per span.

```sh
cd view && cargo build --release -p ev-view --features trace
EV_VIEW_TRACE=chrome:/tmp/ev-view.json,signpost ./target/release/ev-view
# see the signposts without Instruments:
log stream --signpost --predicate 'subsystem == "dev.ev.view"' --style compact
```

With Xcode installed (the command line tools do not include
`xctrace`), record a CPU profile with the intervals:

```sh
xcrun xctrace record --template 'Time Profiler' --instrument os_signpost \
  --env EV_VIEW_TRACE=signpost --time-limit 30s --output /tmp/ev-view.trace \
  --launch -- ./target/release/ev-view
xcrun xctrace export --input /tmp/ev-view.trace --toc
```

For the GPU, the `gpu` numbers come from the driver's per-process
`accumulatedGPUTime` (what Activity Monitor shows). GPUI 0.2.2 keeps
its Metal command buffers private, so a per-frame GPU time needs the
Metal System Trace template (`--template 'Metal System Trace'`) or
`sudo powermetrics --samplers gpu_power`. Scene primitive counts
(quads, sprites, paths) and the glyph atlas are private to GPUI too;
allocations and instructions per frame stand in for element and text
bloat in `make view-perf`.

## Experiments

Leave the shared servers alone. Use your own state, without Tailscale:

```sh
EV_STATE=/tmp/ev-test ev serve --tailscale=false
EV_STATE=/tmp/ev-test ev stop && rm -rf /tmp/ev-test
```

`ev view` starts the local server itself; to keep that one off the
tailnet, give it settings of its own:

```sh
mkdir -p /tmp/ev-test/home && echo '{"tailscale": false}' > /tmp/ev-test/home/settings.json
EV_STATE=/tmp/ev-test EV_HOME=/tmp/ev-test/home ev view
```

Keep `EV_STATE` short: macOS limits socket paths to about 104 bytes.

Name temporary tmux sessions `ev-test-*`. Over SSH, use bracket patterns
such as `pkill -f "[e]v serve"`, so that the pattern does not match the
SSH shell itself.
