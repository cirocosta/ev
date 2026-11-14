# Feed showcase

The feed showcase is a macOS window that draws the viewer's feed from
fixed, synthetic events. The feed is the part of the viewer (`ev-view`,
ev's desktop app) that shows one session as rows and cards: messages,
tool calls, approvals, plans. The showcase needs no ev server, runs no
tool, and calls no model.

Use it when you change feed rows, cards, or colors and want to compare
states, widths, and light and dark appearance side by side. It draws with
the production `SessionView` and card code, not with mock components, so
what you see is what a real session with those events would show.

```sh
cargo run -p ev-view -- showcase
```

Run it from the repository root on macOS. [Developing the
viewer](development.md) covers the build prerequisites.

## How it works

`showcase` is a command of the `ev-view` binary
([main.rs](../../crates/ev-view/src/main.rs)). It starts its own
application and window, titled "EV feed showcase - synthetic data". It
does not join or replace a running viewer, and it does not load the saved
window layout.

Each scenario is a hard-coded list of session events
([scenarios.rs](../../crates/ev-view/src/showcase/scenarios.rs)). When you
select one, the showcase folds its events into a `Transcript` with the
same fold a live session uses, and hands it to a `SessionView` created in
showcase mode
([session/showcase.rs](../../crates/ev-view/src/session/showcase.rs)).
That mode gives the view a client that points at no server, skips the
saved review drafts, and turns every path that would reach a server into
a no-op:

- sending input, stopping a turn, and answering an approval
- forking, and opening a review comment
- opening a file link or the session journal
- following the child session of a subagent call
- fetching image thumbnails and previews

Disclosures and copy work as in a real session, because they need only
the transcript. Nothing progresses: a tool call shown as
running stays running.

If you installed ev from this checkout, `ev view showcase` opens the
installed viewer's showcase without starting a server. It runs the
installed binary, not your working tree, so use `cargo run` while you
edit.

## Controls

The left column lists the scenarios. Three buttons above the feed change
how the selected scenario draws. Each button's label shows the current
value.

| Button | Values | Starts at |
| --- | --- | --- |
| **Appearance** | **Light**, **Dark** | The window's appearance |
| **Feed** | **780 px**, **360 px** | 780 px |
| **Expand tools** / **Collapse tools** | Collapsed, expanded | Collapsed |

**Appearance** switches the palette inside the window only. The starting
value comes from the system appearance; the `EV_VIEW_THEME` variable that
forces a palette in the normal viewer does not apply here.

**Feed** sets the width of the feed surface. A window narrower than the
chosen width shrinks the feed to fit.

**Expand tools** opens every tool call and thinking block, including
shell output. **Collapse tools** closes them all, including diffs and
failing test results that a real session opens by default. The row at the
top of the view stays in place across the switch. You can still open or
close any single row by clicking it.

Feed rows paint neutral verbs in muted ink and their targets in faint
ink in both appearances, the tones of an activity group's title and
breakdown. A path target is faint as a whole, directory included.
Chrome uses faint ink; failures, links and diffs retain their outcome
colors. A failed row keeps its target faint.

Selecting a scenario builds a new view, so the scroll position and any
rows you opened by hand reset. The three button settings carry over.
Cmd-Q, or **Feed showcase > Quit showcase**, closes the window.

## Scenarios

| Scenario | Events it holds |
| --- | --- |
| **Files & search** | File reads with a short and a very long path, `grep_files`, `glob_files`, an edit and a new file with diffs |
| **Lifecycle** | Tool calls that succeeded, failed, were interrupted, were skipped, and are still running; six `shell` runs (exit 0, exit 1, background, a multiline script, a heredoc, and a long environment prefix); a failed `experiment`; failed/skipped questions; running thinking |
| **Structured tools** | Successful, failed and running code-mode programs; a browser snapshot; two `computer` calls; successful/failed Jira lookups and a generic result from Model Context Protocol (MCP) tools; `session_read`; `memory` |
| **Conversation & plan** | Markdown with a list, code block, and table; completed, interrupted and truncated thinking; a `plan` call; a long assistant reply |
| **Approvals** | Approved, denied, and pending approvals; a pending question |
| **Coordination** | A `subagent` task with a session link; successful, failed, group and rejected `session_send` calls; a loaded skill; waiting/delivered peer notes |
| **Tests & compaction** | Failed and successful `cargo test` runs/files, with passing, failing, and skipped cases; a compaction note; a turn that `/compact` started, and one that failed |
| **Large goal** | A long accepted plan running as a goal |
| **Paused goal** | The same goal after four audits, paused with long reasons |
| **Mode transitions** | Plan mode turned on, a plan accepted as a goal, and that goal paused, resumed, and verified, with the separator each draws |

The turn stays open in **Lifecycle**, **Structured tools**, **Approvals**, and **Large goal**;
the others end their turn.

The three goal scenarios draw the whole session view, including the
inspector's Goal section and the composer. At the compact width the
inspector stays visible beside the conversation. The other scenarios draw
only the transcript pane.

The catalog is a curated reference, not every event type or combination.
It has no images, no inline child-session replay, no live text streaming,
and no question-answer composer.

## Add a scenario

All edits are in
[scenarios.rs](../../crates/ev-view/src/showcase/scenarios.rs) unless
noted.

1. Add the name to `NAMES`. Its position is the scenario's index.
2. Add a match arm for that index in `events`. `History::new` has already
   recorded the session, the start of one turn, and a user message. Build
   the rest with its helpers:

   | Helper | Appends |
   | --- | --- |
   | `h.say(text)` | An assistant message |
   | `h.call(name, args, result)` | A tool call and, when `result` is `Some`, its tool message. Pass `None` for a call that is still running |
   | `h.push(json)` | Any event as raw JSON, for approvals, questions, thinking, compaction, goals |

   For diffs, shell runs, and test results, copy the `facts` object of
   an existing scenario: those cards are built from `facts`, as in a real
   session.
3. If the turn should still be running, add the index to the `matches!`
   in the last line of `events`. Otherwise `finish` appends the turn's
   end.
4. Run the showcase and check both palettes, both widths, and the
   expanded state.

`finish` numbers the events and deserializes each one into the protocol's
`Event` type. A value that does not match the wire shape panics with
"valid showcase event" when the scenario is selected.

Scenario indexes are used as numbers in a few places, so check them when
you add or reorder:

- [showcase.rs](../../crates/ev-view/src/showcase.rs) treats every index
  of 7 or more as a goal scenario and draws the whole session view. A new
  non-goal scenario appended after **Mode transitions** gets that treatment
  too. Insert it before index 7 and renumber, or change the two `>= 7`
  checks.
- The `7 | 8` arm and the `matches!(index, 1 | 2 | 4 | 7)` in `events`.
- The tests in `showcase.rs` and `scenarios.rs` that select scenarios 1,
  2, and 6 by number.

The tests then cover the new scenario without further edits:

- `catalog_folds_without_rejected_events` folds every scenario and fails
  if the fold refused an event or if no turn has at least four items.
- `controls_reuse_the_production_feed_in_both_appearances` draws every
  scenario across both appearances, both widths, and both tool disclosure
  states (80 combinations), and requires an activity row title in view.

```sh
cargo test -p ev-view showcase
```

To make a new card state inert in the showcase, guard the code that would
reach the server with `self.showcase.offline()`, as `decide` does in
[steering.rs](../../crates/ev-view/src/session/steering.rs). The test
`showcase_blocks_transport_and_persistence_but_keeps_disclosures` shows
how to assert that nothing connected.

## Related

- [Feed](feed.md): the rows and cards the showcase draws.
- [Viewer architecture](architecture.md): the `Transcript` fold and rows.
- [Contributing](../../CONTRIBUTING.md): when to use the showcase
  alongside headless tests.
