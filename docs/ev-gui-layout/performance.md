# Storage and performance

This page describes the mechanisms intended to reduce per-frame work, not a
benchmark or a claim of a measured speedup. The crate is built around a tree
that is rebuilt each frame; see [lib.rs](../../crates/ev-gui-layout/src/lib.rs).

## Flat arena and pooled buffers

`LayoutTree` keeps separate vectors for styles, links, children, boxes and
caches, indexed by a compact `NodeId`. Children share one vector instead of
each node owning its own child vector. `clear` empties the frame's vectors
without discarding their capacity.

Nested containers need scratch space at the same time. `Scratch` pools vectors
of flex items, flex lines and block items; the algorithms pop a buffer, use and
clear it, then return it to the pool. This lets later containers and frames
reuse the allocation. See [lib.rs](../../crates/ev-gui-layout/src/lib.rs),
[flex.rs](../../crates/ev-gui-layout/src/flex.rs) and
[block.rs](../../crates/ev-gui-layout/src/block.rs). Growing a vector can
still allocate; reuse is not a promise of allocation-free layout.

## Compact style and direct dispatch

[style.rs](../../crates/ev-gui-layout/src/style.rs) holds the layout properties
ev uses, as copyable values, rather than the full taffy style. The adapter
writes directly into the default arena style in
[layout_engine.rs](../../crates/ev-gui/src/layout_engine.rs). The packed cache
key and fixed slots in [cache.rs](../../crates/ev-gui-layout/src/cache.rs)
likewise avoid a separate map per node.

The algorithms use a concrete `Engine` and dispatch on `Display` rather than
a generic tree or layout traits. This does not mean Rust generics or dynamic
dispatch are absent everywhere: geometry types and node-fill closures are
generic, and measurement uses a `dyn FnMut` callback. See
[lib.rs](../../crates/ev-gui-layout/src/lib.rs) and
[geom.rs](../../crates/ev-gui-layout/src/geom.rs).

For actual performance decisions, compare the same workload and build profile;
the project's measurement guidance is in
[CONTRIBUTING.md](../../CONTRIBUTING.md#performance).
