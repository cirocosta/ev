# Native viewer screenshots

## Companion sidebar

These are real native ev-view window captures from a scratch branch install,
using `scripts/companion-demo.py` and private state. The fixture conversation
explicitly labels all investigation evidence and measurements as synthetic;
these images do not claim a real checkout optimization or executed benchmark.

- `companion-overview.png`: Goal, Summary, and the four newest milestones.
- `companion-expanded.png`: the actual expanded inspector with all six milestones;
  a direct crop of the captured window, with no reconstructed content.
- `companion-source-navigation.png`: clicking the oldest milestone reveals its
  recorded source at the start of the conversation. Goal and Summary stay put.

Appearance uses `EV_VIEW_THEME=dark`; inspector width is 360 logical pixels.
The expanded capture folds the existing Title section to leave more room for
history. No shared server, personal conversation, or unrelated desktop window
was captured. See [the verification guide](../companion-demo.md) to reproduce.

## Focus-first hover plans

These are unmodified native window captures from a branch installed with
`GOBIN=/tmp/ev-hover-check/bin make install`. The viewer and backend use private
`EV_HOME`, `EV_STATE`, and `HOME` directories. Tailscale, routines, and memory are
disabled. The screenshots contain synthetic event-log fixtures, not personal
conversations or evidence that the listed work ran.

- `hover-plan-light.png`: current step, next step, and three completed steps.
- `hover-plan-dark.png`: the same five-step plan in the dark palette.
- `hover-plan-wrapped.png`: long step labels wrap to two lines with ellipses.

The five-step fixture has three `done` steps, one `in_progress` step, and one
`pending` step. Its recorded tool result carries the plan through `facts.plan`;
the real backend folds that event and sends the steps in its session listing.
The transcript discloses that the data is synthetic. Captures target only the
scratch viewer's CoreGraphics window ID with `screencapture -x -o -l`.
