# Performance review 1: gpui hot paths

An expert read of gpui 0.2.2 (gpui-upstream `ev` at 64421fc1) for many windows, very large sessions, and many concurrent sessions. File references are to that tree. Claims marked "guess" were not measured.

I found ten main costs. The biggest is that a fully cached frame still costs O(everything in the window), not O(what changed). gpui's `.cached()` views skip `render()` and layout. But each redraw of a dirty window still copies every hitbox and listener, deep-clones every element-state key, re-inserts every primitive into the `BoundsTree`, re-sorts, and re-encodes the whole Metal scene. Fixing that floor matters more than any single micro-optimization.

Paths are relative to `/home/cirocosta/.local/share/agi/namespaces/ev/workspaces/gpui-fork/src`. "Guess" marks claims I did not measure.

## 1+2. Top 10 costs and replacements

**1. Cached-view replay is O(content). Very hot.**
- Evidence: `reuse_prepaint`/`reuse_paint` copy hitbox, tooltip, cursor, input-handler and listener ranges, and clone every `GlobalElementId` key (window.rs:2232-2330). `Scene::replay` calls `insert_primitive` again for every primitive, and each insert walks the `BoundsTree` with `find_max_ordering` (scene.rs:115-123, bounds_tree.rs:35-75). That includes every glyph sprite.
- Fix: retained per-view chunks. Each cached view owns stable segments: primitives per kind, hitboxes, listeners and element-state keys. A frame becomes a list of chunk references with a draw-order base. Reusing a view is a push, not a copy.
- Gain: a cached frame costs O(views).
- Risk: internal only. Bounds are already part of the cache key (view.rs:205-216), so an offset change invalidates the chunk.

**2. `GlobalElementId` is `SmallVec<[ElementId; 32]>`. Hot.**
- Evidence: the id stack is cloned for every element that has an id (element.rs:276, 354-364; window.rs:1841). `with_element_state` clones the key twice, does up to two map removes and one insert (window.rs:2638-2647). `Frame::finish` rehashes every key again (window.rs:805-811). Hashing walks the whole path, including string contents, and clones bump atomic `Arc` counts. Guess: ~1.3 KB inline per id.
- Fix: keep a running 64- or 128-bit path hash on the stack, so `GlobalElementId` becomes a `Copy` integer. Use one `FxHashMap<(u128, TypeId), Slot>` with a `last_seen_frame` stamp instead of two maps plus an accessed list, and sweep stale slots every N frames.
- Risk: the field is `pub(crate)`, so the API is unchanged. Collisions are negligible at 128 bits.

**3. The layout tree is rebuilt every frame. Hot on uncached views and list items.**
- Evidence: `taffy.clear()` runs every frame (taffy.rs:49-53, window.rs:1934), so taffy's per-node cache never survives a frame. `Style` is passed by value and converted each time (taffy.rs:55-77), and grid templates allocate (taffy.rs:~312). Each text node boxes a measure closure (taffy.rs:79-100, text.rs:343). `layout_bounds` recurses through a hashmap (taffy.rs:239-260).
- Fix, step 1: intern styles to a `StyleId` keyed by hash and cache the taffy conversion. Replace the boxed closures with a `Measure::Text(id)` enum. Skip layout entirely for cached-view hits.
- Fix, step 2, only if profiles show layout dominates: a flex-only engine over flat SoA arrays (styles, child ranges in one `Vec<u32>`, results), with absolute bounds in one top-down pass.
- Risk: matching taffy's min-content and percent behaviour.

**4. Div construction and style. Hot.**
- Evidence: `Interactivity` holds about 15 `Vec`s plus `Box<StyleRefinement>`, so each div costs at least one malloc per frame (div.rs:1478-1534). `compute_style_internal` runs four times per div per frame (div.rs:1615, 1655, 1797, 2467). Each run is `Style::default()` plus refines, which clone the `box_shadow` `Vec` and the `SharedString`/`Arc` text fields. Listeners are boxed in the div and then boxed again by `on_mouse_event` (window.rs:3427). Every element also pushes a dispatch node with three `Vec`s (element.rs:419, key_dispatch.rs:83-91).
- Fix: compute the style once and keep it in arena layout state. Store `base_style` inline. Put listeners in a per-frame bump arena with a drop list. Create a dispatch node only for elements that have key context, focus or listeners.
- Risk: low.

