# Layout engine

The `ev-gui-layout` crate computes layout positions and sizes for ev-gui
elements. It turns a frame's tree of styles into boxes, one position and
size per node. Read [Layout and style](layout-and-style.md) first for how
ev-gui builds that tree.

For supported layout behavior, the engine's flex, block, and leaf
algorithms follow the same steps and floating-point operations as taffy
0.9.0, an open-source Rust layout library, to produce matching boxes. A
differential test lays out generated trees in both engines and requires
equal rounded boxes and measurement calls in the same order. This page
explains how ev-gui uses the engine, its algorithms, measure cache, and
storage, and where to look when a box or measurement differs from taffy.

## Mental model

A layout tree describes how elements size and position their children.
Flexbox arranges children along a row or column, block layout stacks them
vertically, and leaf layout sizes nodes without children. The engine
supports `Display::Block`, `Display::Flex`, and `Display::None`, not grid;
see `Display` in [style.rs](../../crates/ev-gui-layout/src/style.rs).

Before positioning children, a container can ask a child for its size
several times under different constraints. Each request is a size-only
query. For each axis, it carries an optional known dimension (a size the
caller has already fixed, such as a stretched width) and the available
space: definite (a numeric bound), min-content (the smallest size the
content allows), or max-content (the content's unconstrained size). A
final layout pass then computes the boxes and positions.

The engine computes parent-relative boxes. The ev-gui adapter converts
styles from logical pixels (the units views use) to device pixels (logical
pixels times the window's scale factor), so rounding lands on whole device
pixels. It then converts boxes back to logical pixels and adds parent
origins to obtain window-relative bounds. Two separate caches serve these
steps: the engine remembers layout answers, while the adapter remembers
window-relative bounds.

```mermaid
flowchart TB
    subgraph gui["ev-gui"]
        S["Style tree"]
        A["LayoutEngine adapter: fill_style"]
        W["layout_bounds: window-relative bounds cache"]
        S -->|"convert to device pixels"| A
    end
    subgraph engine["ev-gui-layout"]
        C["compute_layout"]
        M["Per-node measure cache"]
        D["compute_child_layout"]
        F["Flex layout"]
        B["Block layout"]
        L["Leaf layout"]
        R["Rounded parent-relative boxes"]
        C -->|"compute root"| D
        D <-->|"lookup and store answers"| M
        D -->|"flex container, cache miss"| F
        D -->|"block container, cache miss"| B
        D -->|"childless, visible, cache miss"| L
        F -->|"round after root completes"| R
        B -->|"round after root completes"| R
        L -->|"round after root completes"| R
    end
    A -->|"create nodes and lay out roots"| C
    R -->|"convert units and add parent origins"| W
```

The diagram shows the visible-node routes. `Display::None` instead takes
hidden layout, which sets the subtree's boxes to zero.

## A tree for one frame

`LayoutTree` in [lib.rs](../../crates/ev-gui-layout/src/lib.rs) stores styles,
links, unrounded and rounded boxes, and caches in flat vectors. A `NodeId`
is a `u32` index; each node's children occupy a range in one shared children
vector. Build children before their parent, and give each child at most one
parent. Then call `compute_layout` for each root. `layout` returns the
rounded box relative to the parent. A measured leaf carries an ID passed
to the caller's measurement callback, which returns its content size.

`clear` discards the current nodes and invalidates their caches but keeps
vector capacity and algorithm scratch buffers for reuse. Node IDs belong
to the current tree, not across clears. A root can also be laid out again
within a frame, reusing cached answers where applicable.

## How ev-gui uses it

A window owns a `LayoutEngine` adapter in
[layout_engine.rs](../../crates/ev-gui/src/layout_engine.rs). Its
`fill_style` converts the layout part of an ev-gui `Style` to the engine's
style in device pixels. The adapter creates nodes and keeps measured-leaf
callbacks separately. During layout, it converts callback inputs back to
logical pixels and scales the returned size to device pixels. The ev-gui
`LayoutId` is the engine's `NodeId`, re-exported under another name.

`layout_bounds` converts rounded boxes back to logical pixels, adds parent
origins, and caches each node's window-relative bounds on first request.
When `compute_layout` lays out the same root again, the adapter forgets
these bounds for the root's whole subtree. This does not invalidate the
engine's measure cache.

`Window` in [window.rs](../../crates/ev-gui/src/window.rs) requests nodes
and computes layout through the adapter, then clears it at the end of the
draw. The window also applies element offsets when it exposes layout
bounds. For the surrounding element and frame lifecycle, read the
[ev-gui overview](README.md) and [Frames](frames.md).

## Algorithms

`compute_child_layout` checks the cache before dispatching:
`Display::None` takes hidden layout, block and flex nodes with children
take their container algorithms, and childless visible nodes take leaf
layout. A size-only query and a final layout pass use different run modes;
the former can stop before assigning child positions.

`compute_layout` prepares per-node storage, computes the root, and rounds
its subtree. For a block root, it first resolves known dimensions per
axis. If both minimum and maximum constraints are set and the maximum is
at most the minimum, the minimum wins. Otherwise, it uses the style size
with aspect ratio applied, clamped by the minimum and maximum. Width can
fall back to the definite available width minus horizontal margins;
height has no available-space fallback. Known dimensions cannot be
smaller than padding plus border.

### Flex

[flex.rs](../../crates/ev-gui-layout/src/flex.rs) builds flex items,
resolves available space and base sizes, and collects items into lines.
It determines the container's main size, resolves flexible lengths,
computes cross sizes and baselines, and distributes free space and auto
margins. For final layout, it aligns lines, lays out items, and handles
absolute and hidden children. Direction, wrapping, gaps, and alignment
come from the node's style.

### Block

[block.rs](../../crates/ev-gui-layout/src/block.rs) sizes and positions
block children in flow, resolves box edges, and handles collapsing
vertical margins. A `MarginSet` retains the largest positive and most
negative margins and resolves their sum. The block algorithm also lays
out absolute children separately and handles hidden children.

### Leaf

[leaf.rs](../../crates/ev-gui-layout/src/leaf.rs) resolves style dimensions,
minimum and maximum constraints, aspect ratio, padding, and border around
content. When it calls the measure callback, a size-only query passes the
query's known dimensions; final layout passes `None` for both known
dimensions. Both modes pass the calculated available space. A leaf without
a measure ID returns zero content size; its style can still give it a
nonzero box. A size-only query skips the callback when both dimensions
are already fixed by the query or the style and the leaf cannot let
margins collapse through it. This condition holds when the leaf is not a
block, is a scroll container, is absolutely positioned, has positive
vertical padding or border, or has a positive height or minimum height.

## Absolute positioning, hidden layout, and rounding

Absolute children do not participate in normal flex or block flow. Each
container has its own absolute layout pass that resolves size and
position from the containing area, inset, and alignment rules. When a
child sets no inset on an axis, the two passes differ. A flex container
uses `justify_content` on the main axis and `align_items` on the cross
axis. A block container uses the child's static position (its normal-flow
insertion point) plus resolved margins.

Hidden layout clears each node's cache, sets its unrounded box to zero,
and recurses through its descendants. The internal hidden run mode used
for those descendants neither reads nor writes cached answers. A
`Display::None` node reached by an ordinary size query or final-layout
pass still goes through the cache lookup. On a miss, it runs hidden
layout and then stores the zero answer like any other node.

After computing the root, `round` walks the subtree with the accumulated
unrounded origin. It rounds each local location but computes each
dimension as the rounded absolute far edge minus the rounded absolute
near edge. It does not round each size in isolation. The adapter supplies
device-pixel coordinates and converts the rounded result back to logical
pixels.

## The measure cache

Each node has a cache in
[cache.rs](../../crates/ev-gui-layout/src/cache.rs); dispatch checks it
before running an algorithm and stores the answer afterward.

Each cache has one final-layout entry and nine size-only slots. A key
records known dimensions and available space for both axes. Size-only
slots hold an outer size; the final entry holds the full `LayoutOutput`,
including baseline and margin information.

A lookup can reuse more than an identical key. For each known query
dimension, the value must match either the entry's known input or its
resulting size. For an unknown query dimension, the entry must also have
been unknown and have the same available-space kind; definite values must
differ by less than `f32::EPSILON`. Both axes must match. Size-only lookups
scan filled slots. Stores select a slot from known dimensions and
min-content kinds, so a later store can replace an earlier answer.
Final-layout lookups use the separate final entry.

The key does not include parent size, whether the parent already applied
the node's style (the sizing mode), margin-collapse flags, or external
measurement state. A repeated layout can therefore reuse an answer without
observing changed external content. The public tree API exposes no
separate cache invalidation method.

A cache hit skips measurement callbacks, so cache reuse can change the
number and order of callback calls. That matters when a callback retains
state. The differential test checks both boxes and callback behavior
against taffy 0.9.0, pinned as a test-only dependency in
[Cargo.toml](../../crates/ev-gui-layout/Cargo.toml).

## Storage

The storage supports rebuilding the tree every frame while retaining
allocated capacity. `LayoutTree` keeps separate vectors indexed by a
compact `NodeId`, and children share one vector instead of each node
owning its own.

Nested containers need scratch space at the same time. `Scratch` pools
vectors of flex items, flex lines, and block items. Each algorithm takes
a buffer, uses and clears it, then returns it to the pool. Growing a
vector can still allocate; reuse does not guarantee allocation-free
layout.

The engine's `Style` holds only copyable layout properties. Each new node
starts as `Style::DEFAULT` in the styles vector, and the adapter's
`fill_style` overwrites it in place. The packed cache key and fixed slots
avoid a separate map per node. The algorithms
dispatch on `Display` over a concrete `Engine`, not generic tree or layout
traits; the measure callback is a `dyn FnMut`.

The crate has no benchmarks of its own. Before you change these mechanisms
for speed, measure the same workload and build profile before and after,
as [Performance in CONTRIBUTING.md](../../CONTRIBUTING.md#performance)
describes.

## Testing

[differential.rs](../../crates/ev-gui-layout/tests/differential.rs) compares
the engine to taffy. For each seed, the test builds matching generated
trees and styles in both engines. It enables taffy's rounding, lays out
one or more roots under generated available spaces, and sometimes lays
out a root again with a second space and then the first. It compares
every node's rounded location and size with exact `f32` equality and
compares accumulated measured-leaf calls, including their IDs, inputs,
and order.

The measured leaves simulate paragraphs with state. A paragraph remembers
its last size and wrap width, and returns that size when asked again with
no wrap width or with the same one. This makes changes to cache hits and
call order observable even when a stateless measure function might hide
them.

The generator combines block, flex, and hidden nodes, absolute
positioning, constraints, alignment, and other styles in its supported
subset. It does not establish equivalence for every possible tree,
floating-point input, or real text measurement callback. It compares
rounded boxes and calls, not every internal unrounded value.

[rebuild.rs](../../crates/ev-gui-layout/tests/rebuild.rs) checks the frame
lifecycle. A cleared and rebuilt tree must produce the same boxes and
measure calls as a fresh tree. A node reused after `clear` must measure
again. Laying out a root again with unchanged inputs must hit its cache,
even after another root is appended.

Run the tests from the repository root:

```sh
cargo test -p ev-gui-layout --test differential -- --nocapture
LAYOUT_CASES=20000 cargo test -p ev-gui-layout --test differential -- --nocapture
cargo test -p ev-gui-layout --test rebuild -- --nocapture
```

The default is 4,000 cases. `LAYOUT_CASES` selects sequential seeds from 1
through its value; an absent or unparseable value uses the default. It is
a case count, not a coverage guarantee or ceiling. A failure reports the
seed and run; a geometry failure also reports the node and both boxes.

## Pitfalls and invariants

- Give each child at most one parent. Reusing it under another parent
  overwrites its parent link without removing it from the first parent's
  child range, so traversal and parent-relative bounds can disagree.
- Clear and rebuild the tree when external measured content changes.
  Recomputing a root invalidates the adapter's bounds cache, not the
  engine's measurement answers.
- Preserve cache matching, slot replacement, and floating-point operation
  order when changing the engine. Equal final geometry alone does not
  prove equivalent behavior for stateful measurement callbacks.
