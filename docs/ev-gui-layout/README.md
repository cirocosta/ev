# ev-gui-layout

ev-gui-layout turns a frame's tree of styles into boxes. This guide explains
where the engine came from, how ev-gui uses it, and where to look when a box
or a measurement differs from its reference implementation.

## What it is

[crates/ev-gui-layout](../../crates/ev-gui-layout) is ev's layout engine for
flexbox, block and measured leaves. Its algorithms are derived from taffy
0.9.0, with the floating-point operations and algorithm steps kept in the
same order to preserve results. Taffy's MIT license and copyright notices are
in [LICENSE-taffy](../../crates/ev-gui-layout/LICENSE-taffy). Taffy 0.9.0 is
also pinned as a test-only oracle in the crate's
[Cargo.toml](../../crates/ev-gui-layout/Cargo.toml).

This is not a port of all of taffy: the engine's
[display types](../../crates/ev-gui-layout/src/style.rs) are block, flex and
none, not grid. The tree and its storage are ev's own; see
[lib.rs](../../crates/ev-gui-layout/src/lib.rs).

## A tree for one frame

`LayoutTree` stores styles, links, unrounded and rounded boxes, and caches in
flat vectors. A `NodeId` is a `u32` index; each node's children occupy a range
in one shared children vector. Build children before their parent, then call
`compute_layout` for each root. `layout` returns the rounded box relative to
the parent. A measured leaf carries an id passed to the caller's measurement
callback. The API and its child ownership requirement are in
[lib.rs](../../crates/ev-gui-layout/src/lib.rs).

`clear` drops the current nodes and caches but keeps vector capacity and
algorithm scratch buffers for reuse. Node ids belong to the current tree, not
across clears. A root can also be laid out again within a frame, reusing
cached answers where applicable. See [cache.md](cache.md) for the matching
rules.

## How ev-gui uses it

A window owns a `LayoutEngine` adapter in
[layout_engine.rs](../../crates/ev-gui/src/layout_engine.rs). It converts the
layout part of an ev-gui `Style` to the engine's style in device pixels, creates
nodes, and keeps measured-leaf callbacks separately. During layout it converts
the callback's inputs back to logical pixels and scales the returned size to
device pixels. It converts rounded boxes back to logical pixels and adds
parent origins to produce window-relative bounds.

[window.rs](../../crates/ev-gui/src/window.rs) requests nodes and computes
layout through that adapter, then clears it at the end of the draw. The
window also applies element offsets when it exposes layout bounds. For the
surrounding element and frame lifecycle, start with
[ev-gui's overview](../ev-gui/README.md) and
[frames](../ev-gui/frames.md). The older ev-gui layout guide describes the
previous taffy adapter; use this guide and the source for the current engine.

## Reading order

| Page | What you learn |
| --- | --- |
| [algorithms.md](algorithms.md) | dispatch, flex, block, leaf, absolute, hidden and rounding |
| [cache.md](cache.md) | cache keys and why the same hits as taffy matter |
| [performance.md](performance.md) | frame storage, scratch pools and compact styles |
| [testing.md](testing.md) | the differential oracle, its coverage and how to run it |
