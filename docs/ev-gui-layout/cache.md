# The measure cache

A parent can ask a child for its size several times with different constraints
before the final layout. Each node has a cache in
[cache.rs](../../crates/ev-gui-layout/src/cache.rs); the dispatch in
[lib.rs](../../crates/ev-gui-layout/src/lib.rs) checks it before running an
algorithm and stores the answer afterward.

## What is stored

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
final entry. These rules are in [cache.rs](../../crates/ev-gui-layout/src/cache.rs).
The key does not include parent size, sizing mode, margin-collapse flags or
external measurement state. A repeated layout can therefore reuse an answer
without observing changed external content. Clear and rebuild the tree when
that content changes; the public tree API exposes no separate cache
invalidation method. See [lib.rs](../../crates/ev-gui-layout/src/lib.rs).

## Why matching taffy matters

The goal is not merely similar boxes: the port must make the same cache reuse
decisions as taffy for the supported behavior. A cache hit skips a measurement
callback. A different hit or miss can change the number and order of calls,
which matters when a callback retains state. The differential test models a
paragraph that remembers its last size and checks the complete measure-call
sequence as well as rounded boxes against taffy. Its source and limits are
explained in [testing.md](testing.md).

Do not simplify key matching, slot replacement, or floating-point operations
on the assumption that the final geometry alone will expose a difference.
The test provides evidence for its generated cases, not a proof for every
possible tree or measurement callback.
