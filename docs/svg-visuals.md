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
across frames and resize without rerasterization. When a visual of unknown
size or a failure replaces its placeholder, a transcript following the tail
stays at the bottom; a reader who has scrolled away stays put. It is not an
animated or interactive vector canvas.

An SVG with a `width` or `height` in pixels shows at that size; one with only
a `viewBox` fills the column, as in a browser. Either way it is never wider than
the column or taller than 600 logical pixels, and keeps its aspect ratio. The
space it takes is read from the root tag before it is drawn, so the transcript
does not move when it appears. The renderer targets 2x the shown size, capped at
1600 pixels per side and two million pixels total, so large drawings can soften.

Each SVG is limited to 256 KiB of source, 1024 XML nodes, 32 levels of nesting,
8192 bytes per attribute or path, 32768 bytes of total path/point data,
4 KiB of text, 256 bytes per dash array, and about 50,000 dashes in total.
Before rendering, a 32 MiB cumulative budget bounds isolated-layer scratch
pixels, including opacity groups and clipping buffers.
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
