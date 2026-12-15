# Documents

The ev viewer draws Markdown itself. An agent's answer in the feed, a
`README.md` you open from the session's workspace, and a plan document all
go through the same renderer, which also draws Mermaid diagrams and SVG
pictures in place. The viewer can open a text file of the session's
workspace, show a Markdown file as a rendered preview, and edit and save
it.

To try it, open a session, press `cmd-p`, and pick a Markdown file. The
file opens in the Vim editor. Press `cmd-shift-v` to open or focus a
separate read-only preview tab. Drag it into a pane beside the session tab
to watch saved changes while you keep chatting. Put it beside the editor
instead to see unsaved edits render while you type. Press `cmd-shift-v` in
the preview to return to its editor, or choose **Open Preview** from the
command palette in either tab. See [Commands](commands.md) for the
default shortcuts.

Closing the editor leaves the preview open in its pane. If you close a
modified editor, **Save** writes the draft, **Discard draft** drops it,
and **Cancel** keeps both tabs and the draft. You don't need to keep the
editor open to see saved changes.

Files are read and written by the ev server that owns the session, in that
session's workspace. The viewer never opens a path on your Mac.

## What Markdown shows

| Markdown | Drawn as |
| --- | --- |
| Paragraphs, headings, lists, block quotes, rules | Text blocks |
| Bold, italic, strikethrough, inline code | Styled text |
| Tables | A table sized to the column, with links in cells |
| Fenced code | A code block; known languages are highlighted in the file preview |
| A closed `mermaid` fence | A diagram |
| A closed `svg` fence | A picture |
| YAML front matter at the top of a file | A metadata block (file preview only) |
| `![alt](source)` | The image in the file preview; its alt text in a feed message |

In a file preview, Mermaid diagrams and SVG pictures can use the pane's
full width minus a small gutter. Prose and the fence's source stay in the
reading column. Smaller drawings are not enlarged to fill the pane.

A ready Mermaid diagram has no frame. Its `mermaid` label and its **Fit**,
**Source** and **Expand** actions show above it only while the pointer is on
the diagram, or while Tab has moved focus to one of the actions; their space
stays reserved, so nothing moves. Scroll sideways or pinch on a diagram, in
an answer or in the file preview, to pan and zoom it. **Fit** restores the
initial view. Very wide diagrams can still scroll sideways at that size.
Without a pointer, Tab to one of its actions and press the
arrow keys: Left and Right pan a drawing wider than its space by 240
points, and Up and Down pan one that is zoomed taller than it. An arrow
that cannot move the drawing does what it would do anywhere else.
**Source** shows the fence's text and **Diagram** switches back. Click a
diagram or press **Expand** to expand it over the window. There the drawing
pans and zooms across the whole window: the arrow keys pan it, Home or a
double click fits it again, and Esc or a click on the dimmed area around
the drawing closes it. A picture sits on a panel with its
`svg` label and a **Source** switch, and shows at most 600 points tall.

While an answer streams, a `mermaid` or `svg` fence stays a code block
until its closing fence arrives. A Mermaid fence that does not parse shows
its source with the reason. [Diagrams](../diagrams.md) describes the
rendering crates and which Mermaid and SVG features they accept.

## Links

A click on a link does one of four things, decided by its destination.

| Destination | Click |
| --- | --- |
| `http:`, `https:`, `mailto:` | Opens in your browser or mail app |
| `#heading` in a file preview | Scrolls to that heading |
| A path without a scheme, such as `docs/guide.md`, in a feed message | Opens that file of the session's workspace in the viewer; a Markdown file opens as a preview |
| `ev:ref/...` in a feed message | Opens the shell run that the agent cites; hovering shows the command |

Other schemes, such as `file:` or `javascript:`, are never handed to the
operating system. The link text still shows. In a file preview, only web,
mail, and `#heading` links respond to a click.

## The file preview

The read-only preview is available for `.md` and `.markdown` files.
Following a Markdown link opens its companion tab. The visible tab checks the
session server for saved changes, whether an agent tool, a script, or
another editor wrote them. It follows the latest version at that path,
not every intermediate write. After a file of at least 1 MiB stays unchanged,
the preview checks it about once per second to reduce server work; after a
change it checks more often again. An older server must be updated to follow
saved changes; the preview keeps the last rendering until then. A pod's files
are visible only after they sync back to the server.

The preview shows unsaved typing in ev until the file changes on disk.
Then it shows the saved file and leaves the editor draft untouched. If
reading fails, the preview keeps the last rendering and says it isn't
current. Closing either tab leaves the other open. Preview tabs do not
restore after restarting the viewer.

The preview refuses a document it cannot draw cheaply and shows `Preview
unavailable: <reason>. Use Edit.`

