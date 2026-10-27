# Testing the layout engine

The differential test in
[tests/differential.rs](../../crates/ev-gui-layout/tests/differential.rs)
compares this engine to the pinned taffy 0.9.0 dev dependency in
[Cargo.toml](../../crates/ev-gui-layout/Cargo.toml). It checks behavior, not
just whether the crate compiles.

## The oracle

For each seed the test builds matching generated trees and styles in both
engines. It enables taffy's rounding, lays out one or more roots under
generated available spaces, and sometimes lays out a root again with a second
space and then the first. It compares every node's rounded location and size
with exact `f32` equality, and compares the accumulated measured-leaf calls,
including their ids, inputs and order.

The measured leaves simulate paragraphs with state: a paragraph remembers its
last size and can reuse it when asked without a wrap width. This makes changes
to cache hits and call order observable, even when a simpler stateless measure
function might hide them. See [cache.md](cache.md) for the cache rules.

The generator covers combinations of block, flex and hidden nodes, absolute
positioning, constraints, alignment and other styles in the test's supported
subset. It does not establish equivalence for every possible tree, floating
point input, or real text measurement callback. The test compares rounded
boxes and calls, not every internal unrounded value.

## Run it

From the repository root:

```sh
cargo test -p ev-gui-layout --test differential -- --nocapture
LAYOUT_CASES=20000 cargo test -p ev-gui-layout --test differential -- --nocapture
```

The default is 4,000 cases. `LAYOUT_CASES` sets the number of sequential
seeds from 1 through that value; an absent or unparseable value uses the
default. A failure reports the seed and run, and a geometry failure also reports
the node and both boxes. The loop and assertions are in
[tests/differential.rs](../../crates/ev-gui-layout/tests/differential.rs).
