# Performance review 3: retained rows, layout, text, and moves

An expert design from the macOS profiles of `session.stream` and `transcript.scroll` after scene chunks landed. Sizes were measured with `size_of` in a release build. File references are to crates/ev-gui and ev-view at the time.

I've written the design below. The biggest finding is a size measurement: I built a scratch crate that prints `size_of`, release build. `GlobalElementId` is 1288 B, and it sits inline in every element's draw state, so even a text element takes 1408 B. I didn't edit the repo or change git state. The scratch crate is at `/tmp/claude-1000/-home-cirocosta-dev-cirocosta-ev/d945427a-350a-41ac-956e-655fcff3e1c0/scratchpad/sizes`.

**Measured sizes:**

| Type | Bytes |
|---|---|
| `GlobalElementId` | 1288 |
| `Drawable<StyledText>` | 1408 (the element itself is 80) |
| `Drawable<Div>` | 2168 |
| `Div` | 768 (`Interactivity` 680) |
| `Style` / `StyleRefinement` | 624 / 632 |
| `TextStyleRefinement` | 200 |
| `WrappedLine` / `ShapedLine` | 2984 each |
| `taffy::Style` | 536 |
| `TextRun` | 144 |

## 1. Retained list rows

**API.** ev-view already keeps `rows: Vec<(Row, u64 shape)>` (listing.rs:64-89).
```rust
pub struct RowKey { pub id: u64, pub version: u64 }
list(state, render_item).row_key(|ix, cx| -> Option<RowKey>)
```
- The list calls `row_key` only for visible rows. `None` means the row is not retained.
- `StateInner` gets `retained: FxHashMap<id, RetainedRow>`. It is keyed by id, not index, so entries survive splices. Entries not drawn last frame are dropped.

**What `RetainedRow` holds:**
- version, width, and an environment stamp (rem size, scale, a hash of the text style computed once per list, a theme epoch);
- size, and the origin where the row was recorded;
- its own hitboxes, in recording coordinates and not clipped by the viewport;
- an `Rc<SceneChunk>`;
- ranges into `rendered_frame` for dispatch nodes, element-state keys, mouse listeners, cursor styles and tab stops, re-stamped every frame the way `AnyViewState` is (view.rs:216-235);
- accessed entities, focus ids, and a `translatable` flag.

**When a row is reused.** All of these must hold:
- version, width and environment are equal;
- the id is not in `window.dirty_rows`;
- accessed entities minus the host view do not intersect `dirty_views`;
- the user did not call `window.refresh()`;
- the offset is zero, or the row is translatable and the offset is a whole number of device pixels.

**Changes in list.rs:**
- `layout_items` (641-645): on a hit, skip `render_item` and `layout_as_root` and use the cached size. `ItemLayout` becomes `Fresh(AnyElement) | Retained(id)`.
- `prepaint_items` (815-817): record fresh rows under a root content mask that replaces the viewport mask instead of intersecting it. Replay retained rows.
- `paint` (1070-1073): paint fresh rows between `begin_chunk`/`end_chunk`, with `end_chunk` now returning the `Rc`. Add every row through a new `Scene::insert_chunk_at(chunk, offset, clip)`.

**How a scrolled row is translated:**
- **Paint chunks:** `flatten_into` (scene.rs:412) already clones every primitive through `extend_from` (92). Add the offset to bounds and content masks and intersect with the clip in that same pass, at almost no extra cost. Insert into the bounds tree with the translated bounds. Path vertices either get translated too or the row is marked not translatable.
- **Glyphs:** `paint_glyph` derives the subpixel variant from the fractional part of the device position (window.rs:3011-3013), and macOS uses 4 Y variants. A translation is exact only for whole device-pixel offsets. So snap the list's scroll top to 1/scale_factor; taffy rounding already makes row heights whole device pixels. Any other offset falls back to a fresh render.
- **Hitboxes:** copy the row's own hitboxes plus the offset, and set content_mask = (stored mask + offset) intersected with the viewport. Ids stay the same, so the id-based hover check (window.rs:521) still works.
- **Mouse listeners:** they capture absolute coordinates (div.rs:1931, 2200, 2299; text.rs:866; the TextLayout bounds used by selection). Don't rewrite them. Store shift = current origin - recording origin for each replayed listener range. During dispatch, shift `event.position` and `window.mouse_position()` by it. Everything a closure captured then stays consistent.
- **Not translatable** (set at record time): rows with input handlers (they hold bounds), deferred draws (`absolute_offset`), or surfaces. These rows are reused only at offset zero.

