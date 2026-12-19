# Diagrams

ev draws two kinds of visuals inside a message: Mermaid diagrams and
static SVG images. Both are written as fenced code blocks in Markdown, and
both are drawn natively: ev has no browser, no JavaScript, and no network
access in this path. Read this page to learn what renders, or before you
change one of the three crates that do the work.

A fence with the language `mermaid` becomes a diagram, and a fence with
the language `svg` becomes an image:

````markdown
```mermaid
flowchart LR
    A["Client"] --> B["Server"]
```
````

The fence must be closed. While the model is still streaming a fence, the
viewer shows it as an ordinary code block and switches to the drawing when
the closing fence arrives. The language name is not case-sensitive.

In the conversation feed, **Expand** opens a ready SVG in the image preview.
**100%** maps one logical SVG unit to one window point. Zoom can request a
sharper raster for the visible area, but the renderer still bounds the full
scaled canvas to 1,600 pixels per side and 2,000,000 pixels total. If it cannot
produce sharper detail within its limits, the preview keeps the overview.
**Source** still shows the fence text inline.

## How the pieces fit

```mermaid
flowchart LR
    M["Assistant message"] --> V["ev-validate"]
    V --> ME["ev-mermaid"]
    V --> VI["ev-visuals"]
    S["ev-session"] -->|"check, then repair"| V
    D["ev-raster"] -->|"rasterize"| ME
    D -->|"rasterize"| VI
```

| Crate | Role |
| --- | --- |
| [ev-mermaid](../crates/ev-mermaid/src/lib.rs) | Parses Mermaid source and lays it out into a `Scene`. It has no dependencies. |
| [ev-visuals](../crates/ev-visuals/src/lib.rs) | Checks an SVG against a bounded subset and prepares it for rasterizing. |
| [ev-validate](../crates/ev-validate/src/lib.rs) | Finds closed `mermaid` and `svg` fences, checks Mermaid parser acceptance and validates SVG against its supported subset. |

The server and viewer use the same fence and content checks. Passing
validation does not verify a particular layout, font, or display.

## Mermaid

`ev_mermaid::parse` reads the first word of the source to choose a parser:

| Header keyword | Diagram |
| --- | --- |
| `flowchart`, `graph` | Flowchart |
| `sequenceDiagram` | Sequence diagram |
| `stateDiagram`, `stateDiagram-v2` | State diagram |
| `erDiagram` | Entity-relationship diagram |
| `classDiagram`, `classDiagram-v2` | Class diagram |
| `eventmodeling` | Event modeling |
| `gantt` | Gantt chart |
| `swimlane-beta` | Swimlane |

