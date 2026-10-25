# Continuous terminal replay

This demo exercises the **native desktop viewer**, not the interactive CLI.
For the compact CLI transcript, ANSI/control-character behavior, and detailed
text inspection, see [Read the terminal transcript](sessions.md#read-the-terminal-transcript).

![Production session view with synthetic shell observations](images/ev-view-continuous-terminal.png)

Replay synthetic shell events through the production native session view:

```sh
EV_STATE="$(mktemp -d /tmp/ev-terminal-study.XXXXXX)" cargo run -p ev-view -- terminal-demo
```

Choose **Replay**. Nothing displayed is executed, and no server is started.
The fixture client points below `/dev/null`, so service/composer requests cannot
reach the user's configured server. Closing the window or replaying cancels the
previous producer. `terminal-demo --feed` is an alias.

The recorded fixture exercises empty polls, partial lines, cross-turn updates,
independent processes, structured test failures, and an unknown-process error.
All content is synthetic. It uses the real transcript fold, feed application,
row cache, terminal surface, search, and original-observation controls—not a
second simulated conversation renderer.

## Timeline replay

Run the same disconnected production view with a timed fixture:

```sh
EV_STATE="$(mktemp -d /tmp/ev-timeline-study.XXXXXX)" cargo run -p ev-view -- timeline-demo
```

Choose **Replay**. This opens the timeline and delivers synthetic measured model
calls, nested code-mode reads/shell/edits, overlapping tools, a folded gap between
turns, and a background process observed again in a later turn. Nothing shown is
executed. The last process remains **running when last observed**; the viewer
makes no live process queries.

Drag directly across the chart to select a slice, switch to **Graph**, and drag
the bottom divider to reveal its nested frames. Select the failed process observation to
inspect its recorded test totals, or select an edit for its path and change counts.
[The timeline guide](timeline.md) describes the controls
and timing qualifications.

![Native aggregate graph for a synthetic selected range](images/ev-view-timeline-graph.png)

## Design and review

Each process owns one inline, selectable transcript on a transparent background
with a thin left rule and a compact command/status header. Actions sit behind a
menu. The original command appears once; later observations append there, even
in a later turn, instead of adding poll cards. Prose keeps its place in the feed;
independent processes never mix output. Adjacent-command multi-process grouping
from the initial design study is deferred until that path is proven.

The output preview is bounded to 12 lines and 1,600 UTF-8 bytes. **Show more**
expands inline to the retained 16 KiB tail; **Show less** restores the preview.
Neither state has nested vertical scrolling. There is no **Latest** control or
terminal-specific follow behavior: reading uses the conversation's scrolling.
The surface remains idle without timers or animation after replay.

Use the menu's **Original observations** to inspect individual calls or copy an
exact recorded result. Structured tests, attachments, and errors remain ordinary
activity rows. Search exposes the original calls and restores the terminal
presentation on exit. **Copy transcript**, also in the menu, resolves all
available durable output on demand, not just the preview or retained tail.
Truncation and missing output remain explicit gaps, not recovered JSON fragments.

See [the viewer guide](viewer.md#shell-output) for normal session behavior.
