# Documents

The ev viewer draws Markdown itself. An agent's answer in the feed, a
`README.md` you open from the session's workspace, and a plan document all
go through the same renderer, which also draws Mermaid diagrams and SVG
pictures in place. The viewer can open a text file of the session's
workspace, show a Markdown file as a rendered preview, and edit and save
it.

To try it, open a session, press `cmd-p`, and pick a Markdown file. The
file opens in the Vim editor. Select **Edit**, **Split**, or **Preview** in
the file header. Split shows the editor and its rendered draft together,
side by side when there is room and stacked in a narrow window. Their scroll
positions are independent, and Find follows the focused surface.

Press `cmd-shift-v` to open or focus a separate read-only companion preview.
Move it beside the session or editor to keep it visible. Press the shortcut
in the companion to return to its editor. A companion can remain open and
follow saved changes after the editor closes. Closing a modified editor asks
whether to save, discard the draft, or cancel.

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
| An `svg` fence of at most 40 lines | A picture; longer fences stay code |
| YAML front matter at the top of a file | A metadata block (file preview only) |
| `![alt](source)` | A supported workspace image in the file preview; its alt text in a feed message |

Front matter in a file preview shows one row per top-level `key: value`.
Indented values and list items are joined on that row, which is cut to fit
the column. If the top-level lines are not fields, the preview shows a
bounded YAML source excerpt instead. Use Edit for the full text.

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

A Mermaid fence that does not parse shows its source with the reason. [Diagrams](../diagrams.md) describes the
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

The read-only preview is available for `.md` and `.markdown` files. A
Markdown link in an answer opens a file tab in Preview; files opened from
the picker or file tree start in Edit. In-tab Preview and Split can render the editor's text, including unsaved
edits.

A visible companion checks the session server for saved changes, whether an
agent tool, a script, or another editor wrote them. It follows the latest
version at that path, not every intermediate write. The companion can show
unsaved editor text; when the file changes on disk, it shows the saved file
and keeps the editor draft. If a read fails, it keeps the last rendering.
Hidden companions stop checking. A pod's files are visible only after they
sync back to the server.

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

A workspace image source resolves against the document's folder. For
`docs/help/readme.md`, `../images/a.png` reads `docs/images/a.png`.
Percent-encoding is decoded once; a query or fragment is ignored. The read
goes to the server and session that supplied the document. The resolved path
must stay inside the workspace, and the server refuses symlinks beneath it.

The preview supports PNG, JPEG, GIF, and WebP workspace images. HTTP(S)
URLs, absolute paths, paths that escape the workspace, and other unsupported
sources remain as alt text; the viewer does not download web images. A failed
workspace read shows the alt text, a reason, and **Retry**. Each read is
limited to 8 MiB; the picture store retains up to 32 MiB of workspace image
encodings, with separate budgets for decoded pixels and textures.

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

Each file opens in its own tab. Reopening the same file shows its existing
tab; you can open another file while a draft is unsaved. A path containing
`..` can open a separate tab from an equivalent-looking path because the
server resolves symlinks before applying `..`.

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
| Another client controls the session | **Take control to save**; after control is granted, Desk retries the same save |
| Closing with unsaved edits | **Save**, **Discard draft**, **Cancel** |

The editor opens UTF-8 text files of at most 2.5 MiB on updated servers.
Binary files and larger files do not open. Update both Desk and the server
for large files: older servers enforce a lower file size limit, and older
clients can reject large responses that contain both working text and Git HEAD.
The editor does not show changed-line marks when either version exceeds 2 MiB.

## For contributors

- [Markdown rows](../../crates/ev-live/src/row/markdown.rs) and
  [document derivation](../../crates/ev-live/src/row/document.rs) parse
  Markdown and enforce preview limits.
- [Markdown preview](../../crates/ev-desk/src/md_preview.rs) and
  [image sources](../../crates/ev-desk/src/md_preview/images.rs) prepare
  and display previews and workspace images.
- [File tabs](../../crates/ev-desk/src/file_tabs.rs) host the editor and
  preview. [ev-edit](../../crates/ev-edit/src/) implements the editor and
  its Vim commands.
- [Server file operations](../../crates/ev-session/src/files.rs) handle
  file reads and versioned saves.
