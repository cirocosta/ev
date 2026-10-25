# Performance review 2: a retained scene

An expert design for making reuse of cached views cheap, from the macOS profile of `stress.windows_idle` (16 windows, every view cached, all redrawn). File references are to crates/ev-gui at the time of writing. Guesses are marked.

The plan below should make reusing a clean cached view cost about O(1) per view in `Window::draw`, with batching and draw order unchanged. Each cached view keeps its paint output as an immutable `Rc<SceneChunk>`, numbered with orders local to the view. Reusing it costs one `Rc` clone plus one `BoundsTree` operation. Element states, hitboxes, listeners and dispatch nodes follow the same per-view pattern. I estimate idle cost falls from about 1.4M to about 0.45–0.65M instructions per window (guess). Nothing was edited or run.

## 1. Paint

**How `order` works today**
- `insert_primitive` (scene.rs:64-111) sets order to 1 + the highest order of any earlier primitive whose clipped bounds (bounds intersected with its content mask) intersect it. The lookup is `BoundsTree::insert` (bounds_tree.rs:35-129).
- Inside a layer, every primitive takes the layer's order (scene.rs:74-78). `push_layer` inserts the layer's bounds once (52-57).
- Every text line is a layer (line.rs:206, 443).
- A nested layer gets a higher order than its parent layer. Primitives painted in the parent layer after the nested one keep the parent's lower order, so they draw underneath it. This quirk must be kept.
- `finish` sorts each kind's vector (scene.rs:123-133).
- A batch is the longest run of one kind in the global `(order, kind)` sequence; sprite batches also split when the atlas texture changes (scene.rs:273, 353, 374).

**What the Metal renderer needs** (`draw_primitives`, metal_renderer.rs:486; `draw_quads` 744):
- One instanced draw per batch, from one contiguous range of the instance buffer.
- No depth buffer. Primitives that overlap must be drawn in the order they were painted.
- Shaders never read `order`.
- Content masks are per-instance clip distances (shaders.metal:78), so they never affect batching.
- Two primitives with the same order, the same kind, and overlapping bounds can only exist inside one layer. There, the tie-break decides who draws on top: insertion order for most kinds, `tile_id` for sprites.

**Why reuse is O(primitives) today.** `reuse_paint` (window.rs:2289) replays every operation. Each primitive is copied three times (from the previous scene, into its kind vector, into `paint_operations`), inserted into the tree, and then re-sorted with everything else.

**Proposed structure**
```
SceneChunk {
  per kind: items: Vec<T> sorted by (local_order, tile_id),
            runs: Vec<{order, texture, end}>,
  union: Bounds,      // union of clipped item and layer bounds
  max_order: u32,
  children: Vec<(Rc<SceneChunk>, local_base)>,
}
```
- **Recording.** The scene keeps a stack of recorders. Each recorder has its own `BoundsTree` and layer stack.
- **Fresh paint.** `AnyView::paint` (view.rs:262-288) opens a recorder when the view is cached and the layer stack is empty. On exit it seals the chunk.
- **Insert.** The parent recorder computes `base = tree.max_intersecting(union)`, then inserts one leaf with bounds `union` and order `base + max_order`. This needs two new `BoundsTree` methods.
- **Reuse.** `AnyViewState` stores the chunk instead of the scene index range. Reusing it is the same single insert.

**Why the output stays identical**
- Inside a chunk, the local tree runs the same algorithm on the same sequence, so the relative orders are the same.
- An earlier primitive P that overlaps chunk primitive C gets `P.order <= base < C.order`.
- A later primitive Q that overlaps C also overlaps `union`, so `Q.order > base + max_order >= C.order`.
- Pairs that do not overlap may change relative order, which changes no pixel.
- Two chunks cannot hold overlapping primitives at the same absolute order, so ties between chunks need no tie-break.
- The cost is that `union` is conservative. Orders can come out higher than today, which can add batches but never draws wrong. When a view sits on a parent background that covers its rectangle, `base` equals today's offset (guess; check with a counter).

**Edge cases**
- **Layers.** Layers fully inside a chunk are handled by its own recorder. A cached view painted inside an ancestor's `paint_layer` falls back to recording inline into the parent. No code path does this today: only line.rs calls `paint_layer`.
- **Content masks.** Masks are baked into the instances. The view cache key already requires equal bounds and mask (view.rs:209-213), so coordinates never need rebasing.
- **One dirty view in the middle.** `mark_view_dirty` (window.rs:1304) also marks its ancestors dirty. Those views record fresh; each holds its own primitives plus `Rc` leaves for clean children. Cost is O(primitives of the dirty views + number of chunks).
- **Deferred draws.** Each `DeferredDraw` records its own chunk at root level.

**Frame assembly**
- Walk the chunk tree once (O(chunks)) and add up the bases to get each chunk's absolute base.
- Bucket all runs by absolute order with a counting sort; orders are small because they follow paint depth. Within a bucket, order by kind, then texture, then the chunk's paint order.
- Batches are then the longest same-kind (and same-texture) stretches, the same rule `BatchIterator` uses. Cost is O(runs + max order), not O(primitives).
- Step A: copy the runs into flat per-kind vectors, so the renderer is unchanged.
- Step B: the renderer copies a batch's slices one after another into the instance buffer and issues one draw. That copy already happens in `present`; the extra copy in `draw` goes away.

