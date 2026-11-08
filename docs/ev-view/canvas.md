# The canvas and markup

The composer pencil opens an editable blank canvas. Save its objects as a
session revision, or attach a fixed PNG to a message. Ordinary image annotation
uses the same drawing tools but still flattens each Apply into a new image.
Read [Composer](composer.md) for the message box and [Feed](feed.md) for sent
attachments.

## Start a blank canvas

Click **Draw a canvas** in the composer footer. The shared canvas starts as a
white, opaque 1024 by 768 pixel sheet at fit zoom. Starting it does not run a
model or attach a blank image. The pencil is unavailable while an incompatible
surface or submission owns the composer; fork prompts remain literal text.

The header shows the canvas name, revision, and saved/unsaved state. **Canvases**
lists saved scenes; opening one restores its objects and stable IDs, not a
flattened preview. Undo history, selection, and zoom are local editor state and
reset on reopen.

A press in the letterbox around the sheet draws nothing. Only the sheet starts
a mark, and a stroke that leaves it clamps to the edge.

## Save canvas or attach a revision

For an existing session, **Save canvas** records the ordered object data and an
immutable PNG preview in the session journal. Successfully saved revisions
survive viewer/server restart and message submission. Saving does not send a
message or start a turn.

**Attach revision** pins the saved PNG in the composer. If the canvas is dirty,
choose **Save and attach** or **Cancel**. Later edits, saves, and agent proposals
do not replace an already attached or sent image. Attach the newer revision
explicitly when you want another snapshot.

For an existing session, the ownership relationship is:

```mermaid
flowchart LR
    Draft[Editable draft] -->|Save canvas| Revision[Session revision]
    Revision -->|Attach revision| Pin[Pinned PNG]
    Pin -->|Send| Message[Immutable message attachment]
```

Closing dirty work offers **Save and close**, **Discard changes**, and **Keep
editing**. A live drawing gesture or text composition must finish before saving
or closing. A lost save response retains the exact operation and snapshot for
retry; it does not invent another revision. A stale save preserves the draft and
offers the latest saved state alongside it, rather than destructively reloading.

An observer or closed session can read saved scenes and history but cannot save
or accept additions. Taking control is an explicit action, not a side effect of
opening a drawing. Proposal details remain readable in read-only mode, but ghost
previews require an editable canvas; the panel identifies when no ghosts are shown.

### Before the first session exists

**Save locally** retains a scene checkpoint and its PNG in memory. It does not
create a session. At most eight local scenes are retained; saving a scene again
replaces its latest local checkpoint. Earlier attachment pins keep their exact
PNGs, but do not become durable revision history.

Removing or annotating an attachment pin does not remove or replace its editable
scene. The first message freezes the retained scenes and attachment pins. The
existing session-creation pipeline uploads previews and confirms scene saves
before submitting that frozen input. Partial or uncertain failures retain the
same save operations, previews, and input ID for retry. No empty model turn is
created just to save a canvas.

Local checkpoints and unsaved drafts are not restart-recoverable. Close and quit
guards warn about this. Only confirmed session revisions have durable recovery.

## Ask the session agent

1. Save the canvas and select at least one object. A dirty scene, newer saved
   revision, unresolved operation, observer, or closed session disables asking.
1. Choose **Ask about selection** and write the instruction. This becomes a
   normal human input with typed canvas ID, revision, and selected object IDs.
1. Submit the request. The agent can read the pinned scene and propose additions
   through the session's canvas tool. It cannot edit/delete existing marks,
   accept a proposal, or change the user's selection.
1. Open the proposal preview. Review its base revision, selected IDs, reason,
   and addition count. Ghost additions are not part of the document, export,
   hit-testing, or undo history.
1. Choose **Accept additions**, **Reject proposal**, or **Dismiss preview**.
   Accept records one new revision and one local undo batch. Reject records a
   durable decision without changing the scene. Dismiss only hides the preview.

A request permits one additions-only proposal. Ask again for a different
proposal. Stale, inherited, dirty, or already-decided proposals cannot be
accepted. Undo after acceptance creates a dirty local draft; Save records that
as a further revision rather than removing history. Request and decision retries
keep their original identities, including when an event arrives before the HTTP
response. Canvas request status remains visible in the composer after the editor
closes.

