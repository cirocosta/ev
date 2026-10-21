# SVG chat visuals

A closed Markdown fence tagged `svg` displays a static image in ev-view.
Use ordinary SVG for diagrams, charts, and illustrations. No extra drawing
language or model tool is required. An unfinished fence stays as code while
an answer streams.

For example, include this fence in an answer:

````markdown
```svg
<svg xmlns="http://www.w3.org/2000/svg" width="480" height="160" viewBox="0 0 480 160">
  <rect x="20" y="40" width="160" height="80" rx="12" fill="#dbeafe"/>
  <text x="100" y="85" text-anchor="middle" fill="#172554">Input</text>
  <path d="M190 80H280M270 70L280 80L270 90" fill="none" stroke="#475569" stroke-width="3"/>
  <rect x="300" y="40" width="160" height="80" rx="12" fill="#dcfce7"/>
  <text x="380" y="85" text-anchor="middle" fill="#14532d">Output</text>
</svg>
```
````

Select **Source** to inspect or copy the original SVG. Unsupported or invalid
SVG displays a reason instead of an image; its source remains available.
The viewer does not execute scripts or fetch resources from an SVG.

## Supported subset

The renderer accepts a resource-free subset of static SVG:

- Shapes: `rect`, `circle`, `ellipse`, `line`, `polyline`, `polygon`, and `path`.
- Structure: one `svg` root, `g`, `defs`, `title`, and `desc`.
- Text: `text` and `tspan`, with bundled IBM Plex Sans and IBM Plex Mono fonts.
  Other font names use bundled fallbacks, not installed system fonts.
- Paint: solid colors, opacity, strokes, linear and radial gradients, and
  clipping paths. Paint and clipping references must be exact `url(#id)`
  fragments outside resource definitions.
- Presentation attributes for positioning, transforms, fill, stroke, text,
  gradients, and clipping.

Use presentation attributes such as `fill`, `stroke`, and `font-size`, not
`style` attributes or `<style>` elements. Use paths or polygons for arrowheads,
not markers. The renderer rejects `use`, `href`, nested SVG viewports, images,
filters, masks, patterns, CSS, animation, scripts, foreign namespaces, DTDs,
entities, processing instructions, and resource references inside definitions.
These restrictions prevent resource access and recursive expansion. This is
not a browser-compatible SVG implementation.

## Display and limits

Parsing and rasterization run on background workers only when a visual enters
layout. Source mode starts no SVG work. Prepared images retain their identity
across frames and resize without rerasterization. The image fits the transcript
width and a maximum height of 600 logical pixels, preserving its aspect ratio.
When a prepared image replaces its placeholder, a transcript following the tail
stays at the bottom. Completion does not move a reader who has scrolled away.
It is not an animated or interactive vector canvas.

The renderer targets up to 2x intrinsic size, capped at 1600 pixels per side and
two million pixels total. Large drawings can therefore soften when enlarged.
Use an explicit `width`, `height`, and `viewBox` for predictable proportions.

Each SVG is limited to 256 KiB of source, 1024 XML nodes, 32 levels of nesting,
8192 bytes per attribute or path, 32768 bytes of total path/point data, and
256 bytes per dash array. Before rendering, a 32 MiB cumulative budget bounds
isolated-layer scratch pixels, including opacity groups and clipping buffers.
The cache retains at most 64 entries and 32 MiB of source, error, and pixel data,
reserving the maximum raster size before starting each request. Mounted images
remain pinned so a large visible set cannot cause repeated eviction and work.
At most eight requests are admitted, with two rasterizations running at once;
the byte reservation can lower these counts. Other visible panels retry while
work is pending. If the mounted set fills the cache, extra panels show a
capacity reason. Hide other visuals, then switch the affected panel to Source
and back to retry it.

Eviction releases the cache's CPU image and requests removal from GPUI's image
atlas. GPU texture reclamation remains GPUI's responsibility; the cache budget
is not a bound on GPU or total process memory. Limits bound inputs, retained
data, scratch pixels, and concurrency, not the wall-clock duration of an
in-process rasterization.

## Measuring the rendering path

Build and run the alternatives and production cases from the repository root:

```sh
cd view
cargo build --release -p ev-view --features perf
./target/release/ev-view perf svg.
```

