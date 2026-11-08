# Canvas and markup

The canvas is the viewer's drawing editor: use it to sketch on a blank sheet
or mark an image with arrows, shapes, and labels before sending it to the
model. Read [Composer](composer.md) first for the message input and its
attachments, and [Documents](documents.md#images) for image preparation.

## Mental model

Markup consists of editable marks over one source image. A blank canvas uses
an opaque white image as its source. Both use the same tools and save path.
An attachment chip is the small image item in the composer, the viewer's
message input. Applying markup replaces that chip's image, not a file on
disk or an image in an already-sent message.

```mermaid
flowchart LR
    image["Image attachment"] -->|"Open preview"| editor["Source image and editable marks"]
    sheet["Blank canvas chip"] -->|"Open sheet"| editor
    editor -->|"Apply"| png["Flattened PNG"]
    png -->|"Replace image"| chip["Saved attachment chip"]
    chip -->|"Send message"| model["Image sent to the model"]
```

**Apply** flattens the source and marks into a Portable Network Graphics
(PNG) image. Reopening the saved chip lets you add marks, but marks from the
save are pixels: you cannot select or edit them individually. The editor
and save path live in
[annotation.rs](../../crates/ev-view/src/annotation.rs) and
[annotating.rs](../../crates/ev-view/src/session/annotating.rs).

## Open a canvas or image

To start a sketch, click the pencil icon in the composer footer, whose
tooltip is **Draw a canvas**. The viewer adds a chip named **Canvas 1**, then
**Canvas 2**, and so on, and opens its white sheet ready to draw. The pencil
is absent when composing a fork, an independent continuation from a recorded
message; see [Forks](forks.md).

To mark an existing image, click its attachment chip or an image attachment
in the feed, the viewer surface that shows a session's messages and tool
results. The preview opens the drawing editor automatically once the image
is decoded and editable. For an existing session, an ordinary pending image
must finish uploading before you can edit it. A session is one unit of agent
work, owned by the ev server. Images attached before you create a session
remain local and can be edited there.

The editor starts with the arrow tool, red ink, medium stroke weight, and
the whole image fitted to the drawing area. Its toolbar occupies the caption
row in place of **Close**. The caption shows the attachment's name, pixel
dimensions, and byte size.

A new sheet takes its dimensions from the window: subtract 96 points from
the width and 120 points from the height, double each result, round it, and
clamp each side to 640 through 2048 image pixels. Resizing the window changes
how the sheet fits on screen, not its pixel dimensions.

The viewer does not start another canvas while a preview or markup is open,
while the composer is hidden, while a message submission is in flight, or
in an archived session. It also rechecks the destination when background
sheet preparation finishes, so a late result cannot open over another
preview or attach to a different session.

Implementation: [composer.rs](../../crates/ev-view/src/composer.rs),
[composing.rs](../../crates/ev-view/src/session/composing.rs),
[annotating.rs](../../crates/ev-view/src/session/annotating.rs), and
[attaching.rs](../../crates/ev-view/src/session/attaching.rs).

## Drawing tools

Choose an icon in the toolbar or press its key. The tool names in the table
are the icons' tooltip text.

| Tool | Key | Effect |
| --- | --- | --- |
| **Select and move (V)** | V | Select, move, or resize a mark |
| **Arrow (A)** | A | Draw a line with an arrowhead at its end |
| **Rectangle (R)** | R | Draw a rectangular outline |
| **Ellipse (E)** | E | Draw an elliptical outline |
| **Line (L)** | L | Draw a straight line |
| **Draw freehand (P)** | P | Trace a stroke with the pointer |
| **Text (T)** | T | Place a single-line label |

For a stroke or shape, press on the sheet, drag, and release. Arrows and
lines need at least 1 px of length; rectangles and ellipses need at least
1 px in each dimension. Freehand strokes need at least two points, spaced
at least 1.5 image pixels apart. The editor silently drops smaller marks.
Ellipses use 48 to 512 straight segments, depending on their dimensions.

A press in the empty margin around the sheet starts nothing. A stroke that
leaves the sheet clamps to its edge. Losing focus or resizing the drawing
area cancels a drag in progress.

The selection tool picks the newest mark under the pointer. It accepts a
press within 6 screen points of a stroke's edge or within a label's box and
its tolerance. Drag a selected mark to move it within the sheet. Drag a
corner handle to resize about the opposite corner. Resizing a label scales
its font with its height and measures its width again.

The five ink colors are red, blue, yellow, green, and black. Stroke weights
are thin (2 px), medium (4 px, the default), and thick (8 px), measured in
image pixels. Changing color restyles the selected mark; changing weight
restyles a selected stroke, but does not change an existing label's font
size. An actual change to a selected mark is one undoable step.

Tool behavior lives in [annotation.rs](../../crates/ev-view/src/annotation.rs);
shape geometry lives in
[geometry.rs](../../crates/ev-view/src/annotation/geometry.rs).

## Keys, zoom, and undo

The focused editor consumes all keys. These shortcuts apply when you are
not typing a label; letters typed into a label become text instead.

| Key or gesture | Effect |
| --- | --- |
| V, A, R, E, L, P, T | Choose the corresponding tool |
| 1, 2, 3 | Choose thin, medium, or thick stroke weight |
| Mouse wheel | Zoom around the pointer |
| Space and drag | Pan without drawing |
| 0 or F | Fit the whole sheet and reset pan |
| Delete or Backspace | Remove the selected mark |
| Cmd-Z or Ctrl-Z | Undo |
| Cmd-Shift-Z or Ctrl-Shift-Z | Redo |
| Escape | Cancel the active drag, otherwise deselect, otherwise cancel the editor |

Zoom starts at 1 times the fitted size and stays between 0.25 and 8 times
that size. The wheel changes zoom relative to its current value and keeps
the image point under the pointer fixed, subject to pan bounds. A sheet
that fits stays centered; panning cannot move beyond the sheet's bounds.
Space changes the cursor to an open hand, then a closed hand during a pan.

Undo retains at most 512 steps. A new edit clears redo. Undo and redo cancel
an active drag and clear the selection. Removing the final mark does not
remove the undo history.

Implementation: [annotation.rs](../../crates/ev-view/src/annotation.rs).

## Labels

Choose the text tool and click the sheet to place a caret, then type. Enter
or Escape finishes the label, as does another press on the sheet. With the
text tool still active, that press also starts another label. A press in the
empty margin does neither. Backspace or Delete removes the last character.
An empty label leaves no mark; a finished nonempty label is one undo step.
**Apply** finishes a label still being typed before saving it.

Labels accept one line and at most 512 bytes in UTF-8, the 8-bit Unicode
Transformation Format. This limit counts bytes, not characters. Shift can
produce capital letters. Keys with Control, Option, Command, or Function
held do not insert text. The editor reads typed key characters rather than
input method composition, so composed text from an input method editor
(IME) does not reach a label.

New labels use bundled IBM Plex Sans at 16 px, 32 px, or 64 px for thin,
medium, or thick weight. Their selection width sums the font's character
advances without shaping, kerning, or fallback; unsupported characters add
zero width. Export uses the bundled fonts too, preserves ordinary spaces,
and treats characters such as `<` and `&` literally. Glyph ink can extend
past the selection box, but the sheet clips anything beyond its own edge.

The screen and export draw marks in creation order. A later stroke can cover
an earlier label; selecting a mark does not move it above other marks.

Implementation: [annotation.rs](../../crates/ev-view/src/annotation.rs) and
[text.rs](../../crates/ev-view/src/annotation/text.rs).

## Limits

These are fixed ceilings, not configurable defaults. The canvas dimension
range and zoom range are described in their respective sections.

| Resource | Ceiling | Behavior at the limit |
| --- | --- | --- |
| Marks on one sheet | 256 | The editor starts no further marks |
| Drawn line segments on one sheet | 24,000 | An over-budget stroke is rejected; an over-budget resize keeps its last valid size |
| Points in one freehand stroke | 1,024 | The editor ignores later points |
| Text in one label | 512 bytes | The editor ignores input that would exceed the budget |
| Encoded source image | 8 MiB | The preview refuses larger input |
| Source image dimensions before decoding | 16,000,000 pixels total | The preview refuses larger input |
| Decoder allocation | 64 MiB | Decoding can fail if it needs more memory |
| Longest decoded image side | 2048 px | Larger accepted images are scaled down, preserving aspect ratio |
| Exported PNG | 8 MiB | Saving fails if encoding exceeds the budget |
| Undo history | 512 steps | A new step evicts the oldest retained step |

At the segment limit, the editor reports "This drawing is full. Remove a
mark before adding another." Delete a mark or undo before drawing again.
Export also validates mark counts, segment counts, geometry, and positions
against the sheet before producing a PNG.

These limits come from
[geometry.rs](../../crates/ev-view/src/annotation/geometry.rs) and
[annotation.rs](../../crates/ev-view/src/annotation.rs). Image upload
preparation is a separate step described in [Documents](documents.md#images).

## Apply, cancel, or close

Click **Apply** to save. It is disabled when no marks exist and while saving.
The viewer exports a PNG on a background executor and updates the chip's
image, thumbnail, and byte size only after the save succeeds. A successful
save also closes the preview.

For an existing session, saving uploads a new blob, a stored image on the
server. Editing a pending attachment replaces that chip in place without
adding a second chip. Editing an image from a sent message instead adds a
new chip to the composer; the sent message keeps its original image. Before
a new session exists, **Apply** keeps the drawn bytes locally for upload
when you submit the session's first message.

Closing and canceling differ for a canvas:

| Action | Blank canvas with no saved image | Canvas with a saved image | Ordinary image markup |
| --- | --- | --- | --- |
| **Apply** with marks | Save into its chip | Replace its chip's saved image | Replace the pending chip, or add a copy of a sent image |
| **Cancel** | Discard new marks and remove the chip | Discard new marks and keep the saved chip | Discard new marks and keep the source image |
| Click the dimmed backdrop with marks | Apply and close on success | Apply and close on success | Discard new marks and close |
| Click the dimmed backdrop without marks | Remove the blank chip and close | Keep the saved chip and close | Keep the source image and close |

Escape follows the key table: while typing, it finishes the label; otherwise
it cancels a drag, clears a selection, or cancels the editor. It does not
apply a canvas as a backdrop click does.

A failed save keeps the editor and marks open, shows the reason over the
drawing area, and leaves the original attachment unchanged. Correct the
problem and click **Apply** again, or click **Cancel**. Canceling a save
prevents its late completion from replacing a reopened editor. A backdrop
click waits for an in-flight canvas save rather than starting another one.

Implementation: [annotating.rs](../../crates/ev-view/src/session/annotating.rs)
and [attaching.rs](../../crates/ev-view/src/session/attaching.rs).

## Pitfalls and invariants

- Finish or cancel markup before sending a message. An open editor blocks
  sending even when it holds no marks, and an unapplied blank canvas cannot
  be sent as an attachment.
- Closing a canvas through its backdrop saves marks; **Cancel** discards
  them. A saved canvas chip remains attached after cancellation.
- Applying markup creates a flattened PNG, not an editable drawing document
  or an overwrite of a sent image.
- The viewer asks you to finish or cancel annotations before quitting when
  an editor holds marks or a save is in flight; see
  [root.rs](../../crates/ev-view/src/root.rs).

Headless tests cover drawing tools, selection, labels, undo, zoom, and pan
in [tests.rs](../../crates/ev-view/src/annotation/tests.rs). Save, retry,
cancellation, canvas chips, and first-message behavior are covered in
[annotating_tests.rs](../../crates/ev-view/src/session/annotating_tests.rs).