| Limit | Value |
| --- | --- |
| Document size | 2.5 MiB |
| Lines | 40,000 |
| Nesting | 32 levels |
| Mermaid diagrams | 500; each at most 16 KiB and 768 structural marks (newlines, `;`, `-`, `[`, `(`, `{`) |
| List | 1,280 items |
| Table | 1,280 body rows, 16 columns |
| List, table, or block quote | 160 KiB of parsed content, including formatting overhead |
| Individual paragraph, list item, table row, or ordinary code block | 16 KiB of parsed content |
| Images loaded | 8 |

A Mermaid diagram over its byte or mark limit shows its source instead;
the rest of the document remains available. Diagram source views show at
most 8 KiB and 128 lines, with an excerpt notice when shortened. Use Edit
for the complete source. The document size, line, and nesting limits still
apply, including when you increase the diagram budgets.

Override Mermaid limits in the viewer machine's `$EV_HOME/settings.json`
(`~/.ev/settings.json` by default):

```json
{
  "preview": {
    "max_mermaid_diagrams": 500,
    "max_mermaid_bytes": 16384,
    "max_mermaid_marks": 768
  }
}
```

Omitted keys keep their defaults. Values must be nonnegative integers.
A diagram count of zero refuses documents containing Mermaid fences;
zero bytes or marks uses source fallback for diagrams exceeding that
budget. Invalid preview settings show a preview error. These settings are
read in the background each time a preview is created: close and reopen
the preview after changing them. They affect
file previews, including remote files, rather than conversation diagrams.

### Image sources

An image in a previewed document comes from one of two places.

```mermaid
flowchart TD
    I["Image source"] --> Q{"Has a scheme?"}
    Q -->|"http or https"| W["Viewer downloads it from the public internet"]
    Q -->|"other scheme"| X["Refused"]
    Q -->|"no"| R["Resolved against the document's folder"]
    R --> S["Session's server reads it from the workspace"]
```

A relative source is resolved against the folder of the document. For
`docs/help/readme.md`, the source `../images/a.png` reads
`docs/images/a.png`. Percent-encoding is decoded once, and a query or
fragment is ignored. The request goes to the same server and session that
supplied the document, or to the same skill when the document belongs to a
skill.

| Source | Result |
| --- | --- |
| Starts with `/` | `Image paths must be document-relative` |
| Climbs above the workspace root with `..` | `Image escapes the document root` |
| Contains a backslash, a colon in a path, a control character, or starts with `//` | `Invalid image path` |
| `file:`, `data:`, or another scheme; a URL with a user name or password | `Only HTTP(S) and document-relative images are supported` |

The viewer downloads an `http` or `https` image itself, from your Mac,
as soon as the preview draws: opening a preview of a document you do not
trust tells the image's host your address. It
resolves the host first and refuses any address that is not public
(loopback, private, link-local, and similar ranges), so a document cannot
make the viewer fetch from your local network. It follows at most 5
redirects, checks each one the same way, uses no proxy, and gives up after
15 seconds.

| Image limit | Value |
| --- | --- |
| One image, downloaded or read | 8 MiB |
| Decoded images kept per document | 32 MiB |
| Server-side formats | PNG, JPEG, GIF, WebP |

## The file editor

The editor is a text view with a small set of Vim commands. It opens in
NORMAL mode: press `i` to type, and Esc to return. The footer shows the
mode, the cursor position as `Ln 12, Col 4`, and `Modified` when the text
differs from the saved file. Lines changed since the Git `HEAD` commit are
marked beside the line numbers.

### Open a file

| From | How |
| --- | --- |
| The file picker | `cmd-p` (**Open File**) |
| The workspace file list | `cmd-e` (**Toggle Files**) or `/files` |
| An answer | Click a file link |

One file is open per session. With unsaved edits, opening another file is
refused: `Save or explicitly discard the open draft before opening another
file`.

### Edit

Prefix a motion with a count to repeat it. For example, `2f,` finds the
second comma on the line and `dt,` deletes up to the next comma.

