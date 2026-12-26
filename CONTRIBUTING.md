# Contributing

Read [Architecture](docs/architecture.md) to find the owner of the code
you want to change. Use the smallest patch that fixes the problem; keep
an independent reviewer and state what you ran at the revision reviewed.

## Run a branch without disturbing an installation

Build from the repository root. Use a short, private scratch directory
for state, settings, and credentials. Do not overwrite your installed
app or point a branch at a live server's state.

```sh
scratch=$(mktemp -d /tmp/ev-check.XXXXXX)
export EV_STATE="$scratch/state" EV_HOME="$scratch/home"
mkdir -m 700 "$EV_HOME"
printf '%s\n' '{"tailscale":false}' > "$EV_HOME/settings.json"
chmod 600 "$EV_HOME/settings.json"
cargo build --locked -p ev-cli --bin ev
./target/debug/ev serve --tailscale=false
```

Reuse those variables in a second terminal to connect to the scratch
server. Isolate `CODEX_HOME` too if a test must not see personal model
credentials. Default tests use fixtures, not real model calls. A live
model smoke test is separate; configure it deliberately.

## Choose a test

Make the regression fail on the old code and pass with the fix.
Use the real entry point when possible. For races, hold a reply, worker,
or publication fence and release it in the test rather than depending
on sleeps. Distinguish command admission, execution, and what the client
has actually presented.

```sh
make fmt check test
make docs-check
make test-scripts
cargo test --locked -p ev-session --lib
cargo test --locked -p ev-desk --features probe --test desk composer::
```

`make check` checks formatting, crate boundaries, and strict Clippy.
`make test-scripts` runs the Python tests in `scripts/`.
Use `make test-short` for an iteration without the viewer crates and
`make view-test` for the viewer and its dependencies. For Desk changes
also run a default-feature release build on macOS:
`cargo build --locked --release -p ev-desk`. Test and profiling features
can mask a missing dependency in the build people run. Linux's headless
or offscreen tests do not replace macOS or physical iPhone acceptance.

Put integration cases in the existing per-crate binary. Desk and Live
use `tests/desk/main.rs` and `tests/live/main.rs`; protocol and Mermaid
use the same module pattern. Add a module declaration in alphabetical
order. Use a separate target only when the test really needs its own
process, for example to install an allocation trap. Keep the five
toolkit crates pinned to the same [ev-ui revision](https://github.com/cirocosta/ev-ui).

### Check platform-specific code

- For shell and Swift changes, use `make shell-check` and
  `make swift-check SWIFTFORMAT=/path/to/swiftformat` (SwiftFormat 0.64.4).
- For browser changes, set `EV_BROWSER_TEST_CHROME` to the browser's
  absolute path and run `cargo test -p ev-browser -- --ignored`.
- Verify live desktop control and audio separately with a disposable
  desktop session and the required platform permissions.

## Measure performance before calling it faster

Compare the same baseline and candidate in Release on the same
machine, display, and workload. Record revision, build, data size,
sample count, and spread. Repeat noisy runs and call out what was not
measured. Use `make server-perf-compare BASE=main` for server hot paths
and `make desk-perf` for Desk cases. Where relevant, count allocations,
bytes, wakes, journal syncs, or expensive operations, not just time.

For UI interaction changes, keep parsing, blocking I/O, and large
preparation off the UI thread. Record a short native interaction clip,
and separately measure input to the first **presented** frame that
contains the change and the p95/p99 frame intervals or missed refreshes.
Offscreen tests, screenshots, and CPU build times do not measure
display pacing. Use a real remote-only repo when testing server-owned
files or Git review; record which server and checkout were used.

For a layout or latency investigation, use a reproducible showcase
pose. `ev-view showcase --auto --screenshot DIR` runs scripted poses; set
`EV_DESK_LAYOUT=DIR` to keep the layout dump.

To measure pacing on the display, run the scripted phases alone in a
native window. `--phases=PREFIX` picks those whose names start with
PREFIX; an unknown prefix prints the names:

```sh
cargo run --locked --release -p ev-desk --features perf --bin ev-view -- \
  showcase --auto --phases=sidebar
```

Each line counts the refreshes that began no frame (`missed`) and those
that showed the old picture again (`held`). To explain them it gives, per
frame, the CPU time of the phases, the present with its wait for a
drawable, the window's callbacks between frames (`between`), how late the
frame began (`late`), and how long after the refresh it was for it was
shown (`lag`). Keep the window visible and the machine quiet.

From the repository root,
list the checkout's [Desk](crates/ev-desk/src/perf.rs) and
[Live](crates/ev-live/src/perf.rs) performance cases:

```sh
cargo run --locked --release -p ev-desk --features perf --bin ev-view -- perf --list
```

A hang on an iPhone needs a native Release trace; the [iOS guide](docs/ios.md)
links the fixture and live-device workflows.

## Maintain docs and contracts with the code

Keep product behavior and technical references in `docs/`. README is
only the project description and local dev build; this file is for
repeated development workflows. Update the page that owns a change,
not a parallel reference. `make docs-check` uses uv and a pinned
Markdown parser; it checks local targets and anchors without fetching
external links.

Update the [route reference](docs/http-api-routes.md) if access,
payloads, receipts, or metrics change. The dispatcher and timing tests
compare their tables with code. For desktop control, update the
`computer` schema, the [operations table](docs/tools.md#operations),
and the viewer's tool verb together. For provider or prompt changes,
keep the workspace's fixtures in the checks; `EV_PROMPT_LAB` can
override selected prompt files on a scratch server without a rebuild.

Use descriptive names and small direct functions. Keep blocking work
outside session locks and UI code. Trace the last caller and stored
data before removing a legacy path. In the commit message, name the
changed area and effect; attach exact repro steps, a before/after result,
and any native or external behavior you could not verify to the PR.
