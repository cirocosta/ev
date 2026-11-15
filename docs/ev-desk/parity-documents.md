# Parity: documents

Markdown, diagrams and pictures, links, the file preview with its
limits and image sources, and the file editor. How to read the columns
is in [Parity](parity.md). Paths are relative to `crates/`.

What exists: the Markdown to blocks step in `ev-live/src/row/markdown.rs`
(blocks, spans, tables, code, images as alt text, a `Diagram` block for a
closed `mermaid` fence). Nothing draws a block, nothing renders a diagram
or an SVG, no file is loaded or saved, and `ev-desk` does not yet depend
on `ev-mermaid` or `ev-visuals`. The text field in `ev-ui` is a plain
editor with no Vim grammar.

## What Markdown shows

| Scenario | Old behavior | New | Test | Capture | Notes |
| --- | --- | --- | --- | --- | --- |
| Paragraphs, headings, lists, block quotes and rules draw as text blocks | [Documents: What Markdown shows](../ev-view/documents.md#what-markdown-shows) | Model only (`ev-live/src/row/markdown.rs`) | data: `ev-live/tests/markdown.rs` `blocks_and_spans_of_a_table_of_inputs` | None | Nested lists and quotes carry a level |
| Bold, italic, strikethrough and inline code draw as styled text | [Documents: What Markdown shows](../ev-view/documents.md#what-markdown-shows) | Model only (`SpanStyle`) | data: same test | None | |
| Tables draw sized to the column, with links in cells | [Documents: What Markdown shows](../ev-view/documents.md#what-markdown-shows) | Model only (`BlockKind::TableRow`) | data: same test | None | One row per table row; alignment kept |
| Fenced code draws as a code block; known languages are highlighted in the file preview | [Documents: What Markdown shows](../ev-view/documents.md#what-markdown-shows) | Model only (`BlockKind::Code`) | data: `markdown.rs` `a_long_code_block_is_rows_of_at_most_40_lines` | None | No highlighter |
| A closed `mermaid` fence draws as a diagram | [Documents: What Markdown shows](../ev-view/documents.md#what-markdown-shows) | Model only (`BlockKind::Diagram`) | data: `markdown.rs` `blocks_and_spans_of_a_table_of_inputs` | None | The source is never split; nothing lays it out |
| A closed `svg` fence draws as a picture | [Documents: What Markdown shows](../ev-view/documents.md#what-markdown-shows) | Missing | None | None | No SVG block exists |
| YAML front matter at the top of a file shows as a metadata block (preview only) | [Documents: What Markdown shows](../ev-view/documents.md#what-markdown-shows) | Missing | None | None | |
| `![alt](source)` shows the image in the file preview and its alt text in a feed message | [Documents: What Markdown shows](../ev-view/documents.md#what-markdown-shows) | Model only (`BlockKind::Image`) | data: same test | None | The alt text is the row's text |
| A diagram or picture sits on a panel with a label (`mermaid` or `svg`) and a Source switch; Diagram switches back | [Documents: What Markdown shows](../ev-view/documents.md#what-markdown-shows) | Missing | None | None | |
| A click on a diagram expands it over the window; Esc or a click outside closes it | [Documents: What Markdown shows](../ev-view/documents.md#what-markdown-shows) | Missing | None | None | |
| A picture shows at most 600 points tall | [Documents: What Markdown shows](../ev-view/documents.md#what-markdown-shows) | Missing | None | None | |
| While an answer streams, a `mermaid` or `svg` fence stays a code block until its closing fence arrives | [Documents: What Markdown shows](../ev-view/documents.md#what-markdown-shows) | Model only (`ev-live/src/row/stream.rs`) | data: `ev-live/src/row/stream.rs` `a_closed_or_long_fence_is_left_to_the_parser` | None | `svg` has no special case |
| A Mermaid fence that does not parse shows its source with the reason | [Documents: What Markdown shows](../ev-view/documents.md#what-markdown-shows) | Missing | None | None | |
| The Markdown of a plan document and a README renders through the same code as an answer | [Documents](../ev-view/documents.md) | Missing | None | None | Only the answer path exists |

## Links

| Scenario | Old behavior | New | Test | Capture | Notes |
| --- | --- | --- | --- | --- | --- |
| A link carries its text and destination in the span | [Documents: Links](../ev-view/documents.md#links) | Model only (`Span.link`) | data: `markdown.rs` `blocks_and_spans_of_a_table_of_inputs` | None | |
| The pointer is a pointing hand over a link and only there | [Documents: Links](../ev-view/documents.md#links) | In progress | toolkit: `ev-ui/tests/surface_view.rs` `the_cursor_is_the_pointing_hand_over_a_link_hit_and_only_there` | None | The surface reports link hits |
| `http:`, `https:` and `mailto:` links open in the browser or mail app | [Documents: Links](../ev-view/documents.md#links) | Missing | None | None | |
| `#heading` in a file preview scrolls to that heading | [Documents: Links](../ev-view/documents.md#links) | Missing | None | None | |
| A path with no scheme in a feed message opens that file of the session's workspace; a Markdown file opens as a preview | [Documents: Links](../ev-view/documents.md#links) | Missing | None | None | |
| `ev:ref/...` in a feed message opens the shell run the agent cites; hovering shows the command | [Documents: Links](../ev-view/documents.md#links) | Missing | None | None | |
| Other schemes (`file:`, `javascript:`) are never handed to the OS; the link text still shows | [Documents: Links](../ev-view/documents.md#links) | Missing | None | None | |
| In a file preview only web, mail and `#heading` links respond | [Documents: Links](../ev-view/documents.md#links) | Missing | None | None | |

## The file preview

| Scenario | Old behavior | New | Test | Capture | Notes |
| --- | --- | --- | --- | --- | --- |
| The preview is a read-only rendering of the editor's text, unsaved edits included, for `.md` and `.markdown` only | [Documents: The file preview](../ev-view/documents.md#the-file-preview) | Missing | None | None | |
| A Markdown file opens as a preview from a link and in the editor any other way | [Documents: The file preview](../ev-view/documents.md#the-file-preview) | Missing | None | None | |
| A document the preview cannot draw cheaply shows `Preview unavailable: <reason>. Use Edit.` | [Documents: The file preview](../ev-view/documents.md#the-file-preview) | Missing | None | None | |
| Limits: 256 KiB, 4000 lines, 32 levels of nesting | [Documents: The file preview](../ev-view/documents.md#the-file-preview) | Missing | None | None | |
| Limits: 50 Mermaid diagrams, each at most 16 KiB and 768 structural marks | [Documents: The file preview](../ev-view/documents.md#the-file-preview) | Missing | None | None | |
| Limits: a list of 128 items; a table of 128 rows and 16 columns; one other block of 16 KiB; 8 images loaded | [Documents: The file preview](../ev-view/documents.md#the-file-preview) | Missing | None | None | The model cuts a block at 40 lines, a different rule |
| A diagram over its byte or mark limit shows its source; the rest of the document stays | [Documents: The file preview](../ev-view/documents.md#the-file-preview) | Missing | None | None | |
| Diagram source views show at most 8 KiB and 128 lines with an excerpt notice; Edit gives the full source | [Documents: The file preview](../ev-view/documents.md#the-file-preview) | Missing | None | None | |
| `preview.max_mermaid_diagrams`, `max_mermaid_bytes` and `max_mermaid_marks` in `$EV_HOME/settings.json` override the limits; zero count refuses Mermaid documents; values are read each time a preview is created | [Documents: The file preview](../ev-view/documents.md#the-file-preview) | Missing | None | None | The path is known (`Paths::settings`); nothing reads the file |
| Invalid preview settings show a preview error | [Documents: The file preview](../ev-view/documents.md#the-file-preview) | Missing | None | None | |

## Image sources

| Scenario | Old behavior | New | Test | Capture | Notes |
| --- | --- | --- | --- | --- | --- |
| A relative source resolves against the document's folder (`../images/a.png` from `docs/help/readme.md` reads `docs/images/a.png`) | [Documents: Image sources](../ev-view/documents.md#image-sources) | Missing | None | None | |
| Percent-encoding is decoded once; a query or fragment is ignored | [Documents: Image sources](../ev-view/documents.md#image-sources) | Missing | None | None | |
| The request goes to the server and session that supplied the document, or to the same skill | [Documents: Image sources](../ev-view/documents.md#image-sources) | Missing | None | None | |
| A source starting with `/` fails with `Image paths must be document-relative` | [Documents: Image sources](../ev-view/documents.md#image-sources) | Missing | None | None | |
| A source climbing above the workspace root fails with `Image escapes the document root` | [Documents: Image sources](../ev-view/documents.md#image-sources) | Missing | None | None | |
| A backslash, a colon in a path, a control character or a leading `//` fails with `Invalid image path` | [Documents: Image sources](../ev-view/documents.md#image-sources) | Missing | None | None | |
| `file:`, `data:` or another scheme, or a URL with a user name or password, fails with `Only HTTP(S) and document-relative images are supported` | [Documents: Image sources](../ev-view/documents.md#image-sources) | Missing | None | None | |
| An `http` or `https` image downloads from the viewer's machine as soon as the preview draws | [Documents: Image sources](../ev-view/documents.md#image-sources) | Missing | None | None | The host sees your address; keep the old warning |
| The downloader resolves the host first and refuses any non-public address (loopback, private, link-local) | [Documents: Image sources](../ev-view/documents.md#image-sources) | Missing | None | None | |
| It follows at most 5 redirects, checks each, uses no proxy, and gives up after 15 seconds | [Documents: Image sources](../ev-view/documents.md#image-sources) | Missing | None | None | |
| One image is at most 8 MiB; 32 MiB of decoded images are kept per document; server-side formats are PNG, JPEG, GIF, WebP | [Documents: Image sources](../ev-view/documents.md#image-sources) | Missing | None | None | |

## The file editor

| Scenario | Old behavior | New | Test | Capture | Notes |
| --- | --- | --- | --- | --- | --- |
| The editor opens in NORMAL mode; `i` types; Esc returns | [Documents: The file editor](../ev-view/documents.md#the-file-editor) | Missing | None | None | |
| The footer shows the mode, `Ln 12, Col 4`, and `Modified` when the text differs from the saved file | [Documents: The file editor](../ev-view/documents.md#the-file-editor) | Missing | None | None | |
| Lines changed since Git `HEAD` are marked beside the line numbers | [Documents: The file editor](../ev-view/documents.md#the-file-editor) | Missing | None | None | |
| A file opens from Cmd-P, from Cmd-E or `/files`, from a file link in an answer, or from Edit in Changes | [Documents: Open a file](../ev-view/documents.md#open-a-file) | Missing | None | None | |
| One file is open per session; with unsaved edits another is refused: `Save or explicitly discard the open draft before opening another file` | [Documents: Open a file](../ev-view/documents.md#open-a-file) | Missing | None | None | |
| `i` `a` `I` `A` `o` `O` enter INSERT mode at the usual positions | [Documents: Edit](../ev-view/documents.md#edit) | Missing | None | None | |
| `h` `j` `k` `l`, `w` `b` `e`, `0` `^` `$`, `gg` `G` move; a count such as `5j` repeats | [Documents: Edit](../ev-view/documents.md#edit) | Missing | None | None | |
| `d` `c` `y` with a motion, and `dd` `cc` `yy`, delete, change, yank | [Documents: Edit](../ev-view/documents.md#edit) | Missing | None | None | |
| `x` `s` `D` `C` `S` `J` `r` are single-key edits | [Documents: Edit](../ev-view/documents.md#edit) | Missing | None | None | |
| `p` and `P` paste from the system clipboard, where yanked and deleted text goes | [Documents: Edit](../ev-view/documents.md#edit) | Missing | None | None | |
| `v`, `V` and Ctrl-V enter VISUAL, VISUAL LINE and VISUAL BLOCK | [Documents: Edit](../ev-view/documents.md#edit) | Missing | None | None | |
| `u` undoes and Ctrl-R redoes | [Documents: Edit](../ev-view/documents.md#edit) | Missing | None | None | The text field has undo and redo; no Vim keys |
| `/` searches; `n` and `N` go to the next and previous match | [Documents: Edit](../ev-view/documents.md#edit) | Missing | None | None | |
| `kj` typed within 200 ms in INSERT mode returns to NORMAL like Esc | [Documents: Edit](../ev-view/documents.md#edit) | Missing | None | None | |
| Arrows, Alt, Cmd move by character, word, line end, document end; Shift selects (not with Cmd-Up and Cmd-Down) | [Documents: Edit](../ev-view/documents.md#edit) | Missing | None | None | The text field has these keys; the editor is not built |
| Cmd-C, Cmd-X, Cmd-V, Cmd-A, Cmd-Z copy, cut, paste, select all, undo | [Documents: Edit](../ev-view/documents.md#edit) | Missing | None | None | |
| Cmd-S or `:w` saves | [Documents: Save and close](../ev-view/documents.md#save-and-close) | Missing | None | None | Cmd-S is a reserved key |
| `:q` closes, refused with unsaved edits; `:wq` or `:x` saves and closes | [Documents: Save and close](../ev-view/documents.md#save-and-close) | Missing | None | None | |
| `:q!` and "Discard draft" drop unsaved edits and nothing keeps a copy | [Documents: Save and close](../ev-view/documents.md#save-and-close) | Missing | None | None | |
| A save sends the whole text with the version loaded; the server rejects it if the file changed on disk | [Documents: Save and close](../ev-view/documents.md#save-and-close) | Missing | None | None | No file request exists in `ev-live` |
| After a failed save the draft stays; a changed or unknown outcome offers "Copy draft" and "Reload from disk" | [Documents: Save and close](../ev-view/documents.md#save-and-close) | Missing | None | None | |
| When another client controls the session the save offers "Take control to save" | [Documents: Save and close](../ev-view/documents.md#save-and-close) | Missing | None | None | |
| Closing with unsaved edits offers Save, Discard draft, Cancel | [Documents: Save and close](../ev-view/documents.md#save-and-close) | Missing | None | None | |
| The editor accepts UTF-8 text files of at most 1 MiB; binary and larger files do not open | [Documents: Save and close](../ev-view/documents.md#save-and-close) | Missing | None | None | The server's error says `1 MB` |
