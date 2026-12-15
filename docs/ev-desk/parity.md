# ev-desk parity matrix

ev-desk replaced the desktop viewer `ev-view`. This matrix tracks the
remaining feature and visual differences after the old viewer was removed.
It lists behaviors the old viewer's docs define, and says for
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
| `In progress` | Partly built; the row's Notes identify the remaining behavior. |
| `Implemented` | In the tree, including a difference from the old viewer that the owner decided (say so in Notes). For a row of a service (a record, the command line, the shortcuts file) the behavior exists. For a row of a screen it means the screen exists. |

A Test cell starts with the kind of test:

| Prefix | Meaning |
| --- | --- |
| `data:` | A test of the data plane (`ev-live` rows, directory, requests, source). It proves what the model produces, not what a person sees. |
| `toolkit:` | A test of a mechanism in `ev-ui` (surface, fold, anchor, text field). It proves the mechanism, not the feature that will use it. |
| `unit:` | A test of a service in `ev-desk` (records, shortcuts, instance, log, paths). |
| `interaction:` | A test that drives the real feature with pointer or keys. |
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
result): its interaction test and matched old-viewer capture meet all three
conditions. Other Capture cells include appearance checks and synthetic
new-viewer poses. They count as captured, but do not prove done without a
matched old-viewer comparison.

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
| [Feed](parity-feed.md) | 118 | 100 | 0 | 3 | 15 | 103 | 28 | 53 | 1 |
| [Composer](parity-composer.md) | 72 | 48 | 2 | 8 | 14 | 54 | 48 | 21 | 0 |
| [Workspace](parity-workspace.md) | 88 | 43 | 7 | 21 | 17 | 61 | 20 | 13 | 0 |
| [Commands](parity-commands.md) | 79 | 63 | 0 | 4 | 12 | 67 | 48 | 25 | 0 |
| [Documents](parity-documents.md) | 70 | 49 | 1 | 6 | 14 | 56 | 24 | 8 | 0 |
| Panels (four pages, below) | 261 | 91 | 7 | 47 | 116 | 112 | 94 | 45 | 0 |
| [Launch](parity-launch.md) | 63 | 46 | 2 | 3 | 12 | 49 | 4 | 0 | 0 |
| Total | 751 | 440 | 19 | 92 | 200 | 502 | 266 | 165 | 1 |

The panels area is split over four pages because one page would pass the
line limit:

| Page | Rows | Implemented | Model only | In progress | Missing | Tested |
| --- | --- | --- | --- | --- | --- | --- |
| [Panels](parity-panels.md): machine, projects, memory, Settings, notifications, archives, Changes, inspector, timeline | 100 | 51 | 0 | 17 | 32 | 64 |
| [Terminal](parity-terminal.md) | 42 | 19 | 0 | 6 | 17 | 22 |
| [Planning and forks](parity-planning.md): Plan mode, goals, separators, forks | 66 | 18 | 7 | 2 | 39 | 22 |
| [Canvas and dictation](parity-canvas.md) | 53 | 3 | 0 | 22 | 28 | 4 |

Read the counts as follows. The `Implemented` rows are services without
a window (records, the shortcuts catalog, the command line, the instance,
the panic log, the text field, and the file editor's buffer, keys and
save rules in `ev-edit`) and the
screens that exist: the window frame, the sidebar, the feed's cards and
the composer's core. The `Model only` rows are data that nothing draws
yet. Most of the panels area is not there. The first visual comparisons
are the feed's looks and the workspace frame.

## What the matrix is for now

The old viewer was deleted before the matrix was complete: its owner
chose one codebase over keeping two until full parity. The matrix did
not gate that deletion and does not gate anything. It stays as the
record of what the product does at the [reference](reference) commit
and of what the new viewer does today, row by row.

Connection recovery has socket-to-window checks for cursor resume,
refused-cursor replay, typed-event decode continuation, and interrupted
closed replay. Missing grace still needs its transport-to-window proof;
malformed JSON framing is outside the typed-event proof. Chrome loss labels
were checked for nonempty glyph ink, not decoded glyph strings.

Three checks from the earlier plan are still wanted and not done:

1. A refinement pass over the differences the captures found, one by
   one.
2. A matched real-window workload on a lower-end M-series MacBook: the
   same transcript and features in both viewers, the same window size
   and display settings. The perf cases in
   [the architecture](README.md#measuring-ev-gauge) say what each case
   measures; this is the end-to-end check on real hardware.
3. Persisted state over a whole session of use. The [restart smoke test](smoke.md#state-round-trip-scriptsdesk-state-roundtripsh)
   checks tabs and drafts across two launches of the current viewer.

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