**Invalidation rules:**
- **Hover, group hover, press, tooltips, nested scroll, animation frames, image and SVG loads.** Replace the 15 `window.current_view()` captures (div.rs:1946, 2074, 2217, 2398, 2421; text.rs; img.rs; image_cache.rs; and in ev-view-document svg/cache.rs and diagram/raster.rs) with `window.current_boundary()`, returning `View(EntityId) | Row(list, id)`. Notifying a `Row` inserts it into `dirty_rows` and calls `mark_view_dirty(host)` (window.rs:1334), so cached ancestors render again but the list rebuilds only that row. This covers the `group("message")` hover on assistant cards.
- **Focus:** a change in the focus path marks dirty every row whose stored focus ids contain the old or new focus.
- **Selection:** selection.rs:683, 702, 716 and 952 call `window.refresh()` on each drag move, which turns off all caching. Replace them with a boundary notify. ev-view has 66 more `refresh()` calls to audit.
- **Ancestor re-renders:** view.rs:225 sets `refreshing=true` for the subtree of any view that renders fresh, and SessionView renders fresh on every stream frame. Split the flag in two. Rows ignore "an ancestor re-rendered" and honor only `window.refresh()`. A row that renders fresh sets the flag for its own nested cached views, which keeps the AnyView rule that nested ranges are reused only while their parent is.
- **Autoscroll retries:** `prepaint_items` runs inside `transact` and runs again on autoscroll, but `reuse_prepaint` *takes* tooltip requests (window.rs:2280). Clone them instead (`TooltipRequest` is `Clone`).
- **Streaming:** handled by the key version. One hazard: replayed listeners keep the values they captured. `copy_button` (cards.rs:429-432) captures the whole streamed text in stream part 0, so a retained part 0 would copy stale text. Read that text through an `Rc` at click time instead.
- **ev-view key:** id = hash(Row); version = shape ^ content epoch. Start conservative: bump the epoch on every SessionView change except `restream`. Rows that show live timers must put the displayed value in their key.
- **Safety net:** `EV_GUI_VERIFY_ROWS=1` renders retained rows fresh anyway and compares chunk hashes (after translation) and hitbox lists. It panics in tests.

**Fit with the existing chunks.** Row chunks become children of whichever recorder is open. `begin_chunk` refuses inside a layer (scene.rs:267). That is fine in ev-view, which only uses layers in line.rs and cards/layer.rs. A reused row then costs one hash lookup, a hitbox copy, a move of its dispatch subtree, listener moves, and one bounds-tree insert. Every element pushes a dispatch node (element.rs:~420), so the subtree move is O(elements); pruning those nodes comes later.

## 2. Taffy: keep it, don't reuse layouts across frames

Cross-frame reuse needs stable node identity across a tree that is rebuilt every frame, and only elements with ids have one. Row retention already removes taffy work for unchanged rows.

Cheap fixes now:
- Pass `&Style` (window.rs:3266, taffy.rs:56).
- Convert to `taffy::Style` (536 B) once per Div.
- Give text leaves a static default style (text.rs:343).
- Add the text memo from section 3.

Replace taffy only if, after retention, its own time is still over ~15% of session.stream. The engine would then be:
- **Features:** Block (auto margins), Flex (row/col, wrap, grow/shrink, gap, align/justify), absolute positioning, min/max, padding/border, overflow-scroll. No grid: ev-view has 0 grid uses, 36 `flex_wrap`, 44 `absolute`.
- **Data:** a per-frame structure-of-arrays. `Node{style: StyleId(u32), children: u32 range, measure: Option<u32>}`. Children go in one flat `Vec<u32>`; post-order construction makes each parent's range contiguous. Layout styles are interned (~100 B each), so ~3000 nodes share ~100 styles.
- **Passes:** bottom-up intrinsic sizes only where needed (auto basis, shrink-to-fit, absolute), then top-down with definite widths. Text is almost always measured at a definite width.
- **Text measure cache:** (TextKey, StyleId, width in device pixels) to size.
- **Cost:** 3-5x faster than taffy on this subset (guess). Risk is flex edge cases. Gate it with a differential test against taffy on dumped ev-view trees.

## 3. Text caching

**Shrink the results.** `decoration_runs` is a `SmallVec<[DecorationRun;32]>` stored inline (line.rs:37, 117). `TextLayoutInner` holds a `SmallVec<[WrappedLine;1]>` (text.rs:316), and `shape_text` returns one by value (text_system.rs:415). That copies about 3 KB per measure plus the replace at text.rs:425. Use `Arc<[DecorationRun]>` and `Rc<[WrappedLine]>`.

