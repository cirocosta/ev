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
| `make dictation-e2e` | Manual live check: the native host is connected; needs desktop grants, microphone and Codex login |

The old viewer is the reference for behavior and looks. It lives at one
commit of `main`, recorded in [reference](reference). The
[parity matrix](parity.md) compares against that commit, and
`scripts/parity-capture.sh` builds the old viewer from it to take
side-by-side captures. Pages under [docs/ev-view](../ev-view/README.md)
still describe the product as the old viewer had it; they are the
specification the new viewer is built toward.

## What does not work yet

The matrix has 751 rows: 438 implemented, 19 with data but no screen,
92 in progress and 202 missing. One row is done by the matrix's own
rule (implemented, driven by an interaction test, and captured beside
the old viewer). These workflows are missing as a whole:

| Workflow | State in the new viewer |
| --- | --- |
| Changes tab, file preview | [Changes](repository-changes.md) reviews Git history, committed ranges, and pinned commits. Markdown preview renders the editor draft with front matter, links, find and ready Mermaid expansion. Synthetic native poses cover Markdown expansion in both themes at 640x800. Image sources and feed/SVG expansion remain pending |
| File editor | Partly built. A file opens in a tab from the Files tree, Cmd-P and a file link; edits with the Vim keys; saves with the server's version check; takes control from the tab and saves again; asks before closing unsaved edits and refuses to quit, or to close the window, with them; file tabs come back at the next launch and read their file when first shown. Cmd-E and `/files` show the Files tree, which opens a file in a tab. Markdown files can switch between Edit and Preview. Not built: a recovery copy |
| Composer attachments | Paste and drop images, chips with progress, retry and remove, sent with the message. A click on a chip opens no preview |
| Composer mentions | Not built |
| Changes tab, file preview, file editor | See the rows above: Changes, the file editor and Markdown preview are built. Ready Mermaid diagrams expand in file previews; both themes have synthetic native appearance checks. Image sources and feed/SVG expansion remain missing |
| Composer attachments and mentions | Not built. Uploads exist in the data plane |
| Settings pages, live shortcut rebinding | Built: General, Providers, Defaults and Shortcuts, and a rebinding applies at once. Missing-key recovery opens the originating machine and connection after its matching read; refusals retain drafts and typed keys, including unsaved duplicate IDs. Both themes have synthetic destination/refusal captures; actual recovery clicks are tested through the window. Dictation applies the saved switch at startup and after successful saves; notification sounds remain unbuilt. An API key is typed in a masked field (`ev-ui` `TextFieldState::set_masked`) |
| Columns and panes | Built: independent strips, move/focus/merge/swap commands, drag-to-edge preview and append drops, dividers, horizontal overflow and native workbench restore. Native computer-use verification remains separate. |
| Plan mode, goals in the feed, forks | Plan mode, the Plan line, `/plan`, implementing a plan, mode separators and the box's mode footer are built; verdict rows below judged turns and forks are not built |
| Feed shell previews, groups, approvals and questions | Built: structural shell previews with preserved counts, group boundaries, labels, live previews, tallies, failures, changes and timing, nested folds and thinking labels. The group keeps disclosure in its gutter and shows its state after the label; secondary summaries give way at narrow widths. Approval requests retain busy state until the exact journal target settles, with target-aware read-only history; answered/withdrawn questions have wrapped disclosures. Missing in shell observations: Copy original result and Return to terminal. Local MCP approval labels resolve from a matching originating call; relayed, missing or mismatched origins retain raw protocol labels without fetching child sessions |
| Connection recovery | Cursor resume, refused-cursor replay, typed-event decode continuation and interrupted closed-replay recovery are verified from the real client socket through window readback. Completed closed follows normally end. Missing grace still needs its transport-to-window proof. Malformed JSON framing is not covered by the typed-event proof; chrome loss labels are checked with nonempty glyph ink, not decoded glyph strings. |
| Canvas, dictation, voice | The synthetic dictation capsule preview works through `ev-view dictation-preview`; the ordinary viewer hosts dictation with saved settings and close/reopen residency. Live audio, permissions and external-app typing still need a desktop check. macOS Live Voice uses the devices on the viewer’s Mac and the selected session’s server. Canvas is not built |
| Archives page, archiving, deleting archived sessions | Built: the library with search and a virtual list, archive from a row menu and `/archive` (at once, no confirmation), delete with its confirmation and refusals. Not built: the archive review page (summary, labels, discarding a kept workspace), the sidebar's hover icon and drag to Archive, the trash icon and the menu's Delete |
| Machine page, memory page, timeline | Memory is built in a session's Details view (list, remember, edit, forget with Undo, move, suggestions, restore, undo of a merge) and on machine and project pages. The machine page shows host rows, charts, server build and Refresh: route discovery and memory binding precede its poll, an older answer cannot finish it, and a failure keeps the last report with the error. A changed memory endpoint restarts listing and streaming, retains visible drafts and warns about pending old writes; retained panels compare finalized dispatch origins on reopen, and old callbacks cannot settle a new binding or newer send. Failed verification keeps drafts and uncertainty through recovery; completed Undo waits for endpoint verification. Not built: configured providers, activity, projects, running commands and sessions on the machine page. The timeline has Chart in a session-owned tab: slice and span zoom, Back and Reset, transcript jumps, and optional subagent details. Its default overview uses worker-prepared indexes with bounded screen traversal, and zoom/drag stay on real timestamps as new work arrives. Hidden timeline views release their own runtime demand, keep the displayed snapshot and resume from a fresh current-fold publication. Chart glyph jobs cancel and join on hide, and queued stale hints request no frame; running time advances only after the current glyph set painted ready. Missing timeline parts: Graph, model first-output and streaming phases, process evidence markers and legacy observed-process coverage. |
| Sound and system notifications | Not built. The bell and its panel work |

