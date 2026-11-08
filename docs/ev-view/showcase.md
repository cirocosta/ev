# Feed showcase

The feed showcase is an offline macOS window for comparing feed styling
without the ev server (the process `ev serve` runs). The feed is the
surface of the viewer (ev's macOS app) that shows one session, a unit of
agent work that the server owns, as rows and cards. Each showcase scenario
is a fixed, hard-coded list of session events. The showcase renders it with
the same row and card components as the real feed, not mock components.
Read [Feed](feed.md) first to understand the surface you are styling.

## Open it

Follow the build prerequisites in [Development](development.md), then run
this command from the repository root on macOS:

```sh
cargo run -p ev-view -- showcase
```

If you installed the `ev` command and the viewer from this checkout
([Build and install](../../README.md#build-and-install)), run
`ev view showcase` instead. That command does not start a server or reuse
the normal viewer window. Running `cargo run` does not update the installed
app.

The launch paths are in [main.rs](../../crates/ev-view/src/main.rs) and
`needs_server` in [view.rs](../../crates/ev-cli/src/view.rs).

## Coverage and limits

Choose a scenario for the content or state you need to inspect. Code mode
lets the model compose tools in a single program
([Session tools](../tools.md#code-mode)). A goal is the audited execution
of an accepted plan ([Plan mode](planning.md)).

| Scenario | Coverage |
| --- | --- |
| **Files & search** | File reads, long paths, search results, file creation, and diffs |
| **Lifecycle** | Successful, failed, interrupted, skipped, and running tool calls; shell output and a failed `experiment` tool call |
| **Structured tools** | Code-mode programs, browser snapshots, Model Context Protocol (MCP) results, `computer` tool calls, and `session_read` and `memory` calls |
| **Conversation & plan** | Markdown, thinking, a plan card, and a long assistant reply |
| **Approvals** | Approved, denied, and pending tool calls, plus a question summary |
| **Coordination** | Delegated work, session messages, and a loaded skill |
| **Tests & compaction** | Passing, failing, and skipped test results, plus a context-compaction note (the row recording that earlier context was summarized to save tokens) |
| **Large goal** | A long accepted plan and its running goal header |
| **Paused goal** | A paused goal with long verification reasons |

The catalog is a curated visual reference, not every protocol event or every
combination of states. Images, inline child-session events, live text
streaming, the question-answer composer, and timed playback are not
included. Tool calls shown as running stay that way, because nothing in
the showcase progresses. No fixture calls a tool or a model.

## Compare treatments

Select a scenario in the left column, then use the controls above the feed.
The showcase starts with current colors, the window's light or dark
appearance, a 780 px feed, and tool calls collapsed, including diffs and
failing test results. The initial appearance ignores `EV_VIEW_THEME`, the
environment variable that forces the viewer's light or dark theme
([Development](development.md)).

- **Colors: Current** switches to **Colors: Semantic experiment** and back.
  [Color hypothesis](#color-hypothesis) lists what the experiment changes.
- **Appearance: Light** and **Appearance: Dark** switch the showcase between
  the viewer's light and dark palettes. The title bar and the system
  appearance stay as they are.
- **Feed: 780 px** switches to **Feed: 360 px** and back. The normal feed
  inset stays inside that surface. A narrower window shrinks it to fit.
- **Expand tools** opens every tool call and thinking block, including shell
  output, and the button then reads **Collapse tools**. Individual
  disclosures remain available for output, raw results, plans, and
  code-mode program source.

Selecting a scenario recreates its view, so individual disclosures and
scroll position reset. The color, appearance, width, and expansion settings
stay as selected. The controls and selection behavior live in
[showcase.rs](../../crates/ev-view/src/showcase.rs).

File links, approval decisions, and fork actions ([Forks](forks.md)) are
inert, and session links do not navigate. Copy controls write the synthetic
text to the clipboard. The showcase loads no saved layouts or draft review
comments and discovers no live sessions. It saves no layout of the
workbench, the viewer's columns and tabs ([Workspace](workspace.md)).

## Inspect goal scenarios

Read [Plan mode](planning.md) for goal behavior outside the showcase. The
**Large goal** and **Paused goal** scenarios render a full session surface:
the goal header (the compact bar above the feed that shows the goal; see
[Plan mode](planning.md#read-the-goal-while-it-runs)) and the composer
(the viewer's message input). In the header, **View accepted plan** opens
a read-only reader for the accepted plan.

Use these scenarios to check **View accepted plan**,
**Back to conversation** and Escape, scrolling, narrow widths, and long
verification reasons. The reader controls are in
[goal_details.rs](../../crates/ev-view/src/session/goal_details.rs).

## Color hypothesis

In a compact tool-call row, the action phrase describes the operation, and
the target is the file path, command, query, or program result shown beside
it. The semantic experiment recolors those parts and leaves the global
palette alone:

| Part | Experimental treatment |
| --- | --- |
| Action phrase | Secondary neutral text |
| File path | Primary text color for the whole path, directory and filename alike |
| Command, query, program result | Primary text rather than low-contrast metadata |
| Outcome | Existing icon and status colors, with explicit wording |
| Links | Existing link color |
| Diff additions and removals | Existing green and red |

Long paths still shorten the directory first so the file name stays
visible, whatever color the path uses. Use the **Lifecycle** and
**Tests & compaction** scenarios to check that targets stay readable while
icons and status text identify failure. The experiment applies only to the
showcase; specialized structured summaries and expanded bodies retain their
existing colors. The scoped color overrides are in
[colors.rs](../../crates/ev-view/src/cards/colors.rs).

## Extend it

Register a scenario in
[scenarios.rs](../../crates/ev-view/src/showcase/scenarios.rs):

1. Add its label to `NAMES` and a matching arm to `events`.
2. Keep times and IDs fixed, use fictional paths, and omit external
   Markdown links and remote media.
3. Check positional assumptions before inserting or appending an entry.
   The `Showcase` view in
   [showcase.rs](../../crates/ev-view/src/showcase.rs) uses `index >= 7` for
   the full session surface, including the goal header and composer. A
   feed-only scenario appended after **Paused goal** therefore gets that
   surface too. If you insert it before **Large goal**, update both of its
   checks (`select` and `render`) and the literal indexes in `events`: the
   `7 | 8` arm, `index == 8` pause condition, and
   `finish` check using `1 | 4 | 7`. Adjust any other shifted arms and tests.
4. Add a renderer-specific assertion when the scenario needs one, as
   `structured_scenario_uses_the_browser_snapshot_renderer` does.

The offline mode, `Mode::Showcase`, its `offline` check, and its tests are
in [session/showcase.rs](../../crates/ev-view/src/session/showcase.rs).
Server-facing actions return early when `self.showcase.offline()` is true,
for example `decide` in
[steering.rs](../../crates/ev-view/src/session/steering.rs) and `fork_from`
in [forking.rs](../../crates/ev-view/src/session/forking.rs). Give any new
server action the same check.

The existing `catalog_folds_without_rejected_events` test automatically
checks every entry in `NAMES`. It folds events (applies them to build state),
rejects any scenario that produces `Note::Error`, and requires at least one
turn with four or more items. A turn is one model turn, from its input to
its final reply. You do not need a separate fold assertion for each entry.

Keep session and card policy in `ev-view`. The shared `ev-view-ui` crate
([Components](components.md)) must not depend on the showcase. Run the
focused checks from the repository root:

```sh
cargo test -p ev-view showcase -- --nocapture
cargo test -p ev-cli view::tests -- --nocapture
```

Headless tests check how scenario events become feed rows, local
interactions, and geometry. Inspect the native window to judge actual
fonts, contrast, hover states, and truncation. Use both forms of
verification when changing feed styling.
