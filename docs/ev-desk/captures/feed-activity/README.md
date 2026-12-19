# Desk feed activity captures

The paired PNGs compare the narrow dark and wide light layouts before and after the activity polish.

[`dark-narrow-fold.gif`](dark-narrow-fold.gif) samples 18 rendered frames from the native macOS showcase at 640×800 points. The first activity group opens and closes while the next answer stays visible. The synthetic `336-feed-groups-narrow-dark` pose and a scratch-only timed fold driver produced the frames at the normalized-title revision (`faf54d59`, integrated on `00e39b989`). The GIF plays sampled frames at fixed intervals; it does not measure presentation cadence.

In an earlier matched native showcase run with a 16.67 ms refresh interval, the regular feed scroll drew 181 frames before and 180 after, with zero missed host-frame intervals in both runs. The fling drew 150 frames with zero missed host-frame intervals in both. These counts describe the host frame loop, not drawable presentation timestamps.
