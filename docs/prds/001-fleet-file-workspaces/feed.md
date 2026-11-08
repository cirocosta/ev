# Fleet file workspaces: feed visual-system contract

This contract defines proposed, unshipped feed visual-system work for
[Fleet file workspaces](../001-fleet-file-workspaces.md), the parent product
requirements document (PRD). The feed shows one session, a unit of agent
work, in the macOS viewer. These requirements make activity ownership,
formatted model reasoning, and status cues readable across nested and narrow
views. Read [Feed](../../ev-view/feed.md) and
[Activity groups](../../ev-view/activity-groups.md) first for current behavior.
[Feed tasks](feed-tasks.md) defines T-109 to T-111, the work that meets this
contract.

## Terms

| Term | Meaning |
| --- | --- |
| Tool call | One use of a capability offered to the model. |
| Thinking | The model's captured reasoning text. |
| Activity group | A run of tool calls and thinking under one header row. |
| Member | An item expanded beneath an activity group. |
| Child session | Delegated agent work whose prose and activity can appear within its parent's feed. |
| Disclosure control | A control that expands or collapses content; header rows use a chevron. |
| Plan row | A row that shows the goal and steps from a session's `plan` tool call. |
| Ownership step | The fixed indent that shows which group or call a row belongs to. |
| Slot | A fixed-width column reserved in a header row, such as the space for the disclosure chevron or status icon. |
| Mark | The icon or status indicator beside a row's title, in its own fixed-width slot. |
| Evidence | The output a tool call returns, such as file text, shell output, or a program's value. |
| Evidence surface | The visual frame around evidence, such as a filled box or a thin line along its left edge. |
| Structured facts | Compact summaries of named values, such as machine details, shown separately from raw output. |
| **Raw output** | A disclosure beneath structured facts that expands the raw output without hiding the facts. |
| Code mode | Lets the model call several tools from one bounded program; see [Session tools](../../tools.md#code-mode). |
| Program controls | **Source** and **Value** switches on a code-mode program row, which shows the program's source and value. |
| Composer | The viewer's message input. |
| Question | A prompt the session puts to you. You answer it in the composer's answer mode, with the question context above the answer field. |
| Workbench | The viewer's columns and tabs. A split divides the window into panes, so the session's question and feed share the window with another pane. |

## Open visual requirements

Each requirement ID starts with a letter for its area.

| Prefix | Area | Section |
| --- | --- | --- |
| H | Hierarchy and alignment | [Coordinate contract](#coordinate-contract) |
| C | Color | [Typography, color, and spacing](#typography-color-and-spacing) |
| T | Typography (T3: thinking) | [Typography, color, and spacing](#typography-color-and-spacing), [Thinking Markdown](#thinking-markdown) |
| B | Evidence surfaces | [Evidence surfaces](#evidence-surfaces) |
| G | Split-pane question gap | [Sidebar and split-question requirements](#sidebar-and-split-question-requirements) |

Typography IDs differ from the T-1xx task IDs. The requirements table lists
open requirements that have IDs, so the numbering has gaps.

| ID | Issue or reference | Required outcome |
| --- | --- | --- |
| H1 | Member indentation reuses the mark-column width | Give the existing 20 px ownership step its own named constant (N in the [Coordinate contract](#coordinate-contract)) |
| H4 | Child prose and tool calls accumulate different offsets | Separate narrative ownership from child activity header slots |
| H5 | Plan steps provide an alignment reference | Preserve the marker-to-title relationship while normalizing surrounding rows |
| C3 | Local raw and expand controls use link blue inconsistently | Use neutral local disclosures; reserve blue for navigation and explicit attention cues |
| T1 | Nested test-case text appears larger without a distinct role | Apply explicit activity, detail, and narrative roles |
| T2 | Child prose shrinks or fades while fixed Markdown headings stay large | Express depth through structure, not repeated shrinking or fading |
| T3 | Thinking displays raw Markdown syntax as plain text | Render safe Markdown with a source-aware derived cache |
| B1 | Raw read output has a fill while shell and program evidence do not | Compare consistent filled and unfilled treatments, then apply one policy |
| B2 | Structured facts and raw output lack a shared surface policy | Choose treatment by content role, not tool name |
| G1 | Extra space is reported after editing a question in a split pane | Reproduce real cached layout and scheduling transitions before choosing a fix |

## Coordinate contract

Use logical pixels (`px`) for these layout dimensions. A guide is the
vertical line down the left of an activity group that marks which rows
belong to it. A rail is the thin vertical line at the left of an evidence
block. An edge is the horizontal position where a row's title or text
starts.

Let O be the left-hand origin of a group header inside its outer activity
guide. Reserve D = 14 px for disclosure and M = 20 px for the mark. These
values exist as `DISCLOSURE_WIDTH` and `MARK_WIDTH` in
[cards.rs](../../../crates/ev-view/src/cards.rs).

N = 20 px is the ownership step that `nest` in
[drawing.rs](../../../crates/ev-view/src/session/drawing.rs) applies through
`MARK_WIDTH`. Give that step its own named constant without changing its
width. Introduce P = 12 px as a shared evidence-interior slot with its own
constant. Count the 1 px border inside P. Use named constants for the slots
rather than per-call offsets.

This illustrative schematic shows the columns, not their pixel scale. The
evidence rail starts under the member title, with text inset by P. The
table gives the required offsets.

```text
O |D |M   |Group header title
O |N   |D |M   |Member call title
                | P |Evidence text
```

The second schematic starts at the parent call's title edge, E. The child
activity guide runs down the child narrative edge.

```text
E |N   |Child narrative
        |N   |D |M   |Child group title
        |N   |N   |D |M   |Child member title
```

| Role | Origin or alignment |
| --- | --- |
| Group header title | O + D + M |
| Member call header origin | O + N |
| Member call title | O + N + D + M |
| Call evidence rail | Member call title |
| Call evidence text | Rail + P |
| Child-session narrative | Parent's child-session call title + N |
| Child activity guide | Child narrative edge |
| Child activity header origin | Child narrative edge + N |
| Child group title | Child narrative edge + N + D + M |
| Child member title | Child narrative edge + 2N + D + M |
| Plan step marker | Plan title edge |
| Plan step text | Marker + M |

`activity_group` in
[activity.rs](../../../crates/ev-view/src/session/rows/activity.rs) groups a
run when at least two eligible items are visible: non-blank thinking
segments and tool calls, excluding `session_send`, plan calls, and calls
shown as questions.

- Do not add D + M twice by wrapping an already-aligned body.
- Key parent and child row identity, disclosure state, and caches by actual
  item ownership.
- Keep one ownership step for every grouped member, independent of group
  size.
- Align diff and test continuations to the owning call's title edge, the
  same edge as the call evidence rail.

At narrow widths, keep disclosure, marks, and critical failure state visible.
Truncate path and task summaries with an ellipsis before they overlap
metadata. If the minimum readable header cannot fit, use a title-aligned
continuation row instead of smaller text or overflow. Activity call headers
have a fixed 24 px height in `call_line` in
[cards.rs](../../../crates/ev-view/src/cards.rs). Make 24 px a minimum rather
than a cap, so wrapped content can grow the row. Measure the local pane,
not the window.

The row composition and nesting paths to update are in
[drawing.rs](../../../crates/ev-view/src/session/drawing.rs). Preserve the
shared header slots in `thinking` in
[cards.rs](../../../crates/ev-view/src/cards.rs) and the completed-edit
`header` in [change.rs](../../../crates/ev-view/src/cards/change.rs).

## Typography, color, and spacing

Apply the existing type scale by role: activity labels, metadata, and code
use 12 px; details use 13 px; narrative uses 13.5 px. The values are
`ACTIVITY_TEXT`, `SMALL`, and `TEXT` in
[theme.rs](../../../crates/ev-view-ui/src/theme.rs). Assign each row one role
and compare the result in the real macOS viewer.

Native inspection means looking at the real macOS viewer on screen.
Headless geometry tests run the UI without an operating-system window or
graphics processing unit (GPU) rendering. They do not establish fonts,
painted ellipsis, or contrast; see [Testing][tests].

[tests]: ../../ev-gui/testing.md#what-headless-tests-prove-and-what-they-do-not

- Express ownership through depth, rails, and insets, not progressively faint
  child content.
- Review Markdown heading sizes in detail bodies. Inherited text size does
  not normalize fixed headings.
- Give meaningful small metadata a readable muted color rather than a
  decorative faint color. Check small text in the amber `theme::accent()`
  color against the feed background in both themes; token contrast alone
  does not establish screen readability.
- Use danger colors for failures, semantic added and removed colors for
  changes, and established mode accents for modes.
- Reserve blue for navigation and explicit attention cues. Keep **View more**,
  **Raw output**, and the program **Source** and **Value** switches neutral.
- Preserve the explicit **Question** and mode cues; do not treat them as
  accidental link styling.
- Preserve distinct spacing for activity joins, returns to prose, and
  streaming blocks. Do not flatten all spacing.
- Preserve default folding and the one-shot behavior of the down-chevron
  button (tooltip **Jump to latest**).

## Evidence surfaces

Compare the same raw read output, code-mode program source and value, and
shell output using two candidates: a consistent low-contrast fill and a
consistent unfilled rail.
Shell output is the feed's display of a process's output, not the separate
terminal tab.

Use identical fixtures, disclosure states, scroll anchors, themes,
dimensions, and focus for both candidates at wide and narrow sizes. Select
one shared raw-evidence treatment after native inspection. Report the chosen
treatment and the reason for rejecting the alternative before broad surface
changes.

Keep authored Markdown fences, user message bubbles, actionable approval
and question surfaces, structured fact groups, and semantic diff fills
distinct by role. A mismatch between existing fills does not establish that
every fill must disappear.

## Thinking Markdown

The `thinking` function in
[cards.rs](../../../crates/ev-view/src/cards.rs) renders thinking as
selectable plain text. The proposal replaces that body with formatted
Markdown while preserving the source and its capture and lifecycle cues.

Support headings, paragraphs, emphasis, strong emphasis, inline code, lists,
nested lists, block quotes, fenced code, tables, and links. Preserve capture
limit, interruption, duration, and completion cues. Make the captured source
recoverable exactly, including syntax hidden by formatting.

Key the derived cache by the full parent or child item identity and a source
content revision. Refresh formatted content on each append, including growth
while collapsed. Refresh presentation when thinking ends, is interrupted,
or is truncated. A completion flag alone must not trigger another parse of
unchanged source.

The proposed cache separates content changes from presentation changes:

```mermaid
flowchart TD
    Update["Thinking item update"] --> Revision{"Source revision changed?"}
    Revision -->|Yes| Parse["Parse source for this item"]
    Revision -->|No| Reuse["Reuse cached formatted content"]
    Parse --> Present["Refresh lifecycle cues and disclosure"]
    Reuse --> Present
    Present --> View["Render without granting automatic scrolling"]
```

Do not reuse the message cache as it is. `SessionView::blocks` in
[drawing.rs](../../../crates/ev-view/src/session/drawing.rs) keys parsed
Markdown by item key alone and parses once per cached entry. Growing
thinking would keep showing its first parse. Do not reparse unchanged,
completed thinking during unrelated session updates. Bound cache lifetime
and large-trace work to the retained feed state.

Reuse shared Markdown parsing, inline formatting, and selection primitives
without inheriting automatic resource behavior. Keep images, Scalable Vector
Graphics (SVG), and Mermaid as selectable source or explicit opt-in content.
Opening thinking must not implicitly fetch remote resources or start
expensive rich rendering. Preserve safe link navigation.

Cover growth while open and collapsed, finalization, interruption,
truncation, independent parent and child selection, exact source copy,
disclosure persistence, and a stable view through reflow for a paused
reader. A paused reader has scrolled up, so the feed no longer follows new
output. One use of **Jump to latest** must not authorize future forced
scrolling.

## Sidebar and split-question requirements

The sidebar, described in [Workspace](../../ev-view/workspace.md), lists
sessions with a status label. **New result** marks a session whose latest
result this viewer has not shown you yet.

Change **New result** to `theme::attention()` blue. The `session_status`
function in [rows.rs](../../../crates/ev-view/src/root/rows.rs) uses the amber
`theme::accent()` for `Mark::Unread`. This color change has no separate
requirement ID; [Feed tasks](feed-tasks.md) tracks it as T-111. Keep the
change limited to that color. Preserve status priority: a row with folded
child sessions shows the most urgent status among itself and its hidden
descendants. Preserve **Offline** as the overriding label when the viewer
considers its machine offline.

G1 remains unresolved until a failing reproduction establishes the gap.
The `split_question_footer_tracks_surface_after_wrapping` test in
[pane.rs](../../../crates/ev-view/src/session/pane.rs) characterizes widths
of 500 px, 700 px, and 500 px at a height of 700 px. It uses explicit redraws,
so it does not establish natural two-pane scheduling behavior.

Extend coverage to actual two-pane cached question state, natural frame
scheduling, focus shifts, next-question changes, and removal of the
composer's voice bar, which displays voice-session status
(see [Composer](../../ev-view/composer.md)).
Include native checks with long and short answers. Do not use forced
refreshes to manufacture a pass. Accept a causal fix only after a failing
reproduction; otherwise report the gap as unresolved.

## Native inventory and acceptance

Native inspection, with screenshots of the real macOS viewer, must cover
these feed states: mixed thinking, tool calls, and plans; dense and sparse
groups; pending and completed edits; semantic diffs; live and ended shell
output; failed tests and test cases; program source and value; structured
and raw result toggles; child prose and tool calls; approvals; questions;
streams paused by the reader; nested disclosure; and composer modes and
attachments.

Capture screenshots of primary scenes at wide widths in the light theme.
Capture critical hierarchy, thinking, child-session, question, and diff
states at narrow widths and in the dark theme. Include transitions across
the two-item grouping threshold: one versus two visible eligible items.
Include item lifecycle transitions, not only static successful cases. Check
native fonts and painted ellipsis; headless geometry does not prove them.

Use [Verification](verification.md) for the V-FEED, V-THINKING, and V-NATIVE
cases and the limits of each kind of verification, including headless tests
and native inspection. Run `make view-test` for the viewer gate; native
inspection remains a separate requirement.
