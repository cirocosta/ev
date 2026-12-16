# Canvas

The canvas lets you draw on an image or a blank white sheet before you
send it to a session. The result is an image attachment in the composer.
See [Composer](composer.md) for attachments in general.

To annotate a ready image chip, click its pencil, draw, and click
**Apply**. To annotate an image in the transcript, open its preview and
choose **Annotate**. In an established session, enter `/draw` to open a
blank sheet.

## How the result is attached

| You opened | Apply or attach does | Cancel does |
| --- | --- | --- |
| An unsent image chip | Replaces the chip's image after the result is ready | Leaves the chip as it was |
| A transcript image | Adds a marked copy to the composer that opened the preview | Adds nothing |
| A blank sheet | Adds a `Drawing.png` chip | Adds nothing |

The original stored image is not changed. A transcript copy is named
`<stem>-annotated.png`. The canvas flattens the marks into a PNG and
uploads it to the session's server without writing a file on the Mac.
When annotating a local image for a new session's first message, the
result stays in the viewer until it is sent. A blank sheet is available
in an established session and exports at 1024 by 640 pixels.

The attach or apply button is disabled until a mark exists. If an upload
fails, the canvas stays open and **Retry** sends the drawing again.

## Tools

The canvas starts with Arrow, red ink, and the medium stroke. Choose a
color or stroke weight from the toolbar for the next mark.

| Tool | Key | Action |
| --- | --- | --- |
| Select | `v` | Click a mark to select it; drag a label to move it |
| Arrow | `a` | Drag from tail to head |
| Rectangle | `r` | Drag between opposite corners |
| Ellipse | `e` | Drag between opposite corners of its box |
| Line | `l` | Drag from one end to the other |
| Freehand | `p` | Drag to draw a stroke |
| Text | `t` | Click where the label starts, then type |

The ink choices are red, orange, yellow, green, teal, blue, purple,
pink, black, and white. Thin, Medium, and Thick strokes are 2.5, 5, and
9 image pixels wide; their label sizes are 16, 32, and 64 pixels.

## Labels

Choose **Text**, click the image, then type or paste. Shift-Enter inserts
a line break. Enter, Cmd-Enter, a click elsewhere on the image, or a
different tool places the label. Escape discards the edit. An empty new
label leaves no mark. Choosing another ink or size while editing changes
the label.

With **Text** active, click a label to edit it. To move it, choose
**Select** and drag it. To remove a label, select it and press Delete, or
edit it and delete its text. Each addition, move, or edit is an undo
step. Labels hold at most 512 UTF-8 bytes and 12 lines.

While an input method is composing, clicking elsewhere or choosing a
different tool waits for the composition to be committed or canceled
before placing the label.

## Keys and gestures

| Key | Effect |
| --- | --- |
| Cmd-Z | Undo |
| Cmd-Shift-Z | Redo |
| Delete or Backspace | Remove the selected mark |
| Esc | Back out one level |

Esc discards a label edit, closes the brush menu, abandons a stroke or
drag, clears the selection, or closes the canvas, in that order. A click
on the dimmed window around the canvas does the same. Viewer shortcuts
do not fire behind the open canvas.

## Limits

| Limit | Value |
| --- | --- |
| Source image size | 8 MiB |
| Source image area | 16 million pixels |
| Longest side kept | 2048 pixels; larger images are scaled down |
| Marks on one image | 256 |
| Points in one freehand stroke | 1024 |
| Drawn segments on one image | 24,000, including up to 8192 freehand segments |
| Label length | 512 bytes and 12 lines |
| Undo steps kept | 256 |
| Exported PNG size | 8 MiB |

When the drawing is full, delete or undo a mark to draw another. You can undo or delete marks, and move or edit labels, before you apply
or attach the image. Afterward the marks are pixels in the result;
reopening it starts a new set of marks on top.

## For contributors

- [canvas.rs](../../crates/ev-desk/src/canvas.rs): canvas state, input,
  selection, history, and presentation.
- [canvas_ops.rs](../../crates/ev-desk/src/canvas_ops.rs): destinations,
  export, uploads, and attachment ownership.
- [text.rs](../../crates/ev-desk/src/canvas/text.rs) and
  [freehand.rs](../../crates/ev-desk/src/canvas/freehand.rs): label and
  freehand limits and geometry.
- [decode.rs](../../crates/ev-raster/src/decode.rs): source image limits.
