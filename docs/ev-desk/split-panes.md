# Split panes

Desk supports side-by-side and stacked panes in the same window. Drop a tab on a
body edge to split in that direction, or on another pane's tab strip or center
to append. Dividers resize adjacent siblings. When the minimum pane sizes exceed
the viewport, the workbench scrolls on the overflowing axes. The native
workbench file keeps the split tree and a legacy fallback row of columns.

The rest of this document records the original side-by-side design. Where it
assumes flat columns, see the current [workspace parity notes](parity-workspace.md)
for the mixed-layout behavior and verification.

The old viewer's [columns](../ev-view/workspace.md#columns) are the behavior
reference. The new implementation keeps the current viewer's resource owners,
retained surfaces and shared worker pool. It does not copy the old UI stack.

## Behavior

Each pane has a tab strip, one selected tab and a preferred width. One pane owns
keyboard focus. A session, file, terminal or secondary view occupies one pane at
a time. Ordinary opening of an existing resource focuses its pane; an explicit
Beside action relocates it. Moving preserves its
draft, editor, selection, scroll, undo and live requests.

- The sidebar says Open Beside for an unopened session and Move Tab Beside for
  an open one; both target the originating command pane, even after focus moves.
  Move Tab Beside moves the focused tab to the next pane, creating one if needed.
  Empty source panes disappear; the final pane remains as the empty-window state.
- Existing pane shortcut IDs regain their actions: next/previous focus, move to
  next/previous column, widen/narrow by 40 points, swap and merge keeping tabs.
  Numbered tab shortcuts address the focused pane; next/previous tab traverses
  the arrangement. `app.move_tab_left/right` (CmdAltShiftLeft/Right) swaps the
  selected tab with its neighbor inside the pane and clamps at either end.
  Existing custom shortcut bindings keep working. Widen/narrow transfers up to
  40 rendered points with the next pane, or the previous pane for the last
  column. A single pane cannot resize; movement clamps at either pane's
  width limit.
- Merge and swap change placement only. They do not close an editor, stop a
  terminal, release a follow or clear an unsent answer. Merge appends into the
  next pane, or the previous pane when the source is last, and keeps the source
  selection focused. Actual tab close keeps the current dirty-editor and
  live-terminal guards.
- The command-target pane remains selected while the sidebar or popup has actual
  keyboard focus. Pane navigation restores its remembered live content node,
  falling back to its composer, editor/grid, or pane content root as appropriate.
  A primary pointer press selects its pane before the clicked control handles
  input. Secondary clicks retain keyboard and command ownership.
  Wheel input follows the pointer and preserves keyboard focus. Background
  questions, replay completions and catalog refreshes do not take focus.
- Dividers resize adjacent panes from their rendered widths in the first input
  frame. Other panes keep their widths. Cancel, focus loss and modal takeover
  clear capture and retain the last valid widths. Pane mutation commands are
  disabled while a window-owned page or modal covers the workbench.
- Active and inactive tabs can be dragged. Another strip or the middle third of
  another body appends; the outer thirds split left/right. A strip always
  appends, and the same pane is not an append target. Validate resource identity,
  source membership and node capture; changing source selection alone does not
  invalidate a drag. Close, move, source removal and cancellation do. A lone tab
  cannot split beside itself.

Vertical/nested layouts and duplicate readers of one resource are outside this
restoration. The old viewer used flat horizontal columns. Its one-tab Move
Beside also removed the empty source, leaving one pane; Open Beside on another
session is the useful way to start a split from that state.

One pane retains today's full available width at every window size. Multiple
panes have 400..1600-point preferred widths, 560 to start. Below the sum of
preferred widths, contract the space above each 400-point minimum proportionally
until the panes fit. Below the sum of minima, keep the minima and scroll the
workbench horizontally. Above preferred widths, share spare room equally up to
1600, leaving remaining room as background. Divider input freezes all current
rendered widths as preferences, then trades a clamped delta between its adjacent
pair; it never restores stale pre-growth widths. Keyboard pane targets are
revealed horizontally after move, focus, swap and window contraction.

