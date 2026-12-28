Record a region of the main display to a video file and return its envelope.
macOS only; Linux replies UNSUPPORTED.

## Arguments

- `region` is in screen points; negative, zero-dimension, and off-screen regions
  are rejected against live display bounds, never clamped.
- `duration` is 1..24 s; out-of-policy values are rejected, never clamped.

## Behavior

The call is synchronous: it waits for the recording to finalize at its cap
(about duration plus 2 s after the child spawns) and never signals the running
recorder, so there is no stop; a recording finalizes at its cap even if ev
exits. One recording runs at a time; restart after completion.

## Output

The recording lands in `.ev.local/computer-recordings/<session>-<unix-ts>.mov`,
persists until deleted, and its ignore status is not guaranteed.

The envelope is JSON only: the recording is never an attachment. It carries
`path`, `size_bytes`, `requested_cap_s`, `duration_s`, `nominal_fps`,
`encoded_frames`, and `codec` from the container; unparsable fields are null
with a metadata unparsed note.

## Caveats

- The region may include unrelated ambient content, and capture can fail without
  Screen Recording permission.
- A 30 s recording is roughly 2.5 MB at 320x200 points and 40 MB at 1280x800.
- Encoded cadence is not compositor refresh; no smoothness claim.
