# Developing the viewer

This page covers the viewer's development loop: building and running it,
which tests to run and why, what headless tests can and cannot prove, how
`ev-view perf` gates performance, the debugging commands built into the
binary, and macOS packaging. It is based on the
[Makefile](../../Makefile), [CONTRIBUTING.md](../../CONTRIBUTING.md), and the
viewer's source. Read CONTRIBUTING first for repository-wide rules.

## Platform model

The viewer is a macOS app. Its UI framework, `ev-gui` (see
[ev-gui](../ev-gui/README.md)), has two platforms: the macOS backend and a
headless test platform. Outside macOS, `current_platform` panics with
"nanogpui runs only on macOS; use the test platform elsewhere"
([platform.rs](../../crates/ev-gui/src/platform.rs)). So on Linux you can
build the viewer crates and run their tests, but you cannot open a window.
The Makefile reflects this: `make install` adds `view-install` only on
Darwin.

## Build and run

| Target | What it runs |
|---|---|
| `make view` | `cargo build --profile $(VIEW_PROFILE) -p ev-view` |
| `make view-run` | `cargo run --release -p ev-view` |
| `make view-install` | `make view`, then installs `ev-view` into `BINDIR` (default `~/.cargo/bin`) through a temporary file and `mv` |
| `make dev-install` | `make install` with release debug info and incremental builds off |

`VIEW_PROFILE` defaults to `release`. The Makefile maps `dev` and `test`
to `target/debug` and any other profile to `target/<profile>`. The
[Cargo.toml](../../Cargo.toml) `dist` profile inherits `release` with fat
LTO and one codegen unit; its comment says it gives frames 3-10% faster
than `release` at minutes per build. `make macos-app` uses `dist`, and
`make view VIEW_PROFILE=dist` builds it by hand. Day-to-day work stays on
`release`, which rebuilds the viewer in about 30 s according to the
Makefile.

Even debug builds compile the image codecs at `opt-level = 3`
(`[profile.dev.package]`), because unoptimized they take seconds to scale
one screenshot.

### Connecting to a server

The viewer needs an ev server. It finds the local one through
`ev_client::default_socket`: `$EV_STATE/ev.sock`, or
`~/.local/state/ev/ev.sock`. The usual launcher is `ev view`
([app.rs](../../crates/ev-cli/src/app.rs)): it starts the `ev-view` binary
installed beside `ev` (or on `PATH`), passes `EV_STATE`, `EV_HOME`,
`CODEX_HOME`, and `EV_BIN`, and detaches it for window commands.
`ev view DIR [--resume SESSION_ID]` first creates or resumes a session in
that directory and then opens it with `open --local`
([view.rs](../../crates/ev-cli/src/view.rs)).

For branch work, run a private server as CONTRIBUTING shows (a scratch
`BINDIR`, `EV_STATE`, `EV_HOME`, and `--tailscale=false`) and start the
viewer with the same `EV_STATE` and `EV_HOME`. That recipe installs with
`INSTALL_VIEW=`, so no branch `ev-view` lands beside the scratch `ev`, and
`ev view` falls back to whichever `ev-view` is on `PATH`, possibly your
personal build. Run the branch binary (`target/release/ev-view`) directly to
be sure what you test. The viewer also keeps its
own records next to the socket (for example `view-layout.json` and
`view-reviews/`, via [record.rs](../../crates/ev-view/src/record.rs)), so
private state keeps those apart too.

## The `ev-view` command line

[main.rs](../../crates/ev-view/src/main.rs) parses arguments by hand:

```text
usage: ev-view [open [--local] SESSION | settings | sessions
               | dump [--full] FILE | dump [--full] --live SESSION
               | sound-test | memory-demo | terminal-demo [--feed]
               | timeline-demo | activity-demo | program-demo]
```

| Command | Effect |
|---|---|
| (none) | open the main window |
| `open SESSION` | open a session found across the cluster |
| `open --local ID` | open a full 32-hex session id on the local server |
| `settings` | open only the settings window |
| `sessions` | print every machine's sessions and exit |
| `dump ...` | print a transcript as text and exit |
| `sound-test` | play each sound cue through the production path |
| `memory-demo` | a synthetic memory panel; reads no server |
| `terminal-demo`, `timeline-demo`, `activity-demo`, `program-demo` | synthetic session feeds |

Unknown arguments print the usage and exit with status 2.

