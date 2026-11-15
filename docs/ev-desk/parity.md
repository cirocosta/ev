# ev-desk parity matrix

ev-desk replaces the desktop viewer `ev-view`. The old viewer is deleted
only when the new one reaches agreed feature and visual parity. This
matrix lists every behavior the old viewer's docs define, and says for
each one what the new viewer has: nothing, data, work on a branch, or
code in the tree, and whether a test and a visual capture back it. It
exists so that nobody mistakes partial work for parity.

The old behavior is defined by the pages under
[docs/ev-view](../ev-view/README.md). Each row cites the page and section
that define it.

## The reference commit

Every "old behavior" in this matrix, and every "old" capture, means the
viewer and its docs at one commit of `main`, pinned in the one-line file
`docs/ev-desk/reference` (a full commit hash). A plain file, not a
section of this page, because `scripts/parity-capture.sh` reads it to
build the old viewer, and a script should not parse prose. Git history
keeps that commit, so it is also the rollback. The pin moves only in a
commit of its own, whose message says what changed in the old viewer
between the two pins. When a row and the old page disagree, the old page is
right until the owner agrees to change it; record the change in the
row's Notes.

## Read a row

Each area page has tables with these columns:

| Column | Holds |
| --- | --- |
| Scenario | One user-visible behavior, small enough to test. |
| Old behavior | A link to the section of the old docs that defines it. |
| New | `Missing`, `Model only`, `In progress` or `Implemented`, with the file when there is one. |
| Test | The test name and file, or `None`. |
| Capture | The visual comparison with the old viewer, or `None`. |
| Notes | A known difference or limit, in one short sentence. |

The values of New:

| Value | Meaning |
| --- | --- |
| `Missing` | Not in the tree and not on a branch. |
| `Model only` | The data plane produces it (`ev-live` rows, snapshots, requests); nothing draws or runs it. |
| `In progress` | Partly built: the window, sidebar, tabs, feed cards, composer wiring and the inspector's Details and Files tabs have this value. |
| `Implemented` | In the tree, including a difference from the old viewer that the owner decided (say so in Notes). For a row of a service (a record, the command line, the shortcuts file) the behavior exists. For a row of a screen it means the screen exists. |

A Test cell starts with the kind of test:

| Prefix | Meaning |
| --- | --- |
| `data:` | A test of the data plane (`ev-live` rows, directory, requests, source). It proves what the model produces, not what a person sees. |
| `toolkit:` | A test of a mechanism in `ev-ui` (surface, fold, anchor, text field). It proves the mechanism, not the feature that will use it. |
| `unit:` | A test of a service in `ev-desk` (records, shortcuts, instance, log, paths). |
| `interaction:` | A test that drives the real feature with pointer or keys. None exists yet. |
| (no prefix) | An integration test of a command, such as `ev-desk/tests/cli.rs`. |

A Test cell on a `Missing` row names a test of the neighboring data. It
does not count as tested.

## When a row is done

A row is done only when all three hold:

1. New is `Implemented`.
2. An `interaction:` test drives it, or, for a row with no screen (a
   command, a record), a test runs the real command or file.
3. Capture names a visual comparison with the old viewer: the same
   state in both viewers, at the same size, light and dark where the row
   has color. For a row with no visual (the command line, the records),
   Capture names a transcript comparison: the same input to both
   programs and a diff of the output.

Evidence is by scenario, not by row. One end-to-end scenario with one
paired capture can prove many rows: each of those rows names that
scenario's test and capture. Do not write a test for a row that a
scenario already drives.

One row is done today (a click on a tool call's line shows or hides its
result): it is the only `Implemented` row with an `interaction:` test and
a capture. Captures exist for the feed's looks (`dense-answer`,
`dense-feed`, `composer-empty`, `recorded-multiturn`) and for some
workspace rows; every other row has `None`.

The summary counts a `data:`, `toolkit:` or `unit:` test as tested and
counts `interaction:` tests apart. A row with only the first three
kinds is not done.

## How to update it

Change the row in the same commit as the code or test that moves it.
Move New to the true value, name the test, and update the counts below.
Do not mark a row `Implemented` for a record, a binding or a model field
when the user-visible behavior is missing; say so in Notes, or split the
row. When the old docs change, add or edit the row first. A row that the
owner decides not to carry over keeps its place with the decision in
Notes.

Paths in the pages are relative to `crates/`. Known gaps of the data
plane are recorded in the rows, not here:

- Copy transcript, Copy original result and Return to terminal are not
  built ([feed](parity-feed.md#shell-output)).
- Live lists, quotes and tables are not cut while streaming, and inline
  marks do not span a cut.
- Right-to-left text is not laid out correctly.

## Summary

Counts are rows per page. Tested counts rows whose New is not `Missing`
and whose Test is not `None`. Captured and done count rows with a
capture and rows that meet the rule above.

| Area | Rows | Implemented | Model only | In progress | Missing | Tested | Interaction-tested | Captured | Done |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| [Feed](parity-feed.md) | 118 | 45 | 50 | 4 | 19 | 87 | 7 | 7 | 1 |
| [Composer](parity-composer.md) | 72 | 29 | 2 | 4 | 37 | 32 | 27 | 12 | 0 |
| [Workspace](parity-workspace.md) | 87 | 38 | 7 | 23 | 19 | 58 | 15 | 10 | 0 |
| [Commands](parity-commands.md) | 79 | 52 | 1 | 4 | 22 | 57 | 37 | 20 | 0 |
| [Documents](parity-documents.md) | 70 | 34 | 6 | 1 | 29 | 41 | 10 | 0 | 0 |
| Panels (four pages, below) | 258 | 12 | 11 | 6 | 229 | 22 | 12 | 12 | 0 |
| [Launch](parity-launch.md) | 63 | 32 | 3 | 1 | 27 | 34 | 1 | 0 | 0 |
| Total | 747 | 242 | 80 | 43 | 382 | 331 | 109 | 61 | 1 |

The panels area is split over four pages because one page would pass the
line limit:

| Page | Rows | Implemented | Model only | In progress | Missing | Tested |
| --- | --- | --- | --- | --- | --- | --- |
| [Panels](parity-panels.md): machine, projects, memory, Settings, notifications, archives, Changes, inspector, timeline | 100 | 9 | 0 | 6 | 85 | 14 |
| [Terminal](parity-terminal.md) | 42 | 1 | 1 | 0 | 40 | 2 |
| [Planning and forks](parity-planning.md): Plan mode, goals, separators, forks | 63 | 2 | 9 | 0 | 52 | 5 |
| [Canvas and dictation](parity-canvas.md) | 53 | 0 | 1 | 0 | 52 | 1 |

Read the counts as follows. The `Implemented` rows are services without
a window (records, the shortcuts catalog, the command line, the instance,
the panic log, the text field, and the file editor's buffer, keys and
save rules in `ev-edit`, not yet hosted by the application) and the
screens that exist: the window frame, the sidebar, the feed's cards and
the composer's core. The `Model only` rows are data that nothing draws
yet. Most of the panels area is not there. The first visual comparisons
are the feed's looks and the workspace frame.

## The adoption gate

The old viewer and its eight crates stay until all of this holds:

1. Every row is done, or the owner has recorded a decision on it in
   Notes. Full agreed parity is feature and visual parity.
2. The refinement pass is done: the differences that the captures found
   are fixed or accepted, one by one.
3. A matched real-window workload runs on a lower-end M-series MacBook:
   the same transcript and the same features in both viewers, the same
   window size and display settings. ev-desk holds 60 FPS for the whole
   run with no dropped frame. The perf cases in
   [the architecture](README.md#measuring-ev-gauge) say what each case
   measures; this gate is the end-to-end check on real hardware.
4. The old viewer is kept until adoption, and these are verified:
   - Rollback: the old viewer starts and works after the new one ran.
     The records already carry a test for this
     (`ev-desk/src/record/compat.rs`), but not for a whole session of
     use.
   - Persisted state: the records the old viewer wrote load in the new
     one and the reverse, with no loss (layout, seen, workbench,
     placement, shortcuts, drafts, fork intents).
   - Packaging: the app bundle, its launcher, the signing identity (so
     that Accessibility and Microphone grants survive) and the minimum
     macOS version (14 for ev-desk, 13.0 for the old bundle) are decided.

## Area pages

- [Feed](parity-feed.md): turns, messages, tool calls, shell output,
  activity groups, approvals, reading position, search, copy, comments.
- [Composer](parity-composer.md): sending, control, modes, attachments,
  mentions, the answer form, the draft editor, voice.
- [Workspace](parity-workspace.md): sidebar, projects, machines, new
  sessions, tabs, columns, what persists.
- [Commands](parity-commands.md): shortcuts, editing keys, the palette,
  slash commands.
- [Documents](parity-documents.md): Markdown, diagrams, links, the file
  preview, image sources, the file editor.
- [Panels](parity-panels.md), [terminal](parity-terminal.md),
  [planning and forks](parity-planning.md) and
  [canvas and dictation](parity-canvas.md).
- [Launch](parity-launch.md): command line, instance, records, panic
  log, packaging, environment variables, the showcase, developer tools.

## Related

- [ev-desk architecture](README.md): the design the rows are measured
  against.
- [Viewer overview](../ev-view/README.md): the old viewer's pages.
