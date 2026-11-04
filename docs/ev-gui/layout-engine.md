# The layout engine

[crates/ev-gui-layout](../../crates/ev-gui-layout) turns a frame's tree of
styles into boxes. This guide explains how ev-gui uses it and where to look when
a box or a measurement differs from its reference implementation.

## What it is

The crate is ev's layout engine for flexbox, block and measured leaves. Its
algorithms are derived from taffy 0.9.0, with the floating-point operations and
algorithm steps kept in the same order to preserve results. Taffy's MIT license
and copyright notices are in
[LICENSE-taffy](../../crates/ev-gui-layout/LICENSE-taffy). Taffy 0.9.0 is also
pinned as a test-only oracle in the crate's
[Cargo.toml](../../crates/ev-gui-layout/Cargo.toml).

This is not a port of all of taffy: the engine's
[display types](../../crates/ev-gui-layout/src/style.rs) are block, flex and
none, not grid. The tree and its storage are ev's own; see
[lib.rs](../../crates/ev-gui-layout/src/lib.rs), which also holds the entry point
and dispatch.

## A tree for one frame

`LayoutTree` stores styles, links, unrounded and rounded boxes, and caches in
flat vectors. A `NodeId` is a `u32` index; each node's children occupy a range
in one shared children vector. Build children before their parent, then call
`compute_layout` for each root. `layout` returns the rounded box relative to
the parent. A measured leaf carries an id passed to the caller's measurement
callback.

`clear` drops the current nodes and caches but keeps vector capacity and
algorithm scratch buffers for reuse. Node ids belong to the current tree, not
across clears. A root can also be laid out again within a frame, reusing
cached answers where applicable.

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
surrounding element and frame lifecycle, start with the
[overview](README.md) and [frames](frames.md).

## Algorithms

The exact order of operations matters as well as the high-level steps.

### Dispatch and sizing

`compute_layout` prepares per-node storage, computes the root and rounds the
subtree. A block root gets special handling for its known dimensions, including
available width and margins. `compute_child_layout` first checks the cache,
then sends `Display::None` to hidden layout, a block or flex node with
children to its container algorithm, and a childless node to leaf layout.
A size-only query and a final layout pass use different run modes; the former
can stop before assigning child positions.

### Flex

[flex.rs](../../crates/ev-gui-layout/src/flex.rs) builds flex items, resolves
available space and base sizes, and collects items into lines. It determines
the container's main size, resolves flexible lengths, computes cross sizes and
baselines, and distributes free space and auto margins. For a final layout it
aligns lines, lays out the items, and then handles absolute and hidden
children. Direction, wrapping, gaps and alignment come from the node's style.

### Block

[block.rs](../../crates/ev-gui-layout/src/block.rs) sizes and positions block
children in flow, resolves box edges and handles collapsing vertical margins.
A `MarginSet` retains the largest positive and most negative margins and resolves
their sum. The block algorithm also lays out absolute children separately and
handles hidden children.

### Leaf

[leaf.rs](../../crates/ev-gui-layout/src/leaf.rs) resolves style dimensions,
min/max constraints, aspect ratio, padding and border around content. If it
needs content size, it asks the supplied measure function with known dimensions
and available space. An ordinary leaf without a measure id returns zero content
size; its style can still give it a nonzero box. A size-only query can bypass
measurement when its dimensions and collapse conditions allow it.

### Absolute and hidden children

Absolute children do not participate in normal flex or block flow; each
container has its own absolute layout pass that resolves size and position
from the containing area, inset and alignment rules. Compare the passes in
`flex.rs` and `block.rs` rather than assuming their fallback positioning is
identical.

Hidden layout clears each node's cache, sets its unrounded box to zero and
recurses through its descendants.

### Rounding

After the root is computed, `round` walks the subtree with the accumulated
unrounded origin. It rounds each local location, but computes each dimension
as the rounded absolute far edge minus the rounded absolute near edge. This
preserves the edge-based size calculation rather than rounding each size in
isolation. ev-gui supplies device-pixel coordinates and converts the rounded
result back to logical pixels.

