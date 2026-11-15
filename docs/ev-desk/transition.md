# Viewer transition

The desktop viewer was rewritten. This page says what was removed, what
does not work yet in the new viewer, what happens to your saved state,
how to go back, and what is known about performance. Read it before you
install from this branch.

The smallest working example, on macOS 14 or later:

```sh
make install
ev view
```

`make install` now installs the new viewer. The command, the app bundle
and the binary keep their names (`ev view`, `ev.app`, `ev-view`).

## What was removed

| Removed | Replaced by |
| --- | --- |
| `ev-view` (the old application) | [`ev-desk`](../../crates/ev-desk/src), whose binary is named `ev-view` |
| `ev-view-document`, `ev-view-editor`, `ev-view-terminal`, `ev-view-ui` | [`ev-live`](../../crates/ev-live/src) (data), [`ev-raster`](../../crates/ev-raster/src) (images, diagrams), [`ev-edit`](../../crates/ev-edit/src) (editor), [`ev-fonts`](../../crates/ev-fonts/src) |
| `ev-gui`, `ev-gui-layout`, `ev-gui-macros` | [`ev-ui`](../../crates/ev-ui/src), [`ev-draw`](../../crates/ev-draw/src), [`ev-host`](../../crates/ev-host/src) |
| `docs/ev-gui/`, and the old viewer's architecture, development and showcase pages | [ev-desk architecture](README.md) |
| The old perf harness and `perf-baseline.json` | `make view-perf` and [`perf/desk-baseline.json`](../../perf/desk-baseline.json) |
| `make dictation-e2e` | Nothing yet: the new viewer has no dictation |

The old viewer is the reference for behavior and looks. It lives at one
commit of `main`, recorded in [reference](reference). The
[parity matrix](parity.md) compares against that commit, and
`scripts/parity-capture.sh` builds the old viewer from it to take
side-by-side captures. Pages under [docs/ev-view](../ev-view/README.md)
still describe the product as the old viewer had it; they are the
specification the new viewer is built toward.

## What does not work yet

The matrix has 747 rows: 288 implemented, 79 with data but no screen,
52 in progress and 328 missing. One row is done by the matrix's own
rule (implemented, driven by an interaction test, and captured beside
the old viewer). These workflows are missing as a whole:

| Workflow | State in the new viewer |
| --- | --- |
| Changes tab, file preview | Not built. `ev-edit` has a source preview; the application does not use it |
| File editor | Partly built. A file opens in a tab from the Files tree, Cmd-P and a file link; edits with the Vim keys; saves with the server's version check; takes control from the tab and saves again; asks before closing unsaved edits and refuses to quit, or to close the window, with them; file tabs come back at the next launch and read their file when first shown. Not built: Cmd-E, `/files`, Edit in Changes, a recovery copy |
| Composer attachments | Paste and drop images, chips with progress, retry and remove, sent with the message. A click on a chip opens no preview |
| Composer mentions | Not built |
| Settings pages, live shortcut rebinding | A stub page. A changed binding applies at the next start |
| Columns and panes | Not built: one column with a tab strip |
| Plan mode, goals in the feed, forks | Not built, except goal controls in Details |
| Canvas, dictation, voice | Not built |
| Machine page, archives, memory page, timeline | Not built |
| Sound and system notifications | Not built. The bell and its panel work |

What does work, with tests through the window: the sidebar with nested
sessions, search and filters; tabs; the feed with every row kind, folds,
search, approvals and questions; the composer with send, steer, queue,
stop, control takeover, drafts, the Ctrl-G draft editor, slash commands, and model and effort
pickers; the command palette and shortcuts; the Details and Files tabs;
terminal tabs that survive a restart; the notification
inbox; starting a session; the second-launch handoff.

A key or command whose feature is missing says `<Name> is not built
yet` in the status bar. It does not fail silently.

## Your saved state

The new viewer reads and writes the old viewer's files, in the same
directory. `scripts/desk-state-roundtrip.sh` checks this on scratch
state: it runs the old viewer, then the new one, then the old one
again, and compares every file at each step. At the commit that
switched the install target it passed: tabs and a draft survived in
both directions with no parse error.