The same small diagram, medium chart, and complex illustration compare GPUI's
public SVG image wrapper, full resvg parsing and rasterization, reused-tree
rasterization, direct BGRA conversion, PNG encode/decode, and cached versus
rerasterized frames. Font setup and reused inputs are outside the timers.
The GPUI wrapper includes image allocation and uses warmed system fonts;
direct resvg uses bundled fonts. Treat those results as alternatives, not an
isolated parser comparison. Conversion alternatives verify equal pixel bytes.

The `svg.production` cases include validation, bundled-font lookup, capped
rasterization, conversion, and image construction. They also measure real
Markdown panels using the production cache and switching to Source. Frame
cases measure CPU scene construction in hidden windows, not GPU upload or
presentation. Run the full `make view-perf` gate as well: a prefix run does not
prove that existing transcript paths retain their allocation and instruction
counts.

### Measured choice

On an Apple M4 Pro running macOS 26.7, a release build produced these CPU
times in milliseconds on October 20, 2026. Each result is the best round's p95
from five measured rounds of 100 samples, after warm-up. The M2/macOS 15.6.1
note printed by the harness identifies the saved baseline, not the test host.
Alternative raster sizes were 640 x 240, 960 x 560, and 1120 x 720 pixels.

| Operation | Small diagram | Medium chart | Complex illustration |
| --- | ---: | ---: | ---: |
| GPUI SVG image parse and raster | 1.793 | 8.838 | 13.817 |
| Direct resvg parse and raster | 0.305 | 1.036 | 12.602 |
| Reused-tree raster | 0.231 | 0.714 | 12.368 |
| Direct BGRA conversion | 0.124 | 0.430 | 0.791 |
| PNG encode and decode | 0.446 | 1.792 | 5.647 |
| Reused-tree raster and BGRA frame | 0.418 | 1.343 | 13.491 |
| Cached-image frame | 0.001 | 0.001 | 0.001 |

These measurements favor rasterizing once on a worker, converting directly to
BGRA, and retaining the image. Keeping a parsed tree saves some preparation
work but still leaves a 13.491 ms complex frame if rasterization repeats.
The production cache keeps no parsed tree or encoded PNG.

### Production conversion

The production converter skips arithmetic for opaque and empty pixels. For
partial alpha, a generated 1 KiB fixed-point table replaces division while
preserving every output byte. An exhaustive test compares all 65,536
channel/alpha pairs against the original division, including zero alpha,
channel order, and saturation.

A same-host A/B/B/A comparison used identical benchmark sources and fixtures,
changing only the conversion function. Each variant ran twice; the table gives
the range of their best-round p95s in milliseconds. Production preparation
includes validation and uses the larger raster sizes shown here.

| Fixture | Raster pixels | Original preparation | Optimized preparation |
| --- | --- | ---: | ---: |
| Small diagram | 1280 x 480 | 1.485-1.526 | 0.770-0.787 |
| Medium chart | 1600 x 933 | 4.177-4.268 | 2.449-2.482 |
| Complex illustration | 1600 x 1028 | 27.009-27.655 | 24.951-25.351 |
| Translucent overlay | 1600 x 800 | 13.167-13.352 | 12.100-12.252 |

Allocation counts and allocated bytes were unchanged. The small and medium
cases retired about 35% and 31% fewer instructions. Complex preparation retired
about 4% fewer; the translucent case retired about 2% more despite its lower
CPU time. High host load limits timing confidence. These results are CPU costs,
not first-display latency guarantees. Cached-panel p95 remained 0.032 ms;
alternating between visual and Source panels measured 1.577-1.594 ms.

Separate same-size diagnostics found about 24 ms in complex rasterization and
0.2 ms parsing. Bundled-font database initialization took 0.17-1.35 ms in fresh
processes, depending on page-cache warmth. Those diagnostics exclude application
font registration. Neither font preloading nor retaining parsed trees addresses
the dominant complex raster cost. Lower resolution would trade away sharpness;
a GPU vector backend would require a separate implementation and measurements.

Fonts are warm in the preparation comparisons. Queue wait, first-use font
initialization, GPU upload, and presentation are not measured by these times.
The fixed-panel frame cases do not measure virtual-list scrolling or cache
misses while scrolling. Those end-to-end costs remain separate validation work.