What does work, with tests through the window: the sidebar with nested
sessions, search and filters; tabs; the feed with every row kind, folds,
search, approvals and questions; the composer with send, steer, queue,
stop, control takeover, drafts, the Ctrl-G draft editor, slash commands, and model and effort
pickers; the command palette and shortcuts; the Details and Files tabs;
Markdown file previews;
terminal tabs that survive a restart; the notification
inbox; starting a session; the second-launch handoff.

A key or command whose feature is missing says `<Name> is not built
yet` in the status bar. It does not fail silently.

## Live Voice on macOS

Open a session and click the microphone above its message box, or enter
`/voice`. You can also bind **Start or End Voice** in Settings > Shortcuts.
On the first start in a viewer run, confirm the session and machine. The Mac
running the viewer supplies the microphone and plays the reply. The selected
ev server relays audio to Codex and saves the final voice lines in that session.
If macOS asks for microphone access, allow it to join the conversation.

You can type while listening or speaking. **Mute** closes your microphone
input and **Unmute** opens it again. **Cut In** stops the current spoken
reply. **End** leaves the room. The corresponding slash commands are
`/voice on`, `/voice mute`, `/voice unmute`, and `/voice off`.

Switching tabs, hiding the window, or using another app keeps the call
in its original session. Open ev’s menu bar item to show that session,
mute, unmute, or end the call. It shares the dictation menu and works when
dictation is disabled. Starting voice in another session asks you to confirm
the move and waits for the first room to release. Closing the owning session
tab ends the call. If the call is interrupted, use **Rejoin** to try again.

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
| `settings.json` (`EV_HOME`) | Reads and writes the form by the old rules, keeps unknown fields and number digits, renames a temporary file over it, keeps the file's mode, refuses a symlink | Yes |
| `view-shortcuts.json` | Reads and writes the overrides as read plus the changes, in the old format; refuses to write through a symlink and keeps the file's mode | Yes |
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
| Frames that take in new data allocate | `desk.stream` 56 per frame before and 33 after the Details tab and the feed's cut bookkeeping stopped rebuilding what did not change (3 runs each: 56-57, then 33-35); `desk.firehose` 178-200 before and 112-117 after. The counts move with how many frames carry data, so `tests/data_frame_allocs.rs` is the check: one appended turn with a tool read allocates 54 times at the median in its frames before, 30 after (`BOUND`, run to run 28 to 32). What is left there is the new text shaped (11), the state line (4), the tool rows whose count changed (4) and the new rows' layout. `EV_ALLOC_SITES=1` lists the sites. The perf cases cannot hold a count, because `ev-gauge` has `zero_alloc` and a baseline comparison but no declared ceiling, and the counts of a timed streaming frame move with the load |
| Opening a 300,000-event session misses refreshes less | Before the rows were built off the frame: 72 of 357 frames over 8 ms, then 50 of 542 (load 9), worst 49 ms. After: 0 to 11 of 779 to 1,012 frames over 8 ms in six runs (load 12-21); those ran 0.3 to 0.45 M instructions, so the thread waited for the machine. The costliest frames are the tab's first (13-26 M instructions) and its first with rows (9-20 M), which do not grow with the session |
| A tab that catches up does not stall a frame | `desk.tab_catch_up` (a tab shown after its session replayed 20,000 events hidden): before, the frame after the switch inserted every missed row, 210 M instructions, 5,636 allocations, 15 to 28 ms p95 (load 9-27). After, a worker builds the rows and a later frame swaps them in: the costliest frame of the switch 6.4 M instructions, 549 allocations, 0.75 to 1.74 ms p95 (three runs, load 13-21), budget 4 ms. `tests/desk/feed_catch_up.rs` counts the rows the UI thread reads: 156 for 6,241 missed rows, 231 for 61,958 |
| Retired snapshots are freed on the runtime in real frames | `desk.firehose` and `desk.open_300k` peak at 5 and 1 snapshots waiting in a 256-slot list, none freed on the UI thread (3 runs each). `live.hub.retire_frames` (16 retires per frame, 0.55 MB snapshots): p95 1.2-2.2 us, p99 4.5-6.3 us. A tight loop of 1,024 (`live.hub.retire_burst`) still releases about 26% of the handles on the caller, 60 us p95: the list bounds the queued handles (up to two batches are alive while the drainer works), not bytes and not a frame budget. The case's 250 us budget is what one caller-side free may cost |
| One hub case is over its budget | `live.directory.apply` (10 changes and one snapshot of 50,000 sessions): 80-100 us p95 against 50 us in three runs under load 12-23 (it was 76 earlier). Not met. The cost is 232k instructions in `apply` and 183k in `snapshot` per sample, on four persistent trees (the rows, the key index, the sidebar's view). About half is binary searches over the rows and the view: about five per change, each probing about 16 rows and doing about 14 parent lookups in the key map along the way. Dropping the key index's edit saves 11% of the instructions and 45 allocations. Comparing keys by pointer and looking the target's ancestors up once per search changed nothing measurable |
| Where a streamed change waits (issue #872) | `tests/latency_trace.rs` with `--nocapture`, debug build, a fixture session whose turns the test appends one at a time (60 turns, 300 changes), the window's frames drawn when the test polls (every 5 ms), load 12-15: batch received to folded 51 us p50, 91 us max; folded to published 2.2 ms p50, 6.9 ms max (the hub's 8 ms publish pace, the largest hop); published to taken 3.4 ms p50, 6.5 ms max; taken to painted 0.14 ms p50, 0.4 ms max; batch to painted 5.9 ms p50, 12 ms max. An earlier run over the synthetic stream gave the same order (17 ms max). Chunks every 0.4 to 0.6 s therefore come from before the client's stream, which no test here reaches without a model provider |
| Where an open request waits (issue #872) | Same test, 20 opens through the instance socket over the showcase's sources: request read to session found 0.27 ms p50, 19 ms max; found to tab 49 us p50; tab to its first rows 9.3 ms p50, 30 ms max. Before `desk: look an open request up at once`, a request that came within a second of the previous directory search waited for the next one (up to 1 s). Not measured: the second launch's own start, a session the directory does not list yet, and a real server's replay |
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
3. Settings pages (built; what is left in them is in the table above).
4. Columns and panes, and the remaining sidebar and launch rows.
5. Plan mode, goals in the feed, forks.
6. Canvas and native audio verification.
8. Frame tails: allocations in data frames,
   the hub case over budget, a recorded baseline, then pacing.

## Related

- [ev-desk architecture](README.md): how the new viewer is built.
- [Parity](parity.md): every behavior of the old viewer, with its state.
- [Smoke test](smoke.md): the scripted launch, open, create and restore.
- [Viewer overview](../ev-view/README.md): install and launch.
