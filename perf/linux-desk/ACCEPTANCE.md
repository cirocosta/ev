# Linux Desk: the hardware acceptance test

**Status:** this branch runs real EV Desk in a native X11 window. The VM
runs Mesa llvmpipe. The VM proves functionality, image parity and bounded
foreground work under injected delay; it does not certify hardware or
end-to-end latency. Do not ship or turn the Linux backend on by default on
the strength of these results.

## Reproduce the host and graphics measurements

Use a real desktop on the same GPU, driver, compositor, display mode, and
power profile for both revisions. Record those details, and use release
binaries built with the same compiler and flags. Disable VRR for the
fixed-refresh comparison and test it separately. Leave the window visible
and unobscured; do not interact with it during the replay. Run at 60 Hz
and 120 Hz (or higher) separately. The script alternates the order of each
baseline/candidate pair and saves both binary hashes for attribution.

```sh
cargo build --locked --release -p ev-desk --features linux-sdl-capture --bin linux_capture
python3 perf/linux-desk/hardware-probe.py target/release/linux_capture /tmp/desk-x11-120   --baseline /path/to/baseline/linux_capture --pairs 5 --require-nonsoftware
```

The baseline must support the same diagnostic schema. Omit it for a
single-revision characterization. The default leaves SDL’s X11 binding
choice alone; add `--binding egl` to measure explicitly bound EGL separately.
Each run saves the app log, bounded CPU/GL trace, initial frame and
machine-readable metrics under a new
output directory. Verify the renderer is the actual GPU by checking the
adapter/driver and desktop mode independently: the script rejects known
software names, but that alone is not a hardware check. The 240-event feed
replay and rolling terminal fixture exercise different bottlenecks. The
terminal's producer runs at 60 Hz; this is not a 120 Hz animation fixture.
The [same-binary VM check](evidence/native-hardware-harness-aa.txt)
validated the harness and illustrates how much a shared-VM outlier can
move a p95 with nothing changed in the binary.

The harness reports GL draw-query coverage as valid/eligible, and withholds
GL percentiles unless every submitted draw span has a positive score and
there are at least 100 samples. Incomplete GPU coverage does not invalidate
independent CPU results. The [input-to-swap tails](evidence/input-swap-tails.txt)
are CPU/API milestones and show why foreground callback time alone is not
an interaction-latency metric.

