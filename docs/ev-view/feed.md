# Session feed

The feed is the scrolling transcript of a session tab. This page explains
what you see and how it is built from the event log: events become a
`Transcript`, that becomes list rows with shapes, tool calls are grouped and
cached, and shell output, subagents, the timeline, search, comments, and
attention dots fit around it. Read it before changing a card or grouping rule.

Related: [architecture.md](architecture.md) (the pipeline),
[documents.md](documents.md) (Markdown and diagrams in answers), and
[composer.md](composer.md) (the message box).

## Mental model

The feed is a projection of an append-only log. The server streams events;
`ev_protocol::Transcript` folds them one at a time into entries (setup, turns,
notes) and items (user and assistant messages, tool calls with results,
approvals, questions, memory recalls). The view never edits the transcript.
What the reader opened or folded lives beside it in `Folds`, and the visible
rows are recomputed from both.
```mermaid
flowchart LR
    S["ev server"] -->|"follow stream"| F["feed::follow_folding thread"]
    F -->|"folds first replay: ReplayFolder"| P["FoldedReplay"]
    F -->|"async_channel"| T["SessionView::follow_folded task"]
    P --> T
    T -->|"first replay"| AR["apply_replay"]
    T -->|"later batches"| A["apply / apply_with"]
    A --> X["Transcript::fold_owned"]
    AR --> R["relayout_from"]
    A --> R
    R --> W["rows_with_originals + shape"]
    W -->|"splice changed range"| L["gpui ListState"]
    L -->|"render_row(ix)"| C["cards::*"]
```

Despite its name, [feed.rs](../../crates/ev-view/src/feed.rs) holds the
blocking network threads that talk to ev servers (listings, health, session
follows, notifications, voice, memory). Each stops when the window drops its
receiver; `feed::deliver` hands messages to a view through `cx.spawn`.

## From events to a transcript

`SessionView::new` in [session.rs](../../crates/ev-view/src/session.rs) calls
`follow_session`, which starts `feed::follow_folding`. That thread reads the
session from sequence zero and wraps everything up to the first `live` frame
(the event that marks the end of stored history) in one `Followed::Replay`,
so history arrives in one piece rather than as thousands of small batches. A
session the server does not know yet (HTTP 404, common for a subagent whose
call appears before its child exists) is asked for again on the
`NOT_FOUND_WAITS` schedule, about 20 seconds in all.

In [session/following.rs](../../crates/ev-view/src/session/following.rs),
`follow_folded` drains whatever is queued into one batch per wakeup, then:

- `follow_session` passes a `ReplayFolder`, so the follow thread folds every
  replayed event as it reads it, whatever the replay's size. `follow_folded`
  hands that fold to `apply_replay`; the drawing thread only swaps it in.
- `apply` is the fallback when no fold exists (`with_feed`, or a view with
  content): a first replay of `PREFOLD_FROM` (512) messages or more folds on
  the background executor (`prefold`), later batches waiting in `prefolding`;
  shorter ones fold in place, cheaper than a hand-off.
- `apply_with` makes one pass over the batch and notes what kinds of change
  occurred, to pick a cheap path: only `text` frames redraw just the streaming
  rows; only `meta` events redraw the bar and inspector (`redraw_chrome`) and
  leave rows alone. Ordinary `status` activity still relays out rows but
  skips the transcript repaint, redrawing only the chrome.
- When a batch leaves more than `SPENT_IN_PLACE` (256) spent events, all of
  them are freed on another thread, as is a dropped view's transcript.

At the first `live` frame the view sets `replayed`, opens every turn once,
and expands the latest answer; afterwards only new turns open. Streaming
text lives apart in `ev_protocol::Streamed` (`live` starts it, `text` extends
it, the answer or turn end clears it), parsed incrementally by
`markdown::Growing`.

## From a transcript to rows

[session/rows.rs](../../crates/ev-view/src/session/rows.rs) defines `Row`, one
per list item:

| Row | What it draws |
| --- | --- |
| `Setup`, `SetupDetails` | Managed workspace provisioning |
| `Turn`, `TurnEnd` | A turn header (one line when folded) and footer |
| `Item` | A message, tool call, approval, question, recall, or note |
| `Note` | A transcript note entry, such as a diagram repair or voice line |
| `Activity` | Outer thinking/tool section, with independent reader fold |
| `Run`, `Nested` | A group of calls as one line, and its calls once open |
| `Plan` | The turn's plan, at its first `plan` call |
| `Child` | A step of a subagent's child session, under its call |
| `Test`, `Diff` | A test file or case, or a diff line, under its call |
| `Stream` | Blocks of the answer being streamed |
| `Compacting`, `Voice` | Live compaction progress, lines being spoken |

`rows_with_originals` walks entries from a given index and emits rows
according to `Folds`. With `originals` set it also emits the shell
observations that normally merge into their origin call (see Shell output).
`Folds` records opened turns, runs, calls, full text,
plans, test files, raw output, [activity groups](activity-groups.md), and more. `Folds` is saved
with the reading position in `LocalState`
([session/local.rs](../../crates/ev-view/src/session/local.rs)), so a restored
tab comes back as you left it.

### Shapes and splicing

Each row is stored as `(Row, u64)`. The `u64` is a shape: a cheap hash of
everything that can change the row's height once shown, such as a turn
ending, a run growing, a result arriving, or a fold flipping
(`shape_with_originals`). Comments, verdicts, voice, search hits, and terminal
state XOR in their own parts.

`relayout_from` in
[session/listing.rs](../../crates/ev-view/src/session/listing.rs) rebuilds rows
only from the first entry that could have changed, for an ordinary event the
last one. It compares old and new rows, finds the common prefix and suffix,
and calls `ListState::splice` on the range between. The gpui list keeps the
heights of untouched rows, so an event remeasures only what changed. A shape
must cover every input that changes height: a missing one leaves a stale
height, an extra one costs a remeasure. `splice` also keeps a reader whose top
row changed in place.

### Virtualized drawing

`transcript_list` in
[session/drawing.rs](../../crates/ev-view/src/session/drawing.rs) creates a
`gpui::list` over the `ListState` (built with `ListAlignment::Top` and 400 px
of overdraw). The list asks `render_row(ix)` only for rows near the viewport;
`render_row` matches the `Row` and calls into
[cards.rs](../../crates/ev-view/src/cards.rs); each row sets its own text style
because the list lays rows out apart from the tree. See
[lists-and-animation.md](../ev-gui/lists-and-animation.md) for the element.

The bar, transcript, and inspector are separate views (`pane::Panes` in
[session/pane.rs](../../crates/ev-view/src/session/pane.rs)), so a keystroke
or a sidebar dot frame reuses the drawn transcript.

A conversation opens once on its last user message after replay, even if a
turn is still running. A saved position, active search, or intervening reader
input takes precedence (`open_transcript`). Passive later updates preserve the
reading position. "Jump to latest" (click, Enter, or Space) reveals the end
once, without enabling ongoing following. `at_tail` tracks the latest-position
hint; new transcript content, wheel input, or a reading click invalidates it.

## Cards

[cards.rs](../../crates/ev-view/src/cards.rs) and
[cards/](../../crates/ev-view/src/cards) hold stateless drawing functions
(`turn_header`, `user`, `assistant`, `tool`, `run`, `plan`, `approval`,
`note`, `recalled`, `setup`, ...). Most take data plus an
`Entity<SessionView>` for click handlers such as `toggle_run`, `toggle_turn`,
or `toggle_full`; `note` takes data only. What you see:

- A prompt over nine lines shows six (`PROMPT_LINES`) and "Show more (N lines)".
- The latest answer is always open, also while it streams. Older answers are
  clipped to `cards::disclosure::CAP` (240 px) with "View more" and "View
  less", except those that streamed while you watched: `auto_full` keeps them
  open for the visit. Explicit choices survive live updates.
