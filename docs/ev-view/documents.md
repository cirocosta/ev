# Documents, diagrams, and the file editor

This page explains how the viewer turns text that a model or a repository
supplies into something you can read: Markdown, Mermaid diagrams, SVG, and
images, plus the built-in file editor and the Markdown file preview. You will
learn where each piece lives, what it will and will not do with untrusted
input, and which limits the code enforces.

Two crates own this work. `ev-view-document`
([lib.rs](../../crates/ev-view-document/src/lib.rs)) parses and draws
documents and prepares media: `markdown`, `diagram`, `svg`, `images`, and
`file_preview`. `ev-view-editor`
([lib.rs](../../crates/ev-view-editor/src/lib.rs)) holds `file_editor`, a
native text viewport with a small vim command set and worker-owned syntax
highlighting. Both depend on `ev-view-ui` (theme, selection, perf), and
`ev-view-document` also depends on `ev-view-editor` (preview code fences use
its highlighter). The `ev-view` application crate uses both. See
[components](components.md) for the shared UI pieces and [feed](feed.md)
for how transcripts lay these blocks out.

## Why documents get their own crate

Everything here draws content the viewer did not write: model answers,
workspace files, SVG a model emits. Three rules recur below:

1. Parsing produces plain data (`Block`), so tests can check it without a
   window, and frames only draw it.
2. Expensive or risky work (rasterizing, decoding, fetching, highlighting)
   runs on background executors, never on the UI thread.
3. Every input has a byte, count, or pixel budget. Past the budget the
   content falls back to its source text with a reason, instead of
   stalling the window.

## Markdown

[markdown.rs](../../crates/ev-view-document/src/markdown.rs) wraps
`pulldown-cmark` with strikethrough and tables enabled and produces a
`Vec<Block>`. A `Block` is one of `Frontmatter`, `Paragraph`, `Heading`,
`Code`, `List`, `Quote`, `Rule`, `Image`, `Diagram`, `Svg`, or `Table`.
Inline text is an `Inline`: a `SharedString` plus styled byte ranges
(`Span::Strong`, `Emphasis`, `Code`, `Link`, `Strike`, `Ref`) and the
browser links by range.

| Function | Used for | Differences |
|---|---|---|
| `parse` | messages | images stay alt text in their line |
| `parse_document` | file previews | frontmatter and images become blocks; in a table or heading an image stays alt text |
| `inline` | short texts such as facts | one paragraph only, else plain text |

`code_spans` only styles matched backtick spans in a prompt.

### Streaming text

A model streams an answer one chunk at a time. `Growing` keeps two lists:
blocks that are final and blocks that may still change. Top-level blocks
before the last two are treated as final, so each `update` parses only the
tail. Tables that are parsed again adopt their measured column widths
(`adopt_widths`), so a growing table measures only the rows that grew. A
Mermaid or SVG fence that is still open stays a code block until its fence
closes (`ev_validate::fence_closed`), so a half-written diagram never tries to
draw.

### Links and refs

Only `http`, `https`, and `mailto` links with no control characters are
handed to the OS (`browser_url`). A link to `ev:ref/...` becomes a
`Span::Ref`: a claim backed by a shell run of the session, which shows a
card on hover and opens on click (`RefTip`, `Clicks`). Other `ev:` links show
only their words, and relative links are never handed to the OS. A drag that
selects text never also counts as a click.

### HTML inside Markdown

HTML is data, not a document. In messages, raw HTML stays as literal text.
In file previews (`parse_document`), two narrow adapters apply:

- [image.rs](../../crates/ev-view-document/src/markdown/image.rs) reads
  only `src`, `alt`, `width`, and `height` from a single `<img>` tag. A tag
  with nested markup, a duplicate `src`, or another element name stays as
  literal text; the tests check that `onerror` and `<script>` are dropped.
