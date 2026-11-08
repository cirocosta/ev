# Session feed

In the viewer, ev's macOS app, the feed shows one session's messages and
activity. It lets you inspect tool results, follow child sessions, and find
or comment on output. Read [Viewer overview](README.md) and
[Architecture](architecture.md) first, before changing a card or grouping rule.

## Mental model

A session is one unit of agent work, owned by the ev server. Its journal
is the durable, append-only record. To **follow** is to stream its events.
The stream starts with **replay**, the events so far, before live updates.
To **fold** events is to apply them in order to build state.

`Transcript` in [transcript.rs](../../crates/ev-protocol/src/transcript.rs)
folds events into entries: setup, turns, and notes. A turn runs from model
input to final reply and holds items: user and assistant messages, thinking,
tool calls with results, approvals, questions, memory recalls, and notes.
A tool call is one use of a capability offered to the model.

The viewer derives rows from `Transcript` without changing it for display.
Disclosures are controls that expand or collapse turns, groups, or items.
Despite its name, `Folds` has nothing to do with folding events: it records
which disclosures are open. Overlays are per-row annotations outside the
transcript: review comments, [Jev verdicts](panels.md#jev-verdicts) from ev's
judge, spoken lines, search hits, and shell output state.
The diagram traces the path from server events to drawn rows:

```mermaid
flowchart LR
    S["ev server"] -->|"event stream"| F["feed::follow_folding thread"]
    F -->|"ReplayFolder folds first replay"| P["FoldedReplay"]
    F -->|"queued batches"| V["SessionView::follow_folded"]
    P -->|"apply_replay"| V
    V -->|"install replay or fold later events"| T["Transcript"]
    T -->|"shaped_rows"| R["Rows and shapes"]
    D["Folds and overlays"] -->|"display choices and annotations"| R
    R -->|"splice_rows"| L["ev-gui ListState"]
    L -->|"rows near the viewport"| C["render_row and cards"]
```

## From events to a transcript

`SessionView::new` in [session.rs](../../crates/ev-view/src/session.rs)
calls `follow_session`, which starts `feed::follow_folding` in
[feed.rs](../../crates/ev-view/src/feed.rs). The thread reads from sequence
number 0. Each stream message is a frame, and the thread holds the first
replay until `live` marks its end. The `live` frame is never journaled and
carries the status, the client in control, and any answer text streamed so
far (`Live` in [event.rs](../../crates/ev-protocol/src/event.rs)).
The thread releases a partial replay if the stream ends or is lost.

A session the server does not know yet returns 404 `not_found`. The follow
then retries up to 10 times, with waits that grow from 250 ms to 4 s,
19.75 s in all (`NOT_FOUND_WAITS`). This handles a child session whose tool
call appears before the child exists.

`follow_folded` batches queued messages per wakeup, routing folded first
replays to `apply_replay` and others to `apply`. Where the first replay
folds depends on how the view was built
([following.rs](../../crates/ev-view/src/session/following.rs)):

- `follow_session` uses `ReplayFolder` on the follow thread for any size;
  `apply_replay` installs the state on the window's user-interface thread.
- `SessionView::with_feed` builds a view from a supplied event receiver,
  without a `ReplayFolder`. While the view is empty, `apply` folds a first
  replay of at least 512 messages (`PREFOLD_FROM`) on ev-gui's background
  executor, a thread pool ([Async](../ev-gui/async.md)). Later batches wait
  in `prefolding`; shorter replays fold in place.

`apply_with` updates only the affected views. Text-only frames update
streaming rows. Metadata-only events redraw the session bar (the strip of
controls above the feed) and the inspector (the side panel of session
facts) without rebuilding rows. Ordinary status activity also updates these
views, rebuilding rows only if a goal's completion verdict (see
[Plan mode](planning.md)) or a followed child changes. Mixed batches take
the general update path.

At the first `live` frame, the view sets `replayed`, opens every turn once,
and expands the latest answer. Later turn starts open only the new turn.
Streaming text lives separately in `ev_protocol::Streamed`: `live` starts
it, `text` extends it, and an answer or turn end clears it. The viewer parses
it incrementally with `markdown::Growing`; [Documents](documents.md)
explains how answers render Markdown and diagrams.

## From a transcript to rows

[rows.rs](../../crates/ev-view/src/session/rows.rs) defines `Row`, one per
list item:

| Row | What it draws |
| --- | --- |
| `Setup`, `SetupDetails` | Managed workspace provisioning: the Git checkout ev prepares for a session |
| `Turn`, `TurnEnd` | A turn header, one line when collapsed, and footer |
| `Item` | A message, thinking segment, tool call, approval, question, recall, or note |
| `Note` | A note between turns, such as a diagram repair or voice line |
| `Activity` | A group of thinking and tool calls with its own disclosure |
| `Nested` | An item inside an open activity group |
| `Plan` | The turn's plan, at its first `plan` call |
| `Child` | A child session's step under its `subagent` call |
| `Test`, `Diff` | A test file or case, or a diff line, under its call |
| `Stream` | Blocks of the answer being streamed |
| `Compacting`, `Voice` | Progress of a running compaction, which shrinks earlier session context to fit the model, and lines being spoken aloud |

