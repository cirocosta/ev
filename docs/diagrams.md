# Diagrams and SVG

ev-view renders supported Mermaid and static SVG fences in messages. It keeps
source available when rendering fails. An unfinished fence remains code while
an answer streams.

## Mermaid

Ask for a Mermaid fence to explain relationships, sequences, or state. ev uses
its own parser and layout engine. Supported families include flowchart/graph,
sequence, state, entity-relationship, class, event modeling, Gantt, and
`swimlane-beta`.

Parser acceptance is not official Mermaid conformance. Unsupported diagram
types fail; some styling, callbacks, accessibility metadata, and configuration
are ignored. Select the source view when you need the exact text.

## Static SVG

An `svg` fence displays a resource-free static image. Supported elements include
basic shapes and paths, groups, text, gradients, and clipping. Use presentation
attributes such as `fill`, `stroke`, and `font-size` rather than CSS.

The renderer rejects scripts, animation, external resources, images, `use`,
`href`, nested SVG viewports, filters, masks, patterns, and CSS. It does not
execute JavaScript or fetch resources. This is a restricted drawing format,
not browser-compatible SVG.

Use simple IDs and short labels. Source is limited to 256 KiB, text to 4 KiB,
XML nodes to 1,024, and nesting to 32 levels. Other path and rendering budgets
also apply. A rejection reports a reason and keeps the source accessible.

## Automatic repair

The native agent loop checks closed Mermaid and SVG fences using `ev-validate`
when a matching helper is installed beside the executing server's `ev` binary.
Invalid output can receive up to two tool-free repair attempts per turn.
Corrections append to the transcript; original messages remain recorded.

Install the helper from a matching checkout:

```sh
make validate-install
```

The helper is headless and needs no viewer. A missing or mismatched helper
reports validation unavailable; it does not classify a diagram as invalid or
trigger content repair. SSH worker bundles do not include it. External runtimes
such as Claude Code do not receive this automatic repair continuation.

## Standalone Mermaid CLI

`ev-mermaid` validates or converts `.mmd` files without a browser, GUI, Node.js,
or ev server. From the repository root with Rust installed:

```sh
make mermaid-install
ev-mermaid --version
```

It installs beside ev, using Go to find the destination. For a Rust-only install:

```sh
cargo install --path view/crates/ev-mermaid --locked
```

For existing UTF-8 Mermaid files:

```sh
ev-mermaid validate diagram.mmd
ev-mermaid validate first.mmd second.mmd
ev-mermaid convert diagram.mmd diagram.svg
```

`validate` parses without layout and reports results on standard error. It checks
all supplied files and fails if any fail. Inputs are limited to 50,000 bytes;
extract Markdown fences into separate files first. `-` reads standard input
and can appear only once in a validation command.

`convert` lays out one diagram and writes SVG. Its destination must end in
`.svg`, or be `-` for standard output. It overwrites an existing destination
on success; write failure can leave partial output. PNG and PDF are unsupported.
SVG uses a dark palette and approximate text measurement. It contains no scripts
or external resources; fonts are not embedded.

Exit status is `0` on success, `1` for input/parser/output errors, and `2` for
invalid command arguments. `ev-mermaid --help` lists the CLI forms.
