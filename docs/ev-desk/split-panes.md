# Split panes

Design for restoring side-by-side panes. Implementation is in progress.

The old viewer's [columns](../ev-view/workspace.md#columns) are the behavior
reference. The new implementation keeps the current viewer's resource owners,
retained surfaces and shared worker pool. It does not copy the old UI stack.

## Behavior

Each pane has a tab strip, one selected tab and a preferred width. One pane owns
keyboard focus. A session, file, terminal or secondary view occupies one pane at
a time. Opening an existing resource focuses its pane; moving it preserves its
draft, editor, selection, scroll, undo and live requests.

- Open Beside on a sidebar session opens or moves it beside the focused pane.
  Move Tab Beside moves the focused tab to the next pane, creating one if needed.
  Empty source panes disappear; the final pane remains as the empty-window state.
- Existing pane shortcut IDs regain their actions: next/previous focus, move to
  next/previous column, widen/narrow by 40 points, swap and merge keeping tabs.
  Numbered tab shortcuts address the focused pane; next/previous tab traverses
  the arrangement. Existing custom shortcut bindings keep working.
- Merge and swap change placement only. They do not close an editor, stop a
  terminal, release a follow or clear an unsent answer. Actual tab close keeps
  the current dirty-editor and live-terminal guards.
- A pointer press selects its pane before the clicked control handles input.
  Wheel input follows the pointer and preserves keyboard focus. Background
  questions, replay completions and catalog refreshes do not take focus.
- Dividers resize adjacent panes from their rendered widths in the first input
  frame. Other panes keep their widths. Cancel, focus loss and modal takeover
  clear capture. Widths use the old 400..1600-point limits and 560-point default.
  Narrow windows scroll the workbench horizontally and reveal keyboard targets.
- Tab dragging supports append into another strip or the middle of a pane,
  and a new pane on the left/right edges of its body. A strip is always an
  append target. Cues and release use clipped current bounds; canceled or stale
  drags cannot move another resource. A lone tab cannot split beside itself.

Vertical/nested layouts and duplicate readers of one resource are outside this
restoration. The old viewer used flat horizontal columns. Its one-tab Move
Beside also removed the empty source, leaving one pane; Open Beside on another
session is the useful way to start a split from that state.

## Ownership and identity

`Desk` keeps one `Tabs<FeedTab>` and one `Views` registry. A small arrangement
owns stable pane IDs, ordered stable resource IDs, each selection, preferred
width and focused pane. Membership uses session-tab serials and view serials,
never vector positions. Session ownership remains separate from placement.

Keep one composer/follow per session, one editor per file and one grid per
terminal. A shared slot's watch is a boolean, so duplicating resource owners
would let one reader disable another's wakes and would conflict on draft storage.

Pass the rendered pane/resource explicitly into declaration, painting and
returned actions. Rendering a neighboring pane must not temporarily change the
focused tab. Compatibility command helpers resolve only the focused selection.
Deferred menus, closes and drag payloads carry stable originating identities.

Retained content identity must be independent of its layout parent. Current node
IDs include ancestor scopes, so a pane wrapper alone would change text/scroll
widget IDs whenever a tab moves. Add a narrow toolkit identity-scope facility,
with matching hidden-state retention, and use one stable namespace per resource.
Layout parents and clipping remain the actual pane. Preserve the driver's text
owner handover, composition cancellation and input-suppression mechanisms.

Sidebar, palette, global pages, preview and modal expansion stay window-owned.
Pane content owns its scroll, selected tab and last focused content node. A
window popup records its originating resource. Modal expansion blocks input
across all panes and accepts only its presented owner's release.

## Visibility and frame work

Derive the visible selected resources when arrangement or global coverage
changes. Reuse that set for watch synchronization, snapshot adoption, wake
decisions, declaration, painting and readiness. Do not equate focus with
visibility. Preserve cheap owner facts required by secondary views separately
from demand for a conversation's rows.

Use the existing shared prepare pool and each surface's remaining-frame budget.
Retain inactive widget state and existing drawing chunks. Avoid a new pane
cache, per-pane thread, observer framework or deadline allocator. Focus changes
must preserve prepared chunks; width changes invalidate only dependent layout.
Visible feeds are excluded from tab-limit eviction and each visible feed's
anchor is saved. Session count and resource ownership remain window-wide.

Fold Changes into the same visibility/watch synchronization. Its current page
declaration can leave a wake subscription enabled after hiding it. Move its
showcase-only last-author scan inside the `pick_last` guard. These remove
unnecessary work; they do not establish bounded full-snapshot adoption or a
measured speedup. Measure hidden queued preparation before adding cancellation.

## Persistence

Restore and write columns through the existing workbench envelope rather than
flattening them into its first column. Preserve unknown fields and tabs. Repair
duplicate placement, invalid widths and missing selections deterministically.
Keep drafts and session fold/anchor records in their existing formats.

Files and secondary views need optional stable placement references because
their current `shown` boolean describes only one selection. Define a backward
compatible mapping; legacy records still open with their resources and drafts.
Never overwrite unusable records or serialize transient pointers/capture.

## Delivery and verification

1. Establish arrangement and stable resource identity; preserve one-pane behavior.
2. Declare/paint explicit panes and route focus/input without swapping owners.
3. Apply visible-resource watch/sync/wake policy and persist the arrangement.
4. Restore commands, menus, drag/drop and immediate divider resizing.
5. Review independently, exercise native split poses and measure frame behavior.

Extend existing rigs and combined test binaries. Add only tests that can expose
resource loss, input retargeting, stale capture, restore errors or unintended work:
independent drafts; hovered-pane scroll with another composer focused; dirty
file/live-terminal moves and merges; close guards; canceled and rapid drops;
first-frame resizing; narrow-window reveal; malformed/legacy restore; modal and
composition ownership. Keep allocation traps in the existing dedicated binary.

Compare one-pane scroll/stream/resize/catch-up before and after, then measure two
visible feeds while one scrolls and the other streams/replays, divider dragging
with cold rich content, and hidden-source publications after settling. Record
CPU percentiles, allocations, placeholders and frame-start cadence. Quiet panes
must stay idle. Use the same machine/profile/display/input/geometry for paired
runs; offscreen frame times alone do not establish physical input latency.
