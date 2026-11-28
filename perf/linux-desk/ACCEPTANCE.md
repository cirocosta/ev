# Linux Desk preview acceptance

Use a Linux X11 display with desktop OpenGL 4.3, SDL2, and libX11. The
preview is opt-in and supports a 1× drawable. Mesa llvmpipe on a private
Xvfb display is enough for these functional checks; it does not measure
hardware scanout, presentation cadence, or input-to-light latency.
Wayland and mixed-DPI are not covered.

## Build and run the demo

From the repository root:

```sh
cargo build --locked --release -p ev-desk --features linux-preview --bin ev-view
SDL_VIDEODRIVER=x11 target/release/ev-view --linux-preview --demo
```

For a headless run, set `DISPLAY` and `XAUTHORITY` for an isolated Xvfb
instance started with a private cookie and `-nolisten tcp -noreset`. Set
`LIBGL_ALWAYS_SOFTWARE=1` to select Mesa software rendering. Do not send
test input to the active desktop. Use an X11 test client to inspect the
window and send input and a `WM_DELETE_WINDOW` request if the isolated
display has no window manager.

- Confirm that the window draws Desk, not a blank drawable. Let it idle,
  then scroll the demo feed or edit text and confirm the result redraws.
- Resize the window, then restore its previous size. Confirm the new
  geometry repaints and inputs still work; there should be no stale frame.
- Use the window manager's close action. The viewer should exit normally
  without leaving a graphics worker. Escape alone does not close it.

## Connect to a private server

Start an EV server from the same checkout. Use a private directory with a
short absolute path, no personal provider credentials, and Tailscale off.
Run the following in a separate terminal from the same repository:

```sh
cargo build --locked --release -p ev-cli --bin ev
scratch=$(mktemp -d)
mkdir -m 700 "$scratch/home" "$scratch/codex" "$scratch/ev"
export HOME="$scratch/home" CODEX_HOME="$scratch/codex"
export EV_STATE="$scratch/state" EV_HOME="$scratch/ev"
printf '%s\n' '{"tailscale": false}' >"$EV_HOME/settings.json"
printf 'Socket: %s\n' "$EV_STATE/ev.sock"
target/release/ev serve --tailscale=false
```

Use the printed path on the viewer's X11 display. Replace `/absolute/path`
with the private state directory:

```sh
SDL_VIDEODRIVER=x11 target/release/ev-view --linux-preview --socket /absolute/path/ev.sock
```

Confirm the viewer reaches the scratch server (for example, observe a
server response in Desk or the connected Unix endpoints), rather than
using window creation alone as proof. Close the viewer, stop the scratch
server, then remove the scratch directory. This smoke test does not use a
live provider or validate PTY behavior.

Test that a relative path and an absolute path to a regular file both
exit with status 2 and report that an existing absolute Unix socket is
required. The demo should not need either the server or a socket.

## Compare on a physical display

For hardware comparisons, run each revision's release `ev-view` with the
same demo fixture, input sequence, and window size. Record both commit
SHAs, the GPU and driver, compositor, display mode, and VRR setting. For
fixed-refresh tests, turn VRR off and test 60 Hz and 120 Hz separately
where the display supports both. Alternate base and head runs.

Use a documented presentation-feedback source or an external camera with
a visible input trigger. For each mode, report input-to-present latency
and missed refreshes during the changing workload. Do not count idle
periods with no frame requested as missed refreshes. Keep these results
separate from worker retirement and SDL swap return: neither proves when
a frame reached the display. If no usable presentation signal is
available, mark those measurements unverified.