Review each paired run, including tail outliers, not only the median of
p95s: SDL enqueue-to-dequeue, UI dispatch and frame callback, queue age,
[GL draw timestamp query](https://github.com/KhronosGroup/OpenGL-Registry/blob/main/extensions/ARB/ARB_timer_query.txt) (not a host timestamp), and swap API return
(which is not presentation). Compare foreground Rust allocations plus
process peak RSS; add a per-thread allocator and GPU-memory profile before
claiming total allocation/VRAM budgets. The initial PNG generation is not
inside the timed intervals but is included in lifetime RSS and CPU time.
For lifetime RSS comparisons without proof-image scaffolding, add
`--no-start-capture` to a separate run (both binaries must support it).
That mode omits the initial PNG; save visual proof in a dedicated run.

## Measure what reaches the display

1. **Get real presentation feedback.** X11: first run
   [native-present.sh](native-present.sh) and confirm you see *drawable
   Pixmap* completions correlated with your rendered frames. A positive
   NotifyMSC control only tells you the extension is live; the disposable
   window's Pixmap control verifies that event decoder, not the Desk path.
   The runner brackets replay with observer readiness and worker drain.
   A successful SDL swap tells you it accepted a buffer. If the GL path does not expose
   Pixmap events, use a backend/driver facility with documented timing or
   external capture. On Wayland, attach `wp_presentation` feedback to
   each committed buffer and report presented/discarded plus its clock
   and quality flags; the current branch does not implement a Wayland
   host. Do not replace unavailable data with swap counts.
   [WebKit’s WPE listener](https://github.com/WebKit/WebKit/blob/main/Source/WebKit/WPEPlatform/wpe/wayland/WPEViewWayland.cpp#L2327-L2387)
   is a concrete model for recording both results and separating the
   display sequence number from the host-side frame callback.
2. **Use a continuously changing 120 Hz workload for pacing.** Add a
   presentation-serial overlay and drive a known visual change each
   refresh through real Desk alongside the scrolling/terminal scenarios.
   Count expected versus delivered frames, missed refreshes and p95/p99
   intervals, and list longest stalls. Separate intentional idle and
   coalescing from missed deadlines. At 120 Hz a refresh interval is
   8.33 ms; callback time is only one part of that budget.
3. **Cross-check input-to-light independently.** Use a high-speed camera
   or latency sensor with a visible hardware input trigger and a
   deterministic on-screen change. Report resolution/error, median,
   p95/p99 and sample count, with actual refresh and compositor settings.
   Keep the CPU/GL trace from the equivalent run for diagnosis rather than
   substituting it for the external measurement. Repeat with feed load,
   active terminal, a large attachment entering view, and window resizing.
4. **Verify that input acts on the frame the user saw.** Repeat the
   [held-frame click test](README.md#native-hit-ownership-under-a-held-frame)
   with A still visible and B already prepared. A click should not invoke
   B. Defer a production rollout until the displayed scene and its
   semantic hit regions share a serial, invalidated targets cannot fire,
   and newer frames do not eat routine valid clicks. The current optional
   swap guard demonstrates the symptom but does not establish this invariant.
5. **Verify polish and sustained behavior.** Check themes, mixed-DPI
   moves/resizes, focus and text composition, font fallback, scrolling
   through attachments, occlusion, and suspend/resume on supported
   desktops. Compare actual drawables with the reference and record input
   clips. Run a longer workload for memory drift and measure idle CPU and
   wakeups. The branch's synthetic sessions do not validate the real
   remote transport or PTY.

Use presentation and input evidence together to set release thresholds on
a named hardware tier. A fast offscreen render or a good average FPS is
not a waiver for stalls, discarded frames, incorrect clicks, or visual
regressions.

## Wayland availability check before porting the graphics worker

On a native **1× Wayland session** with SDL2 Wayland support, first use the
existing direct SDL branch to prove the window can open. It leaves the
GL context on the foreground thread; this is **not** the X11 worker
running on Wayland or the production architecture.

To also probe presentation without changing EV, arrange an active Mesa
[Perfetto trace](https://docs.mesa3d.org/perfetto.html#cpu-tracing) on a
Perfetto-enabled Mesa 25.2 or newer build (include EGL's `mesa.default`
category). Mesa 25.2.0's [EGL code calls the helper just before commit](https://github.com/chaotic-cx/mesa-mirror/blob/0b97dcdd9424fce130054e1972a610b765644003/src/egl/drivers/dri2/platform_wayland.c#L1850-L1854),
but has [no presentation callbacks](https://github.com/chaotic-cx/mesa-mirror/blob/0b97dcdd9424fce130054e1972a610b765644003/src/egl/drivers/dri2/platform_wayland.c#L786-L793).
The [helper does not send feedback](https://github.com/chaotic-cx/mesa-mirror/blob/0b97dcdd9424fce130054e1972a610b765644003/src/loader/loader_wayland_helper.c#L399-L429)
without active tracing or an explicit callback, and the compositor
must advertise the [presentation protocol](https://github.com/wayland-mirror/wayland-protocols/blob/0091197f5c1b1f2c131f1410e99f9c95d50646be4/stable/presentation-time/presentation-time.xml).
`WAYLAND_DEBUG=client` only exposes protocol traffic; it does not request
feedback. In the same release, the [software SHM branch commits without
that helper](https://github.com/chaotic-cx/mesa-mirror/blob/0b97dcdd9424fce130054e1972a610b765644003/src/egl/drivers/dri2/platform_wayland.c#L2828-L2852).
For a portable implementation, use an app-owned feedback object on
the native surface before commit instead of relying on the driver path.
SDL2 exposes the existing display and surface through
[`SDL_GetWindowWMInfo`](https://wiki.libsdl.org/SDL2/SDL_GetWindowWMInfo).
Use that connection and order the request before the EGL commit; do not
manufacture an extra empty commit. Let the SDL owner dispatch the display
or coordinate the [Wayland read protocol](https://github.com/wayland-mirror/wayland/blob/a9fec8dd65977c57f4039ced34327204d9b9d7791/src/wayland-client.c#L1842-L1883)
before introducing a separate event queue.

```sh
env -u EV_LINUX_GRAPHICS_WORKER -u EV_LINUX_X11_FD_WAKE -u EV_LINUX_SDL_TRACE \
    SDL_VIDEODRIVER=wayland WAYLAND_DEBUG=client EV_LINUX_SDL=1 EV_LINUX_DIRECT_EGL=1 \
    EV_LINUX_SDL_REPLAY_COUNT=240 EV_LINUX_SDL_REPLAY_US=8333 EV_LINUX_SDL_LIVE_MS=3400 \
    EV_LINUX_SDL_NO_START_CAPTURE=1 \
    target/release/linux_capture /tmp/desk-wayland.png feed dark 1200 \
    >/tmp/desk-wayland.stdout 2>/tmp/desk-wayland.protocol
grep -E 'wp_presentation|wl_surface[#@][0-9]+\.commit' /tmp/desk-wayland.protocol
```

A positive check requires a `wp_presentation.feedback` request for Desk's
actual surface, a matching surface commit, and a reply on that same
feedback object. A registry advertisement, `wl_surface.frame` callback,
or buffer release is not presentation. Check the observed clock and
output, keep presented, discarded and unanswered at exit separate, and
report quality flags. This is a capability check only: turn protocol
debug logging off for scored runs. A nested compositor can validate the
mechanics, but cannot certify hardware scanout. The current X11-only VM
rejects this probe with `wayland not available`; it has no active Wayland
socket or installed compositor for a nested run.
