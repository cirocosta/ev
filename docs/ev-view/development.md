# Developing the viewer

The viewer is `ev-view`, ev's macOS desktop app. Its code is five crates:
`ev-view` (the application), `ev-view-ui` (shared controls and
instrumentation), `ev-view-editor`, `ev-view-document`, and
`ev-view-terminal`. This page covers how to build and run a branch build,
test it, measure it, and package it.

[Contributing](../../CONTRIBUTING.md) has the rules and the full check
list; this page adds the viewer-specific detail behind them. The window
runs only on macOS. The headless tests also run on Linux, which is where
most logic changes can be checked.

## Build and run

```sh
make view                       # release build: target/release/ev-view
make view VIEW_PROFILE=dist     # fat LTO build: target/dist/ev-view
cargo run -p ev-view            # debug build, opens the window
```

| Profile | Use it for | Cost |
| --- | --- | --- |
| `dev` | Quick iteration with `cargo run` and tests | Unoptimized, except the image codecs |
| `release` | Installs, `make view`, perf runs | Rebuilds the viewer in about 30 s |
| `dist` | `make macos-app` packaging | One optimization unit across all crates: minutes per build |

The `dist` profile is defined in [Cargo.toml](../../Cargo.toml), which
puts its gain at frames 3-10% faster than `release`.

`ev-view` takes one optional command
([main.rs](../../crates/ev-view/src/main.rs)):

| Command | Effect |
| --- | --- |
| (none) | Opens the window |
| `open SESSION` | Opens the window on that session, once a machine lists it |
| `open --local SESSION` | Same, on the local server; needs the full 32-character id |
| `settings` | Opens the window on Settings |
| `sessions` | Prints the sessions of every machine and exits |
| `dump [--full] FILE` | Prints a journal file as a text transcript |
| `dump [--full] --live SESSION` | Prints a session as its server has it now |
| `showcase` | Opens the [feed showcase](showcase.md) |
| `sound-test` | Plays each notification cue aloud through the production path and prints how long registration and each play call took; macOS only |
| `dictation-preview` | Shows the dictation overlay's states with no microphone, credentials, hotkey, or keystrokes; macOS only |
| `perf ...` | The perf harness; only in builds with the `perf` feature |

Any other argument prints the usage line and exits with status 2. Run
`sound-test` and `dictation-preview` from a build, for example
`cargo run -p ev-view -- sound-test`.

### Run against a scratch server

The viewer never starts a server. It connects to the Unix socket
`$EV_STATE/ev.sock`, by default `~/.local/state/ev/ev.sock`. (`ev view`
is what starts a local server before it launches the viewer.) To try a
branch build without touching your own sessions:

1. Start a scratch server as [Contributing](../../CONTRIBUTING.md)
   describes under "Build and scratch verification".
2. In another terminal, export the same `EV_STATE` and `EV_HOME`.
3. Run `cargo run -p ev-view`.

One viewer process owns each environment. The owner is keyed by the socket
path, the settings path (`$EV_HOME/settings.json`), `CODEX_HOME`, and
`HOME` ([instance.rs](../../crates/ev-view/src/instance.rs)). If a viewer
already runs with the same four values, a second `ev-view` forwards its
request to that process and exits. When you test a new build, quit the
running viewer for that environment first, or the old binary keeps
drawing.

Environment variables the viewer reads:

