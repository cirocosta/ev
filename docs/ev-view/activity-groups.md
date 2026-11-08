# Activity groups and thinking

An activity group collects a run of tool calls and thinking under one header
row in the feed. The feed shows a session's events in the viewer, ev's macOS
desktop app. A session is one unit of agent work. Collapse a group to hide
its details while its header continues to show progress and failures. Read
[Viewer overview](README.md) and [Feed](feed.md) first.

## When a run becomes a group

A tool call is one use of a capability offered to the model. A thinking
segment is a captured stretch of readable reasoning text from the model
provider. A turn runs from the input the model receives to its final reply.
Within a turn, the viewer groups consecutive tool calls and non-blank
thinking segments when at least two are visible.

In this illustrative turn, an approval splits the calls, so only the first
run gets a group header (shown expanded; `v` stands for the open chevron):

```text
Turn items                          Feed rows
assistant message                   assistant message
thinking, shell call, shell call    v 2 commands  1 thought
                                        Thought for 2s
                                        shell call
                                        shell call
approval                            approval
shell call                          shell call (no group header)
assistant message                   assistant message
```

Other session items end a run:

- An assistant message, or a user message delivered during the turn.
- A question the model asks you with the `ask` tool. The question row and its
  `ask` call both end the run.
- An approval, which asks a person to allow or deny one pending tool call.
- A memory recall, which shows facts supplied to the model from memory.
- An informational note from ev, such as a notification from another session.
- A `session_send` call, which sends a message to another session.
- The turn's first plan row, the progress checklist the `plan` tool records.
  Later plan updates change that row in place and do not split the run.
- Whitespace-only thinking, which itself does not appear.

These boundaries come from `activity_ranges` in
[activity.rs](../../crates/ev-view/src/session/rows/activity.rs).

The two-item threshold counts each visible tool call and thinking segment
once. Shell output, file diffs, test details, and attached child sessions do
not count. Child sessions are delegated units of work; read
[Subagents](../subagents.md) for how delegation works. The grouping threshold
is `activity_group` in
[activity.rs](../../crates/ev-view/src/session/rows/activity.rs).

