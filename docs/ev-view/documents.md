# Documents, diagrams, and the file editor

The viewer, ev's macOS desktop app, renders model answers and repository
files as Markdown, Mermaid diagrams, Scalable Vector Graphics (SVG), and
images. Its file editor lets you change files and preview Markdown within
a session, ev's unit of agent work. Read the [Viewer overview](README.md)
first; [Feed](feed.md) explains where answers appear.

## Mental model

Documents are untrusted data, not executable pages. The viewer runs no scripts.
Hypertext Markup Language (HTML) stays literal text, except that file
previews convert a single `<img>` tag or a supported table; see
[HTML and frontmatter](#html-and-frontmatter).
The ev server process, `ev serve`, owns sessions and reads local preview images.
The viewer fetches web images itself, only from checked public addresses.
Limits bound rendering work; failures show source, alt text, or a reason.

`ev-view-document` parses Markdown into `Block` data: paragraphs, tables,
diagrams, and other blocks. It prepares media and file previews.
`ev-view-editor` supplies text, highlighting, and shared find controls.
Background tasks handle rasterization, image loading, highlighting, and
preview preparation. See [Architecture](architecture.md) for crate boundaries.

## Markdown

`parse` in [markdown.rs](../../crates/ev-view-document/src/markdown.rs)
uses `pulldown-cmark` with tables and strikethrough. `Inline` holds text,
styled byte ranges, and browser or fragment destinations keyed by link text's byte range.

| Function | Used for | Behavior |
| --- | --- | --- |
| `parse` | Messages | Images stay alt text in their line. |
| `parse_document` | File previews | Frontmatter and images become blocks; images inside tables or headings stay alt text. |
| `inline` | Short text, such as [Memory](../memory.md) facts and goal titles | One paragraph only; otherwise plain text. |
| `code_spans` | Prompts | Only matched backtick spans receive styling. |

`Growing` parses only the changing tail of a streamed answer, treating
top-level blocks before the last two as final. Reparsed tables retain
measured column widths through `adopt_widths`.
Diagrams come from fenced code blocks labeled `mermaid` or `svg`, in any
letter case. An open fence stays code until its closing fence arrives,
as checked by `ev_validate::fence_closed`.

### Links and references

Only `http`, `https`, and `mailto` links without control characters go to
your default browser or mail app (`browser_url`). Links to `ev:ref/...`
mark claims supported by shell runs: hover for output, click to open the run
([refs.rs](../../crates/ev-view/src/refs.rs)). Unresolved refs are underlined
but inactive; other `ev:` links show plain words.

File previews handle `#heading` links; conversations do not. IDs lowercase rendered
text, keep letters/numbers/underscores/hyphens, replace spaces with hyphens, and
suffix collisions with `-1`, `-2`, etc. This is close to GitHub, not exact Unicode
compatibility. Percent-encoded UTF-8 decodes once; `#` returns to the top, and
unknown IDs do nothing. Nested headings jump to their enclosing quote/list row.

Relative links never reach the operating system. Only server-marked workspace paths show **Open file in workspace** and open at the marked line.
[session/files.rs](../../crates/ev-view/src/session/files.rs) opens files; [drawing.rs](../../crates/ev-view/src/session/drawing.rs) builds their cards. Other relative links stay underlined but inactive.
Dragging to select text does not also activate a link.

### HTML and frontmatter

These rules apply only to file previews (`parse_document`). In answers,
HTML stays literal text, and frontmatter gets no special handling.

- [image.rs](../../crates/ev-view-document/src/markdown/image.rs) extracts
  only `src`, `alt`, `width`, and `height` from a single `<img>` tag. It
  ignores `onerror`. Nested markup, duplicate `src`, and fragments containing
  `<script>` stay literal text rather than executing or disappearing.
- [html.rs](../../crates/ev-view-document/src/markdown/html.rs) converts
  supported HTML tables into `Table` blocks, including bold, emphasis,
  code, and image alt text. Its ceilings are 16 KiB of input, 4096 tokens,
  and 16 nesting levels. Rejection preserves the fragment as plain text.

Frontmatter is YAML metadata in a closed `---` envelope at the start of a
file, after an optional byte order mark; it closes with `---` or `...`.
[frontmatter.rs](../../crates/ev-view-document/src/markdown/frontmatter.rs)
and [data.rs](../../crates/ev-view-document/src/markdown/frontmatter/data.rs)
use `serde-saphyr` with an alias budget and ceilings of 16 KiB of input,
8 KiB of scalar data, 128 nodes, and depth 8. Parsing is all or nothing.
On failure, the viewer shows the reason and at most 8 KiB of source. To see
the rest, switch to the editor with **Toggle File Preview** (Cmd-Shift-V;
see [Markdown file preview](#markdown-file-preview)).

### Long answers and selection

A long answer occupies one feed row. `Column` in
[column.rs](../../crates/ev-view-document/src/markdown/column.rs) lays out
nearby blocks, using measured or estimated heights for others. Later frames
measure a few more blocks each, nearest the view first, without moving what
you see. Selection through `ev_view_ui::selection` copies blocks with blank
lines, list items with line breaks, and table cells with tabs.

## Mermaid diagrams

The viewer draws Mermaid diagrams with its own parser and layout engine in
[ev-mermaid/lib.rs](../../crates/ev-mermaid/src/lib.rs). Supported types are
flowcharts, sequence, state, entity-relationship, class, event modeling,
Gantt, and swimlane diagrams. `diagram::check` caches parsing by source hash.
Invalid diagrams show source with `mermaid: <reason>`; unsupported types,
syntax errors (with a line number), and limit violations return separate errors.
[source.rs](../../crates/ev-mermaid/src/source.rs) sets ceilings of 50,000
source bytes, 500 nodes, 1,000 edges, 2,000 events, and nesting depth 32.

[diagram.rs](../../crates/ev-view-document/src/diagram.rs) lays out
diagrams in a background task when first needed, reserving 120 px until ready.
A thread-local cache holds up to 256 parsed diagrams and scenes.
Boxes and text use ev-gui, the viewer's UI framework. Background tasks
rasterize lines and shapes; see the [ev-gui overview](../ev-gui/README.md).
[raster.rs](../../crates/ev-view-document/src/diagram/raster.rs) uses
512 px tiles and prepares visible tiles plus 256 px ahead. Its 24 MiB
budget is an eviction target, not a ceiling: visible tiles can exceed it.

Diagrams in one message share a scale between 0.75 and 1. Wider diagrams
scroll horizontally rather than shrinking further. Mermaid and SVG panels
offer a **Source** or **Diagram** switch. Clicking a drawing opens a larger
modal; Escape, Space, or a left click outside the panel closes it. See
[visuals.rs](../../crates/ev-view/src/session/visuals.rs).

## SVG: bounded untrusted rendering

Closed SVG fences use bounded validation and rasterization:

```mermaid
flowchart TD
    fence["Closed SVG fence"] -->|"Read root tag"| hint["Optional size hint"]
    hint -->|"Reserve height"| pending["Placeholder"]
    pending -->|"Request cached raster"| task["Background task"]
    task -->|"Validate"| prepare["ev_visuals::prepare"]
    prepare -->|"Rejected"| fail["Reason and Source control"]
    prepare -->|"Accepted"| raster["Bounded resvg raster"]
    raster -->|"Cache result"| ready["Rendered image"]
```

[ev-visuals/lib.rs](../../crates/ev-visuals/src/lib.rs) enforces these ceilings:
256 KiB of source, 1024 nodes, depth 32, 4 KiB of text, 8 KiB per path or
point list, and 32 KiB of path and point data in total. It rejects
document type declarations, entity declarations, processing instructions,
nested SVG roots, scripts, and external resources.

The allowed elements include shapes, `text`, `tspan`, gradients, `clipPath`,
`defs`, `title`, and `desc`. Use presentation attributes such as `fill` and
`font-size`; `style`, `class`, `href`, and foreign namespaces are refused.
Attribute values cannot contain `\`, `@`, `;`, `/`, or `&`. A `url(...)`
reference must be a local `#fragment` outside resource definitions. The
renderer has no resource directory, resolves no images, and uses bundled
IBM Plex fonts only. Raster output is at most 1600 px per side and
2 million pixels; layer and dash work also have budgets checked before
rendering.

`size_hint` in [svg.rs](../../crates/ev-view-document/src/svg.rs) reads the
root tag. Usable dimensions reserve the image's display height; otherwise,
the placeholder uses 120 px. Inline visuals show at most 600 px tall.
Failures show a reason and ask you to select **Source**.

[cache.rs](../../crates/ev-view-document/src/svg/cache.rs) caps the cache:
32 MiB, 64 entries, 8 pending jobs, and 2 running rasterizations. Admission
reserves the largest possible raster; eviction asks ev-gui to release its
space in graphics memory; see [Rendering](../ev-gui/rendering.md).
Each SVG element remembers its failure so the viewer does not retry every frame.

## Images

[images.rs](../../crates/ev-view-document/src/images.rs) prepares images
and thumbnails for the composer, the message input. Upload rules:

- The viewer keeps PNG, JPEG, or GIF bytes unchanged when the longest side
  is at most 2048 px and the input fits its 8 MiB budget (`MAX_BYTES`).
- Otherwise, it scales down only if a side exceeds 2048 px, then re-encodes
  as PNG. An image within 2048 px per side keeps its dimensions even when
  it is another format or over 8 MiB.
- It keeps a re-encoded PNG that is under 1 MiB. At 1 MiB or more, it
  compares the PNG with a JPEG and chooses JPEG when it is at most a third
  of the PNG's size or the PNG exceeds 8 MiB. It refuses a JPEG still over
  8 MiB with "This image is too large to send".

The server accepts up to 16 MiB per blob, the stored attachment; that
limit is distinct from the viewer's 8 MiB preparation budget. See
[HTTP API routes](../http-api-routes.md) and `MAX_BLOB` in
[blobs.rs](../../crates/ev-session/src/blobs.rs).

For images referenced by Markdown, `decode_preview` instead enforces
ceilings of 8 MiB compressed, 16 million pixels checked from the header
before decoding, and 64 MiB of decoder allocation. It scales images down
to a longest side of 2048 px only when larger.

## Markdown file preview

`FilePreview` renders the file editor's text read-only, including unsaved edits
([file_preview.rs](../../crates/ev-view-document/src/file_preview.rs)).
It shows **Preparing preview...** during background preparation. The
**Toggle File Preview** command (Cmd-Shift-V by default, declared in
[model.rs](../../crates/ev-view/src/shortcuts/model.rs)) switches a visible
`.md` or `.markdown` file between preview and edit. Feed links open Markdown
in preview. Entries in the inspector's **Files** tab open it in the editor;
see [Panels](panels.md#inspector).

Before parsing, `preflight` rejects documents over 256 KiB or 4000 lines,
nesting past 32, more than 8 Mermaid diagrams, and diagrams over 2 KiB or
96 structural characters (newlines, `;`, `-`, `[`, `(`, and `{`). After parsing,
`complexity` rejects lists over 128 items, tables over 128 body rows or
16 columns, and blocks whose weighted size exceeds 16,384 units. That size
counts text bytes plus 16 per inline style, nested list and quote content,
and list item counts; frontmatter has separate budgets. Rejection shows
"Preview unavailable: <reason>. Use Edit." Code fences use editor highlighting.

Image loading in
[resources.rs](../../crates/ev-view-document/src/file_preview/resources.rs)
accepts at most 8 distinct sources, 8 MiB each, and 32 MiB of retained
decoded pixels in total. Dropping the preview cancels further loading;
an in-flight read or request may finish. Relative paths resolve against
the document's folder. A `..` segment may climb out of that folder, but not
out of the session's working directory or, for a skill file, the skill's
directory. A skill is a directory whose `SKILL.md` a session can load; see
[Skills](../tools.md#skills). Absolute paths, backslashes, and other schemes
are refused. The viewer requests local images through `Client::image` or
`Client::skill_image`; it never opens those paths itself.

Web images require `http` or `https` without credentials.
[web.rs](../../crates/ev-view-document/src/file_preview/web.rs) resolves
hostnames, rejects private, loopback, link-local, and other special-purpose
addresses, and pins connections to the checked addresses. It rechecks
each of at most 5 redirects and uses a 15 s deadline.

## The file editor

`FileEditor` in
[file_editor.rs](../../crates/ev-view-editor/src/file_editor.rs) edits files
and long message drafts; see [Composer](composer.md) for draft editing.
A session view holds one open file. The server opens and saves only UTF-8
text up to 1 MiB with no null bytes (`MAX_FILE`); failures get 400 `invalid`.
Saves send the loaded version so the server refuses changed files. You can
save mid-turn, between the model's input and final reply. If another client
controls the session, saves get 409 `not_controller`; if none does, you can
save without taking control. At most one client controls a session at a
time; others observe. See [Control](../getting-started.md#control).
Saves use [sessions.rs](../../crates/ev-server/src/sessions.rs) and
[ev-session/files.rs](../../crates/ev-session/src/files.rs).

A refused save keeps your draft. **Reload from disk** and **Copy draft**
are available for recovery. For 409 `conflict`, such as changed disk content
or another save in progress, copy the draft before reloading and reconciling.
For 500 `saved_uncertain` or an unknown outcome, copy the draft and verify
disk content before retrying: the save may already have replaced the file.
A 409 `not_controller` refusal also offers **Take control to save**, which
takes control but leaves you to save again. The notice includes the error code
and advice in [session/files.rs](../../crates/ev-view/src/session/files.rs).

The editor is modal, like Vim, and opens in **NORMAL** mode. Its footer in
[footer.rs](../../crates/ev-view-editor/src/file_editor/footer.rs) shows
mode, command feedback, modified state, and cursor position. Commands in
[commands.rs](../../crates/ev-view-editor/src/file_editor/buffer/commands.rs)
include:

| Group | Keys |
| --- | --- |
| Motions | `h l j k 0 ^ $ gg G w b e`, with counts. |
| Operators | `d c y`, doubled operators such as `dd`, and `x s D C S r`. |
| Insert | `i a I A o O`; typing `k` then `j` within 200 ms exits insert mode. |
| Visual | `v`, `V`, and Ctrl-V select characters, lines, and blocks; commands include `d x y c s u U gq`. |
| Undo and redo | `u` or Cmd-Z undoes; Ctrl-R redoes; at most 100 undo steps are kept. |
| Save and close | Cmd-S, `:w`, `:q`, `:wq`, `:x`, and `:q!`. |

Save and close commands emit `FileEditorEvent` values that the session
handles, including checks for unsaved work before closing.

With the editor or preview focused, Cmd-F opens its find bar instead of
feed search. The query carries over between preview and edit; shared
controls live in [find.rs](../../crates/ev-view-editor/src/find.rs). The
editor also supports literal search with `/`, then `n` and `N` for hits.

Long lines soft-wrap without changing file newlines. Continuation rows
have no line number. Wheel scrolling and Ctrl-E traverse screen rows;
`j`, `k`, arrow keys, and line commands use logical lines. Horizontal wheel
movement does not shift text.

Highlighting covers Go, Rust, Python, JavaScript, TypeScript, JSON, YAML,
shell, and Markdown, including `.jsx` and `.tsx`, through tree-sitter.
[syntax.rs](../../crates/ev-view-editor/src/file_editor/syntax.rs) selects
grammars by extension, shell filename, and interpreter line. Each editor's
coalescing background highlighter has budgets of 1 s per parse, 100 ms
and 16,384 captures per viewport request, and a 2 MiB buffer ceiling. Text
stays plain if a request exceeds those budgets.

[changes.rs](../../crates/ev-view-editor/src/file_editor/changes.rs) computes
added, modified, and deleted-line markers off the UI thread against Git
HEAD content from [ev-server/files.rs](../../crates/ev-server/src/files.rs).
Both texts must fit 2 MiB; the server sends HEAD content only up to 1 MiB.
Diff work is bounded. Missing markers do not prove a match with HEAD.

## Pitfalls and invariants

- Do rasterization and resource loading in background tasks and through caches,
  never inside a view's `render` method; see [Elements](../ev-gui/elements.md).
- Treat a new SVG element or attribute as a security change in `ev-visuals`,
  with tests, not as a viewer-only rendering feature.
- Reserve display sizes when possible, but account for missing SVG size
  hints and estimated Markdown heights rather than promising fixed heights.
