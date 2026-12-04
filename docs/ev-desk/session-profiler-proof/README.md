# Session profiler Linux proof

Code revision: `e7f5bc8fd664be8e222fe1f2185b7545bf708373`. Release build, repository-pinned Rust 1.99.1, SDL offscreen with software OpenGL, 1280×800. These are native Desk drawable readbacks, not mockups. All inputs are synthetic EV journals; tools and providers were not invoked. See [build and replay commands](../session-profiler.md#reproduce-the-linux-captures).

| Session | What the capture verifies |
| --- | --- |
| [Serial](serial.png) | A 25-second recorded process is selected inside a 37-second observed shell invocation; first model output is a separate boundary. |
| [Parallel](parallel.png) | Two followed subagent branches retain their work; 143 seconds of activity fit into 92 seconds of elapsed window. |
| [Running](running.png) | An open command is shown with a provisional estimate, without asserting a measured exit. |
| [Focused, light](zoomed-light.png) | The replay switched to By turn, clicked and reset the zoom, then focused the shell invocation. Only its own three phases remain. |
| [Dense](dense.png) | 25,000 turns collapse by operation in Hot paths; 85 total Desk UI nodes in the settled frame, not 25,000 controls. |

The native input replay drove pointer motion and clicks through Desk’s hit testing. The Rust Timeline suite passed **65 tests**, including scope/owner cancellation, overlapping activity attribution, clipped boundaries, timing-evidence fallback, stable frame IDs, and refusing ambiguous transcript jumps.

### UI work, not FPS

For each of three sequential reruns, each case reported the p95 of 32 warm samples from the driver's input/build/layout/hash/paint phases. A click may draw a second frame; the allocation counter covers the input and follow-up frames on the diagnostic thread. No allocator trace was enabled. The repeat ranges below are the min/max of the **three p95 values**, not a confidence interval:

| Scenario | Driver UI p95 | Max Rust thread allocations |
| --- | ---: | ---: |
| Hover between two real phase bars | 0.14–0.30 ms | 0 |
| Alternate selecting two phase bars | 0.42–1.59 ms | 126 |
| Parallel profile, held geometry redraw | 0.14–0.17 ms | 0 |
| 25,000-turn Hot paths, held geometry redraw | 0.12–1.35 ms | 0 |

The initial capture pass had a 15.80 ms hover p95 that did not repeat. This was a shared Linux VM and the timing is not a visible present timestamp, a frame-drop count, or assurance of 60 FPS. Selection updates detailed text and is not allocation-free; the diagnostic counts above do not attribute those allocations to a particular site. The architecture bounds UI work independently of installed history, but narrower worker scans remain separate work (#1983).

**Native next check:** Run matched Release builds on the same Mac at 60/120 Hz. Keep a session streaming; alternate hover/selection, zoom/reset, and change the Chart range before reopening Breakdown. Record input-to-paint and presented-frame gaps, profile worker ready latency, and selection allocation sites. Capture an interactive clip alongside the timing trace.
