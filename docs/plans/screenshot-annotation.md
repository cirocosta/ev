# Native screenshot annotation

## Scope

Add an annotation mode to the existing image preview, not a whiteboard. Arrow
and rectangle, three colors, one stroke weight, undo/redo, Cancel and Done.
Straight arrows only. Marks flatten into the image; no editable sidecar or
history rewrite. Editing a pending image replaces its draft chip after a
successful upload. Editing a sent image adds a new draft attachment.

## Ownership and performance

A dedicated GPUI `annotation::Editor` entity owns tools, shapes and pointer
interaction. Its redraws do not notify SessionView or rebuild the transcript.
The decoded source texture is reused; mouse movement updates only an
in-progress vector shape, never encodes, decodes, fetches or uploads pixels.
No animation/timer when idle. The opaque editor replaces the session surface
during editing; the hidden transcript is not laid out or painted.
Composer-focus requests route to the visible annotation editor, and
hidden-composer actions stay disabled. Bound shape count. Geometry uses
image-pixel coordinates and one fitted-image transform, so resizing and Retina
scaling cannot move exported marks. Preview and export use the same shape
paths. Export/composition/encoding and upload run on background executors
only.

## Integration

The preview retains its normalized RGBA source when decoded and an optional
pending attachment key. Annotate creates the child editor only when the source
and texture are available. Parent subscribes to Cancel/Save. Save starts an
identity-checked operation tied to preview id and target key; editor stays
open/busy until completion. Original pending attachment remains intact on
failure; the editor retains marks and exposes retry/Cancel. Parent blocks
sending while annotation mode is active, so neither original nor replacement
can be sent mid-edit. Old initial uploads must finish before annotation can
start. Removing a target or opening another preview invalidates the result.
Sent source is fetched from its actual originating server/session, but
exported copies upload to the displaying session.

Cancel discards the entire markup edit and returns to the unchanged preview.
Escape cancels an in-progress stroke first; otherwise cancels annotation.
Outside clicks and Space never dismiss an annotation. Done with no marks
returns unchanged. Closing a preview releases full-size textures, including
editor references; entity release frees any atlas entries it owns. New
annotated uploads reuse existing prepare/thumbnail behavior and preserve
lossless PNG for sharp colored strokes, enforcing the existing size limits.

## Review decisions

Normalize sources once to a bounded, at-most-2048-side RGBA raster; derive
editor dimensions from that raster, not attachment metadata. Reject compressed
sources over 8 MiB or decoded sources over 16 million pixels before
allocation. Export PNG only; if it exceeds 8 MiB, retain the edit and ask the
user to simplify it. The editor borrows the preview texture and never owns its
atlas lifetime. Central preview cleanup covers close, replacement and session
release. A monotonic save generation in addition to preview id/target key
rejects stale success and failure, including Cancel/reopen. Permit at most one
export job per session, even after cancel. Block all submission paths at the
central send entry point while annotation is open. Restored draft attachments
retain their pending key when fetched from blobs. Successful replacement
exposes the new references through the existing capture_local persistence
path.

## Verification

Unit tests cover geometry, degenerate arrows, drag directions, coordinate
mapping, undo/redo, bounded history, and exported pixels. GPUI regression
tests exercise actual mouse/key events, release outside bounds, resize,
Cancel/Done, failure recovery, stale operation identity, pending replacement,
and sent-image copies. Include key-up tests for Enter/Space to avoid focused
Div activation twice. Add an annotation drag-frame performance case at
realistic screenshot size and shape count; run the existing viewer performance
suite. Run make fmt check test, viewer checks/tests, scratch install, native
live interaction and local/remote scratch backend checks. Independent review
before commit/PR. No new dependencies expected.