`shaped_rows` emits rows according to `Folds`. During search, the `originals`
flag exposes shell-result rows normally merged into the command's starting
call, so search can reach them; see [Shell output](#shell-output).

The viewer saves presentation choices and reading position in `LocalState`
([local.rs](../../crates/ev-view/src/session/local.rs)); `Folds` lives in
[folds.rs](../../crates/ev-view/src/session/rows/folds.rs).

### Shapes, splicing, and scroll position

The view keeps each row as `(Row, u64)`: the row and a shape hash of every
height-changing input. Matching shapes let relayout keep measured heights.
`row_shape` covers results and disclosures; `overlay_shape` adds overlays.

`layout_from` in [listing.rs](../../crates/ev-view/src/session/listing.rs)
rebuilds rows from the first entry that can have changed, usually the last
entry. Event batches use `relayout_after_events` for passive relayout
(caused by events, not by you); reader actions use `relayout_from`. Only the
range between the common prefix and suffix goes to `SessionView::splice_rows`.

For passive updates while you read away from the end,
`splice_rows` uses `ListState::splice_preserving_item_top` to anchor a stable
visible row when possible. Active search and a pending jump bypass that path.
Otherwise it calls `ListState::splice` and restores the offset when the row
you were reading survives or streaming text grows. [Lists and
animation](../ev-gui/lists-and-animation.md) explains the ev-gui list API.

After replay, the feed scrolls once to the last user message, even while a
turn runs. A saved position, an active search, or your own scrolling or
clicking takes precedence. Passive updates afterward keep your reading
position. The down-arrow control, tooltip **Jump to latest**, scrolls to
the end once on click, Enter, or Space. It does not keep following new
content. New content, wheel input, or a reading click clears `at_tail`, the
view's hint that it sits at the end.

### Virtualized drawing

The view creates `ListState` with top alignment and 400 px of overdraw,
extra height above and below the visible area prepared for scrolling
([session.rs](../../crates/ev-view/src/session.rs)). `transcript_list` in
[drawing.rs](../../crates/ev-view/src/session/drawing.rs) requests cards only
for rows near the viewport ([cards.rs](../../crates/ev-view/src/cards.rs)).

The session bar, feed, and inspector are separate views that redraw only
when notified ([pane.rs](../../crates/ev-view/src/session/pane.rs)). Typing in
the composer (message input) does not redraw the feed ([Composer](composer.md)).

## Cards

[cards.rs](../../crates/ev-view/src/cards.rs) draws messages and activity:

- A prompt longer than 9 lines previews 6 (`PROMPT_LINES`). **Show more**
  includes the hidden line count; **Show less** collapses it again.
- The latest answer stays open, including while it streams. Older answers
  default to a 240 px preview (`cards::disclosure::CAP`) with **View more**
  and **View less**. Answers that stream while you watch remain open for the
  visit through `auto_full`; explicit choices survive live updates.
- A tool call's compact row has an icon, an action label, and an argument
  hint. `tools::call_verb` supplies labels such as **Ran**, **Read**,
  **Edited**, and **Scheduled agent**. Running calls show a spinner;
  failures use red. Expanded plain text is capped at 20,000 bytes
  (`EXPANDED_CHARS`), cut at a character boundary, with an appended count of
  remaining characters.
- A waiting approval shows **Requested approval**, the tool, its effect, and
  **Approve** and **Deny**. A decided approval shows **Approved**, **Denied**,
  or a capitalized reason, then the tool label, a dot, and the first effect
  line. `...` indicates more effect lines.
- File changes use a compact header and `Diff` rows in
  [change.rs](../../crates/ev-view/src/cards/change.rs). A long diff ends in
  **Show N more lines**, where N is the hidden line count, in
  [diff.rs](../../crates/ev-view/src/diff.rs).

## Tool presentation and grouping

`status` and `body` in [tools.rs](../../crates/ev-view/src/tools.rs) derive
display data from calls and results, using shell exit codes when present.

[timing.rs](../../crates/ev-view/src/tools/timing.rs) shows an activity
group's wall-clock span of completed executions, not the sum of parallel
calls. Headers also tally commands and files read.
[Activity groups](activity-groups.md) explains grouping.

`ToolCache` reuses parsed results across relayouts. `Key` in
[session.rs](../../crates/ev-view/src/session.rs) locates any viewer item by
entry and item index, plus a subagent call for child items. Implementation:
[cache.rs](../../crates/ev-view/src/session/rows/cache.rs).

## Shell output

A shell process is a command run through the `shell` tool. It can outlive
the call; later `shell` calls with `action` `poll` or `stop` report on it.
An observation is a recorded result reporting on that process.

Each process gets one output surface in
[terminal.rs](../../crates/ev-view/src/terminal.rs). Cached per `Key` in
[session/terminal.rs](../../crates/ev-view/src/session/terminal.rs), it merges
later observations into the starting call using `Transcript::shells`.
Errors, test results, and attachments keep separate rows.

The surface retains at most 16 KiB (`TAIL_BYTES`) and previews at most
12 lines or 1,600 bytes, whichever is shorter. **Show more**, with the
hidden byte count, expands the retained tail inline without nested
scrolling. Status text reports **Completed**, **Failed** with the exit code,
**Running when last observed**, **Status not reported**, or
**Awaiting observation**. Successful completion with timing can omit status.

The action row has **Copy transcript**, which copies the command and all
recorded output, and **Original observations**, which reveals the underlying
calls with **Copy original result**. The viewer never polls a process:
output arrives only through recorded observations. The interactive shell
in a separate tab is [Terminal](terminal.md), not this feed surface.

## Subagent cards

The `subagent` tool delegates work to child sessions. `Child` in
[subagent.rs](../../crates/ev-view/src/subagent.rs) follows a child with
its own `feed::follow` and `Transcript`. Expand the call to read its steps,
rendered as `Row::Child` under the call.

`wanted_children` in [rows.rs](../../crates/ev-view/src/session/rows.rs) and
`sync_children` in [following.rs](../../crates/ev-view/src/session/following.rs)
choose which children to follow:

- Children whose calls you opened, or that are running after replay.
- Every child while the **Changes** pane is open to show recorded edits
  ([Changes and diffs](panels.md#changes-and-diffs)).
- Up to 32 more with the [Timeline](#timeline) open (`TIMELINE_CHILDREN`).
- With both closed, the viewer caps the first bullet's selection: it skips
  children shown in their own panes and follows at most the first 4, in
  transcript order, as previews.

After the follow exhausts its 404 `not_found` retries, a missing child
waits 5 s (`RETRY_AFTER`) before another follow.

## Timeline

`/timeline` or the session bar's **Timeline** toggles a panel showing where
the session's time went; [Timeline](panels.md#timeline) explains its contents.
[flame.rs](../../crates/ev-view/src/flame.rs) builds the chart and graph data;
[timeline.rs](../../crates/ev-view/src/timeline.rs) handles drawing and input.

- **Chart** and **Graph** switch modes. Drag across the chart to preview a
  slice and release to focus it. **Back** and **Reset** navigate zoom.
- A selected span offers **Zoom** and, when it has a feed target,
  **Show in transcript** or **Show parent call** for child activity.
  **Subagent details: on** and **Subagent details: off** toggle nested
  followed children.
- Gaps between turns longer than 60 s (`IDLE_MS`) collapse into narrow breaks.

## Search

Cmd-F, or Slash with feed focus, opens **Search this chat**. Enter commits.
N and Shift-N navigate hits; Escape exits or cancels a committed query edit.
Interaction: [search_ui.rs](../../crates/ev-view/src/session/search_ui.rs).
[search.rs](../../crates/ev-view/src/session/search.rs) keeps one active scan
and one replaceable pending request. Merged observations stay searchable.

## Comments

Comments annotate specific output and send notes to the agent as a review
with your next message, using the [Composer](composer.md) text as its summary.
Hover a comment anchor to reveal its comment button. An anchor is a
`review::Spot` (an item and a `Part`) in
[review.rs](../../crates/ev-view/src/review.rs). Parts identify a whole item,
a diff line, an answer block, a test file or case, or a plan step. Drafts
persist per machine and session in `$EV_STATE/view-reviews/`; `$EV_STATE`
is ev's state directory. State handling:
[reviewing.rs](../../crates/ev-view/src/session/reviewing.rs).
[Review comments](panels.md#review-comments) covers review and diff surfaces.

## Summary and attention

[summary.rs](../../crates/ev-view/src/summary.rs) summarizes model wait time,
tool execution time, tools used, files touched, and children for the inspector.

[attention.rs](../../crates/ev-view/src/attention.rs) ranks sessions as
`Approval`, `Question`, `Unread`, `Failed`, `Running`, or `Quiet`. The first
three need your attention. Sidebar rows show status as text. Session tabs
show it as a dot (`attention::dot`): blue for the first three, red for
`Failed`, muted for `Running`, and none for `Quiet`. The viewer saves unread
state in `$EV_STATE/view-seen.json`; records not seen for 60 days drop out.
Cmd-J (**Next Session Needing You**) cycles through
sessions needing attention, most pressing first.

## Pitfalls and invariants

- Keep presentation choices in `Folds` or a cache keyed by `Key`, not in the
  transcript. Invalidate derived rows when those choices change.
- Include every height-changing input in a row's shape. Missing inputs
  leave stale heights; extra inputs trigger unnecessary measurement.
- Pass the smallest correct entry index to `relayout_from` or
  `relayout_after_events`. Changes that reach earlier rows, such as
  delegation, setup, or replay end, pass 0.
- Treat `Key` as stable within a transcript. A replay from the start must
  invalidate caches derived from the replaced transcript.
