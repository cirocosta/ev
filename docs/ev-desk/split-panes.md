# Split panes

Design for restoring side-by-side panes. Implementation is in progress.

The first functional checkpoint renders selected resources together, with one
strip per pane. Move Beside, focus, move, merge and swap use the arrangement;
sidebar Beside opens a second pane from a single open tab. Current layout fits
all columns proportionally into the available width. The minimum-width solver,
horizontal overflow, dividers, dragging and arrangement persistence follow in
later checkpoints.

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
  the arrangement. Existing custom shortcut bindings keep working.
- Merge and swap change placement only. They do not close an editor, stop a
  terminal, release a follow or clear an unsent answer. Merge appends into the
  next pane, or the previous pane when the source is last, and keeps the source
  selection focused. Actual tab close keeps the current dirty-editor and
  live-terminal guards.
- The command-target pane remains selected while the sidebar or popup has actual
  keyboard focus. Pane navigation restores its remembered live content node,
  falling back to its composer, editor/grid, or pane content root as appropriate.
  A pointer press selects its pane before the clicked control handles input.
  Wheel input follows the pointer and preserves keyboard focus. Background
  questions, replay completions and catalog refreshes do not take focus.
- Dividers resize adjacent panes from their rendered widths in the first input
  frame. Other panes keep their widths. Cancel, focus loss and modal takeover
  clear capture and retain the last valid widths. Pane mutation commands are
  disabled while a window-owned page or modal covers the workbench.
- Tab dragging supports append into another strip or the middle of a pane,
  and a new pane on the left/right edges of its body. A strip is always an
  append target. Cues and release use clipped current bounds; canceled or stale
  drags cannot move another resource. A lone tab cannot split beside itself.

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
area. Reconcile after arrangement, selection, coverage, viewport resize and
horizontal-scroll changes. Reuse that set for watch synchronization, snapshot adoption, wake
decisions, declaration, painting and readiness. Do not equate focus with
visibility. Preserve cheap owner facts required by secondary views separately
from demand for a conversation's rows: rendering, session facts, feed rows and
auxiliary watches are distinct direct demands. Read secondary-view owner facts
from the existing slot without adopting the hidden conversation's rows or
creating another snapshot producer/cache.

Lay out content at its full pane width for wrapping. Intersect its paint, hit,
overlay and drop-target bounds with the effective workbench clip; ancestor
chrome clipping alone does not clip manually painted surfaces. Empty clips skip
surface work. Offscreen panes retain state without adopting rows or requesting
frames for their hidden sources.

Use the existing shared prepare pool and each surface's remaining-frame budget.
Retain inactive widget state and existing drawing chunks. Avoid a new pane
cache, per-pane thread, observer framework or deadline allocator. Focus changes
must preserve prepared chunks; width changes invalidate only dependent layout.
Selected session tabs in every pane are excluded from tab-limit eviction,
regardless of viewport intersection. Each visible feed's anchor is saved.
Session count and resource ownership remain window-wide.

Fold Changes into the same visibility/watch synchronization. Its current page
declaration can leave a wake subscription enabled after hiding it. Move its
showcase-only last-author scan inside the `pick_last` guard. These remove
unnecessary work; they do not establish bounded full-snapshot adoption or a
measured speedup. Measure hidden queued preparation before adding cancellation.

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