A shell poll is a call that checks on a process an earlier `shell` call
started. The feed normally merges polls into that first call's
[shell output](feed.md#shell-output), so merged polls add no rows and do not
count. A poll stays a visible row, and counts, when it failed, was
interrupted or skipped, or carries test details or attachments. Click
**Original observations** on the shell output to show every original call
as its own row; those rows then count too. Feed search always matches the
original calls. `consumed` in
[terminal.rs](../../crates/ev-view/src/session/terminal.rs) decides which
polls stay visible.

## The group header

This illustrative expanded header shows the parts in screen order.
`v` stands for the open chevron, and `[status]` stands for the status icon:

```text
v [status] 4 tool calls  1 thought  4 edits  2 calls failed  +12 -3  4.2s
```

The header starts with a chevron for opening or closing the group, then a
status icon. Even when collapsed, the icon indicates running work while any
call or thinking segment is live. When nothing is running, it indicates
failure if a call failed.

The label describes the group's contents. Illustrative labels for runs of
tool calls include **3 commands** when every call is `shell` or `experiment`
(a tool that runs a command to test a hypothesis), **2 memory actions**
when every call is `memory`, and **4 tool calls** for any other run, mixed
or not. Read [Session tools](../tools.md) for the tools' purposes. A
thinking-only group reads, for example, **2 thoughts**. A group containing
both calls and thinking adds the thought count beside the call count.
`group_label` in
[group_summary.rs](../../crates/ev-view/src/cards/group_summary.rs) chooses
these labels.

When its last call is still awaiting a result, the header shows a preview
of that call; otherwise, it shows a short tally where applicable, such as
**4 edits** for four calls to `edit_file` or `write_file`, or **2 added** for
completed memory additions, and any test results.

After the preview or tally, the header counts failures, such as
**2 calls failed**. File changes add line totals such as **+12** for lines
added and **-3** for lines removed. When every call has a completed result
with usable execution timing, the header shows the span from the earliest
call start to the latest call end, such as **4.2s**. This span is not the
sum of the call durations. `group` in
[timing.rs](../../crates/ev-view/src/tools/timing.rs) computes it, and
`activity` in [cards.rs](../../crates/ev-view/src/cards.rs) renders the
header.

## Folding

Groups start expanded. Click a header to collapse or expand its group.
Expanded groups keep their rows in chronological order. Collapsing a group
hides its contents without changing which individual call outputs you have
opened. A disclosure is the chevron control that opens or closes a row's
contents. The viewer saves explicit group collapses in `Folds.activities`,
separate from individual disclosures in `Folds.calls`; see
[folds.rs](../../crates/ev-view/src/session/rows/folds.rs). A saved collapse
applies only while the run has at least two visible items. New events do not
undo your collapse or scroll to newly hidden activity.

To change several groups at once, click the fold icon (tooltip
**Transcript folding**) in the session bar, the strip of controls along the
top of the feed. Its group actions collapse or expand groups in the visible
turn or in all turns. The visible turn is the one containing the top row of
the feed, not necessarily the latest turn. For example, the menu can show
**Collapse groups in Turn 2** or **Expand groups in all turns**. A turn
disclosure is the chevron that folds a whole turn to its one-line header.
Group actions leave turn disclosures and individual call outputs unchanged.
The separate **Collapse all turns** or **Expand all turns** action changes
turn disclosures instead.

The menu lives in [bar.rs](../../crates/ev-view/src/session/bar.rs), and
`fold_groups` in
[folding.rs](../../crates/ev-view/src/session/folding.rs) applies its group
choices.

While feed search is open, collapsed groups show their rows without changing
your saved collapses. Those collapses apply again when search closes.
Jumping to an item, for example from the
[timeline](feed.md#timeline) panel that `/timeline` opens over the feed,
expands its containing group. `reveal` in
[listing.rs](../../crates/ev-view/src/session/listing.rs) handles item jumps.
Read [Feed](feed.md) for search and scrolling behavior.

## Thinking rows

A thinking row has its own disclosure, closed by default and independent of
its group's disclosure. Open the row to read the captured text. The labels
reflect the segment's state:

| State | Label |
| --- | --- |
| Still receiving text | **Thinking...** |
| Complete with a duration | **Thought for 3s**, for example |
| Complete without a duration | **Thought** |
| Interrupted | **Thought (interrupted)** |

Completed durations under 1 s show exact milliseconds, such as **35ms** in
**Thought for 35ms**. Longer durations show whole seconds rounded down:
1999 ms appears as **Thought for 1s**. A segment cut by a
[capture limit](#capture-limits) adds **(capture limit reached)** to its
label.

`thinking` and `thinking_duration` in
[cards.rs](../../crates/ev-view/src/cards.rs) define these labels and render
the text. [drawing.rs](../../crates/ev-view/src/session/drawing.rs) uses
`Folds.calls` for each thinking row's open state.

## Capture limits

The viewer shows only readable reasoning text that a provider streams. A
provider that reports thinking without readable text produces no thinking
row. The ev server, the process `ev serve` runs, owns sessions and records
that text as `thinking` events in the journal, its append-only, durable
record of a session. Read
[Getting started](../getting-started.md#the-ev-server) for the server's role.
Each `thinking` event is either a delta, which carries the next piece of a
segment's text, or an end marker.
The server splits each incoming text chunk into delta events of at most
4 KiB without splitting a Unicode character. Each delta event counts toward
these fixed ceilings:

| Scope | Text bytes | Delta events | Segments |
| --- | --- | --- | --- |
| Per thinking segment | 1 MiB | 4096 | Not applicable |
| Per turn | 4 MiB | 16384 | 1024 |

The per-event size limit causes splitting, not text loss by itself. A
segment stops capturing text when it reaches its own byte or event budget,
or when the turn's byte or event budget runs out. That segment shows
**(capture limit reached)**. Once the turn's byte, event, or segment budget
is exhausted, the server records no further segments for that turn. Later
segments have no row or marker, so the visible thinking is not necessarily a
complete account of the provider's reasoning. The viewer cannot recover
text that the journal omits.

`capture_thinking` and `finish_thinking_locked` in
[runtime.rs](../../crates/ev-session/src/runtime.rs) implement capture and
completion. The ceilings are constants in
[thinking.rs](../../crates/ev-protocol/src/thinking.rs), and `Transcript` in
[transcript.rs](../../crates/ev-protocol/src/transcript.rs) builds the thinking
segments that the viewer displays.
