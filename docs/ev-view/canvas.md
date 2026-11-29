# Canvas

The canvas lets you draw on an image, or on a blank white sheet, before
you send it to a session. Use it to point at a part of a screenshot,
sketch a layout, or write a label next to the thing you mean. The result
is an ordinary image attachment on your next message.

To mark up a screenshot: paste it into the message box, click its chip
above the box, drag an arrow over the image, and click **Apply**. To start
from nothing, click the pencil (**Draw a canvas**) in the message box
footer. See [Composer](composer.md) for attachments in general.

## How the result is attached

The canvas never changes an image that is already part of the session. It
produces a new image and puts it in the row of attachment chips above the
message box.

| You opened | Apply does | Cancel does |
| --- | --- | --- |
| A chip that is not sent yet | Replaces that chip's image with the marked one | Leaves the chip as it was |
| An image already in the transcript | Adds a new chip with the marked copy, under the same name | Adds nothing |
| A blank sheet (**Draw a canvas**) | Turns the `Canvas N` chip into the drawing | Removes the chip |

**Apply** flattens the marks into the image and uploads it to the
session's server. The canvas does not write a file on your Mac. While you
compose the first message of a new session, the image stays in the viewer
and uploads when you send the message.

**Apply** is available only when at least one mark exists; applying an
empty drawing closes the canvas like **Cancel**. If the upload fails, the
canvas stays open with `Could not save the annotation: ...`, and you can
click **Apply** again.

A blank sheet is white. Its size follows the window: two pixels per point
of the space the preview leaves, between 640 and 2048 pixels on each side.

## Tools

Opening an image preview starts the canvas with the Arrow tool, red ink,
and the medium stroke. The toolbar has two rows: tools with undo and redo,
then colors, stroke weights, **Cancel**, and **Apply**.

| Tool | Key | What a drag or click does |
| --- | --- | --- |
| Select and move | `v` | Click a mark to select it, drag it to move it, drag a corner handle to resize it |
| Arrow | `a` | Drag from tail to head |
| Rectangle | `r` | Drag between opposite corners |
| Ellipse | `e` | Drag between opposite corners of its box |
| Line | `l` | Drag from one end to the other |
| Draw freehand | `p` | Drag to draw a stroke |
| Text | `t` | Click where the label starts, then type |

Colors are red, blue, yellow, green, and black. Choosing a color or a
weight while a mark is selected restyles that mark.

| Stroke | Key | Width in image pixels | Label size in image pixels |
| --- | --- | --- | --- |
| Thin | `1` | 2 | 16 |
| Medium | `2` | 4 | 32 |
| Thick | `3` | 8 | 64 |

## Labels

Press `t` or choose **Text**, then click the image and type or paste.
The text appears where you clicked, in a box drawn in the label's own
ink, size and font at the image's zoom; near the right or bottom edge the
box moves in, as the placed label will. New labels use the current ink
and text size, and choosing another ink or size while you type restyles
the label. Shift-Enter inserts a line break.

Enter or Cmd-Enter places the label, and so does a click elsewhere on the
image or choosing another tool. Escape discards it and keeps the drawing
as it was. A label with no text leaves no mark. Changing only the ink or
size of a label you reopened is an edit too, with its own undo step.

While an input method is composing (marked text, as when typing Chinese
or Japanese), a click elsewhere on the image or on another tool does not
cut the text short: the label stays open with the keyboard, and it is
placed as soon as you commit or cancel the composition.

With **Text** active, click a label to edit it in place. To move it,
switch to **Select** and drag. To remove it, select it and press Delete,
or edit it and delete its text. After you finish editing, each label
addition, move, or edit is one undo step. Labels can contain up to 512
UTF-8 bytes and fit up to 12 lines.

## Keys and gestures

| Key or gesture | Effect |
| --- | --- |
| `cmd-z` or `ctrl-z` | Undo |
| `cmd-shift-z` or `ctrl-shift-z` | Redo |
| Delete or Backspace | Remove the selected mark |
| Scroll wheel or trackpad | Zoom around the pointer, from 0.25x to 8x |
| Hold Space and drag | Pan the sheet |
| `0` or `f` | Reset zoom and pan to fit |
| Esc | See below |

Esc backs out one level at a time. It discards a label edit,
else closes the brush menu, else abandons a stroke or drag in progress,
else clears the selection, else closes the canvas like **Cancel**. A
click on the dimmed window around the canvas does the same as Esc. A
press that starts on the canvas and ends on the dimmed window is not a
click.

The canvas takes every key while it is open, so viewer shortcuts do not
fire behind it.

## Limits

| Limit | Value |
| --- | --- |
| Source image size | 8 MiB |
| Source image area | 16 million pixels |
| Longest side kept | 2048 pixels; a larger image is scaled down first |
| Marks on one image | 256 |
| Points kept in one freehand stroke | 1024 |
| Drawn segments on one image | 24,000 |
| Label length | 512 bytes |
| Undo steps kept | 512 |
| Smallest box a resize leaves | 8 image pixels |
| Exported PNG size | 8 MiB |

When a drawing reaches the segment limit, the canvas shows `This drawing
is full. Remove a mark before adding another.` An oversized source reports
`Image exceeds 8 MiB; choose a smaller image` or `Image exceeds 16 million
pixels; choose a smaller image`.

Marks are vectors until you click **Apply**: you can move, resize,
restyle, and undo them. After **Apply** they are pixels in the attached
image. Opening that chip again starts a new set of marks on top of the
flattened image.

## For contributors

- [annotation.rs](https://github.com/cirocosta/ev/blob/144c5067db7de602f8f910b010565f7d159c3669/crates/ev-view/src/annotation.rs): the `Editor`
  entity and its `Toolbar`: tools, keys, drags, zoom, undo history, and
  painting.
- [geometry.rs](https://github.com/cirocosta/ev/blob/144c5067db7de602f8f910b010565f7d159c3669/crates/ev-view/src/annotation/geometry.rs): shapes,
  tools, colors, weights, the limits above, and `Source::export`, which
  rasterizes the marks onto the image.
- [text.rs](https://github.com/cirocosta/ev/blob/144c5067db7de602f8f910b010565f7d159c3669/crates/ev-view/src/annotation/text.rs): label
  measurement and rendering.
- [annotating.rs](https://github.com/cirocosta/ev/blob/144c5067db7de602f8f910b010565f7d159c3669/crates/ev-view/src/session/annotating.rs): how a
  session view opens the canvas, starts a blank sheet, uploads the result,
  and replaces or adds the chip.
- [attaching.rs](https://github.com/cirocosta/ev/blob/144c5067db7de602f8f910b010565f7d159c3669/crates/ev-view/src/session/attaching.rs): the
  attachment chips and the image preview that hosts the canvas.
- [images.rs](https://github.com/cirocosta/ev/blob/144c5067db7de602f8f910b010565f7d159c3669/crates/ev-view-document/src/images.rs): how an image
  is scaled and encoded before upload.