**One shared cache.** `LineLayoutCache` is per window and lives two frames (line_layout.rs:392, 458). A row that scrolls out loses its shaping, and N windows shape the same text N times. Move it into the App-wide TextSystem with generation-based eviction.

**Cheap keys.** Each lookup currently hashes and compares the full text.
- Key by `SharedString` identity: (Arc pointer, length), or the static pointer. The key holds a clone, so the pointer cannot be reused.
- Markdown inline text is pointer-stable, because `blocks()` caches `Rc<Vec<Block>>` (drawing.rs:733).
- Fall back to a content hash for other strings.

**Intern runs.** `TextRun` is 144 B: it is cloned per run (text_system.rs:416), and `resolve_font` hashes its `Font` every frame. Replace it with `TextRun{len: u32, style: TextStyleId}`.

**Cache the whole result.** (text id, runs id, font size) maps to `Rc<ShapedText{lines, min_content, max_content, sizes by width}>`. An unchanged `StyledText` then costs one lookup, and taffy's repeated measure calls hit a memo on the node. `StyledText::with_key(u64)` lets the app skip hashing runs.

**Smaller items:**
- Drop the per-line `to_string()` allocations (text_system.rs:510-513).
- Possible bug at text.rs ~372: a min-/max-content query (`wrap_width` None) returns the size cached for a definite width. This is a guess and probably harmless in column layouts.

## 4. Where the memmove comes from

1. **`GlobalElementId` (1288 B)** sits inline in every `ElementDrawPhase` variant (element.rs:315-340). Each phase does `mem::take` and then assigns the value back (element.rs:352, 399, 452). That is about 6 copies of 1.3 KB per element per frame. On top of that: stack clones (355), two key clones per `with_element_state` (window.rs:2687-2690), 1.3 KB hash-map keys, and clones in `reuse_prepaint`/`reuse_paint`. **Fix:** `GlobalElementId(u64)` as a rolling hash per stack depth, with a debug-only path map for the inspector and collision asserts.
2. **`WrappedLine`:** see section 3.
3. **`Style`:** `compute_style_internal` runs 3 times per Div per frame (div.rs:1615, 1655, 1797). The style then travels by value into `to_taffy` and the slotmap. **Fix:** compute it once in `request_layout` and apply only the hover/active/focus refinements at paint. Box the cold parts: `text` (200 B), `box_shadow`, the grid fields.
4. **`Interactivity`:** about 20 empty listener Vecs. Move them into one `Option<Box<Listeners>>`, which brings Div to ~150 B.
5. **`SharedString` (6-11%):** `text_style().cloned()` on each `with_text_style`, and `window.text_style()` folds the whole style stack again for every StyledText (text.rs:331, 460). **Fix:** a stack of `TextStyleId`s with the resolved style memoized.

## 5. Commit plan

All reductions are guesses until `ev-view perf` measures them.

| # | Commit | session.stream | transcript.scroll |
|---|---|---|---|
| 1 | Perf counters: rows fresh/retained, shape misses, nodes | 0 | 0 |
| 2 | `Arc` decoration runs, `Rc` lines | -4..-7% | -3..-5% |
| 3 | `GlobalElementId` as u64 | -8..-12% | -8..-12% |
| 4 | Style computed once per Div, boxed cold fields | -4..-8% | -4..-8% |
| 5 | Boxed listeners | -2..-4% | -2..-4% |
| 6 | Shared text cache, identity keys, interned runs | -5..-10% | -8..-12% |
| 7 | Boundary invalidation; selection off `refresh()` | ~0 | ~0 |
| 8 | `insert_chunk_at` plus unclipped recording; test fresh vs translated output in scene/tests.rs | ~0 | ~0 |
| 9 | Row retention at offset zero only, ev-view `row_key`, verify mode | -50..-70% on frames where no height changes | small |
| 10 | Scroll snapping, hitbox and listener shift | the rest | -55..-75% |
| 11 | Dispatch-node pruning; per-chunk GPU buffers to remove the `Scene::finish` flatten (8%) | | |

**Risks:**
- Stale captured data in replayed listeners (the `copy_button` case).
- Shared state that holds absolute coordinates (ScrollHandle `child_bounds`, `scroll_anchor`).
- Glyphs going wrong if scroll offsets are not snapped.
- Rolling back a replay inside `transact`.
- Element states of retained rows must be carried forward by key replay, or `Frame::finish` drops them (window.rs:826).
- The test-only `DRAWN` registry (selection.rs:294) is filled in prepaint, so retained rows skip it. Disable retention under `test-support` or replay it.