### Inspecting a transcript without a window

`ev-view dump` ([cli.rs](../../crates/ev-view/src/cli.rs),
[dump.rs](../../crates/ev-view/src/dump.rs)) renders a transcript as plain
text: title, working directory, model and effort, token usage, skills, and
each turn.

- `ev-view dump FILE` reads a session log, one JSON event per line.
- `ev-view dump --live PREFIX` finds the session by id prefix on any
  machine and replays it up to the live marker. An ambiguous prefix or a
  lost connection is an error, since a partial replay is not the session.
- `--full` keeps visible multiline text. It never includes private replay,
  reasoning, or recalled memory contents; attachments are counted, not
  exported; visible text is not redacted. `--` ends options.

`ev-view sessions` lists sessions as `machine id status updated cwd title`,
marking children and unreachable machines.

### Synthetic feeds

The demos in [terminal_demo.rs](../../crates/ev-view/src/terminal_demo.rs)
replay fixture events (such as
[continuous-shell.jsonl](../../crates/ev-protocol/tests/fixtures/continuous-shell.jsonl))
through the production `SessionView`. Their client points at a socket
under `/dev/null`, which cannot exist, so no request reaches a server and no
command runs; the window title says "commands are not executed". Use them
to check feed, timeline, activity, and program rendering by eye.
`terminal-demo` and `terminal-demo --feed` currently open the same view.

### Environment variables

