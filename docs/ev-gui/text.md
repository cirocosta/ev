# Text

This page explains how ev-gui turns a string into pixels: how a `Font`
becomes a `FontId`, how CoreText shapes a line, how lines are cached
across frames and windows and wrapped, how each glyph becomes a sprite
in the shared GPU atlas, and how elements such as `StyledText` drive it.

A session transcript is mostly text, laid out every frame at whatever
width the window has. The design goal throughout: shape a line once,
wrap it cheaply at any width, rasterize a glyph once, and make reusing
all of it cost a lookup.

## The pipeline

```mermaid
flowchart LR
    A["string + TextRun list"] --> B["FontRun list: font ids, merged runs"]
    B --> C{"LineLayoutCache hit?"}
    C -- no --> D["MacTextSystem::layout_line (CoreText)"]
    D --> E["LineEntry: Arc LineLayout"]
    C -- yes --> E
    E --> G["ShapedLine"]
    E --> F["WrappedEntry: wrap boundaries at a width"]
    F --> W["WrappedLine"]
    G --> H["paint_line: one layer per line"]
    W --> H
    H --> I["paint_glyph_born: RenderGlyphParams"]
    I --> J["atlas tile, rasterized once"]
    J --> K["MonochromeSprite in the Scene"]
```

The code lives in [text_system.rs](../../crates/ev-gui/src/text_system.rs)
and [text_system/](../../crates/ev-gui/src/text_system). The platform
part is `PlatformTextSystem` in
[platform.rs](../../crates/ev-gui/src/platform.rs), implemented by
[`MacTextSystem`](../../crates/ev-gui/src/platform/mac/text_system.rs)
and by `NoopTextSystem` for tests.

## Fonts

A `Font` is a description, not a loaded font: `family`, `features`
(`FontFeatures`, OpenType tag/value pairs), `fallbacks` (family names),
`weight` and `style`. Build one with `font("Lilex")`, then `.bold()` or
`.italic()`. `FontWeight` is an `f32` from 100 to 900 (`NORMAL` is 400,
`BOLD` is 700). `FontFeatures::disable_ligatures()` turns off `calt`
([font_features.rs](../../crates/ev-gui/src/text_system/font_features.rs)).

A `FontId` is an index into the platform's list of loaded font faces.
Resolution goes through these caches:

1. `WindowScratch`, in each window's `WindowTextSystem`, remembers the
   last four fonts it resolved, most recent first; comparing a `Font` is
   cheaper than hashing it.
2. `TextSystem::font_id` (per app) caches `Font -> Result<FontId>`,
   errors included, so a missing family is looked up once.
3. `MacTextSystem::font_id` checks its `font_selections` map; on a miss
   it loads the family's faces from fonts added with `add_fonts` or, only
   if the family is not there, from the system, and picks the best weight
   and style with font-kit's `find_best_match`.

`TextSystem::resolve_font` falls back through a fixed stack (`.ZedMono`,
`.ZedSans`, `Helvetica`, ..., `Arial`) when a family fails to load, and
panics only if none resolves. The names `.ZedSans`, `.ZedMono` and
`.SystemUIFont` are aliases for IBM Plex Sans, Lilex and the system UI
font (`font_name_with_fallbacks`). The viewer registers its bundled
fonts once at startup with `cx.text_system().add_fonts(..)`
([main.rs](../../crates/ev-view/src/main.rs)); adding fonts clears the
line layout cache, since a new face can change fallback.

On macOS, [open_type.rs](../../crates/ev-gui/src/platform/mac/open_type.rs)
applies features and fallbacks by copying the CoreText font with
`kCTFontFeatureSettingsAttribute` and, given fallbacks,
`kCTFontCascadeListAttribute`. As written, `append_system_fallbacks`
builds a lazy `map` that nothing consumes, so it adds nothing.

## Runs

You style text with `TextRun`s. Each run has a `len` in UTF-8 bytes,
a `font`, a `color`, and optional `background_color`, `underline` and
`strikethrough`. The runs must cover the text exactly;
`StyledText::with_runs` asserts this.

Shaping only cares about fonts, so the window text system splits runs
in two (see `shape_lines` and `layout_line_text` in
[text_system.rs](../../crates/ev-gui/src/text_system.rs)):

- `FontRun { len, font_id }` goes to the shaper and into the cache key.
- `DecorationRun` keeps color, background, underline and strikethrough
  for painting.

Adjacent runs merge when font and decoration both match; a decoration
change still starts a new font run, which matters for the next section.
`shape_text` counts background color as decoration; `shape_line` does
not, as a background never changes glyphs. As written, `shape_line`'s
merge compares the last font run's font with itself, not with the next
run's, so a font change under the same decoration is lost; likely a bug.

## Shaping with CoreText

`MacTextSystem::layout_line` builds a `CFMutableAttributedString`,
converting each run's UTF-8 range into UTF-16 offsets with
`StringIndexConverter`, and sets `kCTFontAttributeName` to the font at
this size. Sized fonts are kept in `sized_fonts` so CoreText keeps its
per-font caches instead of rebuilding them for every line. Two details
are worth knowing:

- **ZWNJ after same-font runs.** A zero-width non-joiner is meant to sit
  between two consecutive runs with the same font (they differ only in
  decoration), so CoreText cannot form a ligature whose glyph would
  belong to two colors. As written, it is appended after the second
  run, so runs A and B become `A B ZWNJ` and the A|B boundary is
  unprotected; likely an upstream bug. Inserted glyphs are skipped when
  reading results back, and string indices are corrected for them.
- **Fallback fonts become new font ids.** CoreText may shape some
  characters with a font you did not ask for (an emoji, a CJK glyph).
  `id_for_native_font` registers that face by PostScript name and
  returns its `FontId`, so the layout names the font each glyph
  actually uses. A glyph is marked `is_emoji` when its face is
  `AppleColorEmoji` (or `.AppleColorEmojiUI`).

The result is a `LineLayout`
([line_layout.rs](../../crates/ev-gui/src/text_system/line_layout.rs)):
`font_size`, `width` (CoreText's typographic width), the largest
`ascent`/`descent` of the runs' fonts, `len`, and `runs` of
`ShapedRun { font_id, glyphs }`. A `ShapedGlyph` has its `id`,
`position`, source UTF-8 byte `index`, and `is_emoji`. `x_for_index`
and `index_for_x` map between bytes and pixels.

## Shaped lines and wrapped lines

| | `ShapedLine` | `WrappedLine` |
| --- | --- | --- |
| Made by | `WindowTextSystem::shape_line` | `shape_text` |
| Input | one line, no `\n` (debug-asserted) | any text, split on `\n` |
| Layout | `Arc<LineLayout>` | `Arc<WrappedLineLayout>` |
| Wrapping | never | at `wrap_width`, up to `line_clamp` lines |
| Paint | `paint(origin, line_height, ..)` | `paint(origin, line_height, align, bounds, ..)` |

`WrappedLineLayout` holds the unwrapped `LineLayout` plus a list of
`WrapBoundary { run_ix, glyph_ix }`: the glyphs that start a new
visual line. Wrapping never reshapes; it only chooses glyphs to break
before. `shape_line` also takes `force_width`, which snaps glyph x
positions to a fixed grid when they drift more than a pixel from it.
Both types `Deref` to their layout, so `line.width` works directly.

## The line layout cache

`LineLayoutCache` is app-wide: the `App` owns one `TextSystem`
([app.rs](../../crates/ev-gui/src/app.rs)), and each window wraps it in
a `WindowTextSystem` ([window.rs](../../crates/ev-gui/src/window.rs)).
A line shown in two windows, or scrolled away and back, is shaped once.

The cache has two tables, both `HashTable`s keyed by an `FxHasher` hash;
a key equality check confirms a hit among entries that share a hash:

- `lines`: `LineEntry`, keyed by text, font size, font runs and
  `force_width`. It owns the `Arc<LineLayout>` and, built lazily on the
  first wrap, its `WrapPoints`.
- `wrapped`: `WrappedEntry`, keyed by the line plus `wrap_width` and
  the line limit. It holds an `Arc` of its `LineEntry`, so a new width
  wraps the existing shape instead of shaping again.

When the line is the caller's whole `SharedString`, a miss keeps it
instead of copying the text (`LineText`); a line inside multi-line text
is copied. The lock is released while CoreText shapes; a racing
insert of the same key keeps the existing entry.

### Eviction and reuse across frames

Entries are not dropped at the end of a frame. Each entry records the
frame it was `last_used`; the frame clock advances once per window
frame (`finish_frame`). Every 64 frames a sweep drops entries unused
for more than 1800 frames, about half a minute at 60 fps, or, when the
estimated size is over 16 MiB, entries unused since the previous sweep
(`LineLayoutEviction`). A wrapped entry touches its line entry, so a
kept wrap keeps its shape. `line_layout_cache_stats` reports usage.

Each window also keeps a `LayoutUses` with a `current` and `previous`
list of the layouts it used. This is how cached views keep their text
alive without looking it up:

- Every lookup or insert during the frame is pushed to `current`.
- When a cached view is reused, `Window::reuse_prepaint` and
  `reuse_paint` each call `reuse_layouts(range)`: it touches the entries
  the view used last frame (the `previous` range) and copies them into
  `current`.
- When a prepaint is discarded, `truncate_layouts` drops its tail.
- At the end of the frame, `finish_frame` swaps the lists.

Tests in [line_layout.rs](../../crates/ev-gui/src/text_system/line_layout.rs)
pin each of these behaviors.

## Wrapping

All wrapping shares one break rule (`LineWrapper::is_word_char` in
[line_wrapper.rs](../../crates/ev-gui/src/text_system/line_wrapper.rs)):
a line may break before a word that follows a space, or before any
non-space character that is not a word character (so CJK text breaks
between characters). Word characters include ASCII alphanumerics,
Latin and Cyrillic letters, and `-_.'$%@#^~,=:`. A line never breaks
before its first non-space character. If a line overflows with no
candidate since the last break, it breaks at the overflowing glyph.
For shaped lines with a line limit of `n`, at most `n - 1` boundaries
are produced.

Three implementations apply that rule:

- `WrapPoints`
  ([wrap_points.rs](../../crates/ev-gui/src/text_system/wrap_points.rs)):
  built once per shaped line, it stores where each glyph ends and the
  last break candidate at or before it. Wrapping at any width is then
  one `partition_point` binary search per visual line. It refuses lines
  containing a newline glyph or with glyph ends out of order.
- `LineLayout::compute_wrap_boundaries`: a walk over every glyph, used
  when `WrapPoints::new` returns `None`.
- `LineWrapper`: wraps or truncates unshaped text with per-character
  advances, pooled per font and size (`TextSystem::line_wrapper`; the
  handle returns it on drop). Its `wrap_line` also handles inline
  elements, carries the first line's indent (up to `MAX_INDENT`) onto
  later lines, and has no line limit. Elements use its `truncate_line`
  for `TextOverflow::Truncate`.

## From glyphs to sprites

`paint_line` in [line.rs](../../crates/ev-gui/src/text_system/line.rs)
wraps a whole line in `Window::paint_layer`, so every glyph, underline
and strikethrough of the line shares one draw order and batches
together (see [rendering.md](rendering.md)). It walks glyphs, moves to
the next visual line at each wrap boundary, applies alignment, opens
and closes underlines and strikethroughs as decoration runs change, and
skips glyphs whose box misses the content mask.

Each visible glyph goes to `Window::paint_glyph_born`
([window.rs](../../crates/ev-gui/src/window.rs)):

1. The origin is scaled to device pixels; its fraction picks one of
   4 x 4 subpixel variants. `RenderGlyphParams { font_id, glyph_id,
   font_size, subpixel_variant, scale_factor, is_emoji }` is the key.
2. The window's `glyph_tiles` map answers repeat glyphs with one lookup,
   without taking the text system's or the atlas's lock.
3. On a miss, `TextSystem::raster_bounds` (cached) sizes the glyph, and
   the atlas's `get_or_insert_with` calls `rasterize_glyph` only if no
   window has rasterized it yet. CoreText draws it into an 8-bit alpha
   bitmap, with one extra pixel of room when the variant is non-zero.
4. A `MonochromeSprite` with the color, tile and `born` time goes into
   the scene; `born` lets the shader fade streamed glyphs in
   (`StyledText::reveal`, [reveal.rs](../../crates/ev-gui/src/reveal.rs)).

Emoji take `paint_emoji`: no subpixel variants, a BGRA bitmap, and a
`PolychromeSprite`.

## Using text from elements

A `&'static str`, `String` or `SharedString` child is a text element;
`StyledText` adds runs. Both use `TextLayout`
([elements/text.rs](../../crates/ev-gui/src/elements/text.rs)), which
splits the work across the element phases:

- **Layout.** `request_measured_layout` registers a measure function.
  On its first call it shapes the text unwrapped with `measure_text`
  and keeps each line's cache entry. Taffy may then ask for several
  widths; each costs one wrapped-entry lookup per line
  (`measured_size`), with no text hashed, except that text with
  `TextOverflow::Truncate` is truncated and reshaped on every measure.
- **Prepaint.** Once the width is final, `wrap_measured` swaps in the
  wraps for that width.
- **Paint.** `paint_revealed` paints each line's background, then its
  glyphs, top to bottom.

```rust
// illustrative: highlight a range inside a paragraph
let text: SharedString = "build passed in 3.2s".into();
let bold = HighlightStyle {
    font_weight: Some(FontWeight::BOLD),
    ..Default::default()
};
StyledText::new(text).with_highlights([(16..20, bold)])
```

`TextLayout` (from `StyledText::layout()`) maps positions afterwards:
`index_for_position`, `position_for_index`, `line_layout_for_index`.
For custom painting, shape and paint directly in a paint callback, as
the file editor footer does
([footer.rs](../../crates/ev-view-editor/src/file_editor/footer.rs)):
`window.text_system().shape_line(text, size, &runs, None)`, then
`line.paint(origin, line_height, window, cx)`.

## Pitfalls and invariants

- Run lengths are UTF-8 bytes on char boundaries; `shape_line` text
  must not contain `\n` (use `shape_text`).
- Shape during layout or paint of the frame that draws the text. A
  layout you hold across frames stays valid (it is an `Arc`), but the
  cache only counts it as used when a frame looks it up or reuses it.
- Glyph tiles never leave the atlas; `glyph_tiles` assumes this.
- The test platform's `NoopTextSystem` gives every BMP character one
  advance, makes characters outside it double-width "emoji" and
  rasterizes nothing, so measurements are deterministic, not real (see
  [platform.md](platform.md), [testing.md](testing.md)). Some macOS unit
  tests, such as those in `wrap_points.rs`, use the real `MacTextSystem`.