Native Claude Code does not expose this session tool. Canvas input is refused
for that adapter; switching settings during an active Claude turn does not let
steered canvas instructions silently reach another unsupported invocation.
Function-tool providers are identified by their adapter, not by a model name
containing "Claude".

## Read history or restore a revision

**Revision history** lists retained revisions and shows read-only snapshots beside the
active editor. **Open latest** does not replace the draft, selection, or undo
history. The header identifies an older draft base when a newer saved revision
exists.

**Restore as new revision** requires explicit confirmation. It copies the chosen
snapshot and immutable preview into `latest + 1`, guarded by the expected latest
revision. It never rewrites a past revision or replaces the active human draft.
If latest changes, inspect it and confirm a new restore rather than silently
rebasing the request.

Closing History keeps an unresolved restore. **Retry exact restore** reuses its
operation and snapshot; a matching durable receipt can settle it without another
mutation. A pending restore and a pending proposal decision exclude each other's
new mutations without blocking their own exact retries. Reading history remains
available while an outcome is unresolved.

## Tools and selection

| Tool      | Key | Draws                                     |
| --------- | --- | ----------------------------------------- |
| Select    | `V` | selects, moves, and resizes               |
| Arrow     | `A` | a line with a head at its end             |
| Rectangle | `R` | a box between press and release           |
| Ellipse   | `E` | an ellipse with 48 to 512 polygon sides   |
| Line      | `L` | one straight line                         |
| Freehand  | `P` | pointer samples at least 1.5 pixels apart |
| Text      | `T` | a single-line native text label           |

A press starts a mark, the drag sets its far end, and release keeps a valid mark.
A stroke or box needs a pixel of length or size; freehand needs two points.
Zero-size marks are dropped. An ellipse costs one segment per two pixels of its
sides, so larger ellipses use more segments.

Select picks the newest mark under the pointer, within 6 points of a stroke; a
label is hit anywhere in its box. Shift-click toggles a mark in the selection.
Drag a marquee from empty sheet space to select fully enclosed marks; Shift
preserves the prior selection. Move, restyle, delete, and duplicate operate on
the set as one undo step. Empty selection never means the entire scene.

A drag moves the selection within the sheet. One selected mark has corner
handles; group resize is not supported. Resizing keeps the opposite corner
fixed. Lines and arrows keep their fixed endpoint, including axis-aligned
strokes. Resizing a label scales its font and remeasures its hit-test width.

Colors are red, blue, yellow, green, and black. Weights are thin (2 image pixels),
medium (4), and thick (8). Restyling a selection is one undoable transaction.

## Keys and viewport

These keys apply when the canvas, rather than a native label input, has focus:

| Key                           | Effect                                                 |
| ----------------------------- | ------------------------------------------------------ |
| `V` `A` `R` `E` `L` `P` `T`   | choose a tool                                          |
| `1` `2` `3`                   | thin, medium, thick                                    |
| wheel                         | zoom about the pointer                                 |
| `Space` and drag              | pan                                                    |
| `0` or `F`                    | fit: zoom 1, no pan                                    |
| `Delete` or `Backspace`       | remove selected marks                                  |
| `Cmd-D`, `Ctrl-D`             | duplicate the selection                                |
| Enter on a selected label     | edit its text again                                    |
| `Cmd-Z`, `Ctrl-Z`             | undo                                                   |
| `Cmd-Shift-Z`, `Ctrl-Shift-Z` | redo                                                   |
| Escape                        | cancel the active gesture, then selection, then editor |

Zoom ranges from a quarter to eight times fit. It keeps the pixel under the
pointer fixed; pan is clamped, and a fitting sheet stays centered. Undo retains
512 steps. A new change clears redo. Undo/redo abandon an active drag and clear
selection so retained indices cannot affect a different mark.

## Native labels

Choose Text and press the sheet. A retained native editor opens at that position.
Double-click a label with Select, or select it and press Enter, to edit it again
without changing its ID.

- Native caret movement, selection, clipboard operations, and input-method
  composition work inside the label. Backspace respects grapheme boundaries.
- Enter finishes the edit. Escape restores an existing label or discards a new
  one. An unchanged edit creates no undo step; a change creates one whole step.
- An empty new label leaves no mark. An existing label cannot be committed empty;
  delete its mark instead.
