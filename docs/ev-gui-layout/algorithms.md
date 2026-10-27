# Layout algorithms

This page follows a node through the algorithms ported from taffy 0.9.0.
The entry point and dispatch live in
[lib.rs](../../crates/ev-gui-layout/src/lib.rs); the exact order of operations
matters as well as the high-level steps.

## Dispatch and sizing

`compute_layout` prepares per-node storage, computes the root and rounds the
subtree. A block root gets special handling for its known dimensions, including
available width and margins. `compute_child_layout` first checks the cache,
then sends `Display::None` to hidden layout, a block or flex node with
children to its container algorithm, and a childless node to leaf layout.
A size-only query and a final layout pass use different run modes; the former
can stop before assigning child positions. See
[lib.rs](../../crates/ev-gui-layout/src/lib.rs) and [cache.md](cache.md).

## Flex

[flex.rs](../../crates/ev-gui-layout/src/flex.rs) builds flex items, resolves
available space and base sizes, and collects items into lines. It determines
the container's main size, resolves flexible lengths, computes cross sizes and
baselines, and distributes free space and auto margins. For a final layout it
aligns lines, lays out the items, and then handles absolute and hidden
children. Direction, wrapping, gaps and alignment come from the node's
[style](../../crates/ev-gui-layout/src/style.rs).

## Block

[block.rs](../../crates/ev-gui-layout/src/block.rs) sizes and positions block
children in flow, resolves box edges and handles collapsing vertical margins.
A `MarginSet` in [lib.rs](../../crates/ev-gui-layout/src/lib.rs) retains the
largest positive and most negative margins and resolves their sum. The block
algorithm also lays out absolute children separately and handles hidden
children.

## Leaf

[leaf.rs](../../crates/ev-gui-layout/src/leaf.rs) resolves style dimensions,
min/max constraints, aspect ratio, padding and border around content. If it
needs content size, it asks the supplied measure function with known dimensions
and available space. An ordinary leaf without a measure id returns zero content
size; its style can still give it a nonzero box. A size-only query can bypass
measurement when its dimensions and collapse conditions allow it. The
dispatch and callback are in [lib.rs](../../crates/ev-gui-layout/src/lib.rs).

## Absolute and hidden children

Absolute children do not participate in normal flex or block flow; each
container has its own absolute layout pass that resolves size and position
from the containing area, inset and alignment rules. Compare the passes in
[flex.rs](../../crates/ev-gui-layout/src/flex.rs) and
[block.rs](../../crates/ev-gui-layout/src/block.rs) rather than assuming their
fallback positioning is identical.

Hidden layout clears each node's cache, sets its unrounded box to zero and
recurses through its descendants, as implemented in
[lib.rs](../../crates/ev-gui-layout/src/lib.rs).

## Rounding

After the root is computed, `round` walks the subtree with the accumulated
unrounded origin. It rounds each local location, but computes each dimension
as the rounded absolute far edge minus the rounded absolute near edge. This
preserves the edge-based size calculation rather than rounding each size in
isolation. ev-gui supplies device-pixel coordinates and converts the rounded
result back to logical pixels; see
[lib.rs](../../crates/ev-gui-layout/src/lib.rs) and
[layout_engine.rs](../../crates/ev-gui/src/layout_engine.rs).
