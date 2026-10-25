# Viewer sounds

On macOS, `ev-view` plays a short cue for notifications from sessions that
are not in the active window. To turn sounds off, open **Settings** and switch
off **Notifications > Sounds**. The switch saves `"notification_sounds": false`
in `~/.ev/settings.json` (or `$EV_HOME/settings.json`), and a running viewer
applies it at the next cue. To start a viewer without sounds, set
`EV_VIEW_SOUNDS=0`. Other platforms do not play cues.

Sounds follow the toast rules. Initial history, repeated states, quiet or read
notifications, and the session in the active window stay silent. Local
informational toasts stay silent; local failures sound.

| Notification | Cue |
| --- | --- |
| Reply or routine finished | `ready` |
| Goal verified | `success` |
| Approval, question, Jev attention, or paused goal | `attention` |
| Failed operation or turn, or disconnected machine | `error` |

Recovered machines and unknown notification kinds stay silent. In a burst,
identical requests are dropped and at most one cue waits, with priority
`error`, `attention`, `success`, then `ready`. The waiting cue starts 200 ms
after the current cue ends.

## Dictation cues

Dictation plays a quiet rising tone when the helper confirms capture is ready,
and a falling tone when capture has stopped. The helper owns the pair, so the
stop cue still plays after canceling or leaving a session. Failed startup is
silent. These cues bypass notification burst delays and coalesce to the latest
capture state; they respect the same Sounds switch and `EV_VIEW_SOUNDS=0`.

Both tones are original synthesized 100 ms chirps: 24 kHz mono PCM16, peak
amplitude 0.035 (below -29 dBFS), with a squared-sine envelope. The start sweeps
from 660 to 880 Hz; stop sweeps from 660 to 440 Hz. To reproduce their samples,
for `i` from 0 through 2399 use `t = i / 24000` and:

```text
round(32767 * 0.035 * sin(pi * i / 2399)^2
      * sin(2 * pi * (660 * t + (end_hz - 660) * t^2 / 0.2)))
```

Write these as little-endian signed 16-bit samples with a standard 44-byte WAV
header. They do not derive from the Cuelume assets below.

## Playback

A worker thread plays cues with System Sound Services. The system sound server
plays them on the sound-effects device at the alert volume set in **System
Settings > Sound**, so the alert volume slider also controls these cues. The
UI thread only sets a bit and wakes the worker. The worker blocks while idle,
and the viewer holds no audio output open between cues.

The first cue writes the six WAVs to `$TMPDIR/ev-view-sounds` and registers
them; normal startup does no audio work. Tests, performance runs,
settings-only windows, and dump commands do not start the worker.

macOS gives apps no public way to read Focus or Do Not Disturb without an
entitlement, so a Focus mode does not silence these cues. Use the Settings
switch or the alert volume.

`ev-view sound-test` plays all six cues through the same path, without a
window or server. It plays even when sounds are off in Settings.

## Asset provenance

The cues derive from the normal-emphasis, default-theme
[Cuelume](https://github.com/danielwh2/cuelume) sounds at revision
`2a1ba4fc1b67e8371c9f37e37a51e61353166335`, rendered as 48 kHz stereo WAVs in
[GX PR #99](https://github.com/cirocosta/gx/pull/99) (commit
`76b31a0442d174e90c0bcc048078b5913ecfba88`). Cuelume is MIT licensed; its
notice is in `LICENSE.cuelume`, and `ev-view sound-test` prints it.

To keep the binary small (69 KB for all four cues instead of 583 KB), each
GX WAV was downmixed to mono, resampled to 24 kHz with SciPy's
`resample_poly(x, 1, 2)`, and cut 10 ms after its last sample at or above
-72 dBFS, with a 10 ms linear fade at the cut.

SHA-256:

```text
2061f5cd0e05e03f60541eff980f4a0bb311172b5e60bb5c1c8b22048246519f  ready.wav
df9be48062b363f37180731992d96202759b64384abc2b6f02171c39e1f94a77  success.wav
315445451f11ea3fd5ee0ac854e280711e3b0ecc2e0b6b68b0a5718341004258  attention.wav
79270a130c21c2259656ab047d6b8a328f8e6c475ceb92cd445f5b055db1de89  error.wav
```
