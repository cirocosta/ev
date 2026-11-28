# Native selection replay with an exact clipboard oracle

Historical evidence. The reproduction commands below apply only to the
[pinned lab tree](https://github.com/cirocosta/ev/tree/0fa83a0d7c8335000575283d108f2acd2f8fd487/perf/linux-desk/evidence/selection),
not to the current preview.

This runs the actual Desk feed in a native X11 window. The diagnostic
finds two known words in prepared, selectable text, then enqueues their
double-click and Ctrl+C sequences through SDL at absolute deadlines.
The pointer path sees the same button events as normal SDL dispatch;
the click count is supplied by the harness, not classified by a real
mouse driver. The words alternate so a stale selection cannot satisfy
the next check. The fixture verifies the exact text before the native
clipboard bridge; it never overwrites the desktop clipboard. The mode
rejects live sessions and unrelated fixtures.

Four runs on Mesa llvmpipe (GLX), same release binary, two prepare
workers, 1120-pixel dark feed, no capture; hold schedule 0 / 30 / 30 / 0 ms:

- All four accepted 72 raw queue events and copied 12/12 correct words.
  Each had 61 timed Desk dispatches: four button transitions plus one
  copy command per round, and one unscored additional input. The raw
  key release with Ctrl no longer held is not a copy command.
- During the two held runs, 37 and 39 dispatch timestamps lay inside a
  worker hold span of at least 25 ms. Desk admitted 39 frame callbacks
  in each held run, versus 62 each without the hold. No trace overflow
  or pending input demand at exit. This is a scheduling control, not
  evidence that a particular scene was on screen at any click.
- UI callback p95 was 166–270 μs without the hold and 253–3,509 μs
  with it; input dispatch p95 was 17–39 μs and 22–171 μs respectively.
  Those are calling-thread wall times measured over small samples, not
  physical input-to-light or displayed FPS. Each run had 3 foreground
  Rust input allocations (224 B) and 39–40 foreground frame allocations
  (500–820 B), including copies. The probe does not count Mesa or
  render worker allocations.

[Numbers](results.txt) · [Analyzer](analyze.py) · [Replay command](replay.sh)

Earlier [manual Mousepad verification](https://github.com/cirocosta/ev/commit/7984cb002daac47423e66461ed296921cc3f53e1)
covered the system clipboard. This workload covers repeatable selection
and copy on **stable text** while the GL thread is delayed. It does not
exercise a wheel-induced row replacement between press and release,
two-pane ownership, the native presented-scene guard, or physical
display cadence. Do not use the clean oracle to infer those are fixed.

To replay from the branch on an X11 desktop:

```sh
cargo build --locked --release -p ev-desk --features linux-sdl-capture \
  --bin linux_capture
sh perf/linux-desk/evidence/selection/replay.sh \
  "$PWD/target/release/linux_capture" /tmp/ev-selection-replay
python3 perf/linux-desk/evidence/selection/analyze.py /tmp/ev-selection-replay/?-*.json
```