**5. `window.refresh()` defeats every cache in the window. Hot in practice.**
- Evidence: `refreshing = true` (window.rs:1367-1372) makes every view skip its cache (view.rs:213). gpui calls it on press and release, drop, click and tooltip show/hide (div.rs:2112, 2143, 2173, 2223, 2326, 2345, 2616-2633, 2783). ev-view calls it about 60 times outside tests, 16 of them in root/idle.rs.
- Fix: call `cx.notify(current_view)` instead, and audit the app's calls.
- Gain: large for little effort.

**6. Dirty marks spread to all ancestors, and animations re-render them. Hot with spinners and streaming rows.**
- Evidence: `mark_view_dirty` marks every ancestor (window.rs:1304-1318). `request_animation_frame` notifies the current view (window.rs:1654-1657). So a spinner in a sidebar row re-runs `Root::render` on every vsync.
- Fix: split "paint dirty" from "layout dirty". A cached view with a definite size acts as a relayout boundary: its parent keeps its chunk and re-links the child's chunk. Only a change in the child's size spreads upward.

**7. `list` re-renders every visible item every frame. Hot for transcripts.**
- Evidence: visible items are rendered and laid out each frame even when their height is cached (list.rs:640-660). The `SumTree` is rebuilt each frame (list.rs:613, 742-748). A width change rebuilds all n items as unmeasured, which is O(100k) with allocations on every resize frame (list.rs:1024-1037). `uniform_list` renders item 0 on every layout just to measure it (uniform_list.rs:650-671).
- Fix:
  - Cache each item's chunk, keyed by an app-supplied version plus width.
  - Store heights in a Fenwick tree (`Vec<f32>`, in-place updates, no allocation).
  - Invalidate on width change with a generation counter, and re-measure lazily near the viewport, keeping the scroll anchor.
- Risk: keep the `ListState` API (`splice`, `reset`, `scroll_to_reveal_item`, `bounds_for_item`) unchanged.

**8. Text caching. Hot on scroll and resize.**
- Evidence: the line-layout cache is per window and holds only two frames (line_layout.rs:392-404, 458-466). Text that scrolls away for one frame, or appears in another window, is shaped by CoreText again. Each lookup hashes the full text (line_layout.rs:480-490), and `reuse_layouts` rehashes again (line_layout.rs:433-447). `compute_runs` clones `TextStyle` per run (text.rs:208-233). `resolve_font` hashes the `Font` per run (text_system.rs:~457). `text_style()` folds the style stack on every call (window.rs:1440).
- Fix: one app-wide shaped-line cache, keyed by (font-run ids, size, 64-bit text hash) with a content check. Evict by CLOCK or LRU under a byte budget. Cache the text hash next to the `SharedString`. Intern `Font` to `FontId` with a pointer-equality fast path. Cache wrap boundaries separately by (layout, width).
- Risk: memory. Positions are in logical pixels (guess: shareable across windows with the same scale).

**9. Mouse dispatch is O(all listeners). Medium.**
- Evidence: every mouse move calls every listener twice, with a downcast each time (window.rs:3691-3712). Hit testing is a linear scan (window.rs:773-795), and there is one hover closure per hoverable div (div.rs:2068-2080).
- Fix: bucket listeners by event `TypeId` and hitbox id. Compute hover changes centrally by diffing hit-test sets, then notify only the owning views. Store hitboxes as SoA `f32` arrays for the scan.
- Risk: keep the capture/bubble order.

**10. Per-window renderer. Memory and GPU.**
- Evidence: each window has its own `MetalAtlas`, so glyphs are rasterized and uploaded once per window (metal_renderer.rs:253). On every resize it allocates a full-size path texture plus a 4x MSAA texture, even with no paths (metal_renderer.rs:316-342). My arithmetic: about 120 MB per Retina window, about 1.9 GB at 16 windows. `needs_present` re-encodes the full scene every vsync for 1 s after any input (window.rs:1037-1060).
- Fix: one device, queue and atlas per scale factor; allocate path textures lazily, sized to path bounds; Shared storage on Apple Silicon; drop or limit the 1 s re-present.

