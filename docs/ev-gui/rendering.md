# Rendering

This page follows a frame from the moment an element paints to the
moment Metal presents it. You will learn what the `Scene` records, how
draw order is assigned without a z-index, how primitives are grouped
into batches, how cached views reuse their paint whole, and what the
Metal renderer does with each batch: instance buffers, pipelines, the
sprite atlas, and the shaders. It closes with SVGs and images.

Rendering is split in two so each half stays simple. Painting is
retained-mode bookkeeping on the CPU: elements call `Window::paint_*`
and the scene records plain `#[repr(C)]` structs. The renderer is a
plain loop over batches that copies those structs to the GPU and draws
each batch with one instanced call.

## From paint to pixels

```mermaid
flowchart TD
    A["Element::paint calls Window::paint_quad and others"] --> B["Scene::insert_primitive: clip, draw order"]
    B --> C["per-kind vectors: quads, sprites, paths, ..."]
    C --> D["Scene::finish: flatten chunks, sort by order"]
    D --> E["Scene::batches: runs of one kind and one texture"]
    E --> F["MetalRenderer::draw: copy each batch into the instance buffer"]
    F --> G["one instanced draw per batch, per-kind pipeline"]
    G --> H["present the CAMetalLayer drawable"]
```

The scene lives in [scene.rs](../../crates/ev-gui/src/scene.rs); the
renderer in
[metal_renderer.rs](../../crates/ev-gui/src/platform/mac/metal_renderer.rs),
[metal_atlas.rs](../../crates/ev-gui/src/platform/mac/metal_atlas.rs)
and [shaders.metal](../../crates/ev-gui/src/platform/mac/shaders.metal).
When and how often a frame is drawn is covered in [frames.md](frames.md).

## Primitives

Every primitive carries a draw `order`, `bounds` and a `content_mask`
(the clip rectangle) in `ScaledPixels`, that is device pixels. The
`Window` method scales from logical pixels and, for all kinds but
surfaces, applies the current element opacity before inserting.

| Kind | Painted by | What it is |
| --- | --- | --- |
| `Shadow` | `paint_shadows` | a blurred rounded rectangle |
| `Quad` | `paint_quad` | background (color or gradient), border widths and color, corner radii, solid or dashed `BorderStyle` |
| `Path` | `paint_path` | a triangle list with a fill `Background` |
| `Underline` | `paint_underline`, `paint_strikethrough` | a straight or wavy line |
| `MonochromeSprite` | `paint_glyph`, `paint_svg` | an alpha-only atlas tile tinted with a color, with a 2D `TransformationMatrix` |
| `PolychromeSprite` | `paint_emoji`, `paint_image` | a BGRA atlas tile with opacity, grayscale and corner radii |
| `PaintSurface` | `paint_surface` | a CoreVideo `CVPixelBuffer` (YCbCr) |

The Rust structs and the shader structs must agree byte for byte.
[build.rs](../../crates/ev-gui/build.rs) runs cbindgen over
`scene.rs`, `geometry.rs`, `color.rs`, `window.rs`, `platform.rs` and the
renderer to generate `scene.h`, which the shaders include. The `pad`
fields you see in `Underline` and `PolychromeSprite` exist for that
alignment.

## Draw order without z-indices

`Scene::insert_primitive` first intersects the primitive's bounds with
its content mask and drops it if nothing is left. Then it asks the
`BoundsTree` ([bounds_tree.rs](../../crates/ev-gui/src/bounds_tree.rs))
for an order: one more than the highest order of any earlier primitive
whose bounds intersect. Two consequences follow:

- Overlapping primitives draw in paint order, so a child painted after
  its parent's background lands on top.
- Primitives that do not overlap often share an order, even when they
  are of different elements, and can be drawn in the same batch.

The tree is an R-tree-like hierarchy of bounding boxes with a max order
per node. Insertion descends to the child whose union grows least
(half-perimeter), and prunes subtrees whose max order cannot win. It
also checks the leaf inserted last first, because a primitive usually
overlaps the one painted just before it.

### Layers

`Window::paint_layer(bounds, f)` calls `Scene::push_layer`, which
inserts `bounds` once and gives every primitive painted inside `f` that
one order. Use it for a group whose parts do not overlap each other,
such as a line of text: `paint_line` in
[line.rs](../../crates/ev-gui/src/text_system/line.rs) wraps each line
in a layer, so all its glyphs form one batch.

