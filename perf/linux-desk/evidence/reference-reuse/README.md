# Exact per-flight reference reuse: no native feed win

Historical evidence. The reproduction commands below apply only to the
[pinned lab tree](https://github.com/cirocosta/ev/tree/0fa83a0d7c8335000575283d108f2acd2f8fd487/perf/linux-desk/evidence/reference-reuse),
not to the current preview.

**Decision: do not ship the cache.** The controlled offset-only scene
skipped its warmed reference uploads and produced byte-identical RGBA
in the control and experimental paths. In four actual Desk feed replays
with the experimental path enabled, **zero of 722 measured GL issues**
skipped the retained reference upload. The option is represented by a
scratch patch only, not compiled into this commit.

## Why the small scene and Desk differ

The Linux worker packs references as pairs of instance index and slot ID.
A scroll offset on its own only changes slot data. But the real feed
also changes which rows and slots are in the visible/overscan set.
Transient references are interleaved with retained references in the
same upload. A reference vector uploaded to a retired GL flight slot
can only be reused as-is if the entire ordered byte sequence matches the
new vector for **that slot**. These traces count writes and misses, not
why a particular byte changed. They do not rule out smaller-granularity
reuse, a slower gesture, or reuse during a genuinely static overlay.

The scratch test uses two alternating retired slots and checks initial
population, offset changes, different transient colors with unchanged
references, draw-order invalidation, and GL-buffer growth. Eight
frames are compared across the two paths, with independent pixel checks
for offset, layering, and changing transient contents. Exact sequence
comparison avoids relying on a hash, and skips only reference writes:
dirty arena blocks, transforms, transient instances, and draw groups
still take their normal paths. The experiment retains up to 64 KiB of
reference data per slot and still builds each frame's full CPU vector.

## Native evidence

One Linux/X11 GLX release binary (Mesa llvmpipe software rendering), two
prepare workers, 1120-wide dark feed, no added hold, no screenshot work,
240 synthetic SDL wheel events at 8,333 μs cadence per run. Alternating
pairs were run off/on, on/off, on/off, off/on. Analyze the same demand
window (last attributed sequence 16–225), excluding startup and the tail
drain. Each raw trace has 241 translated inputs and no overflow or pending
demand at exit. All 240 offered wheel events were received in every run.

- Experimental upload p95 still **14,712–14,952 B** per measured frame;
  controls **14,336–14,944 B**. Total bytes alone are not comparable
  because the runs coalesced different numbers of frames.
- Worker GL calling-thread CPU at p95 was **1.405–1.912 ms** with reuse
  and **1.658–2.058 ms** without. GL elapsed p99 was **3.123–23.507 ms**
  with reuse and **2.597–4.580 ms** without. The isolated tail is not a
  causal regression; there were no upload skips and timing did not
  establish a repeatable savings.
- Foreground sampling saw 3–5 Rust frame allocation calls per complete
  run in either arm. It does not count the render worker snapshot
  allocations, Mesa allocations, or memory outside Rust.
- These are CPU/GL issue measurements, **not** compositor presentation,
  displayed FPS, or input-to-light latency.

[Table](comparison.txt) · [replay coverage and foreground allocations](replay.log) ·
[trace analyzer](compare.py) · [scratch patch](experiment.patch)

## Reproduce safely

In a separate scratch checkout at `16e8cb97e9f743bf4fe01a43a0751e21ca6374b7`,
apply `experiment.patch`. Before running the replay, verify the pixel test:

```sh
git apply --check /path/to/experiment.patch
git apply /path/to/experiment.patch
cargo test --locked -p ev-draw --features linux-sdl,linux-fonts \
  --lib exact_reference_reuse -- --ignored
cargo build --locked --release -p ev-desk --features linux-sdl-capture \
  --bin linux_capture
sh /path/to/replay.sh "$PWD/target/release/linux_capture" /tmp/ev-ref-ab
python3 /path/to/compare.py /tmp/ev-ref-ab/?-?.json
```

If we revisit the upload, first attribute churn to retained spans/slot
IDs versus transient insertions on the same trace. Then compare a
range-based or split transient path only if the unchanged spans justify
the extra complexity. Measure CPU rebuild, worker allocations, upload
bytes, and p95/p99 before proposing a default change.
