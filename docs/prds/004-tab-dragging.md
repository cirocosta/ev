# Smooth tab dragging and detached windows

This is the implementation contract for tab dragging. It describes intended
behavior, not features already available. The source was refreshed against
`d6888334`; earlier research used `dfa6bfe5`.

## Experience

- A click selects normally. Movement past the existing threshold lifts a
  compact tab preview under the pointer and dims its original position.
- Another pane accepts the tab on either its strip or body. The strip shows
  an append cue; the body shows a subtle target. Dropping appends and activates
  the moved surface without replacing existing destination tabs.
- Dropping in the source pane does nothing. Escape cancels and consumes that
  key only during a drag; later mouse-up cannot commit a stale move.
- A continuous tear-off should keep the visual attached to the pointer while
  a tab becomes an independent window. Reattachment uses the same gesture.
  Release-only window creation is not an equivalent substitute.
- Eligible topmost ev panes receive drops. A release over desktop or another
  application's window detaches. Rejected ev targets cancel; occluded ev
  windows are not targets. Unresolvable locations cancel safely.
- Ordinary activation changes during the gesture do not alone cancel it.
  Input loss, OS cancellation and source destruction require safe cleanup.
- Preserve drafts, dirty files, attachments, live operations and dependencies.
  Never silently duplicate an owner or bypass another window's exit guards.

## Current constraints

Tabs now use `Surface::Session` and `Surface::File`, not just session keys.
Independent file/session placement can share one retained session owner.
Moving one surface cannot blindly transfer that entire view. File tabs are
currently excluded from the persisted session projection; recovery guarantees
must distinguish file content from file placement.

GPUI paints drag previews separately but normally refreshes all cached views
on each drag move. Internal drag start/end need refreshed styles and listeners;
movement can potentially reuse clean views. The removed `can_drop` API must not
be assumed available: typed drop handlers currently consume matching drags.

Each viewer root owns its workbench, retained views and subscriptions. The
single `MainWindow` and lease-based store do not coordinate multiple roots.
Close/reopen is not a safe live transfer primitive.

The first detach increment supports exclusive owners only. Reject shared
file/session ownership and dock conflicts with a clear explanation, without
moving or losing work. Detached windows use the full workbench, not a restricted
Host UI. Broader ownership transfer remains part of the vision below.

## Ordered increments

1. Run an isolated AppKit routing probe using owned windows. Establish held
   input, release, cancellation, screen coordinates and window ordering before
   choosing a native handoff. Synthetic input proves only the exercised path,
   not physical routing or presentation cadence.
2. Add a failing cache-reuse regression. Compare full refresh with normal dirty
   redraw during movement, retaining start/end refreshes. Verify drag-over
   entry/exit and other drag types. Use the existing display clock, not a timer.
3. Add lightweight preview, source dimming, symmetric strip/body targets and
   cancellation, using `Surface` identity and preserving existing placement.
4. Design app-level ownership, routing, quit guards and one topology/draft
   writer before exposing multiple roots. Keep presentation state per window;
   do not render one window-bound session view concurrently without auditing
   and separating its state. Resolve shared file/session and dock references
   before mutation; reject unsafe conflicts without losing work.
5. Implement prepare, durable commit and publish/rollback boundaries. Before
   commit the source owns the state; afterward the destination does. Reject
   duplicate destinations rather than overwrite drafts. Test failures and
   interrupted recovery at every boundary, including single-window migration.
   Closing a final-tab source requires its normal close guards. The existing
   asynchronous draft writer does not guarantee the last character before an
   arbitrary crash; do not promise stronger durability without implementing it.
6. Integrate the proven continuous native handoff and reattachment. Measure
   the whole path including creation and ownership commit. If continuity is
   unproven, stop for a decision rather than substitute a degraded gesture.

Use one checkout writer. Parallelize read-only design, review and isolated
native experiments, not concurrent source writers or Cargo builds. Test only
on the local machine, reuse bounded build output and monitor disk space.
Make small tested commits. Independently review implementation before delivery.

## Performance and verification

Use the same release fixture, input path/rate, window size and display mode for
before/after comparisons. Include long retained conversations, target crossings,
streaming content, overflow and both tab ends. Report warmup, sample count,
CPU draw percentiles, allocations, instructions and GPU attribution separately.
CPU p95 <= 8.33 ms and p99 < 16.67 ms are diagnostic ceilings, not proof of FPS.

For live measurements, validate drawable presentation clocks and paired
submissions; account for zero/missing timestamps, overflow and incomplete tails.
Use at least three ten-second continuously moving runs, with a verified refresh
cadence and declared deadline tolerance. Report consecutive misses as well as
percentiles; aim for 95% on-time opportunities. A 60 Hz result cannot establish
120 Hz performance. Measure handoff separately: target no gap longer than two
refresh intervals or anchor discontinuity over four logical pixels. Visually
verify flicker and duplicate/missing previews. Unmeasurable cadence is unverified
and needs a user decision; event frequency is not displayed FPS.

Automated checks cover click threshold, both move directions, strip/body drops,
same-column no-op, stale targets, nested handlers, Escape then release, file and
session surfaces sharing an owner, draft retention, final source removal and
cleanup. Multi-window checks additionally cover duplicate conflicts, shared dock
graphs, destination failure, close/quit during transfer and restart recovery.
Check light/dark themes, narrow windows, occlusion, Spaces/fullscreen and mixed
scales where hardware permits. Preserve resize and external-file drags and
verify idle after completion. Report hardware and test limitations explicitly.

A native compositor, retained background or shader is an option only if profiling
shows a meaningful benefit after simpler cache reuse. A small shader preview
alone does not remove CPU layout, hit-testing or scene assembly. Do not freeze
live content or add an animation framework or tab reordering in this work.