- [html.rs](../../crates/ev-view-document/src/markdown/html.rs) converts an
  HTML table (with `b`, `strong`, `code`, `pre`, `img`) into a `Table` block.
  It caps input at 16 KiB, 4096 tokens, and 16 levels, and failure is
  atomic: the block becomes a plain paragraph of its source.

### Frontmatter

[frontmatter.rs](../../crates/ev-view-document/src/markdown/frontmatter.rs)
accepts only a closed `---` envelope at byte zero (after an optional BOM).
YAML goes through `serde-saphyr` with an alias budget, and the adapter in
[data.rs](../../crates/ev-view-document/src/markdown/frontmatter/data.rs)
limits it to 16 KiB of input, 8 KiB of scalars, 128 nodes, and depth 8. The
envelope may close with `---` or `...`. Parsing is all or nothing: if any of
it fails, the whole frontmatter shows as source.

### Long answers and selection

A long answer is one row of the transcript list. `Column`
([column.rs](../../crates/ev-view-document/src/markdown/column.rs)) lays
out only the blocks near the view and stands in for the rest with measured
or estimated heights (`estimate`), measuring a few more each frame. Text is
selectable through `ev_view_ui::selection`; copies join blocks with blank
lines, list items with line breaks, and table cells with tabs.

## Mermaid diagrams

A closed ```` ```mermaid ```` fence becomes `Block::Diagram`. Parsing runs
once per source hash in `diagram::check`, which calls `ev_mermaid::parse`
and records either success or the reason it fails. A failing diagram draws
its source with `mermaid: <reason>` underneath.

[ev-mermaid](../../crates/ev-mermaid/src/lib.rs) is a native parser and
layout engine with no dependencies. It supports flowcharts, sequence, state,
ER, class, event modeling, Gantt, and swimlane diagrams, and returns
`Error::Unsupported`, `Error::Syntax { line, .. }`, or `Error::Limit` for the
rest. Its input limits live in
[source.rs](../../crates/ev-mermaid/src/source.rs): 50,000 bytes, 500 nodes,
1,000 edges, 2,000 events, and nesting depth 32. The layout and routing are
ported from Pele; see [NOTICE](../../crates/ev-mermaid/NOTICE).

How a diagram draws
([diagram.rs](../../crates/ev-view-document/src/diagram.rs)):

- A worker lays the scene out when a frame first draws it, measuring text
  over the app's `TextSystem` (`Measured`); the diagram holds 120 px until
  then. Scenes stay in a thread-local map of up to 256 diagrams.
- Boxes and text are ev-gui quads and text runs. Lines and shapes are CPU
  rasters made off the main thread
  ([diagram/raster.rs](../../crates/ev-view-document/src/diagram/raster.rs))
  because ev-gui paths keep two window-sized textures alive. Rasters are cut
  into 512-pixel tiles, only tiles in view (plus 256 px ahead) are made,
  and the tile cache holds 24 MiB.
- Diagrams in one message share a scale so their text matches. The scale
  never exceeds 1 and never drops below `MIN_SCALE` (0.75); a wider diagram
  scrolls sideways instead.
- Each diagram panel has a `Source` / `Diagram` switch, and a press on the
  diagram opens it larger in a modal that Escape closes
  ([session/visuals.rs](../../crates/ev-view/src/session/visuals.rs)).

To check diagrams outside the viewer, `cargo build --release -p ev-mermaid`
builds the `ev-mermaid` CLI ([main.rs](../../crates/ev-mermaid/src/main.rs))
with `validate` and `convert` subcommands.

## SVG: bounded untrusted rendering

A closed ```` ```svg ```` fence becomes `Block::Svg`. SVG is a full XML
language with scripts, external references, filters, and fonts, so the
viewer accepts only a static subset and does all real work on workers.

```mermaid
flowchart TD
    fence["closed svg fence"] --> hint["size_hint from root tag"]
    hint --> pending["placeholder at final size"]
    pending --> req["svg cache request"]
    req --> worker["background worker"]
    worker --> validate["ev_visuals::prepare"]
    validate -->|"rejected"| fail["SVG could not render + reason"]
    validate -->|"accepted"| raster["resvg raster, max 1600 px side"]
    raster --> ready["cached image"]
```