Only actual multiple-pane overflow reserves a 12-point gutter below the
workbench. Its rounded track is 8 points high, inset 8, with a minimum 32-point
thumb. Use current `BG`, `FILL_1` and `TEXT_3` tokens, with `TEXT_2` on hover or
capture. The full gutter owns input; its drag handle preserves keyboard focus.
Track clicks page by one viewport. Keep composers, footers and grid rows above
the gutter; one pane does not gain a scrollbar.

Dominant nonzero horizontal wheel input over a vertical-only pane body belongs
to the workbench before the body's `Ui::scroll` consumes it. Strip, editor and
grid scrolling stays local; popups, sidebar and window-owned pages block
underlying workbench scrolling. Boundary input remains owned. Wheel, reveal,
track and thumb changes share a pending absolute offset, seeded from the last
applied offset and clamped after each input. `Ui::scroll` remains its sole owner.

Traffic lights and the sidebar toggle sit in a window-owned opaque leading
island above scrolling strips. It blocks hit, wheel and drop targets beneath
it; its icons paint above the island and menus paint above both.

During a drag, retain one source badge chunk, using current UI 12-point text,
`BG_RAISED` and a 6-point radius. Rebuild only when title, bounded width, text
style, actual paint scale or atlas validity changes; pointer movement changes
its slot. Destination cues use indexed `FILL_2` at full slot opacity and a
1-point `LINE_STRONG` edge. Add no colors, shadows or animations. Cues use
clipped presented bounds. Freeze the drop at primary release against that
presentation: later wheel, resize or movement in the same batch cannot retarget
it. A stationary wheel followed by a frame updates the cue before release.

## Ownership and identity

`Desk` keeps one `Tabs<FeedTab>` and one `Views` registry. A small arrangement
owns stable pane IDs, ordered stable resource IDs, each selection, preferred
width and command-target pane. It is the only authority for placement and
selection. Membership uses session-tab serials and view serials, never vector
positions. Session ownership remains separate from placement. Old `Tabs.active`
and `Views.shown` must cease to drive rendering or selection: remove them where
possible or expose a strictly derived focused-selection compatibility view.
There must be no synchronization between competing mutable selections.

Keep one composer/follow per session, one editor per file and one grid per
terminal. A shared slot's watch is a boolean, so duplicating resource owners
would let one reader disable another's wakes and would conflict on draft storage.

Pass the rendered pane/resource explicitly into declaration, painting and
returned actions. Rendering a neighboring pane must not temporarily change the
focused tab. Compatibility command helpers resolve only the focused selection.
Deferred menus, closes and drag payloads carry stable originating identities.
Actions that open or place content also carry the originating pane ID. Missing
or stale origins are rejected rather than redirected to the latest focus.

Retained content identity must be independent of its layout parent. Current node
IDs include ancestor scopes, so a pane wrapper alone would change text/scroll
widget IDs whenever a tab moves. Add a narrow toolkit identity-scope facility,
with matching hidden-state retention, and use one stable namespace per resource.
Reset both the hash namespace and the retained-state ancestry for that scope;
keep the actual layout parents. Use retained buffers rather than allocating a
new ancestry vector on each declaration. Prove move, hide beyond state grace,
restore and eventual close release before broad migration.
Layout parents and clipping remain the actual pane. Preserve the driver's text
owner handover and input-suppression mechanisms: commit marked text to its old
owner before ending host composition; never discard or retarget it.

Sidebar, palette, global pages, preview and modal expansion stay window-owned.
Pane content owns its scroll, selected tab and last focused content node. A
window popup records its originating resource. Modal expansion blocks input
across all panes and accepts only its presented owner's release.

## Visibility and frame work

