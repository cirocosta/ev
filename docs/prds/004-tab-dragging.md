# Smooth in-pane tab dragging

Make existing pane-to-pane tab moves visible and responsive without changing
session ownership or persistence. Native window tear-off and reattachment are
outside this increment.

## Behavior

- A click selects normally. Movement past the existing threshold lifts a compact
  preview and dims the dragged tab. Preserve the original pointer grab offset.
- Another pane accepts the tab on its strip or body. Show an append cue in the
  strip and a subtle outline around the destination pane.
- Dropping appends and activates the moved surface without replacing other tabs.
  Dropping within its existing column does nothing, including for inactive tabs.
- Hovering does not change placement, selection, history or retained owners.
- Escape cancels and consumes that key only during a drag. A later mouse-up
  cannot commit the canceled move or leave destination feedback visible.
- Distinguish Session and File surfaces even when they share one session owner.
  Moving a surface preserves the retained entity, composer draft and file editor.
- Use clipped, scrolled pane bounds for hit-testing. Clear stale destination
  feedback after pointer exit or layout/scroll changes, even without a new move.

## Rendering constraints

Drag movement requests a dirty redraw rather than refreshing every cached view.
Keep the full refresh at drag start/end and external-drag entry, where styles
and listeners can change. Preserve generic drag-over movement notifications;
only the viewer's pane-destination state is reduced to semantic transitions.

Keep the preview lightweight. Reuse clean tab-strip and transcript caches while
moving within one destination. Use the existing display clock, not a new timer,
animation framework, shader or retained screenshot of live session content.

Keep resize and external-file drags working. This increment adds neither tab
reordering nor another production window.

## Verification

Automated regressions cover threshold/grab offset, both pane directions, strip
and body drops, same-column no-op, inactive tabs, Escape followed by release,
stale/clipped targets, shared Session/File owners, draft retention and cache
reuse. Keep socket-follow events out of cache-only fixtures.

Native performance evidence must identify its exact revision, fixture, input
path/rate, display refresh and observation window. CPU draw time and synthetic
event frequency do not establish displayed FPS. Report presentation gaps,
missed refresh opportunities and instrumentation losses separately. A 60 Hz
result cannot establish 120 Hz behavior or mixed-display correctness.

## Deferred work

Continuous native detach/reattach needs its own ownership, input-lifecycle,
aggregate persistence and all-window close/quit design. It must preserve live
entities rather than close/reopen or reconstruct them from saved local state.
This increment makes no multi-window or stronger crash-durability guarantee.