- Each label is one line and at most 512 UTF-8 bytes. Oversized committed text is
  refused. Provisional text remains in the native editor; saves and navigation
  refuse to leave active composition rather than exporting incomplete text.
- While typing, Space is text, not pan. Canvas shortcuts do not consume label
  input.

Labels use IBM Plex Sans at 16, 32, or 64 image pixels for thin, medium, or thick.
The measured width is a local hit-test cache, not scene data or a PNG clip.
Export uses the bundled font database through `usvg`, escapes XML characters,
and preserves ordinary spaces. It crops to glyph ink and its antialias fringe,
so overhanging accents remain visible unless the sheet itself clips them. Native
font fallback and bundled export fonts can differ for unsupported glyphs; Unicode
input support does not guarantee identical fallback glyph rendering.

Committed marks draw in creation order on screen and in the PNG: a later stroke
covers an earlier label. Consecutive strokes share a paint run, with label layers
between runs. Selection and the active native label editor sit above committed
marks. Zoomed marks and selection stay clipped to the drawing viewport.

## Limits

| Limit                       | Value                    | Result at the bound                             |
| --------------------------- | ------------------------ | ----------------------------------------------- |
| marks per scene             | 256                      | another mark is refused                         |
| drawn segments              | 24,000                   | another stroke or over-budget resize is refused |
| points per freehand stroke  | 1,024                    | later points are not retained                   |
| label                       | 512 UTF-8 bytes          | oversized committed text is refused             |
| encoded scene               | 512 KiB                  | save is refused                                 |
| scenes per session          | 8                        | another scene is refused                        |
| revisions per scene         | 128                      | another revision is refused                     |
| canvas requests per session | 32                       | another request is refused                      |
| proposal                    | 64 KiB                   | proposal is refused                             |
| retained canvas events      | 16 MiB total             | another event is refused                        |
| image source                | 8 MiB, 16 million pixels | source is refused                               |
| exported PNG                | 8 MiB                    | export is refused                               |
| undo steps                  | 512                      | oldest step is dropped                          |

Quota failures do not delete earlier work. A resize past the segment budget keeps
its last valid size and shows the drawing-full error. Undo stays available after
deleting the last mark. Images larger than 2048 pixels on the longest side are
scaled down when decoded; shared scene dimensions are bounded to 1..2048 pixels.

## Ordinary image markup

Open an image preview to annotate it. **Apply** exports the source pixels and
current marks in order to a new PNG on the background executor. For a pending
attachment it replaces that chip; for a sent image it adds a new attachment. It
never mutates the old message or blob.

Image Apply flattens those marks. Reopening that PNG lets you add marks, not edit
objects from its previous Apply. Closing/canceling ordinary image markup discards
its current new marks. Image annotation must finish or cancel before message
submission; failed uploads keep the editable marks for retry. This differs from
shared scenes, whose object data persists at Save canvas.

## Implementation and tests

[annotation.rs](../../crates/ev-view/src/annotation.rs), its
[geometry](../../crates/ev-view/src/annotation/geometry.rs), and
[text export](../../crates/ev-view/src/annotation/text.rs) own the common editor.
[session/canvases.rs](../../crates/ev-view/src/session/canvases.rs) coordinates
local presentation, [canvas_local.rs](../../crates/ev-view/src/session/canvas_local.rs)
freezes pre-session checkpoints, [canvas_review.rs](../../crates/ev-view/src/session/canvas_review.rs)
owns request/decision presentation, and [canvas_history.rs](../../crates/ev-view/src/session/canvas_history.rs)
owns read-only snapshots and restore retries.

The authoritative fold is in [ev-protocol](../../crates/ev-protocol/src/state/canvas.rs);
[ev-session](../../crates/ev-session/src/canvas.rs) checks controller, preview bytes,
receipts, and revision preconditions before journal publication. The viewer is
not a second durable document store.

Editor tests drive native input, selection, geometry, history, clipping, and
export. The session canvas suites cover save/attach, proposal decisions, restore,
uncertain outcomes, control loss, and dirty-draft preservation. The starting
pipeline tests cover scene transfer before the first input and frozen retries.
Headless checks do not establish real native font fallback or a live-provider
end-to-end flow; those need the isolated desktop walkthrough.
