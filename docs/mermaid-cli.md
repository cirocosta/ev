# Mermaid CLI

`ev-mermaid` checks and converts standalone Mermaid diagrams with the same
Rust parser and layout code that ev-view uses. It needs no browser, Node.js,
GUI, or running ev server.

## Install

Install Rust with [rustup](https://rustup.rs) and put `cargo` on `PATH`.
From the repository root, run:

```sh
make mermaid-install
command -v ev-mermaid
ev-mermaid --version
```

This builds only the `ev-mermaid` package in release mode and installs the
binary beside `ev`: `go env GOBIN`, or `$(go env GOPATH)/bin` when `GOBIN`
is empty. Put that directory on `PATH`. It does not build ev-view or replace
ev. Go is needed to resolve this install directory, not to run the binary.
For a Rust-only installation into `~/.cargo/bin`, use:

```sh
cargo install --path view/crates/ev-mermaid --locked
```

To build without installing, run `make mermaid` and use
`view/target/release/ev-mermaid` (or the release directory under your
`CARGO_TARGET_DIR`).

## Validate

```sh
ev-mermaid validate diagram.mmd
ev-mermaid validate first.mmd second.mmd
printf 'flowchart LR; A --> B\n' | ev-mermaid validate -
```

Validation parses the source without layout or SVG generation. It reports
acceptance or an error for every file on stderr, with the source line when
available. It continues after a failed file and returns nonzero if any file
fails. `-` reads stdin; it can appear only once per validation command.
Paths beginning with `-` are literal filenames, except for `-` itself;
use `./-` to read a file named `-`.

**Acceptance means ev's parser accepts the diagram, not that the official
Mermaid parser accepts it.** The supported diagram types are flowchart
(`flowchart` or `graph`), sequence, state, ER, class, event modeling, Gantt,
and swimlane (`swimlane-beta`). Other types and unsupported syntax fail.
Styling, callbacks, accessibility metadata, and much of the configuration
are ignored rather than validated. Front matter and init directives are
skipped except for the class layout settings `hierarchicalNamespaces` and
`hideEmptyMembersBox`. Do not use this command as a full Mermaid
conformance checker.

Inputs must be UTF-8 and at most 50,000 bytes. The parser also bounds nodes,
edges, events, and nesting; see
[`source.rs`](../view/crates/ev-mermaid/src/source.rs) for the limits.
Markdown documents are not inputs: extract each Mermaid fence into its own
`.mmd` file first, then pass the files to `validate`.

## Convert to SVG

```sh
ev-mermaid convert diagram.mmd diagram.svg
printf 'flowchart LR; A --> B\n' | ev-mermaid convert - diagram.svg
ev-mermaid convert diagram.mmd - > diagram.svg
```

`convert` parses and lays out one source, then serializes its scene as a
standalone SVG. Output paths must end in `.svg`; `-` writes SVG to stdout.
PNG and PDF are not supported. Rendering completes before the destination
is opened. An existing destination is overwritten on success and left
untouched on an input or parse error. A write failure can leave a partial
output file; writes are not atomic.

The SVG uses ev's dark palette. Text measurement uses an approximate fixed
advance, not installed font metrics, so spacing can differ from ev-view.
Install IBM Plex Sans and IBM Plex Mono for the intended appearance; fonts
are not embedded. Labels are literal text, not HTML. XML metacharacters are
escaped, and characters forbidden by XML 1.0 become the Unicode replacement
character. SVG output includes no scripts or external resources.

## Agent workflow

For a skill that previously used `npx mmdc`, replace the validation and SVG
preview commands with:

```sh
ev-mermaid validate diagram.mmd
mkdir -p .agi.local/mermaid
ev-mermaid convert diagram.mmd .agi.local/mermaid/diagram.svg
```

Keep the preview in the scratch directory and report its path. For multiple
Markdown fences, extract them separately so diagnostics identify each
diagram. No Chromium download or sandbox configuration is needed. Treat an
unsupported diagram as unsupported by ev, not necessarily invalid Mermaid.

## Exit codes

- `0`: All inputs were accepted, or conversion completed.
- `1`: A read, UTF-8, parser, size-limit, or output error occurred.
- `2`: The command or argument count is wrong, stdin is repeated, or the
  conversion destination does not end in `.svg`.

`ev-mermaid --help` prints usage. `ev-mermaid --version` prints the package
version.
