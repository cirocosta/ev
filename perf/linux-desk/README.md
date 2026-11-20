# Linux Desk renderer bring-up

## Launch the experimental `ev-view` window

```sh
cargo build --locked --release -p ev-desk --features linux-sdl-capture --bin ev-view
SDL_VIDEODRIVER=x11 target/release/ev-view --linux-preview --demo
```

This opens the native Desk UI on an X11 desktop. Escape goes to the active
Desk control or terminal. Use the window manager's close action to exit.
The demo uses synthetic session data. No screenshots, traces or
replays are written by the preview command. It does not change macOS launch
behavior or make Linux support a default feature.

With the viewer installed beside `ev` or on `PATH`, the equivalent CLI
command is `ev view --linux-preview --demo`.

To connect to a deliberately started EV server, replace `--demo` with
`--socket /absolute/path/to/ev.sock`. This uses the normal Desk session and
terminal clients. A live provider/PTY run and hardware display timing are
separate acceptance checks, not implied by the demo.


**Working scope:** an opt-in Linux X11 diagnostic running the real EV Desk
application and existing design system. It is not a replacement for
`ev view`, a default macOS change, or a verified 120 Hz release.
The optional real-session launcher is not yet end-to-end validated. Its fixtures exercise production widgets with synthetic
sessions. Renderer and test evidence below come from the feature branch.
Read the [overnight result and release blockers](RESULTS.md) first.

### Try it

Build on a Linux X11 desktop with a working desktop OpenGL 4.3 provider,
libEGL, libSDL2 and libX11. Mesa llvmpipe runs the diagnostics without a
hardware GPU, but cannot certify latency or cadence on a physical screen.

```sh
cargo build --locked --release -p ev-desk --features linux-sdl-capture --bin linux_capture
SDL_VIDEODRIVER=x11 EV_LINUX_X11_FD_WAKE=1 EV_LINUX_DIRECT_EGL=1 \
  EV_LINUX_SDL=1 EV_LINUX_GRAPHICS_WORKER=1 EV_LINUX_SDL_LIVE_MS=90000 \
  target/release/linux_capture /tmp/desk.png changes-history dark 1200
```

Try the Changes modes, switch the theme, and resize the native window.
F12 saves the true pre-swap drawable to `/tmp/desk.png.live.png`; Esc closes.
Use `feed`, `terminal`, `terminal-top`, or `images` for the other fixtures.
Use 980 points of height for the full attachment fixture.

### Try a real session on an isolated EV test server

The Linux window can optionally use Desk's regular client-backed session
and terminal sources instead of its fixtures. Start a test EV server
with a separate `EV_STATE` and a working provider using the existing EV
server workflow. Give the viewer that server's explicit socket path;
never point the diagnostic at a server whose sessions you don't intend
to view. With `EV_LINUX_SESSION_ID` omitted you can pick a session in
Desk; supplying a full ID opens it directly.

```sh
SDL_VIDEODRIVER=x11 EV_LINUX_X11_FD_WAKE=1 EV_LINUX_DIRECT_EGL=1 \
  EV_LINUX_SDL=1 EV_LINUX_GRAPHICS_WORKER=1 EV_LINUX_SDL_LIVE_MS=240000 \
  EV_LINUX_SESSION_SOCKET=/absolute/path/to/isolated/ev.sock \
  target/release/linux_capture /tmp/private-desk.png session dark 1200
```

This experimental mode has no automatic PNG or layout export and rejects
benchmark replays and traces. F12 is still an explicit local screenshot;
do not publish screenshots of real sessions. Provider credentials remain
with the server, not the viewer. The Linux VM build and launcher guards
were verified; live EV provider and terminal traffic still require a
host where local Unix sockets work.

### Attribute input demand to render submissions

Live native mode defaults to two background preparation workers; set
`EV_LINUX_PREPARE_WORKERS=0` only as an explicit inline comparison. The
headless capture default is unchanged. With `EV_LINUX_SDL_TRACE` enabled,
translated inputs carry monotonic IDs and a Driver demand flag. The first
successful admission records the bounds, count and oldest dequeue time of
pending demand; a skipped callback does not claim it. Neither those tags
nor an SDL swap establish when pixels became visible.

```sh
python3 perf/linux-desk/verify-input-trace.py perf/linux-desk/evidence/input-demand-*.json.gz
```

See the [paired native trace summary](evidence/input-demand.txt), with
startup PNG work disabled and an injected graphics delay on one run.

