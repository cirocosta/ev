# The canvas and markup

This page explains how you draw on an image or on a blank sheet: the pencil in
the composer footer, the tools and their keys, how a label is set, what the
editor refuses, and what a save produces. Read [Composer](composer.md) for the
box the pencil sits in, and [Feed](feed.md) for how a sent image appears.

One editor draws both.
[annotation.rs](../../crates/ev-view/src/annotation.rs) holds `Editor`, a
surface over one image that the window paints and the export rasterizes;
[annotation/geometry.rs](../../crates/ev-view/src/annotation/geometry.rs)
holds the `Shape` model, its limits, and the PNG export;
[annotation/text.rs](../../crates/ev-view/src/annotation/text.rs) holds the
bundled face that measures and sets labels. A blank sheet is that editor over
a white image, so both share every tool, limit, and save path.

## The pencil

`metadata` in [composer.rs](../../crates/ev-view/src/composer.rs) puts a pencil
in the footer through `footer_action("composer-draw", ...)`, with the tooltip
"Draw a canvas". Its click is `composer_draw` in
[session/composing.rs](../../crates/ev-view/src/session/composing.rs), which
calls `start_canvas`. A fork prompt is literal text, so it gets no pencil.

`start_canvas` in
[session/annotating.rs](../../crates/ev-view/src/session/annotating.rs) opens
nothing while a preview, a markup, or a submit holds the session, while the
composer is hidden, in a fork prompt or closed session, or while a new
session's first message is in flight. Completion checks the same admission
rules, the originating session and server, and whether another preview opened
in the meantime. Submitting the first message invalidates a pending build.

`canvas_size` sizes the sheet from the window: the viewport less the preview's
margins (96 points across, 120 down), doubled so the sheet shows at about its
own scale, then each side clamped to 640..2048 image pixels. A small window
still gets a 640 by 640 sheet. The sheet is white and opaque.

The sheet is built off the UI thread from a blank `Source`: its PNG export, the
prepared image, and a texture. That same export is the chip's thumbnail and
size, so the chip exists before the first mark does.

`canvas_ready` adds the chip, names it `Canvas 1` (then `Canvas 2` and so on),
marks it as a canvas in `Upload::Local` with `applied` clear, and opens the
preview on it. The preview overlay starts the editor on the chip's image with
the arrow tool and red ink, and focuses it.

## The sheet

The preview's caption reads `Canvas 1 · 2048×1360 · 5 KB`: the chip's name,
the sheet's pixel size, and the bytes it holds. While the editor is open, the
toolbar sits in that row where Close otherwise does, and the whole sheet shows
at fit zoom.

A press in the letterbox around the sheet draws nothing: only the sheet's own
rect starts a mark, and a stroke that leaves it clamps to its edge.

## Tools

Seven buttons pick a tool, in the order below.

| Tool | Key | Draws |
|---|---|---|
| Select | `V` | nothing; selects, moves, and resizes |
| Arrow | `A` | a line with a head at its end |
| Rectangle | `R` | a box between the press and the release |
| Ellipse | `E` | an ellipse in that box, as a polygon of 48 to 512 sides |
| Line | `L` | one straight line |
| Freehand | `P` | the points the pointer passed, 1.5 pixels apart or more |
| Text | `T` | a label, set from the keyboard |

A press starts a mark, the drag sets its far end, and the release keeps it if
it is valid: an arrow, line, rectangle, or ellipse needs a pixel of length or
size, and a freehand stroke needs two points. A mark of no size is dropped
without a word. An ellipse costs one segment per two pixels of its sides, so a
large one stays round and a small one stays cheap.

Select picks the newest mark under the pointer, within 6 points of a stroke;
a label is hit anywhere in its box. A drag moves it, clamped so it stays on the
sheet. A press on a corner handle resizes it about the opposite corner and
leaves it at least 8 pixels wide and high; a label resized that way scales its
font with the height and measures its width again.

The five colors are red, blue, yellow, green, and black. The three weights are
thin (2 pixels), medium (4), and thick (8). Picking a color or weight while a
mark is selected restyles that mark as one undoable step.

## Keys

The editor owns every key while it is focused.

| Key | Effect |
|---|---|
| `V` `A` `R` `E` `L` `P` `T` | pick a tool |
| `1` `2` `3` | thin, medium, thick |
| wheel | zoom about the pointer |
| `Space` and drag | pan the sheet |
| `0` or `F` | fit: zoom 1, no pan |
| `Delete` or `Backspace` | remove the selected mark |
| `Cmd-Z`, `Ctrl-Z` | undo |
| `Cmd-Shift-Z`, `Ctrl-Shift-Z` | redo |
| `Esc` | cancel the stroke in progress, then drop the selection, then cancel the editor |

A wheel turn changes the zoom by a tenth of its value per line, between a
quarter and eight times the fit. Zoom keeps the image pixel under the pointer
still, pan is clamped to the sheet, and a sheet that fits stays centred. The
cursor is a crosshair, an open hand while space is held, and a closed hand
while a pan drag runs.

Undo keeps the last 512 steps. A new mark clears what redo held. Undo and redo
abandon a drag in flight and drop the selection, because the indices a drag
holds may no longer name the marks it started on.

## Labels

Pick the text tool and press the sheet. A label starts empty at that corner,
with a caret, and the next keys type into it.