| Variable | Effect |
| --- | --- |
| `EV_STATE` | Directory of the server socket and of the viewer's own records (layout, tabs, drafts) |
| `EV_HOME` | Directory of `settings.json` (default `~/.ev`) |
| `EV_VIEW_THEME` | `light` or `dark` overrides the system appearance |
| `EV_VIEW_SOUNDS=0` | Turns notification sounds off |
| `EV_VIEW_DICTATION=0` | Keeps the computer-wide key tap off, for a build you run under a debugger |
| `EV_VIEW_TRACE` | Turns render tracing on; see [Trace frames](#trace-frames) |

### Read a panic

A panic on any thread appends one record to `$EV_STATE/logs/view.log`
before the process unwinds or aborts
([panic_log.rs](../../crates/ev-view/src/panic_log.rs)):

```text
2026-11-13T21:26:58.853Z thread 'main' panicked at crates/ev-view/src/feed.rs:120:9: the message
```

The record has the UTC time, the thread's name, the source location, and
the message. Start the viewer with `RUST_BACKTRACE=1` and the backtrace
follows the record.

A panic under a window callback, such as one in a mouse-down listener,
cannot unwind out of the callback. ev-gui catches it there
([A panic under a callback](../ev-gui/rendering.md#a-panic-under-a-callback))
and the viewer ends
([panic_exit.rs](../../crates/ev-view/src/panic_exit.rs)): after the
record is written, an alert says `ev stopped after an internal error`
and names the log, and the process exits with status 70
(`panic_exit::STATUS`, the `EX_SOFTWARE` of `sysexits`). The window is
not kept alive, because the panic may have left its state half changed.
A panic in a task on a thread other than the main one exits with the
same status and no alert.

A panic under a callback that ev-gui does not guard still aborts with
`SIGABRT` and leaves a second record, `panic in a function that cannot
unwind`; the first one names the line. So does every such panic in
`ev-view perf`, which sets no alert, as nobody is there to dismiss it.

A viewer that `ev view` starts for a window also appends its stderr to
this file. A viewer started any other way keeps the stderr it was given,
which is `/dev/null` under Finder; the record is then all there is.

When the viewer starts and finds the log larger than 1 MiB, it copies it
to `view.log.1`, replacing the one before, and empties the log in place,
so that a running viewer's stderr stays in `view.log`. It checks at no
other time.

## Tests

```sh
make view-check    # rustfmt check, then clippy on the five crates
make view-test     # cargo test on the five crates
```

`view-check` runs clippy with `--all-targets --all-features -- -D
warnings`, so it also compiles the `perf`, `alloc-sites`, and `trace`
code. `view-test` runs with default features. Modules behind the `perf`
feature, such as `bench`, are not compiled by it.

Most view tests are headless. A test marked `#[ev_gui::test]` gets a
`TestAppContext`: ev-gui's test platform with no real window. Tests open
a view with `add_window_view`, drive it with `update` and
`simulate_click` or `simulate_keystrokes`, call `run_until_parked` to
drain tasks, and assert on state or on the bounds of elements tagged with
`debug_selector`. Session fixtures live in
[session/fixture.rs](../../crates/ev-view/src/session/fixture.rs) and
sidebar fixtures in
[root/fixture.rs](../../crates/ev-view/src/root/fixture.rs).

What each platform proves:

| | Linux | macOS |
| --- | --- | --- |
| Folding, rows, layout logic, key dispatch | Yes | Yes |
| Real font shaping and glyph metrics | No: the test platform shapes no text | Only in perf cases and the running app |
| Code behind `cfg(target_os = "macos")` (dictation host, sound playback, signposts, GPU time) | Not compiled | Compiled |
| Frame timing | No | `make view-perf` in a quiet GUI session |

A Linux pass does not show that macOS-only code compiles.

`make dictation-e2e` is a live test, not part of any gate. It drives
TextEdit and `ev-view` on your desktop, so it types into the focused
application, and it needs Accessibility permission, a network, and a
Codex login. Read
[e2e.sh](../../crates/ev-dictation/tests/support/e2e.sh) before you run
it.

The idle check ([idle.rs](../../crates/ev-view/src/root/idle.rs)) lets
180 simulated frames pass over a window with nothing running and asserts
that it drew none. An animation left running, or a timer that notifies
for nothing, fails it. This is why every animation must go through
`perf::animate`.

## Measure

### The perf harness

```sh
make view-perf                                # all cases, compare to baseline
./target/release/ev-view perf session. diff   # only cases with these prefixes
./target/release/ev-view perf --history       # past runs on this machine
```

`make view-perf` builds `ev-view` in release with the `perf` feature and
runs `ev-view perf` ([bench.rs](../../crates/ev-view/src/bench.rs)). Run
it in a quiet macOS GUI session: render cases draw real views through
ev-gui's macOS platform in a hidden window, with CoreText shaping text.

A case is a function that returns one `Sample` per frame or unit of work.
Each sample records wall time, allocations, and retired instructions on
the timing thread. The harness runs one warm-up round and then 5 timed
rounds over all cases, and keeps each case's best p95 and fewest
allocations and instructions. It compares them to
[perf-baseline.json](../../perf-baseline.json):

```json
{
  "note": "machine, OS, load, and commit of the recording",
  "cases": {
    "changes.open": {
      "p50_us": 1438, "p95_us": 2845, "p99_us": 2845, "max_us": 2845,
      "samples": 5, "allocs": 4400, "instructions": 15417457
    }
  }
}
```

An entry marked `"provisional": true` was recorded on a busy machine.

A case fails when any of these holds:

| Result column | Rule |
| --- | --- |
| `SLOWER` | p95 is more than 30% (or the case's own tolerance) and more than 50 us over the baseline |
| `MAX` | With 20 or more samples in both the run and the baseline, max is over twice the baseline and more than 1 ms above it |
| `OVER BUDGET` | p95 exceeds the case's fixed budget, whatever the baseline says |
| `ALLOCS` | Allocations per sample exceed the baseline by more than the case's tolerance (1% by default) and by more than 4 |
| `INSTR` | Instructions per sample exceed the baseline by more than 10% (or the case's allocation tolerance, if larger) and by more than 50,000 |

Timing depends on the machine being quiet. The harness reads the 1-minute
load average, waits up to 30 seconds for it to fall to 3.0, and otherwise
runs with timing regressions downgraded to warnings marked `(load)`. A
load that rises above 4.0 during the run has the same effect.
Timing regressions against a provisional entry also only warn.
Allocation and instruction counts gate at any load.

`ev-view perf` exits with 0 when every case passes, 1 when a case fails,
and 2 when it cannot run: a bad switch, a lock held by another run, or a
refused baseline write.

When a loaded run had slower cases, the harness prints a block like this
(example):

```text
************************************************************************
UNVERIFIED: 2 cases slower at load 4.10: session.stream, diff.scroll
rerun quietly: ./target/release/ev-view perf session.stream diff.scroll
************************************************************************
```

Those cases were not checked. Rerun them on a quiet machine, and include
the line in the PR if you cannot. Other switches:

| Switch | Effect |
| --- | --- |
| `--write-baseline` | Rewrites the chosen cases' entries; refuses at high load unless `--force`. `make view-perf-baseline` runs it for all cases |
| `--write-baseline --provisional` | Fills only missing or provisional entries, at any load, marked provisional |
| `--write-counts` | Updates only allocations and instructions of the chosen cases |
| `--rounds=N` | Times N rounds, to keep a case running under a profiler |
| `--history [PREFIX...]` | Prints runs recorded in `~/.local/state/ev-view/perf-history.jsonl` (or `$EV_VIEW_PERF_HISTORY`) |

Only one perf run times at once on a machine: the harness holds
`/tmp/ev-perf.lock` and waits up to 5 minutes for another run. To find
where a case allocates, build with `--features alloc-sites` and run
`EV_ALLOC_SITES=N ./target/release/ev-view perf CASE`. It samples the
stack of every Nth allocation and prints the top call sites; its timings
mean nothing.

To add a case, write a `fn(&mut App) -> Vec<Sample>` in the `perf` module
next to the views it draws, and list it in that module's `CASES` with
`Case::new("area.what", budget_us, run)`. Use `bench::window` to open a
hidden window, `bench::draw` to time a frame, and `Timer` for work that
is not a frame. A new module's `CASES` must also be added to `cases()` in
`bench.rs`. Record its baseline entry on a quiet machine with
`./target/release/ev-view perf --write-baseline area.what`.

### Trace frames

`EV_VIEW_TRACE` turns on render tracing in any build
([perf.rs](../../crates/ev-view-ui/src/perf.rs)). It takes a
comma-separated list:

- `1` (or any other word): one line a second on stderr with frames,
  phases, and timed spans; `json` writes it as one JSON object per line.
- `signpost`: `os_signpost` intervals for Instruments.
- `chrome:PATH`: a Chrome trace event file, for Perfetto. Adding
  `presentations` records presentation submission and callback details.

Build with `--features trace` to add ev-gui's own spans (`gui draw`,
`gui present`, `gui event`). Wrap a region in `perf::span(c"name")` to see
it in the per-second line.

## Package and sign

`make install` on macOS builds the viewer and runs `make
local-app-install`
([install.sh](../../packaging/macos/install.sh)). That target:

1. Assembles `ev.app` with the release `ev-view`, `Info.plist`, the icon,
   and a launcher that runs the installed `ev view --exec`. The launcher
   adds four conventional tool directories to `PATH` and sets
   `EV_LOGIN_PATH=1` unless the variable is already set; see
   [PATH in the app](README.md#path-in-the-app).
2. Signs `ev-view` with the bundle identifier `dev.ev.view`, then the
   bundle, and verifies the signature.
3. Moves the app to `$APPDIR/ev.app` (default `~/Applications`), keeping
   the previous app until the new one is in place.
4. Writes an `ev-view` wrapper script to `$BINDIR`. The wrapper runs
   `sessions`, `dump`, and `perf` directly and opens the app through
   Launch Services for everything else, passing `HOME`, `EV_STATE`,
   `EV_HOME`, `CODEX_HOME`, `PATH`, and `EV_LOGIN_PATH=0`, which keeps
   that `PATH` as it is.

**Signing decides whether macOS privacy grants survive a rebuild.** With
no identity, the scripts sign ad hoc and warn that "Accessibility and
Microphone grants can be lost after a rebuild". To keep them:

```sh
make signing-setup
```

This changes your login Keychain: it creates a self-signed certificate
named `ev Local Code Signing`, trusts it for code signing in your user
account only, and writes its hash to `.signing.local.mk` in the checkout.
macOS may prompt you to authorize the change. Later installs find the
identity in the Keychain. If the certificate or key already exists but is
unusable, the script stops and does not regenerate it
([signing.sh](../../packaging/macos/signing.sh)). Set `SIGN_IDENTITY` to
use another existing code-signing identity, or `SIGN_IDENTITY=-` to sign
ad hoc without the lookup.

`make macos-app` builds both `ev` and `ev-view` with the `dist` profile
and runs [bundle.sh](../../packaging/macos/bundle.sh). The script checks
that each binary has only the native architecture, targets macOS 13.0 or
earlier, and links only system libraries. It then writes `dist/ev.app`
and `dist/ev-<version>-macos-<arch>.zip`. The bundle's launcher,
[ev-launch](../../packaging/macos/ev-launch), runs the `ev` inside the
bundle and sets `EV_LOGIN_PATH=1` unless the variable is already set; it
adds nothing to `PATH` itself. Set `MACOS_VERSION` (three
numeric components, default `0.1.0`) and `MACOS_BUILD` (a positive
integer, default `1`). The archive is signed but not notarized, so it is
not ready for public distribution. `make macos-icon` regenerates
`packaging/macos/ev.icns` from `ev.svg` and needs `rsvg-convert` from
librsvg.

`make macos-test` runs [test.sh](../../packaging/macos/test.sh): shell
syntax, the plist identity, the launcher, and rejection of invalid
versions. Set `EV_TEST_MACOS_APP=dist/ev.app` to also verify a built
bundle's signature.

## Reusable components

[ev-view-ui](../../crates/ev-view-ui/src/lib.rs) holds what every viewer
crate shares. It has no session or card policy.

| Module | Provides |
| --- | --- |
| [theme.rs](../../crates/ev-view-ui/src/theme.rs) | Light and dark palettes as functions (`ground()`, `text()`, `muted()`, `danger()`, ...), the bundled IBM Plex fonts, shared sizes, and formatters such as `ago`, `tokens`, `duration`, `bytes` |
| [icons.rs](../../crates/ev-view-ui/src/icons.rs) | The `Icon` enum of bundled Lucide icons and `icon(icon, size, color)` |
| [controls.rs](../../crates/ev-view-ui/src/controls.rs) | `button`, `link_button`, `row_button`, `icon_button`, `panel_toggle`, `clickable`, tab navigation, `Tip`, `on_prepaint` |
| [editor.rs](../../crates/ev-view-ui/src/editor.rs) | `Editor`, the multi-line text box with selection, clipboard, and input methods |
| [selection.rs](../../crates/ev-view-ui/src/selection.rs) | Read-only text selection across the blocks of one answer or output panel |
| [border.rs](../../crates/ev-view-ui/src/border.rs) | `single`, a border painted as one quad for rows drawn in bulk |
| [perf.rs](../../crates/ev-view-ui/src/perf.rs) | Frame counters, tracing, `span`, `animate`, `next_frame` |

Read colors from `theme` at render time; do not store them. The palette
follows the window's appearance, so a stored color goes stale when the
system switches between light and dark. To add an icon, put its SVG in
`crates/ev-view-ui/assets/icons` and add one line to the `icons!` list
in `icons.rs`. The list embeds each file at compile time, so a missing
SVG fails the build.

Animate with `perf::animate(element, id, animation, |element, delta|
...)` in place of ev-gui's `with_animation`. It behaves the same and
counts the frames the animation asks for, which the idle check reads.
For work spread over several frames, call `perf::next_frame`.

## Related

- [Viewer architecture](architecture.md): how events reach the screen.
- [Feed showcase](showcase.md): compare feed styling without a server.