| File | New viewer | Shared safely |
| --- | --- | --- |
| `view-workbench/workbench.json` | Reads and writes the old envelope, keeps unknown fields, adds a `sessions` key | Yes |
| `view-layout.json` | Reads and writes the old fields | Yes |
| `view-seen.json` | Reads and writes | Yes |
| `view-shortcuts.json` | Reads only | Yes |
| `view-placement.json`, `view-reviews/`, `view-fork-intents/`, `recovery/` | Does not touch them | Yes, by not touching |
| `logs/view.log` | Appends panics | Yes |

The last four were judged from the code, since the new viewer has no
path that touches them. They were not driven live.

## Going back

Code: install from the commit in [reference](reference), or any commit
of `main` before this change.

```sh
git checkout "$(cut -c1-40 docs/ev-desk/reference)"
make install
```

State: nothing has to be converted. Two things to know:

- The old viewer drops the new viewer's `sessions` key when it rewrites
  the workbench file, so the new viewer's folds and scroll anchors
  reset. Tabs and drafts survive.
- The two viewers use different instance locks. Do not run both on one
  state directory: the last one to write the workbench file wins. Quit
  one first. Running both at once was not tested.

## Performance: what is known

The design goal is high frame rates and low input latency with
thousands of live sessions. That goal is not shown to be met. What was
measured, on one Apple M4 Pro under load, with `make view-perf`:

| Finding | Evidence |
| --- | --- |
| Steady and scroll frames allocate nothing | Gated by `zero_alloc` cases and `tests/desk_no_alloc.rs` over twelve window states |
| A scroll frame of the application | 21 us p50, 25 us p95, 114 us p99 on the UI thread |
| Frames that take in new data allocate | 36 per frame while an answer streams, 143 at 100,000 events per second |
| Opening a 300,000-event session misses refreshes | 72 of 357 frames over 8 ms |
| Retired snapshots are freed on the runtime in real frames | `desk.firehose` and `desk.open_300k` peak at 5 and 1 snapshots waiting in a 256-slot list, none freed on the UI thread (3 runs each). `live.hub.retire_frames` (16 retires per frame, 0.55 MB snapshots): p95 1.2-2.2 us, p99 4.5-6.3 us. A tight loop of 1,024 (`live.hub.retire_burst`) still releases about 26% of the handles on the caller, 60 us p95: the list bounds the queued handles (up to two batches are alive while the drainer works), not bytes and not a frame budget. The case's 250 us budget is what one caller-side free may cost |
| One hub case is over its budget | `live.directory.apply`: 76 us p95 against 50 us |
| No recorded baseline | `perf/desk-baseline.json` holds no cases |

Not measured at all: the new viewer against the old one on real
windows; any machine other than that M4 Pro; latency on a physical
display. Frame pacing is not tuned.

To repeat the firehose workload on another machine, on a quiet system:

```sh
git checkout <commit>
cargo build --release -p ev-desk --features perf
target/release/ev-view perf desk.firehose
target/release/ev-view perf desk.firehose
target/release/ev-view perf desk.firehose
```

Record p50, p95, p99, the counts of frames over 8 ms and over 16 ms,
and allocations per frame from each run. The allocation trap
(`ev_gauge::arm_trap`) reports the first allocation of a frame, not the
largest cost: keep it out of these runs and use it in a separate
diagnostic run.

## What comes next

Work continues in small changes, in this order of use:

1. Composer inputs: mentions, the full composer on Home (attachments are in).
2. The Changes tab, file preview and the editor.
3. Settings pages.
4. Columns and panes, and the remaining sidebar and launch rows.
5. Plan mode, goals in the feed, forks.
6. Canvas, dictation, voice.
8. Frame tails: the large-session open, allocations in data frames,
   the hub case over budget, a recorded baseline, then pacing.

## Related

- [ev-desk architecture](README.md): how the new viewer is built.
- [Parity](parity.md): every behavior of the old viewer, with its state.
- [Smoke test](smoke.md): the scripted launch, open, create and restore.
- [Viewer overview](../ev-view/README.md): install and launch.
