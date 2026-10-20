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

On an Apple M2 running macOS 15.6.1, a release build produced these p95 CPU
times in milliseconds across five measured rounds on October 20, 2026.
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
| Production preparation at capped 2x size | 1.461 | 4.103 | 26.328 |

These measurements favor rasterizing once on a worker, converting directly to
BGRA, and retaining the image. Keeping a parsed tree saves some preparation
work but still leaves a 13.491 ms complex frame if rasterization repeats.
The production cache keeps no parsed tree or encoded PNG. A warm frame drawing
all three production Markdown panels measured 0.032 ms p95; alternating between
the visual and Source panels measured 1.603 ms p95.

Production preparation includes the security checks and uses larger rasters
than the alternatives. Fonts are warm in these measurements. Queue wait,
first-use font initialization, GPU upload, and presentation are not measured
by the preparation times, so they are not end-to-end first-display latency.