## The measure cache

A parent can ask a child for its size several times with different constraints
before the final layout. Each node has a cache in
[cache.rs](../../crates/ev-gui-layout/src/cache.rs); the dispatch checks it
before running an algorithm and stores the answer afterward.

Each cache has one final-layout entry and nine size-only slots. A key records
known dimensions and available space for both axes, including whether space is
definite, min-content or max-content. Size-only slots hold an outer size;
the final entry holds the full `LayoutOutput`, including baseline and margin
information. Hidden layout is not cached. `clear` on the tree discards all
node caches, and hidden layout clears the affected nodes' caches.

A lookup can reuse more than an identical key. For each known query dimension,
the value must match either the entry's known input or its resulting size. For
an unknown query dimension, the entry must also have been unknown and have the
same available-space kind; definite values must differ by less than
`f32::EPSILON`. Both axes must match. Size-only lookups scan filled slots;
stores select a slot from known dimensions and min-content kinds, so a later
store can replace an earlier answer. Final-layout lookups use the separate
final entry. The key does not include parent size, sizing mode, margin-collapse
flags or external measurement state. A repeated layout can therefore reuse an
answer without observing changed external content. Clear and rebuild the tree
when that content changes; the public tree API exposes no separate cache
invalidation method.

The goal is not merely similar boxes: the port must make the same cache reuse
decisions as taffy for the supported behavior. A cache hit skips a measurement
callback. A different hit or miss can change the number and order of calls,
which matters when a callback retains state. Do not simplify key matching, slot
replacement, or floating-point operations on the assumption that the final
geometry alone will expose a difference.

## Storage

These mechanisms are intended to reduce per-frame work; they are not a benchmark
or a claim of a measured speedup.

`LayoutTree` keeps separate vectors indexed by a compact `NodeId`, and children
share one vector instead of each node owning its own. `clear` empties the frame's
vectors without discarding their capacity.

Nested containers need scratch space at the same time. `Scratch` pools vectors
of flex items, flex lines and block items; the algorithms pop a buffer, use and
clear it, then return it to the pool. Growing a vector can still allocate; reuse
is not a promise of allocation-free layout.

`style.rs` holds the layout properties ev uses, as copyable values, rather than
the full taffy style. The adapter writes directly into the default arena style.
The packed cache key and fixed slots likewise avoid a separate map per node.

The algorithms use a concrete `Engine` and dispatch on `Display` rather than
a generic tree or layout traits. This does not mean Rust generics or dynamic
dispatch are absent everywhere: geometry types and node-fill closures are
generic, and measurement uses a `dyn FnMut` callback.

For performance decisions, compare the same workload and build profile; see
[CONTRIBUTING.md](../../CONTRIBUTING.md#performance).

## Testing

[tests/differential.rs](../../crates/ev-gui-layout/tests/differential.rs)
compares this engine to the pinned taffy dev dependency. For each seed the test
builds matching generated trees and styles in both engines. It enables taffy's
rounding, lays out one or more roots under generated available spaces, and
sometimes lays out a root again with a second space and then the first. It
compares every node's rounded location and size with exact `f32` equality, and
compares the accumulated measured-leaf calls, including their ids, inputs and
order.

The measured leaves simulate paragraphs with state: a paragraph remembers its
last size and can reuse it when asked without a wrap width. This makes changes
to cache hits and call order observable, even when a simpler stateless measure
function might hide them.

The generator covers combinations of block, flex and hidden nodes, absolute
positioning, constraints, alignment and other styles in the test's supported
subset. It does not establish equivalence for every possible tree, floating
point input, or real text measurement callback. The test compares rounded
boxes and calls, not every internal unrounded value.

```sh
cargo test -p ev-gui-layout --test differential -- --nocapture
LAYOUT_CASES=20000 cargo test -p ev-gui-layout --test differential -- --nocapture
```

The default is 4,000 cases. `LAYOUT_CASES` sets the number of sequential
seeds from 1 through that value; an absent or unparseable value uses the
default. A failure reports the seed and run, and a geometry failure also reports
the node and both boxes.