Inside one order, kinds draw in `PrimitiveKind` order: shadows, quads,
paths, underlines, monochrome sprites, polychrome sprites, surfaces.
That is why a text underline sits under its glyphs. It is also the
pitfall of layers: a quad painted after a glyph in the same layer still
draws below it. The test
`overlapping_primitives_draw_in_paint_order_across_layers` in
[scene/tests.rs](../../crates/ev-gui/src/scene/tests.rs) checks the
paint-order guarantee for layer-free scenes for this reason.

## Scene chunks: reusing a cached view

When a cached view paints fresh, the window wraps its paint in
`paint_chunk`, which calls `Scene::begin_chunk` and `end_chunk`.
Primitives go to a separate `Recorder` with its own bounds tree, so
their orders are local to the view (1 to `max_order`). `end_chunk`
sorts them and seals them into an `Rc<SceneChunk>` that also remembers
the chunks of nested cached views.

Inserting a chunk is one `BoundsTree::insert_spanning` call: the chunk
takes `max_order` consecutive orders above everything it overlaps, and
its primitives keep their relative order. Next frame, if the view is
still clean, `Window::reuse_paint` calls `Scene::replay`, which copies
the recorded `PaintOperation`s of that range from the previous scene;
a `PaintOperation::Chunk` is one `Rc` clone and one tree insert,
however many primitives it holds.

Inside an open layer every primitive must take the layer's order, so
`begin_chunk` declines there and the view paints into the layer, and
an inserted chunk is flattened at the layer's order. `Scene::clear`
gives the buffers of chunks no frame holds anymore back for reuse. The
design is recorded in
[perf-review-2.md](../../crates/ev-gui/docs/perf-review-2.md).

## Finishing and batching

`Scene::finish` builds the per-kind vectors the renderer reads: the
top level's primitives, then each chunk's raised by its base order,
sorted by order. Sprites sort by `(order, texture)`; above 2048 sprites
the sort works on compact keys and moves each sprite (about 112 bytes)
once (`sort_sprites`). Paths get their `PathId` here.

`Scene::batches` returns a `BatchIterator`. Each step peeks the next
order of every kind, picks the smallest `(order, kind)`, and extends
the batch while the next item of that kind sorts before the runner-up.
Sprite batches also stop where the atlas texture changes, since a draw
call binds one texture. The result, `PrimitiveBatch`, is a slice into
the scene's vectors, so batching copies nothing.

## The Metal renderer

### Shared GPU state

The `Gpu` struct holds the device, command queue, the shader library,
one `RenderPipelineState` per primitive kind (plus one for path
rasterization), a unit-quad vertex buffer, the sprite atlas and a
`CVMetalTextureCache`. `MacPlatform` owns a renderer `Context`, and the
first window to open creates the `Gpu` through a `OnceLock`; every
later window shares it. A new window therefore compiles no shaders,
and a glyph rasterized for one window is in the atlas for all.

`Gpu::new` sorts `metal::Device::all()` ascending by `(is_removable,
is_low_power)` and takes the last, so it prefers a removable eGPU, then a
low-power GPU. The code comment states only the second intent: prefer the
integrated GPU on Intel Macs (Apple Silicon has one GPU).

### Per-window state

Each `MetalRenderer` owns a `CAMetalLayer` (BGRA8, at most three
drawables) and, created only on the first frame that draws a path, two
window-sized textures for path rasterization. When AppKit asks the view
to display its layer, as on a bounds change, the window draws from
`displayLayer:` with `presents_with_transaction` on, so the frame
presents in step with the layer change (see [platform.md](platform.md)).

### A frame

`MetalRenderer::draw(scene)`:

1. Takes the next drawable and an instance buffer from a shared pool
   (2 MiB by default, `StorageModeManaged`).
2. Opens one render pass that clears the target, transparent unless
   the layer is opaque.
3. For each batch, copies the primitive structs into the instance
   buffer at the next 256-byte-aligned offset, binds the kind's
   pipeline and the six unit vertices, and issues one
   `draw_primitives_instanced` of 6 vertices times N instances. The
   vertex shader reads the instance by `instance_id`, places the quad,
   and computes clip distances against the content mask, which cut the
   pixels outside it (monochrome sprites test them in the fragment
   shader).
4. Commits, presents, and returns the buffer to the pool from the
   command buffer's completed handler.

If a scene does not fit, `draw_primitives` fails, the pool doubles its
buffer size and the frame is encoded again, repeating until it fits or the
buffer reaches 256 MiB.