| Keys | Effect |
| --- | --- |
| `i` `a` `I` `A` `o` `O` | Enter INSERT mode at the usual Vim positions |
| `h` `j` `k` `l`, `w` `b` `e`, `0` `^` `$`, `gg` `G` | Move by character, line, word, or file |
| `f{char}` `F{char}` | Find a printable character forward or backward on the current line |
| `t{char}` `T{char}` | Stop just before or after the target, respectively |
| `;` `,` | Repeat the last character find in the same or opposite direction |
| `{` `}` | Move to the previous or next paragraph boundary at an empty line |
| `%` | Match the first bracket at or after the cursor on the line. The match respects character literals and double-quoted strings within a line. A count jumps to that percentage of the file. |
| `ctrl-e` `ctrl-y` | Scroll down or up by one line, or by a count. The cursor moves only if it would leave the viewport. |
| `ctrl-d` `ctrl-u` | Move the viewport and cursor down or up by half a screen. A count sets the step for both keys until the viewport height changes. |
| `d` `c` `y` with a motion, `dd` `cc` `yy` | Delete, change, yank |
| `x` `s` `D` `C` `S` `J` `r` | Single-key edits |
| `p` `P` | Paste from the system clipboard, where yanked and deleted text goes |
| `v` `V` `ctrl-v` | VISUAL, VISUAL LINE, VISUAL BLOCK |
| `u`, `ctrl-r` | Undo, redo |
| `/`, then `n` `N` | Search, next and previous match |
| `kj` typed within 200 ms in INSERT mode | Return to NORMAL mode, like Esc |
| Arrows, `alt-left` `alt-right`, `cmd-left` `cmd-right`, `cmd-up` `cmd-down` | Move by character, word, line end, document end; add Shift to select (not with `cmd-up` and `cmd-down`) |
| `cmd-c` `cmd-x` `cmd-v` `cmd-a` `cmd-z` | Copy, cut, paste, select all, undo |

### Save and close

| Keys | Effect |
| --- | --- |
| `cmd-s`, `:w`, or Enter in NORMAL mode | Save |
| `:q` | Close; refused with unsaved edits |
| `:wq` or `:x` | Save, then close |
| `:q!` | Close and discard unsaved edits |

**`:q!` and the Discard draft button drop your unsaved edits. Nothing
keeps a copy.**

A save sends the whole text with the version the server reported when the
file was loaded. The server rejects the save when the file changed on disk
since then, so your save cannot silently overwrite the agent's edit, and
the agent's edit cannot silently be lost. After a failed save the draft
stays in the editor, and the notice names what to do:

| Situation | Controls offered |
| --- | --- |
| The file changed on disk, or the outcome is unknown | **Copy draft**, **Reload from disk** |
| Another client controls the session | **Take control to save** |
| Closing with unsaved edits | **Save**, **Discard draft**, **Cancel** |

The editor opens UTF-8 text files of at most 2.5 MiB on updated servers.
Binary files and larger files do not open. Update both Desk and the server
for large files: older servers enforce a lower file size limit, and older
clients can reject large responses that contain both working text and Git HEAD.
The editor does not show changed-line marks when either version exceeds 2 MiB.

## For contributors

- [markdown.rs](https://github.com/cirocosta/ev/blob/144c5067db7de602f8f910b010565f7d159c3669/crates/ev-view-document/src/markdown.rs): the parser
  from Markdown to `Block` values, link classification, and block
  rendering. Tables, images, HTML tables, and front matter are in its
  submodules.
- [diagram.rs](https://github.com/cirocosta/ev/blob/144c5067db7de602f8f910b010565f7d159c3669/crates/ev-view-document/src/diagram.rs) and
  [svg.rs](https://github.com/cirocosta/ev/blob/144c5067db7de602f8f910b010565f7d159c3669/crates/ev-view-document/src/svg.rs): Mermaid layout and
  SVG rasterization on workers, with their caches.
- [file_preview.rs](https://github.com/cirocosta/ev/blob/144c5067db7de602f8f910b010565f7d159c3669/crates/ev-view-document/src/file_preview.rs):
  the preview entity and its limits.
- [resources.rs](https://github.com/cirocosta/ev/blob/144c5067db7de602f8f910b010565f7d159c3669/crates/ev-view-document/src/file_preview/resources.rs)
  and [web.rs](https://github.com/cirocosta/ev/blob/144c5067db7de602f8f910b010565f7d159c3669/crates/ev-view-document/src/file_preview/web.rs):
  image source resolution and the public-only downloader.
- [images.rs](https://github.com/cirocosta/ev/blob/144c5067db7de602f8f910b010565f7d159c3669/crates/ev-view-document/src/images.rs): decoding and
  scaling of attached and previewed images.
- [file_editor.rs](https://github.com/cirocosta/ev/blob/144c5067db7de602f8f910b010565f7d159c3669/crates/ev-view-editor/src/file_editor.rs): the
  editor entity and its key bindings;
  [commands.rs](https://github.com/cirocosta/ev/blob/144c5067db7de602f8f910b010565f7d159c3669/crates/ev-view-editor/src/file_editor/buffer/commands.rs)
  holds the Vim grammar.
- [files.rs](https://github.com/cirocosta/ev/blob/144c5067db7de602f8f910b010565f7d159c3669/crates/ev-view/src/session/files.rs): opening, loading,
  saving, and closing a file for a session, and every notice quoted above.
- [files.rs](../../crates/ev-session/src/files.rs): the server side of
  file reads and versioned saves.
