# Rendering

Rendering in ev-gui, the user interface framework behind ev's macOS
viewer, turns element geometry into draw calls, commands for the graphics
processing unit (GPU). Draw order determines visible pixels and affects
frame cost. Metal, Apple's graphics programming interface, executes the
calls on macOS; the test platform builds scenes but draws nothing. Read
[Elements](elements.md) and [Frames](frames.md) first.

## Mental model

Painting records geometry on the central processing unit (CPU). Calls to
`Window::paint_*` add primitives to a `Scene`: rectangles called quads,
shadows, paths, lines, and textured rectangles called sprites. A cached
view can reuse a recorded chunk instead of repainting its primitives;
read [Scene chunks](#scene-chunks-reusing-a-cached-view). The renderer
groups same-kind primitives into batches to draw together.

All primitive kinds except `Path` use `#[repr(C)]` structs that the
renderer copies into a GPU buffer. A path owns a vertex vector and needs
an intermediate rasterization pass before it can draw as sprites.

```mermaid
flowchart TD
    A["Element::paint"] -->|"Window::paint_*"| B["Scene: clip and assign draw order"]
    B -->|"record by kind"| C["Primitives and cached-view chunks"]
    C -->|"Scene::finish"| D["Flatten, sort, and hide covered quads"]
    D -->|"Scene::batches"| E["Batches by kind, constrained by order and texture"]
    E -->|"non-path batch"| F["Copy structs, then draw the batch"]
    E -->|"path batch"| G["Rasterize to intermediate texture, then draw sprites"]
    F -->|"complete frame"| H["Present Metal layer drawable"]
    G -->|"complete frame"| H
```

Implementation: [scene.rs](../../crates/ev-gui/src/scene.rs) and
[metal_renderer.rs](../../crates/ev-gui/src/platform/mac/metal_renderer.rs).
The test platform's empty `draw`:
[test/window.rs](../../crates/ev-gui/src/platform/test/window.rs).

## Primitives

Every primitive carries a draw `order`, `bounds`, and a `content_mask`
(the clip rectangle) in `ScaledPixels`, which are device pixels. The
`Window` painting methods scale logical pixels and apply element opacity.
A texture atlas packs many small images into regions called tiles.

| Kind | Painted by | What it is |
| --- | --- | --- |
| `Shadow` | `paint_shadows` | A blurred rounded rectangle. |
| `Quad` | `paint_quad` | A background color or gradient, border widths and color, corner radii, and solid or dashed `BorderStyle`. |
| `Path` | `paint_path` | A triangle list with a fill `Background`. |
| `Underline` | `paint_underline`, `paint_strikethrough` | A straight or wavy line. |
| `MonochromeSprite` | `paint_glyph_born` (crate-internal, called by text painting), `paint_svg` | An alpha-only atlas tile tinted with a color. Both methods set the identity transform, adding no rotation or scaling. |
| `PolychromeSprite` | `paint_emoji`, `paint_image` | A color atlas tile with opacity and corner radii. |

The C header generator `cbindgen` produces the shaders' `scene.h` from
Rust types in [build.rs](../../crates/ev-gui/build.rs). These structs must
match byte for byte; `Underline` and `PolychromeSprite` pad for alignment.

## Draw order without z-indices

`Scene::insert_primitive` clips a primitive's bounds to its content mask
and drops it if nothing remains. Unless a [layer](#layers) (a group sharing
one order) is open, it asks the scene's `BoundsTree`, a spatial index of
inserted primitives, for an order: one more than the highest order among
earlier primitives whose clipped bounds intersect. Lower orders draw
first. This gives two properties:

- Overlapping primitives draw in paint order, so a child painted after
  its parent's background lands on top.
- Primitives that do not overlap can share an order, even across
  elements, and batch together when their kinds and textures permit.

The tree in [bounds_tree.rs](../../crates/ev-gui/src/bounds_tree.rs) stores
each node's highest order in a bounding-volume hierarchy, a binary tree
whose parent rectangles enclose their children's. To choose an insertion
child, it minimizes width plus height (half-perimeter) of a rectangle
enclosing that child and the new primitive. Searches prune subtrees whose
orders cannot win and check the last inserted leaf first. Insertion paths
at least 64 levels deep trigger a subtree rebuild.

### Layers

`Window::paint_layer(bounds, f)` inserts the bounds into the tree once
and gives primitives painted inside `f` that order, except inside nested
layers. Use a layer for parts that do not overlap each other.
`paint_line` in [line.rs](../../crates/ev-gui/src/text_system/line.rs)
wraps a text line in a layer. Its glyphs share an order but still split
into batches if they mix emoji with text or span atlas textures.

A layer does not clip primitives to its bounds. The tree sees only the
layer bounds, so pass bounds that cover everything the closure paints.
If the bounds miss the content mask, the closure still runs, but no layer
is pushed. Without an enclosing layer, each primitive then gets its own
order. A nested layer takes a new order above what its bounds overlap.

Within one order, `PrimitiveKind` determines draw order: shadows, quads,
paths, underlines, monochrome sprites, and polychrome sprites. A quad
painted after a glyph in the same layer still draws below it. Outside a
layer, a later overlapping primitive draws on top regardless of kind;
see [tests.rs](../../crates/ev-gui/src/scene/tests.rs).

## Scene chunks: reusing a cached view

A scene chunk is the sealed, sorted paint output of a cached view, which
a later frame can reuse whole instead of repainting. Read
[View caching](frames.md#view-caching) for reuse conditions. When a cached
view repaints, `Window::paint_chunk` wraps painting in `Scene::begin_chunk`
and `end_chunk`. A separate recorder with its own bounds tree assigns
local orders from 1 to `max_order`. `end_chunk` sorts primitives into an
`Rc<SceneChunk>`, a reference-counted chunk retaining nested chunks.

Outside a layer, a nonempty chunk takes `max_order` consecutive orders
above everything its bounds overlap, in one `BoundsTree::insert_spanning`
call, preserving its primitives' relative order.

The scene records top-level `PaintOperation`s (primitives, layer starts
and ends, and whole chunks) so later frames can replay them. On the next
frame, a clean view's `Window::reuse_paint` calls `Scene::replay` to
re-insert that view's operations from the previous frame's scene. A reused
nonempty chunk outside a layer needs one reference-counted clone and one
tree insertion.

Inside an open layer, `begin_chunk` declines to start a chunk, so the view
paints into that layer. A reused chunk inserted there is flattened at the
layer's order. `Scene::clear` recycles chunks' buffers when no frame
retains them. See [window.rs](../../crates/ev-gui/src/window.rs).

## Finishing and batching

`Scene::finish` builds the per-kind vectors the renderer reads: the top
level's primitives and each chunk's primitives raised by its base order,
sorted by order. Sprites sort by `(order, texture)`. For an unsorted set
of more than 2048 sprites, `sort_sprites` sorts compact keys and moves
each sprite once. Paths receive their `PathId` during finishing.

`hide_covered_quads` hides quads fully covered by later opaque, flat
quads, such as a window background under panes that tile it. It considers
up to 8 of the largest occluders with visible area at least `128 * 128`
device pixels. Only solid, opaque quads with no rounding or border widths
can hide others. Several occluders can cover a quad together. The pass
empties the hidden quad's content mask rather than removing it, keeping
order and vector positions. It leaves a quad visible if coverage testing
produces more than 16 uncovered pieces.

`Scene::batches` returns a `BatchIterator` that picks the smallest next
`(order, kind)` and extends that kind's batch while its items sort before
the next competing kind. Batches can span orders; sprite batches also
stop at texture changes because a draw call binds one texture. Each
`PrimitiveBatch` borrows a scene-vector slice, so batching copies nothing.

## The Metal renderer

### Shared GPU state

`MacPlatform`, the macOS backend described in [Platform](platform.md),
owns a renderer `Context`; its first window creates the shared `Gpu`.
A `OnceLock` shares the device, buffer storage options, command queue,
pipelines, unit-quad vertex buffer, and atlas, including cached glyphs.

`shaders()` selects the GPU and initializes its shader library once per
process in a `OnceLock`. It sorts devices by `(is_removable, is_low_power)`
and takes the last: removable external GPUs take precedence, followed by
low-power integrated GPUs over discrete ones. Apple Silicon has one GPU.

### Per-window state

Each `MetalRenderer` owns a `CAMetalLayer`, a Core Animation layer that
Metal draws a window's pixels into. It uses `BGRA8Unorm` pixels and at
most three drawables, the surfaces Metal presents to the screen. The
first frame that contains a path creates window-sized targets: a 4x
multisample antialiasing (MSAA) target with four samples per pixel, and a
resolve texture receiving one averaged color per pixel. On Apple-family
GPUs, `Memoryless` MSAA samples stay in GPU on-chip memory for the pass,
without reaching main memory.

Hidden windows (minimized, fully covered, or on another Space, a macOS
virtual desktop) release path and offscreen targets through
`release_hidden_textures`; a later frame recreates them as needed.
When AppKit, the macOS windowing framework, requests a layer display,
`displayLayer:` enables `presents_with_transaction` so presentation
follows the layer change. These callbacks live in
[mac/window.rs](../../crates/ev-gui/src/platform/mac/window.rs).

### A frame

`MetalRenderer::draw(scene)` draws one frame in this sequence. Path
batches change step 3, as described after the list.

1. Take the next drawable and an instance buffer, GPU memory for primitive
   data, from the shared pool.
   The default buffer size is 2 MiB, using `StorageModeShared` on unified
   memory and `StorageModeManaged` otherwise.
2. Open a render pass that clears the target to transparent black, or
   opaque black if the layer is opaque.
3. Copy each batch's structs to the next 256-byte-aligned buffer offset.
   Bind its pipeline and six unit-quad vertices, then issue one
   `draw_primitives_instanced` call. This instanced draw repeats the six
   vertices once per primitive; each repetition is an instance.
4. Flush managed buffer bytes with `did_modify_range`, schedule
   presentation, and commit. For transaction presentation, commit first,
   wait until scheduled, then present. Return the buffer on completion.

A path batch ends the current pass, rasterizes triangles into the MSAA
target, resolves them, and starts a pass copying them back as sprites.
Blending a partly transparent pixel twice can change the result, so each
pixel is copied once. When paths share an order, the renderer assumes disjoint
bounds and copies each path's clipped bounds separately. For mixed
orders, it copies one union rectangle. Curves use Loop-Blinn rendering:
per-vertex `st` coordinates define a quadratic curve inside a triangle.
`Path::push_triangle` stores them; the fragment shader uses `s^2 - t` and
its gradient to antialias the edge.

The vertex shader reads each instance by `instance_id`, places the quad,
and computes clip distances against its content mask. Monochrome sprites
apply that clip test in the fragment shader instead.

If encoding fails, the pool doubles its buffer size and the renderer
encodes the frame again. The ceiling is 256 MiB: a failure at that size
logs `instance buffer size grew too large` and drops the frame without
presenting it. The retry path also handles a missing path target, so
`retrying with larger instance buffer size` in the log alone does not
prove buffer exhaustion.

`draw_offscreen` draws into a private texture, waits for the GPU, and
returns its execution time, or `None` for a zero-sized target or encoding
failure at the buffer ceiling. The viewer uses it for hidden-window
performance runs; read [Performance](performance.md) for measurement limits.

### Shaders and the `runtime_shaders` feature

| Build | What `build.rs` does on macOS | How `shaders()` loads it |
| --- | --- | --- |
| Without `runtime_shaders` | Runs `xcrun metal` and `metallib` on `shaders.metal` with `scene.h`. | Calls `new_library_with_data` on the embedded `shaders.metallib`. |
| With `runtime_shaders` | Joins `scene.h` and `shaders.metal` into `stitched_shaders.metal`. | Calls `new_library_with_source` to compile the source. |

[Cargo.toml](../../Cargo.toml) enables `runtime_shaders` for ev-gui's
consumers, so shaders compile at run time instead of during the build.
Because compilation takes time, `MacPlatform::run` in
[mac/platform.rs](../../crates/ev-gui/src/platform/mac/platform.rs) starts it
on a `shaders` thread at launch; the first window waits only for what remains.

In [shaders.metal](../../crates/ev-gui/src/platform/mac/shaders.metal),
`quad_fragment` uses signed distance fields for edges and fast paths for
unrounded, borderless quads. `monochrome_sprite_vertex` fades in recent
glyphs using `born`, their appearance time; 0 disables fading.
`StyledText::reveal` uses this for streamed text; read [Text](text.md).
Primitives carry `Hsla` (hue, saturation, lightness, and alpha) colors.
`hsla_to_rgba` converts them to red, green, blue, and alpha (RGBA).

## The sprite atlas

Glyphs, Scalable Vector Graphics (SVG) assets, and images become atlas
tiles, so a sprite batch can bind one texture for many draws. `PlatformAtlas` in
[platform.rs](../../crates/ev-gui/src/platform.rs) looks up an `AtlasKey`:
`Glyph(RenderGlyphParams)`, `Svg(RenderSvgParams)`, or
`Image(RenderImageParams)`. On a miss, `get_or_insert_with` calls its
builder for a size and pixel bytes. Glyphs and SVGs use alpha-only
`A8Unorm` textures; emoji and images use `BGRA8Unorm`, with blue, green,
red, and alpha channels.

`MetalAtlas` uses `etagere`, a Rust rectangle-packing crate, with one
`BucketedAtlasAllocator` per texture. It tries textures newest first, then
creates one with each dimension between 1024 and 16384 device pixels.
`replace_region` uploads the pixels. Implementation:
[metal_atlas.rs](../../crates/ev-gui/src/platform/mac/metal_atlas.rs).

`remove` unmaps each key once, even across windows sharing an atlas. With
no frame in flight, it returns the tile to `etagere` immediately.
Otherwise it retires the tile: frames still on the GPU may sample it, so
it stays reserved until every frame started before removal completes.
`draw_primitives` holds an `AtlasFrame` guard until command-buffer
completion. Freeing a texture's last tile frees the texture and makes its
slot reusable. A sprite batch with an empty texture slot draws nothing.
Glyph and SVG tiles stay in the atlas; `App::drop_image` removes images.

## SVGs and images

`Window::paint_svg(bounds, path, color, cx)` keys tiles by asset path and
device size times `SMOOTH_SVG_SCALE_FACTOR` (2). On a miss,
`SvgRenderer::render` in
[svg_renderer.rs](../../crates/ev-gui/src/svg_renderer.rs) loads assets through
`AssetSource`, parses with `usvg`, rasterizes with `resvg`, and keeps
only alpha. The sprite draws centered in `bounds` at half the tile size,
tinted with `color`. SVG text loads a system font database once on demand.

The `img` element in [img.rs](../../crates/ev-gui/src/elements/img.rs)
accepts an already decoded `Arc<RenderImage>` of BGRA pixels; it does not
decode images itself. `Window::paint_image` keys the tile by image ID and
inserts a `PolychromeSprite`. `App::drop_image` in
[app.rs](../../crates/ev-gui/src/app.rs) defers removal to the end of the
current [effect cycle](app-and-entities.md#the-effect-queue), after the
frame when called during paint. It removes the image's tile from every
window's atlas and notifies the views that painted it so they draw again.

## Pitfalls and invariants

- Call painting methods only in the paint phase; they assert that phase
  with `debug_assert_paint`.
- Do not rely on paint order within a layer, or paint outside its bounds.