- A tool call is one line: an icon (`tool_icon`), a verb (`tools::call_verb`:
  "Ran", "Read", "Edited", "Delegated", ...), and an argument hint. The icon
  becomes a spinner while running and turns red on failure. An expanded
  result lays out at most `EXPANDED_CHARS` (20,000) characters.
- Approvals read "Waiting for approval" with "Approve" and "Deny".
- File changes get a compact header and `Diff` rows
  ([cards/change.rs](../../crates/ev-view/src/cards/change.rs)); a long diff
  ends in "Show N more lines" ([diff.rs](../../crates/ev-view/src/diff.rs)).

For speed, [cards/layer.rs](../../crates/ev-view/src/cards/layer.rs) paints
content in one scene layer so its quads skip gpui's bounds tree, which
otherwise degrades into a chain as rows paint top to bottom. Answer refs,
the claims the server linked to the shell runs behind them, are resolved in
[refs.rs](../../crates/ev-view/src/refs.rs).

## Tool presentation and grouping

[tools.rs](../../crates/ev-view/src/tools.rs) reads each call into display data
and never changes the original:

- `status` gives `Running`, `Done`, `Background(id)`, `Skipped`, or
  `Failed(reason)`, using shell facts (exit code, background) when present.
- `body` picks a `Body`: `Command`, `Diff`, `Program`, `Mcp`, `Question`, or
  `Text`.
- `timing::group` ([tools/timing.rs](../../crates/ev-view/src/tools/timing.rs))
  shows a group's wall-clock span, not the sum of parallel calls; group lines
  tally nouns such as "commands" and "files read" (`activity_tally` in
  [tools/activity_view.rs](../../crates/ev-view/src/tools/activity_view.rs)).

`tool_view_with` caches each `ToolView` as an `Rc` in `ToolCache`, keyed by
`(Key, has_result, details)`, so frames never parse a result again. A `Key`
names an item by entry, item, and the subagent call whose child holds it. MCP
calls build only their status until you inspect them.

`each_run_with` in `rows.rs` finds runs. Four or more consecutive calls that
`joins_runs` accepts fold into one line; a shorter stretch still groups two or
more completed foreground commands. A call stays on its own line when it is a
subagent with a child, an `ask`, a code-mode program, an MCP call, interrupted,
failed (unless skipped), carries images, or reports failed tests. A shell or
experiment call joins only with structured success: exit code 0, foreground,
never observed running. The first `plan` call stands apart; later ones update
it in place. `protect_regrouping` keeps a new run from swallowing a call you
were inspecting.

## Shell output

Each shell process gets one surface, `crate::terminal::Terminal`
([terminal.rs](../../crates/ev-view/src/terminal.rs)), an entity cached per
`Key` in `Surfaces`
([session/terminal.rs](../../crates/ev-view/src/session/terminal.rs)). The
transcript's `shells` index maps later `poll` and `stop` observations to their
origin call; `consumed` hides those calls and their output joins the origin's
surface. Errors, test results, and attachments keep their own rows.

The surface keeps a 16 KiB tail (`TAIL_BYTES`) and previews 12 lines or 1,600
bytes, whichever is shorter. "Show more", with the hidden byte count, expands
inline; there is no nested scrolling. Its status reads "Completed", "Failed"
with the exit code, "Running when last observed", "Status not reported", or
"Awaiting observation". The menu has "Copy transcript" (the command and all
recorded output) and "Original observations", which shows the underlying calls
with "Copy original result". The viewer never polls a process; output arrives
only with recorded observations.

## Subagent cards