Validation lives in [ev-visuals](../../crates/ev-visuals/src/lib.rs), which
`ev-validate` also calls, so a fence that validates headlessly is the same
fence the viewer accepts:

- Source at most 256 KiB, at most 1024 nodes, depth 32, 4 KiB of text, and
  bounded path data (`MAX_PATH`, `MAX_PATH_TOTAL`).
- No DTDs, entities, or processing instructions; no nested `<svg>`.
- An allow-list of elements (shapes, `text`, `tspan`, gradients,
  `clipPath`, `defs`, `title`, `desc`) and of presentation attributes. No
  `style`, `class`, `href`, or foreign namespaces; the error message tells
  the author to use presentation attributes instead.
- Attribute values may not contain `\`, `@`, `;`, `/`, or `&`, and `url(...)`
  must be a local `#fragment` outside resource definitions.
- `usvg` runs with no resources directory, an image resolver that resolves
  nothing, and only the bundled IBM Plex fonts.
- The raster is at most 1600 px per side and two million pixels, and the
  layer and dash work it would do is budgeted before any pixels are drawn.

The viewer side ([svg.rs](../../crates/ev-view-document/src/svg.rs) and
[svg/cache.rs](../../crates/ev-view-document/src/svg/cache.rs)) adds:

- The display size is read from the root tag alone (`size_hint`) at parse
  time, so the placeholder holds its final height and the transcript does
  not jump when the image arrives. Visuals show at most 600 px tall.
- One UI-owned cache: 32 MiB, 64 entries, 8 pending, 2 running workers.
  Admission reserves the largest possible raster first, and eviction
  drops textures from the GPU atlas explicitly.
- A failure is remembered per element, so an over-capacity working set does
  not retry each frame.

## Images

[images.rs](../../crates/ev-view-document/src/images.rs) has two jobs.
Composer attachments go through `prepare`. PNG, JPEG, and GIF bytes that
already fit 2048 px and 8 MiB are kept as they are; anything else is scaled
to a 2048 px longest side and re-encoded as PNG. A PNG of 1 MiB or more
(`PNG_LARGE`) is compared with a JPEG, which wins when it is a third of the
size or less, or when the PNG is over 8 MiB. It also makes a thumbnail.

Images referenced by a Markdown document go through `decode_preview`, which
treats bytes as untrusted: at most 8 MiB compressed, at most 16 million
pixels by header before decoding, a 64 MiB decoder allocation limit, and a
downscale to 2048 px.

## Markdown file preview

`FilePreview`
([file_preview.rs](../../crates/ev-view-document/src/file_preview.rs)) is
the read-only rendering of a Markdown file open in the editor. It parses on
a background executor and shows "Preparing preview..." meanwhile. Before
parsing, `preflight` and `complexity` reject documents over 256 KiB or
4000 lines, nesting past 32, lists over 128 items, tables over 128 rows or
16 columns, more than 8 Mermaid diagrams, a diagram over 2048 bytes or 96
structural marks, and any single block over 16 KiB; the status then reads
"Preview unavailable: <reason>. Use Edit." Code fences are highlighted with
the editor's engine.

Image loading
([file_preview/resources.rs](../../crates/ev-view-document/src/file_preview/resources.rs))
is the strictest path in the viewer:

- At most 8 images per document, 8 MiB each, 32 MiB of decoded pixels in
  total; loading stops when the preview is dropped.
- Relative paths resolve against the document's folder; `..` may leave that
  folder but never the root. Absolute paths, backslashes, and other schemes
  are refused.
  The viewer never opens local paths itself: it asks the session's server
  (`Client::image` or `Client::skill_image` for skill files).
