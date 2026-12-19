# Desk feed activity captures

The paired PNGs compare the narrow dark and wide light layouts before and after the activity polish.

[`dark-narrow-fold.gif`](dark-narrow-fold.gif) samples 18 rendered frames from the native macOS showcase at 640×800 points. The first activity group opens and closes while the next answer stays visible. The synthetic `336-feed-groups-narrow-dark` pose and a scratch-only timed fold driver produced the frames at the normalized-title revision (`faf54d59`, integrated on `00e39b989`). The GIF plays sampled frames at fixed intervals; it does not measure presentation cadence.

## Native scroll presentation

We measured `MTLDrawable.presentedTime` for the same native showcase scroll and fling at 1400×900 points, 2× scale and a nominal 16.668 ms refresh. The matched runs compared main `b573585e5` with the feed branch at `57dc9cabf`. Counts are gaps above 25.001 ms divided by adjacent presentation intervals.

| Order | Regular scroll, base / head | Fling, base / head |
| --- | --- | --- |
| Base then head | 0/179 · 1/178 | 0/148 · 0/148 |
| Head then base | 2/178 · 1/179 | 1/147 · 0/149 |

Every submitted drawable in those phases had a strictly increasing presentation timestamp. Every long gap was about two refresh intervals. The direction of the regular-scroll difference reversed between runs, so these two pairs did not establish a repeatable regression. The traces drained before the processes were stopped or timed out; these measurements do not cover the full showcase.
