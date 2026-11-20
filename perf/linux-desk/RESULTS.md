# Linux Desk: what the overnight prototype proved

**Real EV Desk runs in a native Linux X11 window on the VM.** It uses
Desk's existing Driver, controls, design tokens, layouts, and bundled
Plex fonts. The Linux renderer consumes the shared retained draw lists;
it is not an HTML reimplementation or an image displayed in a window.
Feature flags keep it out of the normal macOS and Linux entry points.
[Build and run it](README.md#try-it) · [Hardware acceptance](ACCEPTANCE.md).

## The actual UI

![EV Desk Changes History rendered natively in a resized Linux X11 window](evidence/native-resize-narrow.png)

![An EV session and busy terminal rendered natively in the same window](evidence/native-terminal-top.png)

These are actual framebuffer captures from an interactive window. I
tested resize, hide/show, theme switching, scrolling, and keyboard
editing. In the terminal fixture, native keyboard input reached the
synthetic shell; the `title Native Linux` command updated the real Desk
tab title. Use the [terminal keyboard capture](evidence/native-terminal-input.png),
[attachment preview](evidence/native-attachment-preview.png), and
[text form](evidence/native-text-edit.png) to inspect the other surfaces.
The fixtures use real widgets, not a live remote session or PTY.

Representative static native and offscreen GL outputs matched
byte-for-byte. At 125%, 150%, and 200% scale, the nine tested **offscreen**
comparisons stayed within two 8-bit RGB channel levels of the CPU
reference; worker and direct GL agreed exactly. The native X11 probe
was 1×. This is comparison to EV's CPU reference, not a pixel-perfect
claim against a Mac screenshot. See [scale and atlas evidence](evidence/linux-scale-and-atlas-size.txt).

## Where the time and memory went

The foreground thread processes SDL events, updates Desk, and hands
off a retained frame if one of two packet slots is free. When both are
occupied it services input and coalesces pending visual work; it does
not wait for a free graphics slot. The graphics thread owns upload,
draw, completion and swap. A separate bounded writer encodes optional
screenshots. [Trace evidence](evidence/native-desktop-traces.txt) links
admission, worker queue, GL and swap by serial, without recording input
contents.

| Measurement on the same software-rendered VM | Result |
| --- | --- |
| Three paired 240-event long-feed replays | All events received. Foreground frame callback p95 improved from 16.7–20 ms direct to 0.50–0.75 ms with the X11 worker. SDL queue age p95 fell from 50–83.3 ms to 4–10 ms. |
| 30 ms artificial graphics delay per packet | All 240 events still received; foreground frame callback p95 was 1 ms. The renderer coalesced down to 61 swap returns. Responsiveness and visual throughput are different. |
| 60 Hz synthetic terminal, 56×36 grid | 308 of 312 published states adopted during one 5.2 s run; callback p95 0.50 ms, publication-to-callback-end p95 3 ms. One warmed Rust foreground frame allocation, 336 bytes total. |
| Warm foreground allocations in the three paired feed-worker runs | 3–4 frame allocation calls across each replay (about 3–4 KiB total), excluding input dispatch, startup, other threads and the driver. |
| Tested 512 px glyph-atlas page vs. 2048 px | 256 KiB versus 4 MiB for the single active R8 page (16× smaller); about 4–8 MiB lower process peak RSS, with identical captures and no consistent timing change. The smaller option is not a new default. |

Sources: [paired feed runs](evidence/native-wake-evidence.txt),
[terminal logs](evidence/native-terminal-workload.txt),
[atlas results](evidence/linux-scale-and-atlas-size.txt).
Same-binary [A/A trials](evidence/native-hardware-harness-aa.txt) also
caught a feed callback p95 outlier of 2.5 ms isolated to a single trial.
In two separate [48-second quiet History runs](evidence/native-idle.txt),
Desk made three or four frame callbacks including initial window events.
Paired external process samples 38 seconds apart during warm idle showed
no CPU tick increase at 10 ms resolution and no measured RSS change
(103,940–104,236 KiB across runs). That is not a system CPU, memory-drift
or leak test.
Use [native-idle.sh](native-idle.sh) to reproduce it.

The VM is shared and uses Mesa llvmpipe; don't read these small samples
as a universal budget. Forced EGL and a fence-only wait did not
consistently improve frame pacing, so the branch does not make them
default.

## What still blocks a release

1. **Measured presentation on real hardware.** The [synchronized X Present probe](evidence/native-x11-present-synchronized.txt)
   verified both timing and known-Pixmap controls before the replay, but
   saw zero Desk drawable Pixmap completions on either VM binding. SDL swap accepted a buffer; it did
   not prove a display presented it. No defensible measured hardware
   FPS, missed-refresh or input-to-light number is available. Follow
   the [GPU-backed X11 test and Wayland fallback](ACCEPTANCE.md).
2. **Clicks must belong to the frame the user sees.** I reproduced a
   mismatch with two different controls at the same coordinates: when
   A was still visibly on the old frame, a click could invoke newly
   laid-out B. The [opt-in guard and verified held-frame experiment](evidence/native-hit-probe.txt)
   demonstrate how to prevent the wrong action, but the guard may drop
   legitimate clicks and uses swap acknowledgement, not display
   identity. A stable, committed scene and matching hit data are the
   next correctness step.
3. **Platform fidelity.** The probe does not validate real remote
   transport, PTYs, native mixed-DPI, IME, bidi/caret behavior, full
   fallback or color-font rasterization. The renderer does support
   premultiplied color glyph slots and staged attachment uploads; that
   is not the same as full native text support.

The branch's [source notes](README.md#architecture-to-prove-next) link
the pinned Chromium, Firefox and Servo code. The practical lessons were
to separate submission, presentation and resource release (Chromium);
keep image/glyph budgets and reuse explicit (WebRender); and preserve
the host/render boundary (Servo), not import a browser compositor.

## Regression checks

On the Linux VM, the SDL release diagnostic built, the no-SDL EGL
diagnostic checked, and the ordinary `ev-view` target checked without
the diagnostic feature. The standard renderer suite passed 119 tests;
the nine opt-in EGL tests also ran successfully against Mesa software
contexts. The portable UI integration suite passed all 536 tests.
None of these runs verifies Metal on hardware.

```sh
cargo build --locked --release -p ev-desk --features linux-sdl-capture --bin linux_capture
cargo check --locked -p ev-desk --bin ev-view
cargo check --locked -p ev-desk --features linux-egl-capture --bin linux_capture
cargo test --locked -p ev-draw --features linux-sdl,linux-fonts --lib
cargo test --locked -p ev-draw --features linux-sdl,linux-fonts --lib -- --ignored
cargo test --locked -p ev-ui --test ui
```

The broader `cargo test --locked -p ev-desk --test desk` run **was not
green**: 1,194 of 1,224 tests passed on the first run. The runner denied
localhost and temporary Unix socket operations; five real-server tests
also reported that the server did not start. Three model-choice gallery
tests failed to find the expected control even in the no-renderer-feature
test build. Follow-up runs had additional intermittent assertions. This
run does not establish whether those non-socket failures differ from the
branch base. Run the wider suite with real local socket support and
compare any remaining failures against the same baseline before merging.