- Web images must be `http` or `https` without credentials.
  [web.rs](../../crates/ev-view-document/src/file_preview/web.rs) resolves
  DNS itself, refuses private, loopback, link-local, and other
  special-purpose addresses, pins the connection to the checked addresses,
  follows at most 5 redirects (each re-checked), and gives up after 15 s.

The `ToggleFilePreview` action (default `cmd-shift-v`, declared in
[shortcuts/model.rs](../../crates/ev-view/src/shortcuts/model.rs)) switches
it on for `.md` and `.markdown` files
([session/files.rs](../../crates/ev-view/src/session/files.rs)).

## The file editor

`FileEditor` ([file_editor.rs](../../crates/ev-view-editor/src/file_editor.rs))
edits workspace files and long composer drafts (see [composer](composer.md)).
A session view holds one open file. It reads and saves through the session's
server (`save_file` or `save_skill_file`), sending back the version it loaded.

Long lines soft-wrap at the viewport edge without inserting file newlines.
Continuation rows have no line number. Wheel scrolling and `ctrl-e` traverse
screen rows; `j`/`k`, arrow keys, and line commands retain logical-line semantics.
Horizontal wheel movement does not shift the text.

It opens in `NORMAL` mode. The [footer](../../crates/ev-view-editor/src/file_editor/footer.rs)
shows mode, command feedback, modified state, and `Ln N, Col M`. The deliberately
small [command set](../../crates/ev-view-editor/src/file_editor/buffer/commands.rs) includes:

- Motions `h l j k 0 ^ $ gg G w b e` with counts; operators `d c y` with a
  motion or doubled (`dd`); `x s D C S r`.
- `i a I A o O` to insert; `k` then `j` within 200 ms leaves insert mode
  ([insert_escape.rs](../../crates/ev-view-editor/src/file_editor/insert_escape.rs)).
- `v`, `V`, and `ctrl-v` for character, line, and block selection; in
  visual mode `d x y c s u U gq` act on the selection.
- `u` and `ctrl-r` undo and redo, with 100 steps kept.
- `/` starts a literal search on a worker; `n` and `N` step through hits.
- `:w`, `:q`, `:wq` (or `:x`), and `:q!`. These emit `FileEditorEvent`
  values; the session decides what they mean, for example refusing `:q` with
  unsaved changes. macOS keys (`cmd-s`, `cmd-z`, clipboard) come from
  `file_editor::bindings`.

### Syntax highlighting and change markers

[syntax.rs](../../crates/ev-view-editor/src/file_editor/syntax.rs) uses
bundled tree-sitter grammars for Go, Rust, Python, JavaScript, JSX,
TypeScript, TSX, JSON, YAML, shell, and Markdown, picked by extension, by
well-known shell file names, or by a `#!` line naming sh, bash, zsh, python,
or node. A single coalescing worker per editor
([highlighting.rs](../../crates/ev-view-editor/src/file_editor/highlighting.rs))
parses; the UI never waits. Budgets keep it bounded: 1 s per parse, 100 ms
and 16,384 captures per viewport request, and no highlighting above 2 MiB.
When a budget runs out, text stays plain.

[colors.rs](../../crates/ev-view-editor/src/file_editor/colors.rs) maps
each `Kind` to a light and a dark color and leaves variables, operators, and
punctuation in the text color.
[changes.rs](../../crates/ev-view-editor/src/file_editor/changes.rs) marks
added and modified lines, and where lines were deleted, against the file's
Git HEAD content, which the server returns with the file; it is computed off
the UI thread for files up to 2 MiB.

## Pitfalls

- Do not parse or rasterize in `render`. Hand work to the existing caches
  (`diagram::check`, the SVG cache, `FilePreview`'s task), which already
  bound memory and concurrency.
- A new SVG element or attribute is a security decision. Add it to
  `ev-visuals` with a test, not to the viewer.
- Keep display sizes stable from parse time (`size_hint`, `estimate`);
  a block that changes height after drawing makes the transcript jump.
- Benchmarks call `diagram::settle` to keep worker time out of the timed
  frame ([development](development.md)).