- `Enter` or `Esc` finishes it, and so does a press on the sheet elsewhere;
  a press in the letterbox around the sheet starts and finishes nothing.
- `Backspace` takes the last character.
- A key with control, option, command, or function held stays a shortcut, so
  shift alone types a capital. Keys arrive as typed characters: there is no
  composition, so an input method is not used and composed text does not
  reach a label.
- An empty label leaves no mark. A typed one becomes one undoable step.
- One label is one line: a line break is not a character it accepts.

A label sets in the bundled IBM Plex Sans, the face the rest of the viewer
uses, at 8 pixels per weight unit: 16, 32, or 64 pixels for thin, medium, or
thick. Its width is the sum of that face's advances, with no shaping, no
kerning, and no fallback, and a character the face lacks advances by zero. The
export sets the same family from the same bundled files through `usvg`, and
escapes the five XML characters, so a label that contains `<` or `&` sets
literally. Ordinary spaces are preserved. Export crops to glyph ink and its
antialias fringe, not the selection box, so overhanging accents remain visible
unless the sheet itself clips them.

Both the screen and exported PNG draw marks in creation order: a later stroke
covers an earlier label. Consecutive strokes share a paint run, with shaped
label layers between runs. The selection sits above the marks. Zoomed strokes,
labels, and selection stay clipped to the drawing viewport.

## Limits

| Limit | Value | What happens past it |
|---|---|---|
| marks on one sheet | 256 | a press starts nothing |
| drawn segments | 24,000 | the stroke is dropped with "This drawing is full. Remove a mark before adding another." |
| points in one freehand stroke | 1,024 | later points are not kept |
| bytes in one label | 512 | later characters are not typed |
| side of a new canvas | 640 to 2048 pixels | the sheet is clamped |
| source image | 8 MiB, 16 million pixels | the image is refused |
| exported PNG | 8 MiB | the save fails |
| steps undo keeps | 512 | the oldest step is dropped |

A resize that would exceed the segment limit keeps the last valid size and
shows the drawing-full error. Undo remains available after deleting the final
mark.

The export checks the sheet again and refuses with "Too many annotations;
remove a mark and retry", "The drawing holds too many strokes; remove a mark
and retry", or "Annotation is invalid or outside the image; redraw it and
retry". An image larger than 2048 pixels on its longest side is scaled down
when it is decoded, so a markup never works on more pixels than that.

## What a save produces

A canvas chip starts as a blank export; only Apply moves it on:

```mermaid
flowchart LR
    blank["Local: the blank export"] -->|"Apply, session exists"| ready["Ready: the drawn blob"]
    blank -->|"Apply, new session"| local["Local: the drawn bytes, applied"]
    blank -->|"Cancel, or close with no marks"| gone["dropped with the chip"]
```

Apply exports the sheet to a PNG on the background executor: the source
pixels, the marks in order, and a text layer for the labels, composited
straight onto the pixels. `session/annotating.rs` opens with the rule that
governs the rest: a markup save is a new blob, never a mutation of a sent
image.

For a session that already exists, `save_markup` uploads those bytes as a new
blob and `commit_markup` swaps the chip's bytes, thumbnail, size, and state in
place: the chip stays the same drawing, and no second chip appears. A sent
image keeps its own blob; opening one from the transcript and drawing on it
adds a new attachment for the drawn version instead of editing that message.

A new session has no server to upload to yet, so the save stays local: the chip
keeps `Upload::Local` with its drawn bytes, is marked `applied`, and uploads
with the session. Until a canvas is applied its chip holds a blank sheet, so
nothing sends it: `Attaching::ready` refuses an unapplied canvas ("Canvas 1 is
not saved yet. Apply the drawing or remove it."), and `initial_images` refuses
a new session's blank sheet the same way.

Sending is refused while any markup is open ("Finish or cancel the image
annotation before sending"), and quitting the viewer with a drawn or saving
markup asks first ("Finish or cancel image annotations before quitting"). A
blank editor has no drawn marks, though its chip remains local composer work.

A failed save keeps the marks and shows its reason over the drawing viewport,
without changing its size. Apply stays available to try again. Apply flattens the marks into the PNG: reopening
it lets you add marks, but not select or edit marks from the previous save.

## Applying, canceling, closing

Apply is disabled until the sheet holds a mark. The rest differs by what the
markup sits on, in `close_preview` and `free_preview` of
[session/attaching.rs](../../crates/ev-view/src/session/attaching.rs):

- A canvas is the only copy of what you drew, so closing it keeps the
  drawing: a click on the dimmed backdrop runs `close_preview`, which applies a
  sheet that holds marks and drops one that does not.
- An image is still there after the markup closes, so closing or canceling its
  markup discards the marks.
- Cancel discards this editor's new marks, and so does `Esc` after it drops any
  active drag or selection. A never-applied canvas also loses its blank chip.
  A previously applied canvas keeps its chip and saved pixels.

## Testing it

[annotation/tests.rs](../../crates/ev-view/src/annotation/tests.rs)
drives the editor through its window: tools, history, selection, resize, labels,
zoom, pan, the shape cap, and rejection outside the sheet.
[session/annotating_tests.rs](../../crates/ev-view/src/session/annotating_tests.rs)
covers the canvas chip: cancel leaving nothing, Apply uploading the drawn
sheet, a new session's canvas staying local, closing keeping the drawing, and a
blank sheet never riding along with a message.
