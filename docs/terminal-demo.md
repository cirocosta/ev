# Continuous terminal replay

![Production session view with synthetic shell observations](images/ev-view-continuous-terminal.png)

Replay synthetic shell events through the production native session view:

```sh
EV_STATE="$(mktemp -d /tmp/ev-terminal-study.XXXXXX)" cargo run -p ev-view -- terminal-demo
```

Choose **Replay**. Nothing displayed is executed, and no server is started.
The fixture client points below `/dev/null`, so service/composer requests cannot
reach the user's configured server. Closing the window or replaying cancels the
previous producer. `terminal-demo --feed` is an alias.

The recorded fixture exercises empty polls, partial lines, cross-turn updates,
independent processes, structured test failures, and an unknown-process error.
All content is synthetic. It uses the real transcript fold, feed application,
row cache, terminal surface, search, and original-observation controls—not a
second simulated conversation renderer.

## Design and review

Each process owns one terminal surface. Its original command stays above a
bounded, selectable output viewport. Later observations append there, even in a
later turn, instead of adding poll cards. Prose keeps its place in the feed;
independent processes never mix output. Adjacent-command multi-process grouping
from the initial design study is deferred until that path is proven.

Use **Original observations** to inspect individual calls or copy an exact
recorded result. Structured tests, attachments, and errors remain ordinary
activity rows. Search exposes the original calls and restores the terminal
presentation on exit.

The surface follows only at the bottom, offers **Latest**, and remains idle
without timers or animation after replay. The retained UI tail is limited to
16 KiB; **Copy transcript** resolves all available durable output on demand.
Truncation and missing output remain explicit gaps, not recovered JSON fragments.

See [the viewer guide](viewer.md#shell-output) for normal session behavior.