Visible means a selected pane intersects the workbench viewport with nonempty
area. After mail mutations, solve widths, applied scroll and reveal before
snapshot synchronization. Reconcile after selection, coverage and viewport
changes. Reuse that same set for watches, adoption, wake decisions, declaration,
painting, seen marks, anchors and readiness. Do not equate focus with
visibility. Preserve cheap owner facts required by secondary views separately
from demand for a conversation's rows: rendering, session facts, feed rows and
auxiliary watches are distinct direct demands. Read secondary-view owner facts
from the existing slot without adopting the hidden conversation's rows or
creating another snapshot producer/cache.

Lay out content at its full pane width for wrapping. Intersect its paint, hit,
overlay and drop-target bounds with the effective workbench clip; ancestor
chrome clipping alone does not clip manually painted surfaces. Empty clips skip
surface work. Offscreen panes retain state without adopting rows or requesting
frames for their hidden sources. Declare the actually focused offscreen resource
and an active drag's source strip with presentation disabled only to retain the
native text owner or capture. This exception grants no feed/facts watch,
snapshot adoption or preparation demand. Nested presentation scopes inherit an
outer hidden mode; cached native claims keep their own visibility qualification.

Use the existing shared prepare pool and each surface's remaining-frame budget.
Retain inactive widget state and existing drawing chunks. Avoid a new pane
cache, per-pane thread, observer framework or deadline allocator. Focus changes
must preserve prepared chunks; width changes invalidate only dependent layout.
Selected session tabs in every pane are excluded from tab-limit eviction,
regardless of viewport intersection. Each visible feed's anchor is saved.
Session count and resource ownership remain window-wide.

Changes shares visibility/watch synchronization, and its showcase-only
last-author scan stays inside the `pick_last` guard. These policies do not
establish bounded full-snapshot adoption or a measured speedup. Measure hidden
queued preparation before adding cancellation.

## Persistence

Use the existing `workbench.columns`, each column's `active`, and `focused` as
the only placement record. Keep session `[machine,id]`, terminal `{owner,id}` and
Changes `{changes:owner}` entries. Add disjoint forms:

- `{file:{machine,root,path}}` uses the current canonical file identity: normalized
  path, empty root for absolute paths, retained `..` segments.
- `{view:{kind,session}}` identifies Details and Timeline by kind and owner.
- `{view:{kind:"files",machine,root}}` identifies Files by machine/root; its request
  session remains metadata and does not change resource identity.

Keep `state.files` and `state.views` as resource metadata, including request
session and editor line. Their legacy `shown` booleans are restore fallback and
write projections only. Do not repurpose the legacy `{owner:KEY}` file marker:
it held a session key, not a canonical path.

Known column placement wins. Append legacy metadata-only resources beside their
owner, else in the focused/first pane. Use `shown` only when no authoritative
selected reference resolves. First canonical placement wins duplicates; missing
selection picks the first resolved tab. Preserve opaque tabs in their original
columns and unknown fields on rewrite, without opening network resources for
them. Validate finite widths and pane IDs. Prompt remains transient: omit its
placement and select the next restorable tab, then its owner conversation.

Keep drafts and session fold/anchor records in their existing formats. Preserve
the unusable-record backup behavior and refuse a replacement write if backup
fails. Do not serialize pointers/capture. Older ev-desk preserves the new forms
as opaque tabs; the removed ancient viewer is not promised to read new variants.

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
CPU percentiles, allocations, placeholders and frame-start cadence. Preserve
existing one-pane budgets and declared allocation limits; establish and compare
a warmed two-pane allocation expectation. Include many offscreen panes at fixed
visible geometry and cold-pane-to-visible-pane preparation interference. Quiet
panes must stay idle; count attributable wakes separately. Native continuous
input reports refresh interval, missed slots and frame-start percentiles.
Readiness fails explicitly on timeout. Use the same machine/profile/display/
input/geometry for paired runs; offscreen frame times alone do not establish
physical input latency.