A `subagent` call with a child session opens in place.
[subagent.rs](../../crates/ev-view/src/subagent.rs) defines `Child`, which
follows the child with its own `feed::follow` and `Transcript`.
`wanted_children` in `rows.rs` picks which to follow: those you opened, those
still running once the stream is live, all while Changes is open, and up to
`TIMELINE_CHILDREN` (32) more for the timeline. A child unknown to its server
is followed again after `RETRY_AFTER` (5 s). Its steps render as `Row::Child`
under the call.

## Timeline

`/timeline` toggles a panel over the transcript.
[flame.rs](../../crates/ev-view/src/flame.rs) builds a `Model`: a flame chart in
time and a flame graph that sums time by what ran, without drawing anything.
[timeline.rs](../../crates/ev-view/src/timeline.rs) paints it with `canvas` and
handles input; per-view state is `timeline::Panel`.

- "Chart" and "Graph" switch modes. Drag across the chart to preview a slice;
  release to focus it. "Back" and "Reset" walk the zoom stack
  ([timeline/navigation.rs](../../crates/ev-view/src/timeline/navigation.rs)).
- A selected span offers "Zoom" and "Show in transcript" ("Show parent call"
  for child activity). "Subagent details: on/off" nests followed children.
- Idle gaps over `IDLE_MS` (60 s) fold into narrow breaks; a "Processes"
  section shares the axis.

[session/strip.rs](../../crates/ev-view/src/session/strip.rs) caches the model;
each batch recycles it into `flame::Memo`, so finished turns are laid out once.
A build out of time leaves the rest in `Model::pending` for the next frame.

## Search

Cmd-F (`FindFeed`) or `/` with the transcript focused opens "Search this
chat"; once committed, `n` and Shift-N step through hits and Escape leaves
([session/search_ui.rs](../../crates/ev-view/src/session/search_ui.rs)). A
dedicated thread scans with one active and one pending request
([session/search.rs](../../crates/ev-view/src/session/search.rs)). While search
is open, rows include originals, so consumed shell observations are findable.

## Comments

A hovered anchor shows a comment button. An anchor is a `review::Spot`: an
item plus a `Part` (whole item, diff line, answer block, test file or case,
plan step) in [review.rs](../../crates/ev-view/src/review.rs). Cards are drawn
by [comments.rs](../../crates/ev-view/src/comments.rs) and
[session/anchoring.rs](../../crates/ev-view/src/session/anchoring.rs); state is
in [session/reviewing.rs](../../crates/ev-view/src/session/reviewing.rs). Drafts
persist per session under `view-reviews/` beside the local server's socket and
go out as a review with your next message, the box text as its summary. See
[panels.md](panels.md) for the review and diff surfaces.

## Summary and attention

[summary.rs](../../crates/ev-view/src/summary.rs) computes the inspector's
facts (model versus tool time, tools, files, children); `summary::Memo` keeps
finished turns, so an event costs only the running turn.

[attention.rs](../../crates/ev-view/src/attention.rs) drives the sidebar dots.
`attention::mark` ranks a session `Approval`, `Question`, `Unread`, `Failed`,
`Running`, or `Quiet`; the first three "need you" and show blue, and the first
two breathe. `Halos` redraws only the dots, on a 50 ms frame interval, and an
idle window draws nothing. Unread state is the `Seen` record, `view-seen.json`
beside the local server's socket, so it survives a restart; sessions not seen
for 60 days drop out. Cmd-J ("Next Session Needing You") cycles through them
with `attention::next`, most pressing first.

## Pitfalls and invariants

- Never mutate the transcript for display. Keep presentation state in `Folds`
  or a cache keyed by `Key`, and invalidate it through relayout.
- When a row's height starts to depend on new state, add it to the shape.
- Pass the smallest correct `from` to `relayout_from`; changes that reach
  earlier rows (delegation, workspace setup, replay end) pass 0.
- `Key` (entry, item, optional subagent call) is stable: the log only appends.

`ev-view activity-demo`, `terminal-demo`, `timeline-demo`, and `program-demo`
replay synthetic events through the real renderers and run no commands
([development.md](development.md)).