Skeptical notes:
- Scene sorting (scene.rs:125-135) is probably not hot. The data is nearly sorted, and Rust's stable sort detects runs. A radix-sorted SoA scene buys little. The `BoundsTree` inserts and the double storage (`paint_operations` plus per-kind vecs, with `Path` vertex clones) cost more.
- The element arena itself is fine. The cost is everything that lives outside it.
- Builder-chain moves of a ~1 KB `Div` are a guess. Check with `size_of` and cargo-asm.

## 3. Why many windows and many sessions scale poorly

- **One `CVDisplayLink` per visible window** (mac/window.rs:476-494, display_link.rs). Each fires every vsync, even when the window is clean (mac/window.rs:2163). 16 windows at 120 Hz means about 1,900 idle main-thread wakeups per second. Fix: one link per display, fanned out only to dirty windows. Stop it when nothing is dirty and restart it on invalidate. Draw all dirty windows in one tick and clear the arena once.
- **Focus-handle scan on every effect.** `release_dropped_focus_handles` runs on every pass of the effect-flush loop. It takes a write lock and scans every focus handle in the app (app.rs:1204, 1279-1299). Fix: a dropped-handle queue, filled when a refcount reaches zero, so the scan runs only when something was dropped.
- **Accessed-entity bookkeeping.** `detect_accessed_entities` clones the whole accessed set twice for every uncached view render (app.rs:794-806). `record_entities_accessed` rewrites the entity-to-window map on every draw (app.rs:808-833). Fix: a push-only `Vec` log with start indices, deduplicated at the end of the frame, and update the map by diff.
- **Coarse entities defeat per-window notify.** gpui's notify fan-out is already per window (app.rs:2034-2056). But if one shared listing entity is read by every window, each update dirties all 16. In ev-view, `follow_machines` runs once per window (root.rs:378-391), so each listing update is processed N times. Fix: one entity per session row, shared across windows, and each row as a cached view.
- **No priorities on the main queue.** Foreground tasks use FIFO `dispatch_async_f` (mac/dispatcher.rs:47-55), so 64 streams hopping to the main thread compete with frames and input. Each spawn also allocates `Box::pin` plus an `async_task` header (executor.rs:145-175, 471-489). Fix: background tasks push into one queue per session. One main-thread drain, armed by an atomic flag, applies all pending updates in a single `App::update` with a time budget (about 4 ms). This needs no gpui change and is the biggest lever for 64 sessions.
- **Minor:**
  - `bind_keys` refreshes every window with caches off (app.rs:1676-1686).
  - `SubscriberSet::retain` removes and reinserts a `BTreeMap` entry on every emit (subscription.rs:116-153).

## 4. Order of work (payoff / effort)

1. Add counters per window and frame: elements built, cache hits, taffy nodes, primitives replayed, shaping misses, allocations (ev-view's perf counting allocator already exists). Small effort; every later step needs it.
2. Shared display link that stops when idle, and drop the 1 s re-present. Small to medium; large idle win at 16 windows.
3. Replace `window.refresh()` with notify in div.rs, and audit the app's calls. Small; large win.
4. Ingestion coalescing, the focus-handle queue, and the accessed-entities `Vec`. Small to medium; large win for 64 sessions.
5. Shared device and atlas, lazy path textures. Medium; memory and GPU.
6. Hashed `GlobalElementId` with a single generation-stamped state map. Medium; high.
7. Shared LRU line cache, cached text hashes, `FontId` interning. Medium; high for scrolling.
8. Div: style computed once, arena listeners, fewer dispatch nodes. Medium.
9. List: Fenwick heights, lazy width invalidation, per-item caching. Medium to large.
10. Retained per-view chunks plus relayout boundaries. Large; highest ceiling.
11. Own layout engine. Large and risky; do it only if step 1 shows layout dominates after steps 6-10.