Paths are the exception to one-call-per-batch. A path batch ends the
render pass, rasterizes all paths' triangles into the intermediate
texture with 4x MSAA, resolves, and starts a new pass that copies them
back as sprites. Each pixel must be copied once, for transparent paths: if
every path in the batch has one draw order their bounds are disjoint and
each path's bounds is copied; with mixed orders one union rectangle is.
Curves use the Loop-Blinn `st` coordinates `Path::curve_to` stores: the
fragment shader computes `s^2 - t` and its gradient to antialias the
curve edge.

`draw_offscreen` encodes the same scene into a private texture, waits,
and returns the GPU time; `ev-view perf` uses it for hidden windows.

### Shaders and the `runtime_shaders` feature

| Build | What `build.rs` does | How `Gpu::new` loads it |
| --- | --- | --- |
| default | `xcrun metal` and `metallib` compile `shaders.metal` with `scene.h` | `new_library_with_data` on the embedded `shaders.metallib` |
| `runtime_shaders` | writes `scene.h` + `shaders.metal` into one `stitched_shaders.metal` | `new_library_with_source`, compiled when the first window opens |

The workspace [Cargo.toml](../../Cargo.toml) enables `runtime_shaders`,
so ev builds never run the Metal compiler.

A few shader details worth knowing: `quad_fragment` is a signed
distance field with fast paths for unrounded, borderless quads;
`monochrome_sprite_vertex` fades a glyph in when its `born` time is
recent, using the clock the renderer passes per batch; colors arrive
as `Hsla` and convert in the shader.

## The sprite atlas

Glyphs, SVGs and images all become tiles in a texture atlas, so a
batch of sprites binds one texture. The interface is `PlatformAtlas`
in [platform.rs](../../crates/ev-gui/src/platform.rs):

```rust
// from platform.rs (pub(crate))
fn get_or_insert_with<'a>(
    &self,
    key: &AtlasKey,
    build: &mut dyn FnMut() -> Result<Option<(Size<DevicePixels>, Cow<'a, [u8]>)>>,
) -> Result<Option<AtlasTile>>;
```

An `AtlasKey` is `Glyph(RenderGlyphParams)`, `Svg(RenderSvgParams)` or
`Image(RenderImageParams)`. Glyphs and SVGs go to monochrome textures
(`A8Unorm`), emoji and images to polychrome ones (`BGRA8Unorm`).

`MetalAtlas` keeps a list of textures per kind, each with an etagere
`BucketedAtlasAllocator`. On a miss it calls `build` (rasterize or
decode), tries to allocate in the existing textures, newest first, and
otherwise creates a texture of at least 1024x1024 and at most
16384x16384. The bytes are uploaded with `replace_region`.

`remove` is coarse: each texture counts its live keys, and a texture
slot is freed only when its count reaches zero. Tiles are not returned
to etagere one by one. Glyph and SVG tiles are never removed; image
tiles are, by `Window::drop_image`. The test platform's `TestAtlas`
hands out ids without any textures.

## SVGs and images

`Window::paint_svg(bounds, path, transformation, color, cx)` asks for
a tile keyed by asset path and device size times
`SMOOTH_SVG_SCALE_FACTOR` (2). On a miss, `SvgRenderer::render`
([svg_renderer.rs](../../crates/ev-gui/src/svg_renderer.rs)) loads the
bytes from the app's `AssetSource`, parses them with usvg, renders with
resvg into a pixmap and keeps only the alpha channel. The sprite is
drawn at half the tile size, centered in `bounds`, tinted with `color`.
Text inside SVGs resolves against a system font database loaded once.

Images go through the `img` element
([elements/img.rs](../../crates/ev-gui/src/elements/img.rs)). Its
`ImageSource` is loaded either through the app's asset cache
(`Window::use_asset`, one shared task per source) or through an
`ImageCache` entity such as `RetainAllImageCache`
([image_cache.rs](../../crates/ev-gui/src/elements/image_cache.rs)).
Loading decodes in the background into a `RenderImage`: BGRA frames,
several for animated GIF and WebP, and SVG bytes rasterized at twice
their size. `paint_image` keys the tile by image id and frame index and
inserts a `PolychromeSprite`. `App::drop_image` removes an image's
tiles; an `ImageCache` should call it when it evicts.

## Pitfalls and invariants

- Call `paint_*` only in the paint phase; each starts with
  `debug_assert_paint`.
- A primitive entirely outside its content mask is dropped at insert;
  partly clipped ones are clipped per pixel in the shaders.
- Do not rely on paint order inside `paint_layer`; kind order wins.
- A window that draws any path pays for two window-sized textures and
  an extra render pass per path batch.
- "retrying with larger instance buffer size" in the log means a frame
  outgrew the pool and was encoded at least twice.