| Variable | Effect |
|---|---|
| `EV_VIEW_THEME` | `light` or `dark` overrides the system appearance |
| `EV_VIEW_TRACE` | frame tracing; see [components](components.md#perf-instrumentation) |
| `EV_VIEW_SOUNDS` | `0` turns off notification sounds |
| `EV_VIEW_PERF_HISTORY` | overrides where `ev-view perf` appends its run history |
| `EV_PERF_QOS` | when set, perf runs skip the user-interactive thread class |
| `EV_ALLOC_SITES` | `N`: sample every Nth allocation's stack (needs `alloc-sites`) |

## Tests

```sh
make view-check   # cargo fmt --all --check, then strict clippy on the viewer
make view-test    # cargo test on the same four packages
```

Why four packages? Each component crate keeps its unit tests in its own
library target, and Cargo runs only the tests of the packages you select.
`cargo test -p ev-view` builds `ev-view-ui`, `ev-view-editor`, and
`ev-view-document` as dependencies but runs none of their tests. The
Makefile's `VIEW_PACKAGES` names all four, so `make view-test` is the
complete viewer gate. Conversely, `make test-short` excludes all four, and
`make test` runs the whole workspace.

For focused iteration, select the crate that owns the behavior:

```sh
cargo test -p ev-view-ui --lib -- --nocapture
cargo test -p ev-view-editor --lib -- --nocapture
cargo test -p ev-view-document --lib -- --nocapture
```

Respect the one-way dependency direction (application, then document,
editor, UI) described in [components](components.md).

### Headless tests and what they prove

Viewer tests use `ev-gui`'s test platform through `#[gpui::test]`,
`TestAppContext`, and `VisualTestContext` (see
[ev-gui testing](../ev-gui/testing.md)). They drive real views: they
dispatch keystrokes, simulate clicks at `debug_bounds` of a
`debug_selector`, advance a fake clock, and draw frames. The idle check in
[root/idle.rs](../../crates/ev-view/src/root/idle.rs), for example, runs
about three seconds of 16 ms frames and asserts that an idle window draws none.

The test platform's text system is `NoopTextSystem`, which gives every glyph
a fixed advance instead of shaping it. Tests therefore check structure,
state, events, and frame counts, not real text widths, wrapping, or speed.
The same tests run on Linux and macOS, and passing on Linux does not prove
macOS behavior. CONTRIBUTING is explicit: Linux headless tests do not
establish real font or frame performance, and you should report the
platform and behavior you actually exercised.

## Performance runs

`ev-view perf` exists only in builds with the `perf` feature:

```sh
make view-perf            # build --release --features perf, then ev-view perf
make view-perf-baseline   # the same with --write-baseline
```

It needs a quiet macOS GUI session. Render cases draw real views through
the macOS platform in a hidden 1440x900 window, with CoreText shaping text,
because the test platform shapes none and would hide the cost
([bench.rs](../../crates/ev-view/src/bench.rs)). A case is a function that
returns one `Sample` per frame or unit of work; modules list theirs in a
`CASES` array, built from the primitives in
[components](components.md#bench-primitives).

```mermaid
flowchart TD
    start["ev-view perf"] --> lock["take /tmp/ev-perf.lock, wait up to 300 s"]
    lock --> quiet["wait up to 30 s for 1-minute load at or under 3.0"]
    quiet --> rounds["warmup, then 5 rounds; best p95 per case"]
    rounds --> compare["compare with perf-baseline.json"]
    compare --> table["print table"]
    table --> history["append to perf history"]
    history --> fails["print failures last"]
```

What fails a case, from the constants in `bench.rs`:

- p95 more than 30% over the baseline and more than 50 us slower;
- p95 over the case's own budget;
- max more than double the baseline and 1 ms slower (cases with at least
  20 samples);
- allocations per sample over the case's tolerance (1% by default) plus a
  slack of 4;
- instructions retired more than 10% (or the case's allocation
  tolerance, if larger) over the baseline and 50,000 more.

Cases marked `allocs_ungated` skip both the allocation and the instruction
gate, because a time budget cuts their work differently each run.

When the machine was loaded, timing regressions only warn, budgets
included. A baseline entry marked `provisional` makes the comparisons with
it warn, but the case's own budget still fails. A loaded run also prints an
`UNVERIFIED` footer with the command to rerun quietly, and refuses to write
a baseline without `--force`. Allocation and instruction counts hardly move
with load, so they fail the run either way.

[perf-baseline.json](../../perf-baseline.json) holds a `note` (machine, OS,
load, and commit) and a `cases` map from names like `changes.open` to
`p50_us`, `p95_us`, `p99_us`, `max_us`, `samples`, `allocs`, and
`instructions`. Change it only for an intentional, explained change, and do
not raise budgets to hide a regression (CONTRIBUTING).

Useful flags: a case name prefix runs only matching cases;
`--rounds=N` keeps a case running under a profiler; `--write-counts`
updates only allocation and instruction counts; `--force` writes despite
load; `--provisional` records entries as warnings only; `--history` prints
past runs from `~/.local/state/ev-view/perf-history.jsonl` (or
`$EV_VIEW_PERF_HISTORY`). With
`--features alloc-sites` and `EV_ALLOC_SITES=N`, a run prints the top
allocation call sites per case instead of timing.

Perf builds also accept preview commands that open fixture views:
`composer-preview`, `question-preview`, `visibility-preview`,
`machine-preview`, `scroll-preview short|long`, and `feed-preview`.

Frame time is not delivery cadence. For scrolling complaints,
CONTRIBUTING asks for consecutive frame start times during continuous wheel
input in a visible window, at the same input rate, display, geometry, and
feed position. `EV_VIEW_TRACE=chrome:PATH` records those frames for
Perfetto.

## macOS packaging

[packaging/macos](../../packaging/macos) builds a local app bundle:

```sh
make macos-icon   # ev.icns from ev.svg, ev-small.svg (rsvg-convert, iconutil)
make macos-app    # dist build of ev-view and ev, then bundle.sh
make macos-test   # macOS only: syntax, plist, launcher, and rejected inputs
```

`make macos-app` sets `VIEW_PROFILE=dist` and `CLI_PROFILE=dist`. The
[bundle.sh](../../packaging/macos/bundle.sh) script, which refuses to run
off macOS:

- installs `ev` and `ev-validate` into private staging, never into your
  install directory;
- checks each binary has only the native architecture slice, a deployment
  target of macOS 13.0 or earlier, and no non-system libraries;
- assembles `ev.app` with `ev-launch` as the executable
  ([Info.plist](../../packaging/macos/Info.plist), identifier
  `dev.ev.view`); `ev-launch` runs `ev view --exec`, so the app goes through
  the same launcher as the command line;
- places Linux workers, when built, under `Resources/ev-workers`;
- ad-hoc signs and verifies the bundle, then writes `dist/ev.app` and
  `dist/ev-VERSION-macos-ARCH.zip`.

`MACOS_VERSION` (three numeric parts, default `0.1.0`) and `MACOS_BUILD`
(a positive integer) set the bundle versions. The result is ad-hoc signed
and not notarized, so it is for local use.
[cask.sh](../../packaging/macos/cask.sh) prepares a Homebrew cask locally
from such a zip; it publishes nothing.