## 2. Prepaint

Add a cache-scope stack: one scope per cached `AnyView` instance, keyed by its `GlobalElementId` (one hash per view).

- **Element states.** `Frame.element_states` becomes per-scope maps. `with_element_state` (window.rs:2630) looks only inside the current scope. Reusing a view moves its scope and child scopes from `rendered_frame` to `next_frame`. This removes `accessed_element_states`, the per-element `remove_entry`/`insert` in `Frame::finish` (805-815), and both `GlobalElementId` clone loops (`SmallVec<[ElementId; 32]>`). That is the 8% ElementId bucket.
- **Hitboxes.** Store each scope's hitboxes as `Rc<[Hitbox]>` plus their union. `hit_test` (775) walks the segments in reverse and skips a segment when the mouse is outside its union. The skip is exact, because no hitbox inside could match and so no `BlockMouse` break is missed. Hitbox IDs stay the same, which matters because reused listeners captured them.
- **Dispatch tree.** One node exists per element (element.rs:419). `reuse_subtree` (key_dispatch.rs:263) calls `push_node` and clones the `KeyContext` per node. Replace that with a bulk extend: `mem::take` the nodes, add the index delta to parents, and update the focus and view maps only for nodes that have them. This stays O(nodes) but is memcpy-class work. A segmented tree would touch 34 `DispatchNodeId` uses; defer it unless measurements show it matters.
- **Listeners, cursors, input handlers, tab stops.** Move each scope's vectors whole. They are already moved with `take` today.
- **Line layouts.** `reuse_layouts` (line_layout.rs:429) does two hash operations per line, for each reused range. Keep a per-scope list of keys alive and move it whole; sweep for eviction on an amortized schedule. This is not in your breakdown, so measure first.
- **`transact`.** Its rollback (window.rs:2452) must truncate segments. Using `Rc` for immutable data makes a retry after rollback correct. Today it is lossy: tooltips and dispatch listeners are taken, not copied.

## 3. Sorting

The per-kind vectors are not nearly sorted:
- Depth-first paint produces a sawtooth: row background at order 2, its text at 3, the next row's background back at 2.
- Lines that do not overlap share one order, so monochrome sprites form huge same-order buckets. `tile_id` is effectively random inside a bucket, which is why that sort does real work.

Orders cannot be assigned so they arrive already sorted. Sequence numbers would end a batch at every kind change, which loses batching.

O(n) is possible with a stable counting sort by order. It is exact for every kind except the `tile_id` tie-break on sprites. Dropping that tie-break gives insertion order inside a layer. Pixels would differ only where two differently coloured glyphs of one line overlap with nonzero coverage. **Decision needed:** keep the exact key or accept that difference.

With chunks, sorting runs only when a view repaints, so the exact key can stay at low cost.

## 4. Commits

Percentages are guesses at instruction reduction for `stress.windows_idle`. The inclusive shares overlap, so they do not add up exactly.

| Commit | Change | Est. reduction | Main risk |
|---|---|---|---|
| C0 | Linux-runnable oracle test: random paint sequences with nested cached views and layers. Assert that for every overlapping pair a then b, a's batch comes first, or both share a batch with a first. Add counters: tree inserts, primitives copied, chunks, batches. | 0% | none |
| C1 | Counting sort for kinds without a secondary key, plus an already-sorted check | 3-6% | low |
| C2 | `BoundsTree` max-query and insert with an explicit order; no behaviour change | 0% | low |
| C3 | Chunk recording, `Rc` reuse, flattening in `finish` | 35-45% | higher orders give more batches (watch the counter); layer fallback; deferred draws |
| C4 | Renderer consumes the run list directly; drop the flatten copy | 5-8% | metal_renderer.rs had uncommitted changes in the workspace when I read it, so expect conflicts |
| C5 | Per-scope element states | 8-12% | moving state for a view rendered at two IDs |
| C6 | Bulk move for the dispatch tree | 3-6% | focus-path regressions |
| C7 | Hitbox segments and the `hit_test` skip | 2-4% | `transact` truncation |
| C8 | Listeners, cursors, tab stops per scope | 1-3% | low |
| C9 | Line-layout keep-alive | 0-5% (unmeasured) | eviction timing |

Allocations for reused views should drop to about 0 if sealed chunk vectors are recycled through `Rc::try_unwrap` when a frame is cleared.

## Caveats
- **The benchmark forces draws that production does not make.** `draw` runs only when something is invalidated. `refresh()` sets `refreshing`, which turns off all caching (view.rs:210), and hover handling calls it (div.rs:2112-2345). Skipping the whole window when nothing is dirty would only help forced draws, so I would not build it. Turning those `refresh()` calls into view notifies is a separate, likely larger, real-world win.
- **Remaining floor.** After these steps, what is left is the uncached root chrome: the 13% taffy layout plus its `Interactivity` prepaint and paint. Moving the chrome into a cached view is the next lever.
- **Unverified assumption.** I assumed the replay, tree and sort costs come almost entirely from reused ranges, not from the root's own primitives. A per-range counter in C0 would settle this.

The next step is C0. Its oracle and counters will confirm or correct the C3 estimate before any structural change.