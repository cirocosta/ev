# Text

The ev viewer uses ev-gui, a user-interface framework whose text system
turns strings into painted text. For styling, measuring, and custom painting,
start with [Using text from elements](#using-text-from-elements); earlier
sections explain the machinery. First read the [ev-gui overview](README.md),
[Elements](elements.md), and [Rendering](rendering.md).

## Mental model

Shaping chooses and positions glyphs, the font-specific shapes that
represent text. Text arrives as a string plus `TextRun`s, styled byte ranges.
The window text system converts them to `FontRun`s to select fonts per range.
An app-wide cache reuses matching shaped lines across frames and windows
until eviction drops unused ones. Wrapping breaks lines without reshaping.
Painting turns visible glyphs into sprites, textured rectangles in a scene,
using tiles in the atlas, texture storage shared by all windows.

```mermaid
flowchart TD
    A["String and TextRun list"] -->|resolve fonts| B["FontRun list"]
    B -->|look up| C{"LineLayoutCache hit?"}
    C -->|no| D["CoreText shaping"]
    D -->|cache result| E["Shared LineLayout"]
    C -->|yes| E
    E -->|unwrapped| F["ShapedLine"]
    E -->|add wrap boundaries| G["WrappedLine"]
    F -->|paint| H["paint_line"]
    G -->|paint| H
    H -->|non-emoji glyph| I["MonochromeSprite with atlas tile"]
    H -->|emoji glyph| J["PolychromeSprite with atlas tile"]
```

`TextSystem` in [text_system.rs](../../crates/ev-gui/src/text_system.rs)
shares fonts and line layouts across the app. Each window's
`WindowTextSystem` tracks recent fonts and the cached layouts used this
frame. The platform interface is `PlatformTextSystem` in
[platform.rs](../../crates/ev-gui/src/platform.rs). On macOS, `MacTextSystem`
uses CoreText, the native text shaping API, in
[mac/text_system.rs](../../crates/ev-gui/src/platform/mac/text_system.rs).

## Fonts

A `Font` describes a family, weight, style, and OpenType features, not a
loaded face. A face is a font design at a given weight and style. OpenType
features are optional behaviors such as ligatures, which join letters like
"fi" into one glyph.
`FontFeatures` stores OpenType tag and value pairs; see
[font_features.rs](../../crates/ev-gui/src/text_system/font_features.rs).
On macOS, [open_type.rs](../../crates/ev-gui/src/platform/mac/open_type.rs)
copies the CoreText font with `kCTFontFeatureSettingsAttribute` to apply them.
Build a description with `font("Lilex")`. Its `.bold()` method sets weight
to 700; select italic by setting its `style` field to `FontStyle::Italic`.
`FontWeight` holds an `f32`: 100 to 900, with `NORMAL` at 400 and `BOLD` at 700.

Resolving `Font` to `FontId` (an index into loaded faces) checks three caches:

- Each window's `WindowScratch` keeps its four most recently resolved fonts.
- `TextSystem::font_id` caches `Font -> Result<FontId>`, including errors.
- `MacTextSystem::font_id` checks `font_selections`. On a miss, it loads
  faces from registered fonts, or from the system if the family is absent,
  then uses `font-kit`'s `find_best_match` to select weight and style.

If a family fails, `TextSystem::resolve_font` tries `.EvMono`, `.EvSans`,
`Helvetica`, and other fallbacks through `Arial`, then panics if none resolves.
`font_name_with_fallbacks` maps `.EvSans` to IBM Plex Sans, `.EvMono` to
Lilex, and `.SystemUIFont` to the system user-interface font.

Register fonts before the first lookup. `add_fonts` clears line layouts
but not font resolutions, cached errors, or each window's recent fonts, so
a family resolved earlier keeps its cached result. The viewer registers
bundled fonts with `cx.text_system().add_fonts(..)` at startup in
[main.rs](../../crates/ev-view/src/main.rs).

## Runs

A `TextRun` styles a consecutive range. Its `len` counts UTF-8 bytes;
other fields are `font`, `color`, and optional `background_color`,
`underline`, and `strikethrough`. Runs must cover the text exactly and end
on character boundaries, as `StyledText::with_runs` asserts in
[text.rs](../../crates/ev-gui/src/elements/text.rs).

The window text system separates shaping from decoration in `shape_line`
and `shape_lines`:

- `FontRun { len, font_id }` goes to the shaper and into the cache key.
- `DecorationRun` keeps color, background, underline, and strikethrough
  for painting.

`shape_text` merges adjacent font runs only when font and decoration match.
`shape_line` calls `layout_line_text`, which ignores background color when
checking decoration changes because it does not affect glyphs. The helper
compares the last font run's font with itself, not the next run's font.
Under unchanged decoration, a font change therefore merges into the
earlier run and uses its font. This is a bug.

## Shaping with CoreText

`MacTextSystem::layout_line` builds a `CFMutableAttributedString`, converts
UTF-8 ranges to UTF-16 with `StringIndexConverter`, and sets each run's font
and size. `sized_fonts` retains fonts so CoreText can reuse per-font caches.

- A zero-width non-joiner (ZWNJ) is intended to separate consecutive
  same-font runs so CoreText cannot form a ligature across a decoration
  boundary. The code appends it after the second run instead: runs A and B
  become `A B ZWNJ`, leaving the boundary between A and B unprotected. This
  is a bug. The result reader skips inserted glyphs and corrects their
  effect on string indices.
- CoreText can use fallback faces for characters such as emoji or Chinese,
  Japanese, and Korean characters. `id_for_native_font` registers those
  faces by PostScript name so every glyph records its actual font.
  `AppleColorEmoji` and `.AppleColorEmojiUI` faces set `is_emoji`.

[line_layout.rs](../../crates/ev-gui/src/text_system/line_layout.rs) defines
`LineLayout` with `font_size`, typographic `width`, maximum font `ascent`
and `descent`, UTF-8 byte `len`, and `ShapedRun { font_id, glyphs }` runs.
Each `ShapedGlyph` has `id`, `position`, source byte `index`, and `is_emoji`;
byte and pixel positions map through `x_for_index` and `index_for_x`.

## Shaped lines and wrapped lines

| Property | `ShapedLine` | `WrappedLine` |
| --- | --- | --- |
| Made by | `WindowTextSystem::shape_line` | `WindowTextSystem::shape_text` |
| Input | One line without `\n`, debug-asserted | Text split on `\n` |
| Layout | `Arc<LineLayout>` | `Arc<WrappedLineLayout>` |
| Wrapping | None | At `wrap_width`, subject to `line_clamp` |

`Arc` is a reference-counted shared pointer. `WrappedLineLayout` shares an
unwrapped `LineLayout` and adds `WrapBoundary { run_ix, glyph_ix }` entries
identifying glyphs that start new visual lines. `shape_text` counts hard
line breaks and wrapped rows toward `line_clamp`, passing the remaining
row count to each input line as its line limit, `max_lines`.

`shape_line`'s optional `force_width` places glyph `n`, counted from zero,
at `n * force_width` if its shaped x position differs by more than 1 px.

`ShapedLine` and `WrappedLine` dereference to layouts: `shaped.width` is a
field; `wrapped.width()` returns unwrapped width capped by `wrap_width` if
set, not the widest visual row.

## The line layout cache

`TextSystem` owns one app-wide `LineLayoutCache` in
[line_layout.rs](../../crates/ev-gui/src/text_system/line_layout.rs).
`App` creates the text system in [app.rs](../../crates/ev-gui/src/app.rs).

`LineLayoutCache` groups entries into four shards by line hash, allowing
eviction to sweep one shard at a time; see [Eviction and reuse across
frames](#eviction-and-reuse-across-frames). Each shard holds two tables:

- `lines` holds `LineEntry`, keyed by text, font size, font runs, and
  `force_width`. It owns the `Arc<LineLayout>` and lazily builds `WrapPoints`
  (break candidates; see [Wrapping](#wrapping)) on its first wrap.
- `wrapped` holds `WrappedEntry`, keyed by the line, `wrap_width`, and the
  line limit (`max_lines`). It shares its `LineEntry` to reuse the shape.

`SharedString` is cheaply cloned immutable text backed by `&'static str` or
`Arc<str>`; see [shared_string.rs](../../crates/ev-gui/src/shared_string.rs).
On a miss, the cache keeps the caller's string if it is exactly the
requested line; otherwise, it copies the line. The cache unlocks during
shaping; racing inserts keep the existing entry.

### Eviction and reuse across frames

Entries record their `last_used` frame. `finish_frame` advances the shared
clock once per window frame. With the default `LineLayoutEviction`, a
sweep visits the next shard every 16 frames, reaching each shard every 64
frames. It drops entries unused for more than 1800 frames, about 30 s at
60 fps with one window advancing the clock.

Each visit checks the whole cache's estimated size. Above 16 MiB, the visit
instead drops entries unused for more than 64 frames, the interval between
visits to that shard. This budget is an eviction trigger, not a hard memory
ceiling. A wrapped entry lives in its line's shard and touches that line's
usage timestamp, so keeping a wrap keeps its shape.
`line_layout_cache_stats` reports usage and estimated bytes.

Each window's `LayoutUses` keeps `current` and `previous` lists:

- Lookups and inserts record layouts in `current`.
- A cached view reuses its previous output; see
  [View caching](frames.md#view-caching). `reuse_prepaint` and `reuse_paint`
  call `reuse_layouts(range)`, which touches those entries and copies them
  into `current` without looking them up again.
- `Window::transact` makes prepaint retryable; see
  [Lists and animation](lists-and-animation.md). If its closure returns `Err`,
  it discards that work and calls `truncate_layouts` to drop its layouts.
- `finish_frame` swaps the lists and clears `current`.

## Wrapping

`LineWrapper::is_word_char` in
[line_wrapper.rs](../../crates/ev-gui/src/text_system/line_wrapper.rs)
defines break candidates. A line can break before a word following a space,
or before a non-space character outside the word-character set. That set
includes ASCII alphanumerics, Latin and Cyrillic ranges, the punctuation
`-_.'$%@#^~,=:`, and U+22EF. Chinese, Japanese, and Korean text can break
between characters. A candidate never precedes the first non-space
character. If no candidate fits, wrapping breaks at the overflowing glyph.
With a positive `max_lines` of `n`, wrapping produces at most
`n - 1` boundaries, or `n` visual lines per input line.

Shaped lines use `WrapPoints` or a per-glyph walk when it cannot help;
`LineWrapper` handles unshaped text.

- `WrapPoints` in
  [wrap_points.rs](../../crates/ev-gui/src/text_system/wrap_points.rs)
  records glyph ends and break candidates once per shape. Each wrap uses
  a `partition_point` binary search per visual line.
- `LineLayout::compute_wrap_boundaries` walks every glyph when
  `WrapPoints::new` returns `None`, as for newline glyphs or out-of-order
  glyph ends.
- `LineWrapper` wraps or truncates unshaped text using cached
  per-character advances. `TextSystem::line_wrapper` pools it by font and
  size; dropping the handle returns it. `wrap_line` supports inline
  elements, carries the first line's indent up to `MAX_INDENT` onto later
  lines, and has no line limit. Text elements use `truncate_line` for
  `TextOverflow::Truncate`.

## From glyphs to sprites

`paint_line` in [line.rs](../../crates/ev-gui/src/text_system/line.rs) uses
one `Window::paint_layer` for glyphs, underlines, and strikethroughs to
share draw order. It aligns rows and follows wrap and decoration boundaries,
clipping glyphs with the content mask (the current clipping bounds).

Each visible non-emoji glyph goes to `Window::paint_glyph_born` in
[window.rs](../../crates/ev-gui/src/window.rs):

1. Scale the origin to device pixels. Fractional offsets change a glyph's
   rasterization. Each axis selects one of four positions, giving 4 x 4
   bitmap variants. `RenderGlyphParams` keys them by font, glyph, size,
   subpixel variant, scale factor, and emoji flag.
2. A hit in the window's `glyph_tiles` map avoids text-system and atlas locks.
3. On a miss, get cached `raster_bounds`, then ask the atlas's
   `get_or_insert_with` for a tile. Only a missing tile calls
   `rasterize_glyph`. CoreText draws an 8-bit alpha bitmap with an extra
   pixel in each dimension whose subpixel variant is nonzero.
4. Insert a `MonochromeSprite` with color, tile, and `born` time into the
   scene. `StyledText::reveal` uses `born` to fade streamed glyphs in; see
   [reveal.rs](../../crates/ev-gui/src/reveal.rs).

Emoji take `paint_emoji`: no subpixel variants, a bitmap in blue, green,
red, and alpha (BGRA) order, and a `PolychromeSprite` without `born` time.
The reveal fade does not apply to emoji.

## Using text from elements

A `&'static str`, `String`, or `SharedString` child becomes a text element;
`StyledText` adds runs. Both use `TextLayout` in
[text.rs](../../crates/ev-gui/src/elements/text.rs):

- **Layout:** `request_measured_layout` registers a measure function that
  the layout engine calls with candidate widths; see
  [Measured leaves](layout-and-style.md#measured-leaves). Its first call
  uses `measure_text` for unwrapped shapes and retains their cache entries.
  Further widths use `measured_size`: one wrapped-entry lookup per line,
  without text hashing. With `TextOverflow::Truncate`, a different known
  wrap width truncates and shapes again, because truncation depends on width.
- **Prepaint:** `wrap_measured` installs wraps for the final width.
- **Paint:** `paint_revealed` paints each line's background, then its glyphs.

`with_highlights` turns byte ranges and `HighlightStyle` overrides into
`TextRun`s during layout. The window text style supplies unhighlighted text
and the base for overrides. This illustrative excerpt bolds the duration:

```rust
use ev_gui::{FontWeight, HighlightStyle, SharedString, StyledText};

let text: SharedString = "build passed in 3.2 s".into();
let bold = HighlightStyle {
    font_weight: Some(FontWeight::BOLD),
    ..Default::default()
};
StyledText::new(text).with_highlights([(16..21, bold)])
```

`StyledText::layout()` exposes `index_for_position`, `position_for_index`,
and `line_layout_for_index` after prepaint. For custom painting, call
`window.text_system().shape_line(..)` then `line.paint(..)` in paint, as in
[footer.rs](../../crates/ev-view-editor/src/file_editor/footer.rs).

Outside a frame, call `cx.text_system().line_width(text, &font, size)`.
For a worker, clone `cx.text_system()` on the main thread and move that
`Arc<TextSystem>` to the worker. Call `line_width` on it there to shape
through the platform directly, bypassing the line layout cache.

## Pitfalls and invariants

- Run lengths count UTF-8 bytes on character boundaries. `shape_line`
  requires text without `\n`; use `shape_text` for multiple lines.
- A retained layout stays valid through its `Arc`, but the cache counts it
  as used only when a frame looks it up or reuses it.
- The app removes only image tiles from the atlas. Never remove glyph
  keys: each window's `glyph_tiles` map relies on their tiles staying valid.
- The test platform's `NoopTextSystem` gives characters in the Basic
  Multilingual Plane (one UTF-16 code unit) fixed advances, makes others
  double-width "emoji", and rasterizes nothing; see [What headless tests
  prove](testing.md#what-headless-tests-prove-and-what-they-do-not).