| Question | Evidence |
| --- | --- |
| Does it render the real UI? | [Native History](evidence/native-resize-narrow.png), [attachment](evidence/native-attachment-preview.png), [terminal](evidence/native-terminal-top.png), [terminal input](evidence/native-terminal-input.png), [editing](evidence/native-text-edit.png) |
| Does it retain the design at different scales? | [125%, 150% and 200% CPU/GL comparisons](#smaller-atlas-pages-and-125200-offscreen-validation) |
| What happens when graphics fall behind? | [Bounded native worker](#native-x11-interaction-diagnostic), [held-frame input case](#native-hit-ownership-under-a-held-frame), [linked native traces](#inspect-a-frame-in-a-native-trace) |
| What has actually been measured? | [Terminal workload](#the-real-desk-terminal-under-a-60-hz-synthetic-producer), [native binding A/B](#egl-versus-the-default-sdl-x11-binding), [X11 feedback limitation](#x11-presentation-observability-checked-with-an-unavailable-signal) |

The foreground services native input, updates Desk and admits a retained
frame only when one of two packets is free. A detached graphics context
does texture uploads, drawing, resource retirement and swap. Explicit
captures take a separate bounded PNG-writing path. Swap API return is
not presentation; the X11 VM exposed no usable drawable completion events.
The next production gates are a GPU-backed X11/Wayland device, a
compositor-calibrated cadence and input test, and presentation-aware
interaction on dynamic scenes. See the [hardware acceptance procedure](ACCEPTANCE.md). The following sections preserve each
earlier experiment, including the parts that were deliberately not enabled.

## First milestone: isolated primitive probe

This first probe is **not a Linux Desk port, a screenshot of Desk, or an FPS result**. It
is an isolated renderer experiment. It compiles the real `ev-draw` packed
32-byte Instance, Rect and Paint source from the same checkout and sends
those instances directly to a Linux EGL/OpenGL renderer with no per-vertex
CPU expansion. The test exercises a subset of the production Metal math:
literal and palette colors, axis-aligned coverage, rounded corners, inside
borders and ordered premultiplied source-over. It intentionally does not
accept a general Desk frame yet: no indexed retained ranges, clips, glyphs,
inline images, shadows, segments, platform input, or display.

## Reproduce

On a Linux system with Rust, a C compiler and libEGL/libOpenGL (Mesa
surfaceless EGL + OpenGL 3.3 core for this spike):

```sh
sh perf/linux-desk/run.sh /tmp/ev-linux-render.ppm
```

The runner compiles only the probe, not the Cargo workspace. It asserts
nine pixels, including a palette-only update on the same uploaded
instances, then samples warmed render-and-finish with no readbacks inside
the measurement loop. It prints the graphics adapter, p50/p95/p99/max,
process peak RSS and Rust allocations/reallocations. It never calls a
compositor. The PPM is top-down RGB; pixel assertions inspect RGBA.

## First verified run: Debian Linux VM, Mesa llvmpipe (software)

640 × 400 pixels, 949 fixed resident instances, 16 warm-ups, 240 samples per run.
Times below are milliseconds for issuing the draw and synchronously
waiting for GL completion in this diagnostic loop, not FPS, hardware GPU
timing, display cadence, or production scheduling.

| Run | p50 | p95 | p99 | max | Peak RSS |
| --- | ---: | ---: | ---: | ---: | ---: |
| 1 | 1.697 | 7.119 | 10.099 | 49.599 | 74036 KiB |
| 2 | 3.374 | 6.497 | 9.947 | 10.261 | 65140 KiB |
| 3 | 1.382 | 2.050 | 3.034 | 6.446 | 65276 KiB |

Zero Rust allocations/reallocations in the scored loop in all three
runs; Mesa allocations were **not** counted. All nine assertions passed
each run. All three PPMs matched SHA-256
`e67bb22fa169fff6ca73cb9045b2d9be7f6a32269791d3e152a28560687efff1`.
The tails under shared-VM load are themselves a reason not to infer a
refresh-rate guarantee from this test.

## Architecture to prove next

The production seam is [Presenter](../../crates/ev-ui/src/present.rs) and
the [Host/Window traits](../../crates/ev-host/src/lib.rs), not a rewrite of
Desk in HTML. Preserve the macOS Metal backend. First drive the real
showcase through the same Driver and production theme, layouts, bundled
fonts, and draw list, using a pinned Linux shaper/rasterizer and headless
capture. Add a native host after the frame oracle works. A native host
must keep idle draw/wake counts near zero, never substitute a timer tick
or swap return for presentation evidence, and recover after
backpressure, configure/resize, hide/reveal, and surface loss.

Reference inspection was done from partial, shallow local clones (source
files loaded on demand). The concrete lessons for EV are:

- **Chromium Viz**: [scheduler interface](https://chromium.googlesource.com/chromium/src/+/3a0f47bd212c5358f918d945ccd89d006b975469/components/viz/service/display/display_scheduler.h).
  Demand, visibility, and max pending swaps are independent from the
  drawing implementation. [Ozone Wayland at the cloned SHA](https://chromium.googlesource.com/chromium/src/+/abf197f1ff3467c57be9496d3e5bcbda671b96a7/ui/ozone/platform/wayland/host/wayland_frame_manager.h)
  distinguishes frame pacing, buffer release, submission and presentation.
  Port that distinction, not Chromium's whole compositor.
- **Firefox WebRender**:
  [picture cache at the cloned SHA](https://github.com/mozilla-firefox/firefox/blob/6d6f414f5eda7c235b51625748e35f21edeafc76/gfx/wr/webrender/src/picture.rs#L1775-L1904).
  Local dirty rects and visible tiles drive work. EV already retains
  chunks; preserve retention and verify a warm scroll does not upload the
  entire instance/atlas set. Do not add a second renderer-level cache
  before measuring what actually churns.
- **Servo**: [WebView at the cloned SHA](https://github.com/servo/servo/blob/1879c93bb85a45b41d6ade5820407eb70f5bc7ef/components/servo/webview.rs#L60-L84)
  explicitly separates content ready, painting and presenting through the
  embedder. Keep host policy and paint execution distinct; resize and
  expose may need a new presentation even with unchanged content.

Next evidence gates: an actual light/dark/narrow Desk screenshot; pixel
and layout anchors against the same macOS fixtures (tolerate documented
raster differences); long feed scrolling plus work in another pane;
measured software vs hardware adapter, real compositor feedback and
same-build p50/p95/p99/max, missed active-demand frames, bytes uploaded
per frame, physical footprint, allocations and idle work. Do not change
renderer scheduling in the Mac build as part of this experiment.

## Actual Desk offscreen reference capture

A separate feature-gated Rust binary runs the production Desk gallery
through its real Driver, scripted Host, bundled Plex type, theme, layout and
retained draw list. Its CPU reference Presenter is intentionally diagnostic,
not the proposed high-throughput renderer: it reads retained spans back,
uses nearest sampling for atlas-backed images, and omits separate image
draws (the omission count is printed). It does not use
EGL, present, expose a desktop, or run a live coding session.

```sh
cargo run --locked --release -p ev-desk --features linux-capture \
  --bin linux_capture -- /tmp/controls-light.png controls light 1200
cargo run --locked --release -p ev-desk --features linux-capture \
  --bin linux_capture -- /tmp/controls-narrow.png controls dark 640
cargo run --locked --release -p ev-desk --features linux-capture \
  --bin linux_capture -- /tmp/composers-dark.png composers dark 1200
```

The same command emits a neighboring layout dump. Tested on Debian Linux
x86_64, Rust 1.99.1, optimized build. The three captures here and a fourth
wide dark Controls capture reached the real gallery geometry, produced
nonuniform content at the exact requested dimensions, and omitted zero
separate images and zero segments. A second independent process reproduced
the light PNG byte for byte. The narrow fixture is a scroll viewport, so
its first frame intentionally shows only the top of the page. No direct
macOS pixel-parity or hardware measurements yet.

- [Controls, light, 1200×800](evidence/controls-light.png)
- [Controls, dark, 640×800](evidence/controls-narrow.png)
- [Composers, dark, 1200×800](evidence/composers-dark.png)

The EGL primitive probe and this real-Desk CPU capture answer different
questions. The next milestone is to merge those paths at the same
`Frame` boundary (no rebuilt UI) and compare exported reference pixels,
then measure retaining the arena and atlas data during scroll. This VM
does not expose a physical GPU or native display; an optional dummy Xorg
launch could not create its local listening socket. Software captures are
not evidence of display FPS.

### Actual Desk pixels through Linux OpenGL

The same diagnostic binary can export its final Desk frame as a small
opt-in binary packet. The EGL replay consumes its packed EV instances,
paint palette, slot offsets/clips/opacities and glyph mask page, in original
paint order. It rejects separate images, segments, color glyphs or multiple
mask pages; no synthetic HTML, screen remapping or CPU-produced final pixels
are fed to OpenGL. This is a **fixed-frame, offscreen replay**, not the
future presenter: the packet flattens the scene only for verification.

```sh
EV_LINUX_GL_PACKET=/tmp/desk.evgl \
  cargo run --locked --release -p ev-desk --features linux-capture \
  --bin linux_capture -- /tmp/desk-cpu.png controls light 1200
sh perf/linux-desk/replay.sh /tmp/desk.evgl /tmp/desk-gl.ppm
python3 perf/linux-desk/compare.py /tmp/desk-cpu.png /tmp/desk-gl.ppm
```

Verified CPU versus EGL output for all four gallery poses. Maximum numeric
difference across **every** RGB channel of **every** pixel: two levels on
the Controls scenes and one on Composers. The first image had 913,074 of
960,000 exact RGB pixels. These differences are from the two local
rasterizers; we haven't measured equivalence against Metal. You can view
the [EGL light Controls image](evidence/controls-light-egl.png).

Four optimized Mesa llvmpipe runs, 16 warm-ups and 240 samples each, upload
once and no screenshot readback in the timed loop. Each sample is an
offscreen draw + forced GL completion; it excludes Desk layout, live
updates, native input, buffer presentation and compositor. Reported peak
RSS is the whole process including Mesa and packet, not GPU memory.

| Real frame | p50 ms | p95 ms | p99 ms | max ms | Peak RSS |
| --- | ---: | ---: | ---: | ---: | ---: |
| Controls, light wide | 2.281 | 3.404 | 10.717 | 11.449 | 87592 KiB |
| Controls, dark wide | 2.205 | 4.291 | 6.763 | 13.299 | 85060 KiB |
| Controls, dark narrow | 1.578 | 2.827 | 8.916 | 13.510 | 75376 KiB |
| Composers, dark wide | 3.576 | 7.000 | 13.378 | 39.208 | 79372 KiB |

These tails are not good enough to claim 120 Hz, even with static content.
The next performance step is input-driven changes with no forced wait on
each normal frame, measured CPU adoption/upload, GPU completion and
presentation as separate stages, bounded buffers and warmed reuse.

### Verify a real scrolling feed, not just a gallery

```sh
EV_LINUX_GL_PACKET=/tmp/feed.evgl \
  cargo run --locked --release -p ev-desk --features linux-capture \
  --bin linux_capture -- /tmp/feed-cpu.png feed dark 1200
sh perf/linux-desk/replay.sh /tmp/feed.evgl /tmp/feed-gl.ppm
python3 perf/linux-desk/compare.py /tmp/feed-cpu.png /tmp/feed-gl.ppm
```

This runs a seeded local session replay (no server or real data), waits for
at least 5,000 actual events, then sends 24 wheel steps to Desk's feed. The
two independent runs both moved the first visible row from 8,088 to 7,870
and produced byte-identical CPU PNGs. The final GPU frame paints the same
text and controls from the real retained frame, not the CPU image. Its RGB
channels were within one level of the CPU result in all 960,000 pixels, of
which 931,820 matched exactly. Atlas placement may differ across runs; the
packet itself is not a golden/hash contract.

[See the resulting scrolled feed rendered with EGL.](evidence/feed-after-scroll-egl.png)
Final resident scene: 1,484 instances; the same fixed-frame software
draw-and-complete measurement was p50 3.325 ms, p95 7.461 ms, p99
13.635 ms, max 18.334 ms. This measures the **last** frame repeatedly,
not each scrolling frame. Next measure changing frames and resource
adoption, then measure actual presentation on eligible hardware.

### Timing the changing wheel frames

```sh
EV_LINUX_GL_SERIES=/tmp/desk1024-series \
  cargo run --locked --release -p ev-desk --features linux-capture \
  --bin linux_capture -- /tmp/feed-cpu.png feed dark 1200
sh perf/linux-desk/series.sh /tmp/desk1024-series
```

The capture records one initial frame and 24 distinct real Desk frames after
the 24 wheel inputs. A single EGL context replays the changing data with
full uploads and with precomputed retained deltas into identical buffer
capacities. It first compares the RGBA digest for **each** frame between
modes, plus verifies successive frames actually change, with readbacks
outside timing. It then performs eight paired trials, reversing mode order
each pair (192 samples per mode). The score uses forced completion and no
native compositor. It excludes source/layout work, disk I/O and replay
delta planning. That diff scans synthetic packets; it is explicitly not
the production update algorithm. The separately timed planner took
0.57–0.62 ms p50, 0.87–1.02 ms p95 on this input.

| Transfer over all 24 scrolling frames | Full | Retained |
| --- | ---: | ---: |
| Packed vertex records | 2,771,840 B | 2,678,720 B |
| Mask page | 100,663,296 B | 5,717 B |

| Independent run | CPU issue p95, full → retained | Complete p95, full → retained | Complete p99, full → retained |
| --- | ---: | ---: | ---: |
| 1 | 1.877 → 1.026 ms | 4.951 → 5.196 ms | 11.946 → 10.243 ms |
| 2 | 2.499 → 1.278 ms | 7.633 → 8.711 ms | 14.299 → 12.627 ms |

The atlas upload difference points to using the existing Atlas batch
ranges, not scanning or uploading whole pages. There is **no reliable
complete-frame tail win** in these two runs, so this is not a basis for a
default or FPS claim. Packed records still mostly change because placement
is mixed into every record; the next renderer needs independent retained
arena instances, per-frame references and per-slot placement. The replay
process peaks around 177 MiB RSS because it preloads 103 MiB of tape in
userspace; this is not an estimate of production renderer residency.

### In-process retained GL: no packet in the frame loop

```sh
EV_LINUX_DIRECT_EGL=1 \
  cargo run --locked --release -p ev-desk --features linux-egl-capture \
  --bin linux_capture -- /tmp/feed-direct.png feed dark 1200
python3 perf/linux-desk/compare.py /tmp/feed-cpu.png /tmp/feed-direct.png
cargo test --locked -p ev-draw --features linux-egl --lib linux_egl
```

This opt-in backend submits actual live Desk Driver `Frame` data in the
same process, not a captured packet. It requires surfaceless Mesa EGL and
desktop GL 4.3 (for structured shader buffers). Arena workers preserve
32-byte instance records and mark 64-instance dirty pages; the renderer
uploads dirty pages at most once per block per frame, without holding an
arena block lock around GL calls. Placement/scopes, references and
transients are separate buffers. The existing Atlas batch interface
drives texture uploads. This diagnostic supports one monochrome mask page and reports explicit
errors for color atlases and separate images. It synchronously finishes each scored frame; therefore
it is intentionally **not yet an interactive renderer**.

On three independent processes of the same build (24 real wheel inputs
each), row 8,088 became 7,870 and the resulting direct-GL PNGs matched
byte for byte. The final output was within one RGB level of the CPU witness
at all pixels. Light Controls and narrow dark Controls were within two
levels, and dark Composers within one. A unit test verifies initial dirty
pages, a clean drain and a later isolated write.

| Run | Whole scripted gesture p50/p95/max | Complete GL p50/p95/max |
| --- | --- | --- |
| 1 | 3.530 / 3.978 / 4.063 ms | 3.076 / 3.494 / 3.627 ms |
| 2 | 4.366 / 27.865 / 38.173 ms | 3.688 / 24.465 / 27.130 ms |
| 3 | 4.620 / 15.054 / 19.500 ms | 3.688 / 14.376 / 14.820 ms |

Additional counters across the 24 scored gestures in each process:

- Retained instance upload: 307,200–321,536 B; mask upload: 6,659–6,799 B.
  References, scopes and transient records remain separate and are still
  uploaded each frame.
- Renderer alone: 0, 1, 0 Rust allocation/reallocation calls (the single
  call requested 1,024 B); llvmpipe's allocations are not counted here.
  The whole scripted gesture path made 4,915–5,146 Rust allocations on
  the calling thread, requesting 1.60–1.67 MB over 24 inputs. There is
  substantial UI-path work left to investigate.
- Requested GL buffers: 2,124,800 B; mask texture: 4,194,304 B.
  Process peak RSS 121,540–121,820 KiB includes real Desk and Mesa software
  rendering. These are distinct from physical GPU residency.

The fastest run is not representative of all runs. These numbers do not
pass an interactive 120 Hz tail gate. Priorities: replace forced
completion with bounded per-frame buffers and fence polling, attribute
hot-thread allocations, then exercise a native compositor with real
presentation feedback. The macOS path remains unchanged.

### Two-slot fence experiment: separate issue from completion

Run both modes from the same binary, with a paced synthetic input driver.
The scorer first scrolls the path once, puts the feed back at the same
tail anchor, then measures 24 wheel gestures. This is warmed and differs
from the first-pass scroll numbers above. It is not actual display refresh.

```sh
cargo build --locked --release -p ev-desk --features linux-egl-capture --bin linux_capture
export EV_LINUX_DIRECT_EGL=1 EV_LINUX_EGL_STEP_US=8333 EV_LINUX_NEUTRAL_SNAPSHOT=1
target/release/linux_capture /tmp/sync.png feed dark 1200
EV_LINUX_EGL_PIPELINE=1 target/release/linux_capture /tmp/fenced.png feed dark 1200
EV_LINUX_EGL_PIPELINE=1 EV_LINUX_EGL_TEST_HOLD=1 \
  target/release/linux_capture /tmp/held.png feed dark 1200
python3 perf/linux-desk/compare.py /tmp/sync.png /tmp/fenced.png --caret 374 750 376 772
python3 perf/linux-desk/compare.py /tmp/sync.png /tmp/held.png --caret 374 750 376 772
cargo test --locked -p ev-draw --features linux-egl --lib linux_egl
cargo test --locked -p ev-draw --features linux-egl --lib saturated_pbuffer -- --ignored
```

The fenced mode rotates the frame-local scope/order/transient buffers,
polls the front GL fence with zero timeout, and retires arena serials in
submission order. Full slots touch no uploads or serials. Desk requests
another frame; after the last input the test waits only for that pending
redraw. Forced completion is confined to the separate synchronous control,
start-of-sample barrier and final readback, not the fenced frame call.
OpenGL APIs may still wait inside the driver, especially shared resource
updates or flush. The probe measures those stages separately.

The held test deliberately withholds poll observations for the last
three attempts. It sees two occupied slots and rejects the final attempt.
Without any new input it retries and moves from first visible row 8,088
to 7,863. A separate EGL unit test verifies serials 1/2 then 3 and exact
final pixels. For the comparison snapshot only, the harness then moves the
pointer outside the feed to normalize the hover rail; the scrolling result
is asserted first. All four normalized pairs matched in every feed pixel
and outside the fixed 2×22 blinking caret rectangle. Two were exact as
whole frames; the other two differed only in that rectangle. The comparator
ignores nothing by default and refuses a caret mask larger than 3×32.

| Matched run | Whole scripted gesture p95/max, sync | Whole scripted gesture p95/max, fenced | GL fence observed p95/max |
| --- | ---: | ---: | ---: |
| 1 | 4.185 / 6.759 ms | 7.932 / 8.777 ms | 12.393 / 17.530 ms |
| 2 | 4.029 / 4.437 ms | 1.586 / 1.691 ms | 8.548 / 8.717 ms |
| 3 | 6.981 / 8.298 ms | 1.372 / 1.937 ms | 8.553 / 8.556 ms |

All three paced fenced runs submitted all 24 inputs. The held case rejected
one attempt then submitted the final state. An unpaced trial deliberately
stressed scheduling; it had 16 saturated attempts including retries
and accepted 11 submissions. Small callback time with coalescing is not
proof that every input produced a frame. Fence observation includes the
next poll's delay; it is not the actual moment of hardware completion or
presentation.

In these warmed pairs, the renderer made zero Rust allocator calls during
scoring and the whole scripted path made 100 calls per run, requesting
about 31 KiB across 24 inputs. This is not a cold-path or native
main-thread number; the deterministic fixture uses an inline prepare pool.
Attribution with `EV_LINUX_ALLOC_TRACE_AT=1` in a **separate unscored run**
found one warmed allocation in the prepare queue. A first-pass gesture
without pacing/warmup recorded 85 allocations, including glyph bitmaps,
shaping plans and buffers. The optional `EV_LINUX_PREPARE_WORKERS=2` mode
exercises background prepare, but don't mix its numbers with the inline
oracle. Most issue time in the paced pairs was in draw/fence/flush, not
the frame-local buffer copy. This is not a reliable win for all tails,
and no physical compositor/hardware performance is proven.

### Bounded shaping experiment: less allocation, not a tail win

`EV_LINUX_SHAPE_REUSE=1` reuses at most 24 Rustybuzz shape plans per worker
thread for the immutable bundled fonts, keyed by face, guessed script and
direction. It also recycles the shaping buffer for spans of up to 4 KiB,
rather than keeping scratch capacity from a one-off long paragraph.
There is no shared lock and the option is **off by default**.

Use the same release binary and alternate the order between pairs. The
two modes below do a first-pass scroll, not the warmed 8,333 µs run:

```sh
export EV_LINUX_DIRECT_EGL=1 EV_LINUX_NEUTRAL_SNAPSHOT=1
target/release/linux_capture /tmp/cold-control.png feed dark 1200
EV_LINUX_SHAPE_REUSE=1 target/release/linux_capture /tmp/cold-reuse.png feed dark 1200
python3 perf/linux-desk/compare.py /tmp/cold-control.png /tmp/cold-reuse.png
cargo test --locked -p ev-draw --features linux-fonts --lib text::linux::tests
```

| Same-binary cold pair | Rust allocator calls off → on | Requested bytes off → on | Gesture p95 off → on |
| --- | ---: | ---: | ---: |
| 1 | 4,834 → 2,894 | 1,491,095 → 712,431 | 8.788 → 13.550 ms |
| 2 | 4,832 → 3,165 | 1,484,729 → 853,673 | 5.376 → 6.990 ms |
| 3 | 5,143 → 3,161 | 1,668,561 → 853,441 | 10.174 → 7.675 ms |

Each of the 24-step pairs moved from first visible row 8,088 to 7,870 and
matched all 960,000 output pixels with no mask. The targeted unit test
also verifies glyph IDs, clusters, offsets and advances with all six
bundled faces and varied scripts; that does not establish font fallback,
bidi or caret parity. The untouched EGL renderer incurred zero Rust
allocator calls in all six runs. A separate unscored first-gesture trace
saw 85 → 35 allocator stacks; most eliminated traces were in Rustybuzz.
Requested bytes are allocation traffic, not retained memory or RSS.
Fewer allocations did **not** reliably reduce latency, so these results
do not justify making the experiment default.

### SDL drawable smoke test

The same retained renderer can also target an SDL2 OpenGL window drawable
(with the system's `libSDL2-2.0.so.0`). This is an opt-in diagnostic, not
an SDL dependency of ordinary EV. It needs an explicitly enabled feature.
SDL owns the window and GL context; the Desk Driver, arena, atlas,
shader, and retained frame submission are unchanged. See SDL2's
[video header](https://github.com/libsdl-org/SDL/blob/SDL2/include/SDL_video.h),
[offscreen GL implementation](https://github.com/libsdl-org/SDL/blob/SDL2/src/video/offscreen/SDL_offscreenopengles.c),
and [swap API](https://wiki.libsdl.org/SDL2/SDL_GL_SwapWindow).

```sh
cargo build --locked --release -p ev-desk --features linux-sdl-capture --bin linux_capture
export EV_LINUX_DIRECT_EGL=1 EV_LINUX_NEUTRAL_SNAPSHOT=1
target/release/linux_capture /tmp/pbuffer.png feed dark 1200
SDL_VIDEODRIVER=offscreen EV_LINUX_SDL=1 \
  target/release/linux_capture /tmp/sdl.png feed dark 1200
python3 perf/linux-desk/compare.py /tmp/pbuffer.png /tmp/sdl.png
```

Five matched runs (wide light/dark Controls, narrow light Controls, dark
Composers, and the scrolled Desk feed) matched every RGB value, no mask.
The feed again moved from row 8,088 to 7,870. SDL's offscreen driver
created the requested drawable on Mesa llvmpipe, rendered the actual
view and took the same GL readback before issuing one final swap per run.
The pbuffer path still works in the same compiled binary.

A swap call is not a presentation timestamp. This lab uses scripted input,
a fixed-size drawable, and software OpenGL. It does not implement native
input, resize, high-DPI handling or frame callbacks and provides **no**
evidence of hardware FPS, scanout, or native responsiveness. Do not use this
smoke test to compare swap latency or choose a production compositor backend.

### Actual Changes diff and commit graph

The direct GL renderer handles EV's existing 32-byte segment instances:
an oriented quad keeps diagonal stroke overdraw proportional to line length
times width, rather than the area of its bounding rectangle. Device-pixel
offsets, opacity, rounded caps and clipping follow
[Desk's Metal implementation](../../crates/ev-draw/src/metal/shader.metal).
Frames do not allocate a second vertex list or split draws by primitive.
The CPU witness uses independent point-to-segment distance.

```sh
target/release/linux_capture /tmp/history-cpu.png changes-history dark 1200
EV_LINUX_DIRECT_EGL=1 target/release/linux_capture /tmp/history-gl.png changes-history dark 1200
python3 perf/linux-desk/compare.py /tmp/history-cpu.png /tmp/history-gl.png
cargo test --locked -p ev-draw --features linux-egl --lib clipped_round_segments -- --ignored
```

The fixture enters History by clicking the actual Changes UI control, not
by manually constructing graph pixels. The [GL capture](evidence/changes-history-egl.png)
includes all 12 segment instances in the synthetic commit graph. CPU vs
OpenGL: 908,297/960,000 exact RGB pixels, every RGB channel within one
level, no masks. SDL and pbuffer produced byte-identical PNGs. The
[Changes diff capture](evidence/changes-diff-egl.png) was within one
level of the CPU on all pixels, and the old light Controls EGL PNG
remained byte-identical after the shader change. A separate GL unit
test covers forward/reversed and zero-length geometry with fractional
clipping, 2× scale, rounded caps and opacity, with an independent pixel
oracle. The old C packet replayer is intentionally not used for Changes.

### Native X11 interaction diagnostic

Run from a graphical Linux desktop with SDL2 and a desktop GL 4.3 driver.
This opens a **real X11 window** with the actual Desk Driver and existing
UI. It still uses the lab's scripted Desk host for non-graphics services
and a synthetic dataset; it is not a supported `ev view` Linux port.
The screenshot below is the X11 window's OpenGL back buffer, captured
after genuine pointer input and before the swap, not a standalone re-render.

```sh
cargo build --locked --release -p ev-desk --features linux-sdl-capture --bin linux_capture
SDL_VIDEODRIVER=x11 EV_LINUX_DIRECT_EGL=1 EV_LINUX_SDL=1 \
  EV_LINUX_SDL_LIVE_MS=120000 target/release/linux_capture /tmp/ev.png changes-history dark 1200
```

Click **Compare** and **Light**. F12 captures the next frame as
`/tmp/ev.png.live.png`; Escape closes the diagnostic. Use `feed` in place
of `changes-history` and optionally set `EV_LINUX_PREPARE_WORKERS=2` to run
the actual Desk feed over a synthetic session with at least 5,000 events.
The same native scroll gesture never runs a prerecorded frame sequence.

- [Native Changes after Compare and Light clicks](evidence/native-x11-changes-light.png).
- [Native feed after wheel input](evidence/native-x11-feed-after-wheel.png).

Verified with SDL 2.32.4, Xfce/X11 in a Linux VM, Mesa 25.0.7 llvmpipe.
The starting X11 History PNG is byte-identical to the headless History
PNG. The graphical test independently observed the window, mode and
theme change, the wheel revealing older turns, and Escape closing it.
The UI loop checks frame and timer deadlines after each event, waits in
SDL when idle, and receives a coalesced wake event when background
workers have work to apply. The render path only swaps accepted frames.
The 8.33 ms interval caps demand in this diagnostic; it is **not** a
refresh measurement, and window swaps never stand in for presentation.

The capture run processed 25 mapped input events and 24 accepted swaps
for Changes; the feed processed 20 mapped input events, eight work
wakes, and 59 swaps. The swap call itself reached 34.8 and 36.9 ms,
respectively. Separate initial functional runs saw up to 77.3 ms on
Changes and 61.1 ms on the feed. Neither meets a high-FPS latency gate.
Those are worst CPU call durations on a shared software-rendered VM,
not FPS samples. The parent visibly responded but this experiment still
calls GL and swap on the event thread. Before shipping: establish a
graphics owner separate from input and layout, test surface changes and
newest-frame recovery with the final frame frozen, measure native
presentation on a hardware-backed host, and verify real app input and
other platform services. No GPU device was available in this VM.

### Graphics-worker lifetime test (headless geometry only)

This opt-in EGL experiment starts, uses, and destroys the GL context on
its own thread. Two recycled packets are the combined queue and in-flight
budget. On admission the foreground reserves an arena serial, copies
only metadata that will change in the next frame, then publishes the
packet without waiting for GL. The worker waits for actual completion
before retiring that serial and returning the packet. Neither a full
queue nor a caller visually detaching a soon-to-be-presented frame can
authorize early reuse. Callers have to keep the newest frame dirty when
admission fails and retry after a completion wake.

```sh
cargo test --locked -p ev-draw --features linux-egl --lib held_worker -- --ignored
```

On the VM this test held the renderer, admitted two frames, dropped a
retained chunk on the producer, and allocated another instance without
reusing the queued range. The third admission refused without consuming a
serial. After release, real GL readback verified both ordered frames, the
original arena range became reusable, and retry without new input produced
serial 3 and the exact final pixels. This is not a latency benchmark.
It deliberately rejects glyph/image frames until delayed packets carry a
consistent atlas/image epoch. The tested X11 window still uses synchronous
thread ownership; this experiment does **not** yet remove its swap stalls.

### Actual Desk with a surfaceless graphics worker

The async path also renders Desk text and icons. A frame records its
lowest and highest atlas slot IDs (plus one), covering retained and
transient instances. IDs are monotonic across atlas epochs. The worker
checks that entire range and takes the necessary batch pointers under
the same atlas lock. If a reset overtook a queued frame, the worker
discards it before any GL command and the caller rebuilds the newest
frame even if no further input arrives. A reset after checkout does not
invalidate those owned batches or the worker's existing texture data.
A real EGL test forces rollover with two queued frames (the second mixed
old and new glyphs); both retire unpainted and a fresh retry draws the
correct glyph. This backend still rejects separate images.

```sh
cargo build --locked --release -p ev-desk --features linux-egl-capture --bin linux_capture
export EV_LINUX_DIRECT_EGL=1 EV_LINUX_EGL_STEP_US=8333 EV_LINUX_NEUTRAL_SNAPSHOT=1
target/release/linux_capture /tmp/direct.png feed dark 1200
EV_LINUX_GRAPHICS_WORKER=1 target/release/linux_capture /tmp/async.png feed dark 1200
EV_LINUX_GRAPHICS_WORKER=1 EV_LINUX_GRAPHICS_PAUSE_US=30000 \
  target/release/linux_capture /tmp/held.png feed dark 1200
python3 perf/linux-desk/compare.py /tmp/direct.png /tmp/async.png --caret 374 750 376 772
python3 perf/linux-desk/compare.py /tmp/direct.png /tmp/held.png --caret 374 750 376 772
```

These are measured from the **same release binary** with alternating
control/worker order, paced synthetic input, a warm-up scroll and the
inline preparation pool. Each run processed 24 input events and ended
at the same feed position, 8,088 → 7,863. Each worker/control pair and the
held frame differed only in the 44 pixels of the fixed blinking-caret
rectangle. Worker-rendered Changes History was byte-identical to the
direct EGL PNG. Readback happened after scoring, without extra input.

| Pair | Foreground gesture p95, direct → worker | Worker submit p95 | Worker submission-to-GL-completion p95 | Completed / busy attempts |
| --- | ---: | ---: | ---: | ---: |
| 1 | 9.658 → 5.141 ms | 44 µs | 12.701 ms | 22 / 2 |
| 2 | 7.141 → 1.571 ms | 115 µs | 7.476 ms | 24 / 0 |
| 3 | 10.312 → 0.320 ms | 18 µs | 18.153 ms | 23 / 1 |
| Held 30 ms per accepted packet | 0.577 ms worker only | 5 µs | 77.902 ms | 8 / 17 |

Moving GL off the measured foreground saves time there, not necessarily
on the GPU. The 30 ms worker fault coalesced intermediate frames; despite
the reported stalls, the final viewport was redrawn without another
gesture. The worker foreground admission path made 3, 0, and 1 Rust
allocations in the three non-faulted runs and 6 in the held run, not
including Desk layout, worker allocations, driver allocations, or the
final capture. Production-grade memory and end-to-end latency still
need separate gates. None of these measurements is on-screen FPS: this
worker proof is surfaceless Mesa llvmpipe, separate from the SDL window.

### Native X11 with a separate graphics worker

Enable the worker on the real SDL/X11 diagnostic, not just the headless
scorer. Its window and event pump remain on the initial thread; the
detached SDL2 GL context is bound only on the graphics thread. Frame
capture, GL submission, fences and swap run there. A completion wake
makes room for the newest dirty frame when both packets were occupied.
The window stays alive until the context detaches and the thread joins.

```sh
cargo build --locked --release -p ev-desk --features linux-sdl-capture --bin linux_capture
export SDL_VIDEODRIVER=x11 EV_LINUX_DIRECT_EGL=1 EV_LINUX_SDL=1
export EV_LINUX_GRAPHICS_WORKER=1 EV_LINUX_SDL_LIVE_MS=120000
target/release/linux_capture /tmp/worker-changes.png changes-history dark 1200
EV_LINUX_PREPARE_WORKERS=2 EV_LINUX_GRAPHICS_PAUSE_US=30000 \
  target/release/linux_capture /tmp/worker-feed.png feed dark 1200
```

Verified on the native Xfce/X11 desktop with SDL 2.32.4 and llvmpipe:
the exact build opened History and responded to actual pointer clicks
for Compare and Light. Its F12 capture was byte-identical to the
[synchronous X11 capture](evidence/native-x11-changes-light.png).
With a deliberate 30 ms pause before every accepted worker frame,
actual wheel input moved the feed to older rows. The view updated
before the capture key; [F12 captured the settled view](evidence/native-x11-worker-feed-after-wheel.png).
Both windows closed on Escape. The windowed test used a fixed size
and synthetic data routed through the real Desk model.

In the **unpaced scripted prelude** to that native feed run, foreground
gesture time was 0.724 ms p95 / 2.111 ms max and admission 3 µs p95.
Twenty-two attempts hit the two-packet limit; only three draws completed
during that batch and final catch-up. This verifies responsiveness of
foreground processing during overload and recovery, not 24 displayed
frames. During the separate actual-input run, the feed saw 22 input
events, 82 swaps (including redraws) and 28 saturated attempts, with
the swap call itself reaching 36.1 ms **on the worker**. The Changes run
reached 28.4 ms. These are API-call observations, not input-to-photon
or hardware FPS. [Run output](evidence/native-x11-worker-log.txt).

This experiment is X11/SDL2 only. It explicitly initializes Xlib thread
support before any SDL video call; SDL keeps a thread-local GL binding
([pinned SDL source](https://github.com/libsdl-org/SDL/blob/release-2.32.4/src/video/SDL_video.c#L3872-L3923)).
That is not a general SDL3 or Wayland threading contract. Separate Xlib
EGL/GLX connection spikes issued swaps but did not show pixels on this
VM; they were not used as evidence. SDL event receipt may still contend
with the worker inside the platform. A production host still needs
hardware measurement with actual compositor feedback, resizing and
surface-loss validation, and a complete platform UI contract.

### Resizing without reviving queued work

The native worker window now supports 1× resize. The event owner publishes
width, height, and a monotonically increasing configuration epoch with a
single atomic store. Duplicate sizes do not create another epoch. Hiding
suspends the drawable; showing it requests a repair. An older queued
packet cannot become valid again when A → B → A restores the original
size. A worker rejects superseded packets before touching GL and rechecks
before swap after an already-issued draw has retired. The current GPU
instance buffers and atlas survive the resize; only the viewport and its
shader uniform need changing. This is not a compositor resize
transaction: it cannot prevent a config change after the final check,
and it does not make a frame-delay guarantee while dragging or restoring.

With a deliberate 30 ms worker delay, changed the actual Xfce window
from the initial 1,200 × 800 to 837 × 812, then back to a wide
1,180 × 812, minimized it and restored it. The narrow layout hid the
side inspector; the wide layout restored it. There was briefly no
redrawn content on minimize/restore before the worker caught up.
Both native captures matched a fresh surfaceless GL run at the same
dimensions **byte for byte** (no crop, mask, or scaling).

- [Narrow native History, 837 × 812](evidence/native-resize-narrow.png)
- [Restored native History, 1,180 × 812](evidence/native-resize-restored.png)

```sh
# The actual resize and F12 are performed interactively in the native
# worker window using the previous example, with a 30 ms delay.
EV_LINUX_CAPTURE_HEIGHT=812 EV_LINUX_DIRECT_EGL=1 \
  target/release/linux_capture /tmp/narrow-oracle.png changes-history dark 837
python3 perf/linux-desk/compare.py /tmp/narrow-oracle.png /tmp/narrow-window.png
cargo test --locked -p ev-draw --features linux-sdl --lib queued_surface -- --ignored
```

The focused real-EGL fault test holds a queued frame, publishes a different
size, rejects the old-size submission without consuming a serial, and
returns to the original size. The original queued packet is still stale,
and the replacement returns exact pixels. Mixed DPI, compositor feedback,
and interaction geometry under delayed presentation remain open.

### Do not build a frame that cannot be admitted

The native event pump now checks the two-packet budget before delivering
a frame callback. At capacity it leaves frame demand pending and does not
schedule another frame-only deadline. It still dispatches real input and
timers; a graphics completion wake admits the newest frame when room
returns. This avoids expensive layout followed by a known failed submit
and avoids advancing hit geometry for a frame that was never admitted.
It does not associate hit geometry with observed display presentation.

With the same 30 ms injected worker delay and actual wheel interaction,
the software X11 feed displayed earlier turns without another scroll.
The live loop logged 21 input events, 11 checks gated **before** layout,
60 delivered frames and 60 swaps with zero saturated submissions. A
previous live run still attempted 28 saturated submissions; these are
interactive smoke tests, not a controlled A/B or an FPS comparison.
The prelude deliberately continues measuring an unpaced, ungated
synthetic burst separately. The worker's swap tail still exceeded a
120 Hz budget on the software VM.

### Native timing: fix dequeue before quoting frame time

`EV_LINUX_SDL_MEASURE=1` reports fixed-size, allocation-free histogram
upper bounds. Clocks are separate: SDL event stamp to dequeue (a
millisecond clock, not device time), foreground dispatch, frame callback,
worker dequeue and GL issue/completion, and native swap API. Capture
requests suppress the timing report. The native worker hands F12's
pixels to one bounded PNG writer, not the UI thread; the file is committed
by rename. The actual F12 capture of History matched the previous EGL
image byte-for-byte and the window closed cleanly.

```sh
# Same release binary for every mode; X11 desktop with SDL2.
sh perf/linux-desk/native-replay.sh target/release/linux_capture /tmp/wake-sdl
EV_LINUX_X11_FD_WAKE=1 sh perf/linux-desk/native-replay.sh \
  target/release/linux_capture /tmp/wake-pipe
```

An independent diagnostic producer offers 240 events every 8.333 ms
through the real SDL queue. It verifies all events reached Desk and
moved the real feed. The original SDL wait sometimes left queued work
until another native event or application timer. Its three worker runs
had dequeue p95 upper bounds 427/452/466 ms; in the held case only 4 of
240 enqueued events reached the app before timeout. Do **not** interpret
the original low renderer admission time as a responsive UI.

The opt-in X11 FD wait uses the SDL-owned X connection descriptor plus
an in-process wake pipe. SDL still decodes events. Cross-thread UI wakes
do not go through Xlib. X readability without an SDL event is backed
off by at most 1 ms while private wakeups remain immediate. An earlier
unthrottled FD trial did up to 27,205 wait calls in one run; the tuned
worker runs used about 1,000 each, and a five-second idle History run
made 16 waits and three startup redraws. All tuned replay runs received
240/240 events. The controls ended on row 6,349; workers ended on that
row twice and 6,350 once. The held case ended on 6,349 too.

| Tuned same-binary condition | SDL dequeue p95 upper | Foreground frame p95 upper |
| --- | ---: | ---: |
| Direct, three runs | 50 / 83.3 / 50 ms | 20 / 16.7 / 20 ms |
| Worker, three runs | 4 / 10 / 5 ms | 0.5 / 0.5 / 0.75 ms |
| Worker held 30 ms per packet | 2 ms | 1 ms |

The non-faulted worker handled 212–224 redraws/swaps during the live
tests including settling, not 212–224 displayed frames. The held run
coalesced work into 61 swaps. Foreground frame allocator traffic in
the three worker runs was 3/4/4 calls (about 3.4–4.2 KiB total per run);
input dispatch made 1/2/0 calls. This excludes startup/timers, driver
allocations, and other threads. Worker swap still sometimes took
48–69 ms on llvmpipe. The tests establish that foreground work no
longer inherits most of those waits on this X11 VM, **not** that EV
meets the native hardware FPS or input-to-photon gate.

### Standalone image textures in real native Desk

The retained EGL paths now consume ordinary `FrameImages` in paint order,
rather than dropping standalone images. The attachment lab feeds an existing
837 × 812 PNG through EV's image decoder/store. The detached X11 renderer does
GL texture allocation, upload and sampling off the UI thread. It admits at most
four new textures and 512 KiB of pixel uploads per accepted frame, limits
resident textures to 64 and requested GPU storage to 32 MiB, and protects
visible retained textures from eviction during submission. A texture is only
sampled once all of its rows arrive. Warm reuse has no upload. These are
application caps, not a bound on driver RSS, allocation time, or fence time.
The bounded GPU cache can also keep up to 32 MiB of decoded CPU backing alive;
the image store's own memory is accounted separately.

```sh
cargo build --locked --release -p ev-desk --features linux-sdl-capture --bin linux_capture
EV_LINUX_CAPTURE_HEIGHT=980 SDL_VIDEODRIVER=x11 EV_LINUX_X11_FD_WAKE=1 \
  EV_LINUX_DIRECT_EGL=1 EV_LINUX_SDL=1 EV_LINUX_GRAPHICS_WORKER=1 \
  EV_LINUX_SDL_LIVE_MS=90000 target/release/linux_capture attachment.png images dark 1200
# Press F12 for the same native drawable before swap; Esc closes.
```

With X11/llvmpipe the 2,718,576-byte attachment uploaded over six frames.
Native F12, native startup readback, detached surfaceless EGL, and direct
surfaceless EGL all produced byte-identical 1200 × 980 captures. See the
[native capture](evidence/native-attachment-preview.png) and
[run and EGL regression output](evidence/native-attachment-preview.txt).
The EGL regression verifies partial uploads are not drawn, warmed textures
are reused without uploading, and translucent rounded cropping, layer order,
and glyph rendering agree with expected pixels. This doesn't measure animation
FPS, GPU scanout, or input-to-photon. Linux CPU/fallback and standard platform
application shipping paths have not changed.

### Native hit ownership under a held frame

A native paint can lag its hit geometry. The real Desk `Driver` commits
its logical table before the graphics worker swaps the associated pixels.
The fixture below changes one real gallery button from A to B at the same
rectangle, but holds the transition frame in the graphics worker for four
seconds. With A still visible in X11, a desktop click activated B in the
unguarded build. With the experimental start fence, the same click activated
neither button; a fresh click after B became visible activated B normally.
[Actual event/serial and test output](evidence/native-hit-probe.txt) ·
[initial A](evidence/hit-probe-visible-a.png) ·
[unguarded B with the wrong count](evidence/hit-probe-unguarded-b.png) ·
[guarded B before the fresh click](evidence/hit-probe-guarded-b.png).

```sh
cargo build --locked --release -p ev-desk --features linux-sdl-capture --bin linux_capture
SDL_VIDEODRIVER=x11 EV_LINUX_X11_FD_WAKE=1 EV_LINUX_DIRECT_EGL=1 \
  EV_LINUX_SDL=1 EV_LINUX_GRAPHICS_WORKER=1 EV_LINUX_X11_FENCE_HITS=1 \
  EV_LINUX_SDL_LIVE_MS=120000 target/release/linux_capture /tmp/hit.png hit-probe dark 1200
# Move onto A; press F11 then click immediately. Wait for B. F12 readback.
# Click B again after it is visible, then Escape. Repeat without FENCE_HITS.
```

This is a diagnostic, not production input routing. The optional fence uses
an SDL stamp compared with worker swap acknowledgment; it does not have
hardware or compositor presentation timing. It suppresses a new stale press
and its paired release without replay. It can also reject a safe press during
an unrelated repaint, and doesn't fence the release of a gesture accepted
earlier. Hover, scroll and frame pacing continue. Do not enable it by default
or interpret this reproduction as a claim for normal click reliability.

For the product path, make hit ownership a property of the active scene,
with bounded reusable metadata and stable action identity across retained
and virtualized surfaces. [Chromium Viz](https://chromium.googlesource.com/chromium/src/+/abf197f1ff3467c57be9496d3e5bcbda671b96a7/components/viz/service/hit_test/hit_test_manager.cc#92)
chooses the region list by the aggregated surface's active frame index;
it doesn't simply use whichever list was last submitted. Reuse unchanged
hit data, preserve capture for valid existing gestures, and retire scenes on
explicit platform evidence. Test resize, overlay/modal changes, and rows
moving between press and release on real GPU-backed X11/Wayland before
making an input contract. This fixture isolates one failure of changing
widget identity; it doesn't cover all of those interactions.

### Swap-order A/B: the synchronization cost moved

In five alternating native X11 pairs, both variants delivered all 240
software-fed wheel events to the same real Desk feed. The early-swap
variant moved the swap API ahead of the explicit GL completion barrier; it
still observes the same fence before freeing resources. Pre-swap PNG
capture always uses the original order. No driver hooks changed between arms.

| p95 bucket across 5 runs per variant | Finish then swap (default) | Swap then finish |
| --- | ---: | ---: |
| SDL stamp to dequeue | 2–5 ms | 2–3 ms |
| Foreground frame callback | 0.50–0.75 ms | 0.50–0.75 ms |
| Explicit GL finish call | 4–6 ms | 25–50 µs |
| Swap API call | 5–7 ms | 8.333–12 ms |
| Consecutive swap-return gaps (includes idle) | 16.666–20 ms | 16.666–20 ms |
| Warm foreground frame allocations per full replay | 5 | 5–7 |

This llvmpipe result does **not** justify moving the default barrier.
The synchronous cost largely shifted to the next API. Tail bounds are
histogram upper bounds; no input-to-presentation or scanout clock exists in
this experiment. Use `EV_LINUX_X11_SWAP_FIRST=1` only to reproduce the
experimental arm, with the native worker, FD wake, `EV_LINUX_SDL_REPLAY_COUNT=240`,
`EV_LINUX_SDL_REPLAY_US=8333`, `EV_LINUX_SDL_LIVE_MS=3400`, and
`EV_LINUX_PREPARE_WORKERS=2`. See [all ten runs](evidence/native-swap-order.txt).

A future accelerated test should capture native presentation feedback rather
than drawing a cadence conclusion from the swap API. Measure X11 drawable
completion separately from desktop composition if using
[GLX_OML_sync_control](https://registry.khronos.org/OpenGL/extensions/OML/GLX_OML_sync_control.txt).
Use Wayland presentation feedback for a native Wayland host, and external
measurement for a literal input-to-photon claim.

### Real X11 keyboard editing

The diagnostic forwards actual committed SDL UTF-8 into the existing EV
text event; it doesn't decode printable key symbols into a second insert.
Navigation/editing keys carry Shift and repeat state separately. The SDL
payload is stack-resident; the existing EV event owns one String for the
commit. No new GL/layout paint path is involved. See the
[SDL2 event contract](https://github.com/libsdl-org/SDL/blob/SDL2/include/SDL_events.h#L245-L270).

Verified on the real Controls gallery in an X11 window: typed into the
focused second field, navigated Home and Right, used Delete, selected
with Shift+Left and replaced the selection, then Tab-focused and filled
the required field. The existing validation error cleared. [Native F12
result](evidence/native-text-edit.png) · [run and unit-test evidence](evidence/native-text-edit.txt).
The SDL decoder unit exercised multibyte UTF-8; this desktop exercise used
ASCII only. It doesn't claim native preedit/IME, platform clipboard,
global shortcuts, accessibility-tree parity, or Linux shipping support.

### X11 presentation observability: checked, with an unavailable signal

A sidecar on a separate XCB connection can request X Present completion
events for the diagnostic's own window without modifying SDL's swap path
or delaying its event loop. It sends a NotifyMSC timing marker to verify
its subscription and decoding. This marker changes no pixels and is excluded
from the drawable count. It logs only copy, flip, skip or other Pixmap
completions for the exact window and subscription. See the
[X Present protocol](https://cgit.freedesktop.org/xorg/proto/presentproto/tree/presentproto.txt)
and [XCB wire layout](https://xcb.freedesktop.org/manual/present_8h_source.html).

```sh
cargo build --locked --release -p ev-desk --features linux-sdl-capture --bin linux_capture
sh perf/linux-desk/native-present.sh /tmp/ev-desk-present
```

[Synchronized VM runs](evidence/native-x11-present-synchronized.txt) supersede the original timing
window. The sidecar subscribes, verifies a NotifyMSC completion and a
known Pixmap completion on its own disposable window, then signals ready.
Desk starts the replay only after that signal, drains all worker reports,
and keeps its window alive through the observer's tail drain. The control
does not change the Desk drawable. Both runs consumed 240 replay inputs.
Across 239 default-binding and 250 forced-EGL SDL swap returns with no
trace overflow, the sidecar saw zero Pixmap completions for Desk's
drawable. This X11/llvmpipe setup did not supply the signal. A compositor
can still present a redirected buffer at another time; neither a
drawable completion nor a swap API return proves physical input-to-light.
The [original unsynchronized logs](evidence/native-x11-present.txt)
are retained, but did not prove this overlap.

### EGL versus the default SDL X11 binding

With the exact same release build and five alternating real X11 pairs,
querying the current context at bind verified EGL in the forced arm and
non-EGL in the default arm. Both reported the same Mesa llvmpipe renderer;
neither is hardware accelerated. All ten delivered 240 simulated wheel
events. The first row moved from 7863 to 6349–6351. Stationary History
captures were byte-for-byte identical across the two bindings.

| Across the five repeats, p95 upper bounds unless noted | SDL default | Forced EGL |
| --- | ---: | ---: |
| SDL stamp to dequeue | 5–25 ms | 1–2 ms |
| Foreground frame callback | 0.50–0.75 ms | 0.75–1.25 ms |
| Swap API call | 5–8.333 ms | 0.50–1 ms |
| Consecutive swap-return gaps (includes idle) | 16.666–25 ms | 16.666–33.333 ms |
| Warm Rust foreground frame allocations/replay | 5–6 | 5–6 |
| Process maximum RSS (allocator + Mesa + application) | 144,944–148,844 KiB | 137,752–138,072 KiB |

Use the native replay settings above and add
`EV_LINUX_X11_REPORT_BINDING=1`; vary only
`SDL_VIDEO_X11_FORCE_EGL=1` versus unset. The evidence includes exact
[per-run results and condensed logs](evidence/native-x11-bindings.txt).
The lower swap latency and RSS make EGL worth testing on real hardware,
but **do not change the default** from this run. EGL logged 196–238 Mesa
shared-memory attachment warnings per run; there were none in the default
arm. The two paths may use different software fallbacks, and similar or
worse tail swap gaps can coexist with much shorter swap API calls. Neither
path delivered actual drawable/compositor presentation feedback here.

### Paged glyph Atlas, without per-glyph allocation or producer uploads

The retained GL renderer accepts interleaved A8 and RGBA8 Atlas pages and
maps them to separate lazy arrays. The GPU slot is still 16 bytes. The
ordinary first mask page costs one R8 layer and no RGBA array is allocated
until needed. Growth copies the existing layer prefix on the graphics
owner, never through the UI or a full CPU pixel copy. Premultiplied color
respects opacity; scaled image glyphs use filtered sampling constrained
to their slot. One actual EGL test forces mixed page growth, tests exact
mask and color pixels, and sees zero new atlas upload on the warm frame.

The normal 1200 × 800 History and Controls native captures were exactly
byte-identical before/after. Three native feed pairs each delivered 240
wheel events. Foreground callback p95 upper bounds were 0.75–1.25 ms before
and 0.50–1.00 ms after; process peak RSS was 148,024–148,628 KiB before and
146,932–153,604 KiB after. With only three software pairs and known run
variability, this does not establish a latency or memory win. See
[actual tests, paired logs and image hashes](evidence/native-glyph-pages.txt).

The Atlas still owns its original pixel/epoch rules and Linux font
rasterization still does not generate color font bitmaps. RGBA slots are
verified at the renderer boundary, not a claim of OS color font support.
The lab arrays have a 16-layer cap per kind; growth can temporarily keep
the old and new server storage alive. At the inherited 2048-pixel page
size, large color banks would be expensive. Before making this a default
host, test smaller per-kind pages and apply an explicit texture budget.
[WebRender's texture cache](https://github.com/mozilla-firefox/firefox/blob/6d6f414f5eda7c235b51625748e35f21edeafc76/gfx/wr/webrender/src/texture_cache.rs#L255-L284)
is precedent for separating memory budgets by format and use.

### Smaller atlas pages and 125%–200% offscreen validation

In three rotating native runs per size, the 240-event feed stayed on
one R8 page and never reset. At 512 px the active page footprint was
256 KiB instead of 4 MiB at 2048 px. Peak process RSS was 140,888–143,832 KiB
at 512 px versus 147,680–148,764 KiB at 2048 px. Foreground callback
p95 was 0.50–0.75 ms for both, and the GL-completion p95 ranges
overlapped. 1024 px and a single exploratory 256 px run also had no reset.
The native Controls, Composers and History images were PNG-byte-identical
at 512, 1024 and 2048 px. The 512 px mode is still optional: this feed
mostly shares the same glyphs, so one page here does not establish its
capacity for mixed scripts or very large glyphs.

```sh
EV_LINUX_CAPTURE_SCALE=1.5 EV_LINUX_ATLAS_PAGE=512 EV_LINUX_DIRECT_EGL=1 \
  EV_LINUX_GRAPHICS_WORKER=1 target/release/linux_capture history.png changes-history dark 837
```

Offscreen Desk at 125%, 150% and 200% re-rasterized and laid out real UI on
an 837-point-wide canvas. Across Controls, Composers and History, the
512-px worker and default-atlas direct EGL captures had identical RGB.
The separate CPU reference stayed within 2 per 8-bit RGB channel on all
nine comparisons. At 200%, progressive and direct attachment renders
also matched in all pixels. [150% actual Desk PNG](evidence/history-150pct.png) ·
[full readings and parity checks](evidence/linux-scale-and-atlas-size.txt).
This is raster/geometry parity at these device scales, not evidence of
monitor-scale changes, live X11 fractional input or compositor pacing.
Native SDL explicitly remains a 1× test backend for now.

### Inspect a frame in a native trace

This lab can export a [Chrome JSON trace](https://perfetto.dev/docs/getting-started/other-formats#chrome-json-format) with the input dispatch,
Desk callback, packet queue, worker setup, GL issue/finish and SDL swap API
on a shared process-monotonic clock. Match the frame serial across lanes.
Two queue lanes reflect the two admitted packets without overlapping sync
slices. It does **not** record keystroke text, input-to-pixel causality, or
GPU/display timestamps. For ordinary comparisons, prefer the lighter
histograms. Tracing reserves 8,192 spans and writes after the loop ends;
overflow is counted rather than silently overwritten.

```sh
SDL_VIDEODRIVER=x11 EV_LINUX_X11_FD_WAKE=1 EV_LINUX_DIRECT_EGL=1 \
  EV_LINUX_SDL=1 EV_LINUX_GRAPHICS_WORKER=1 EV_LINUX_PREPARE_WORKERS=2 \
  EV_LINUX_SDL_REPLAY_COUNT=240 EV_LINUX_SDL_REPLAY_US=8333 \
  EV_LINUX_SDL_LIVE_MS=3400 EV_LINUX_SDL_TRACE=/tmp/desk.json \
  target/release/linux_capture /tmp/feed.png feed dark 1200
```

[Normal trace](evidence/desk-trace-normal.json.gz) ·
[30 ms worker-delay trace](evidence/desk-trace-delayed.json.gz) ·
[raw summaries](evidence/native-desktop-traces.txt).
Decompress before opening in a compatible viewer. The checked traces contain
145/57 fully linked frame serials, 241 foreground dispatches each and zero
overflow. Injecting 30 ms shifted the median worker setup from 0 µs
(at trace resolution) to 30,105 µs. Both replays delivered all 240
offered wheel events. These traces prove attribution and queue behavior
under one controlled delay, not a general frame-rate estimate or a detached
hardware benchmark.

#### Optional OpenGL command-clock samples

Add `EV_LINUX_SDL_TRACE_GPU=1` to a native worker trace. Each in-flight
slot owns a pair of [OpenGL timestamp queries](https://registry.khronos.org/OpenGL/extensions/ARB/ARB_timer_query.txt)
around clear/draw; retirement reads them only if both are available.
The difference appears as the `gl_draw_clock_ns` argument on the
corresponding CPU issue span, **not** drawn as a slice on the CPU clock.
It omits the worker queue, earlier uploads, fence wait and OS swap.
A driver that does not have a result on retirement yields no value
rather than forcing an extra wait. With the option off, no queries are
allocated.

On this llvmpipe VM, all 171 normal and all 62 deliberately delayed frame
serials had available draw-clock values. The command interval p95 was
3.675 ms and 0.654 ms respectively. The delayed case coalesced far more
scene updates; those are different sets of frames, not evidence that a
delay improves rendering. In contrast, the added 30 ms shows up at the
worker setup stage and the admit-to-swap-return p95 rose from 53.144 to
92.557 ms. This sample is software command timing, not hardware GPU
utilization, frame rate, or scanout.
[Normal trace](evidence/desk-timer-normal.json.gz) ·
[30 ms delay trace](evidence/desk-timer-delayed.json.gz) ·
[logged checks](evidence/native-gl-draw-clock.txt).

### The real Desk terminal under a 60 Hz synthetic producer

This starts the existing synthetic shell in the actual terminal split.
It starts no real shell, PTY, external server or user command. The regular
`top` fixture builds a full grid at a nominal 60 Hz and publishes only rows
whose cells changed, not every row every tick. The split rendered a 56 × 36
grid with all rows visible. A separate static boxes/colors capture on native
X11 and surfaceless direct EGL was byte-identical. The busy run uses no
readback in the measured interval. [Native busy terminal](evidence/native-terminal-top.png) ·
[native static check](evidence/native-terminal-static.png) ·
[native prompt input](evidence/native-terminal-input.png) ·
[actual logs](evidence/native-terminal-workload.txt).
The prompt capture uses native keyboard input to run `title Native Linux`
in the synthetic shell, verifying the echo and Desk chrome title update.

```sh
SDL_VIDEODRIVER=x11 EV_LINUX_X11_FD_WAKE=1 EV_LINUX_DIRECT_EGL=1 \
  EV_LINUX_SDL=1 EV_LINUX_GRAPHICS_WORKER=1 EV_LINUX_ATLAS_PAGE=512 \
  EV_LINUX_PREPARE_WORKERS=2 EV_LINUX_SDL_LIVE_MS=5200 \
  EV_LINUX_SDL_TRACE=/tmp/terminal.json EV_LINUX_SDL_TRACE_GPU=1 \
  target/release/linux_capture /tmp/top.png terminal-top dark 1200
```

| One 5.2-second software run each | Normal | Artificial 30 ms graphics-worker delay |
| --- | ---: | ---: |
| Published / distinctly adopted snapshots | 312 / 308 | 305 / 133 |
| Foreground callback p95 (upper bucket) | 0.50 ms | 0.75 ms |
| Publication to end of adopting callback p95 (upper bucket) | 3 ms | 16.666 ms |
| GL draw command-clock p95 | 2.226 ms | 2.189 ms |
| Warm Rust foreground frame allocations over the run | 1 (336 bytes) | 1 (336 bytes) |
| Peak process RSS | 111,024 KiB | 110,852 KiB |

The delay lowered how many snapshots could be adopted, not how quickly the
producer ran. The UI never synchronously waits for a graphics slot. These
samples don't establish terminal FPS, GPU scanout or real PTY throughput.
Foreground Rust allocation counts exclude terminal/graphics workers and
driver memory. The terminal's parsed snapshots come from the same
in-process source as EV's existing terminal benchmark.

### Wait for the exact frame fence or finish the whole context?

The default worker retires with a full GL barrier. The opt-in
`EV_LINUX_X11_FENCE_ONLY=1` variant waits only on the already-flushed
fence for the current packet, using bounded driver waiting on the
graphics thread. The signal is checked before releasing the retained
buffers or reading any query result. The foreground never calls this.
Nine real EGL regressions passed, including exact readback after the
specific fence. The static native terminal captures were byte-identical.

Three alternating native trials per workload/variant included the wheel
replay (all 240 inputs delivered each time) and the live synthetic
terminal. [Exact data](evidence/native-fence-wait.txt): the terminal
callback p95 was 0.50 ms in all six runs, and adoption ranges overlapped
(247–253 versus 248–252). Feed admission-to-observed-GL p95 was
10–20 ms for the original barrier and 8.333–25 ms for fence-only.
There is no consistent cross-workload win on this software driver,
so the normal context barrier is unchanged. Test on accelerated GL
before promoting either kind of wait as a pacing improvement.

### Separate proof capture from native performance measurements

The default still writes the initial PNG and layout witness. For a
live native run, `EV_LINUX_SDL_NO_START_CAPTURE=1` skips the extra
capture frame, blocking readback, PNG encoding, and layout JSON. It
does not skip the original settle, change the live renderer, or take
away on-demand F12. The probe rejects this flag in an offscreen run so
it cannot silently omit the expected reference image.

[Three paired native feed trials](evidence/native-startup-witness.txt)
used the same binary and kept all 240 wheel events each. The initial
witness path took 43.8–61.4 ms on this VM and increased process peak RSS
by 5.7–6.6 MiB. This is the cost of diagnostic startup scaffolding, not
a render-loop speedup. On demand, F12 saved a History drawable that
matched the earlier native reference byte-for-byte.