Any other keyword fails. For example, `ev_mermaid::parse` answers a
`pie` chart with `pie diagrams are not supported yet`; `ev-validate`
rewords that error to name the supported types (see
[Validation](#validation)). Within a supported type, ev accepts
the syntax its own parser knows, which is less than upstream Mermaid.
Syntax it does not know fails with the line number, for example
`line 3: unsupported or malformed edge`. ev does not fall back to a
partial drawing.

Before parsing, `source::prepare` in
[source.rs](../crates/ev-mermaid/src/source.rs) drops blank lines, `%%`
comments, a leading `---` front matter block, and `%%{init}%%`
directives. These only style a diagram in Mermaid, so ev skips them and
uses its own theme. Two class diagram settings are read from them because
they change the layout: `hierarchicalNamespaces` and
`hideEmptyMembersBox`. Event modeling parses from the original source
so literal data blocks retain indentation, blank lines, and lines that
look like comments.

Input is bounded:

| Limit | Value |
| --- | --- |
| Source size | 50,000 bytes |
| Nodes, participants, or classes | 500 |
| Edges, messages, or relationships | 1,000 |
| Sequence diagram events | 2,000 |
| Nesting depth (subgraphs, fragments, namespaces) | 32 |

The constants are in [source.rs](../crates/ev-mermaid/src/source.rs). A
diagram past a limit fails with the limit in the message, for example
`the diagram is longer than 50000 bytes`.

### From source to scene

Rendering has three steps, and each has one entry point in
[lib.rs](../crates/ev-mermaid/src/lib.rs):

1. `parse(source)` returns a `Diagram`, one variant per diagram type.
   This checks syntax and input limits without requiring fonts.
2. `Diagram::layout(measure)` returns a `Scene`. The caller passes a
   `Measure`, which answers how wide a string is in a given font, so the
   layout fits the fonts that the window draws with.
3. The caller paints the scene.

A `Scene`, defined in [scene.rs](../crates/ev-mermaid/src/scene.rs), has a
width, a height, and a flat list of items: rectangles, paths made of line
and cubic segments, and single lines of text. Items carry no colors. Each
fill, stroke, and text names a `Role`, such as `Canvas`, `Text`, `Line`,
`Surface`, or `Border`, and the painter maps roles to its theme: the
viewer does this in
[diagram.rs](../crates/ev-raster/src/diagram.rs).

The graph layout, edge routing, and shapes are ported from
[Pele](https://github.com/obsidianmd/pele); see the crate's
[NOTICE](../crates/ev-mermaid/NOTICE).

### The ev-mermaid command

The crate also builds a small binary for use without the viewer. `make
install` does not install it; run it through Cargo from the repository
root:

```sh
cargo run -p ev-mermaid -- validate diagram.mmd
cargo run -p ev-mermaid -- convert diagram.mmd diagram.svg
```

| Command | Behavior |
| --- | --- |
| `validate FILE...` | Parses each file and prints `FILE: accepted by ev's parser` or `FILE: <error>` to standard error. |
| `convert INPUT OUTPUT.svg` | Writes the laid out diagram as SVG. The output name must end in `.svg`. |
| `--help`, `--version` | Prints usage or the version. |

The input is Mermaid source, not Markdown with fences. `validate` can
read standard input (`-`) once. `convert` accepts `-` as either input
or output, and overwrites an existing output file only after rendering.
Exit status is 0 for success, 1 for a read, parse, or write error, and
2 for a usage error such as a non-SVG output filename.

`convert` is an approximation of what the viewer shows: it uses a fixed
dark palette and estimates text width from the character count instead of
measuring real fonts. `validate` reports acceptance by ev's parser. It
does not tell you whether upstream Mermaid accepts the same source.

## SVG

`ev_visuals::prepare` accepts a static SVG subset. The intent is that an
SVG from a model can draw shapes and text and nothing else: it cannot
load a resource, run a script, or make the renderer do unbounded work.

Allowed elements: `svg`, `g`, `path`, `rect`, `circle`, `ellipse`,
`line`, `polyline`, `polygon`, `text`, `tspan`, `defs`, `linearGradient`,
`radialGradient`, `stop`, `clipPath`, `title`, and `desc`. The root must
be `svg`, and a nested `svg` is refused.

Allowed attributes are geometry (`x`, `y`, `width`, `height`, `viewBox`,
`d`, `points`, `transform`, and the like), paint (`fill`, `stroke`,
`opacity`, and their variants), text (`font-family`, `font-size`,
`font-weight`, `font-style`, `text-anchor`, and spacing), gradients, and
`clip-path`. `allowed_attribute` in
[lib.rs](../crates/ev-visuals/src/lib.rs) is the complete list.

What ev refuses, and what to write instead:

| Not accepted | Use instead |
| --- | --- |
| `<style>`, `class`, and `style` attributes | Presentation attributes such as `fill` and `font-size`; share them on a `<g>` |
| `<image>`, `<use>`, `<a>`, `<script>`, `<foreignObject>`, filters, masks, markers, patterns, animation | Draw the shapes directly |
| `href`, event handlers such as `onclick`, any namespaced attribute | None |
| `<!DOCTYPE>`, entities, processing instructions | Plain XML |
| `url(...)` to anything but a local `#id`, or inside `defs`, a gradient, or a `clipPath` | `fill="url(#id)"` on a drawn element |
| The characters `\`, `@`, `;`, `/`, `&` in an attribute value | Plain values |

A namespace declaration is not an attribute, so the usual root still
works: `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 400 100">`.
An element in any other namespace is refused.

Text draws in the fonts bundled with the viewer, IBM Plex Sans and IBM
Plex Mono, whatever `font-family` names. An error names the element it
is on and its position, for example
`line 3, column 3 on <rect>: Unsupported SVG attribute: onclick at line 4, column 5`.

| Limit | Value |
| --- | --- |
| Source size | 256 KiB |
| Nodes | 1,024 |
| Nesting depth | 32 |
| One attribute value, including `d` and `points` | 8,192 bytes |
| All `d` and `points` values together | 32,768 bytes |
| Text inside `text` and `tspan` | 4 KiB |
| `stroke-dasharray` value | 256 bytes |
| Raster size | 1,600 pixels on the longer side and 2,000,000 pixels in total |
| Layer scratch memory (groups with opacity or a clip) | 32 MiB |

`prepare` also estimates how many dashes a dashed stroke draws and refuses
a document past 50,000, because short dashes on long paths are cheap to
write and slow to draw.

An SVG with a pixel `width` or `height` on its root shows at its own
size. One with only a `viewBox` shows 800 logical pixels wide, with the
height that keeps its aspect ratio.

## Validation

`ev_validate::check` takes a request with a `version` (currently 1) and a
`markdown` string, and returns one block per closed `mermaid` or `svg`
fence. An example response:

```json
{"version":1,"blocks":[{"index":1,"language":"mermaid","source":"pie\n  title A","error":"pie diagrams are not supported. Use flowchart, sequenceDiagram, stateDiagram, erDiagram, classDiagram, eventmodeling, gantt, or swimlane-beta."}]}
```

`index` counts closed visual fences from 1. `error` is empty when the
block passes validation. An error is cut to 4,096 bytes. The request itself fails,
instead of blaming a diagram, when the Markdown is over 4 MiB (`visual
validation request exceeds 4 MiB`) or holds more than 64 visual fences.

`ev-validate` is a library. It has no binary of its own; for a headless
check of Mermaid source, use the `ev-mermaid` command above.

## In sessions and the viewer

In ev's own model loop, a session checks the final assistant message of a
turn, the one without tool calls, with `ev_validate::check`. Sessions
that run through the Claude Code adapter skip this step. When a block has
an error,
`repair_diagrams` in
[diagrams.rs](../crates/ev-session/src/diagrams.rs) asks the model for a
replacement. It records a `diagram.repair` event with the status
`requested`, the source, and the diagnostic, then sends a request with no
tools and at most 4,096 output tokens. Its
[system prompt](context.md#the-system-prompt) leaves out the text about
tools. The reply must be exactly one
closed fence in the same language that validates. The outcome is another
`diagram.repair` event with the status `corrected`, `stopped`, or
`unavailable`. The reply is recorded as a new assistant `message`; the
original message stays in the journal unchanged, and a `corrected` event
names the replacement in `replacement_seq`.

```mermaid
flowchart TD
    F["Final assistant message"] --> C{"All fences draw?"}
    C -->|"yes"| E["Turn ends"]
    C -->|"no"| R["diagram.repair: requested"]
    R --> M["Model call without tools"]
    M --> V{"One valid fence, same language?"}
    V -->|"yes"| K["diagram.repair: corrected"]
    V -->|"no"| S["diagram.repair: stopped"]
    K --> E
    S --> E
```

A turn makes at most two repair requests in total. When a reply is a
single fence that still does not draw, and its source differs from the
one sent, the second request repairs that reply; any other bad reply ends
the repair. Cancelling the turn or sending steering input stops a repair.
A provider error, or a block whose source is over 2 MiB, gives
`unavailable`. Each request is a model call, so it adds to the turn's
usage. Every attempt stays in the journal, and the viewer shows each one
as a note in its turn.

In the viewer, [diagram.rs](../crates/ev-raster/src/diagram.rs) lays a
Mermaid block out on a worker with the viewer's fonts and rasterizes it
in tiles, only those near the view. A diagram that does not parse shows
its source with the reason. [svg.rs](../crates/ev-raster/src/svg.rs)
validates and rasterizes an SVG block on a worker, and the result shows at
most 600 logical pixels tall. In file previews, Mermaid and SVG use the
pane width with a small gutter. Mermaid scales down to no less than 75
percent before it needs sideways scrolling. **Source** shows the fence's
text; **Diagram** switches back.

## Related

- [Documents in the viewer](ev-view/documents.md)
- [Architecture](architecture.md)

## GitHub Mermaid previews

`POST /v1/mermaid-preview` (client access) renders raw, unfenced UTF-8
Mermaid text of at most 16,384 bytes. Send `X-Ev-Client` and use standard
server authentication. `Content-Type: text/plain; charset=utf-8` is recommended
but not required. No session, GitHub credentials, or repository is needed.

Use `size=feed` (512 px longest side) or `size=detail` (1024 px), and
`theme=dark` or `theme=light`. Omitted or empty options default to `feed`
and `dark`. Success returns `200`, `Content-Type: image/png`, and
`Cache-Control: no-store`. Rendering uses only ev's supported Mermaid
syntax and makes no outbound requests.

Beyond standard admission errors, the JSON error envelope returns `400 invalid`
for invalid UTF-8, invalid options, or an unreadable body; `413 invalid` for
oversize bodies; `408 invalid` on body-read timeout (30 seconds);
`422 invalid_visual` for empty, malformed, unsupported, or undrawable diagrams;
and `503 visual_preview_busy` when the shared preview queue is full. This route
shares the journal preview worker and in-memory cache.
