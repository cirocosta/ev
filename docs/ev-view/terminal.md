# Terminal

Terminal tabs run shells on the selected session's **ev server**, as that
server's OS user, in the session's host-accessible directory. There is no SSH
connection and no viewer-local fallback. Read [Workspace](workspace.md) for tabs
and columns, and [the HTTP API](../http-api.md#terminals) for admission and wire
contracts.

## Open, detach, close

`ctrl-\`` shows the focused column's terminal, starting one when none is usable.
`cmd-t` starts another. Both are entries in the
[shortcut catalog](../../crates/ev-view/src/shortcuts/model.rs) and can be rebound
in Settings. The bottom status line names the reached server and directory.

Closing the window or exiting ev-view detaches. The server keeps the shell and
VT state, including output produced with no viewer attached. The workbench saves
the terminal's exact random ID; reopening attaches to that ID. A missing resource
shows an error, not a newly created shell. The restored focused terminal takes
keyboard focus without a click; a returning server does not override navigation
to another page. Starting a new terminal without a client for its server reports
an error without adding a never-created tab. If a create request was attempted but
its result is uncertain, the tab retains its ID for reconnect or idempotent close.
**A server restart does not restore terminal resources.** Terminal output is not
a durable session log.

Explicitly closing a terminal tab requests termination. The tab stays mounted
until close succeeds. A failed or uncertain close keeps the ID available for a
safe idempotent retry. Closing a conversation tab does not close a separate
terminal tab. A shell that exits with any numeric status closes its tab and
releases its server resource; this includes Ctrl-D after Ctrl-C, when the shell
can return status 130. A shell ended by a signal keeps its last grid, with the
outcome in the status line, until explicit close; `ctrl-\`` can open a new
terminal beside it.

Only one attachment controls a terminal. A successful new attachment fences old
unstarted queued input and resize commands at the PTY owner. Only an already
partially written front intent finishes contiguously before new-controller bytes,
so takeover cannot cut a bracketed paste or escape sequence in half. Server query
replies remain queued. Bytes already written cannot be recalled. Disconnects never
replay uncertain input. Input is not acknowledged: admission by the owner is
neither consumption by the child nor crash-safe execution.

## Where execution belongs

[ev-server's terminal owner](../../crates/ev-server/src/terminal/owner.rs) owns a
nonblocking Unix PTY and a login shell (`$SHELL`, or `/bin/sh`). It passes cwd and
environment per child without changing the server process. The shell inherits the
server environment and receives `TERM=xterm-256color`, `COLORTERM=truecolor`,
`TERM_PROGRAM=ev`, `TERM_PROGRAM_VERSION`, `EV_TERM=1`, and `EV_SESSION`.

The selected directory must exist on the reached server. Docker/VM runner-specific
PTYs are not provided: a server itself running inside a container or VM still
uses its own OS account and filesystem. An inaccessible session directory fails;
it never falls back to the viewer's home directory.

Explicit close and server shutdown stop admission, signal the shell and foreground
process groups with HUP, TERM, then KILL, and attempt bounded reaping. Cleanup runs
outside manager locks. Descendants that escape into independent sessions are not
contained, and an OS-uninterruptible process cannot be guaranteed to exit. After
an ungraceful server crash, HUP-ignoring descendants may survive but cannot be
reattached.

## Output and presentation

The server runs `fux-vt` 0.16.0 with bounded history, stable intrinsic row IDs and
versions. It answers cursor, size, palette and setting queries itself, even while
detached. Its loop bounds reads, writes, partial-write credit and parser work.
Synchronized output continues parsing and answering queries; display withholding
expires after 150 ms rather than stopping the PTY.

The owner gathers up to 64 KiB of ready output per turn and paces what it
publishes. A quiet terminal may publish 32 states at once, so an echo or a
command's output is never delayed; sustained output earns one state per 8 ms,
and a withheld state goes out after 1 ms without output.

A state carries the visible rows and at most 256 rows of history. A larger
backlog, after a reattachment, a resize or output that scrolls faster than a
reader follows, reaches the viewer oldest first in states of its own, which
the frame interval does not hold back and which never carry a changed screen.
They follow at once while they extend what the viewer holds. Once output has
evicted the viewer's newest row the backlog starts over after 20 ms without
output. A baseline with a backlog carries the screen alone, so it paints
before the scrollback arrives. Scrolling back meanwhile can show older history.

The viewer reports the newest state it has taken, outside the input queue and
without a sequence. The owner keeps a window of unreported states: it grows
while reports arrive within the path's least recent round trip, halves when
one is late, and never falls below two. A slow link thus gets the newest
screen at the rate it can carry instead of a queue of stale ones; history is
held to the same window. A state unreported for 5 s no longer counts, so a
viewer that reports nothing is slowed, not stopped. An exited terminal still
delivers its screen, its scrollback and then its status at that pace.

A viewer on a saved HTTP(S) origin sends `X-Ev-Terminal-Deflate`; a server that
answers with the same header sends every frame through one raw deflate stream,
flushed at each frame. Consecutive frames repeat each other, so the shared
stream cuts a flood's frames several times over. The client bounds each
inflated frame like any other. Local sockets are not compressed.

[ev-client](../../crates/ev-client/src/terminal.rs) handles Unix sockets, TCP and
saved HTTP(S) origins on background workers. HTTPS verifies the server certificate
and hostname before sending the bearer. This transport does not use environment
proxies, follow redirects, downgrade TLS or retry input.

[ev-view](../../crates/ev-view/src/root/terminal.rs) adapts wire DTOs into
[ev-view-terminal](../../crates/ev-view-terminal/src/lib.rs), a presentation-only
component with no server or client dependency. The GUI thread performs no network
I/O. Scroll, selection and copy use cached rows locally, without a round trip.
Selection survives scrolling while its row-ID anchors remain retained, and copy
preserves explicitly selected spaces while omitting implicit row padding. Rows
carry an engine-authored copy extent; full-width display runs alone cannot
distinguish padding from a typed space.
Engine-authored glyph boundaries preserve combining and wide clusters; repeated
identical lines retain distinct row identities. Eviction clears an affected
selection. Resize/reflow and alternate-screen switches conservatively reset
selection and return to live output in version 1. Unchanged resizes are no-ops;
pixel-only cell-metric changes preserve row identity and selection.

The renderer caches shaped runs by text and style. Bold, italic, underline,
strikethrough, inverse, reverse video, palette edits and dynamic foreground,
background and cursor colors reach presentation. Safe one-cell ASCII runs batch with ligatures
disabled. Each complex cluster is positioned and clipped to its authoritative
cell extent, so fallback-font advances do not shift later text off the grid.

## Keys and supported behavior

Keys reach the terminal after the keymap. `cmd-c`, `cmd-shift-c`, and `cmd-v` are
terminal actions; `ctrl-c` sends a control character. The application sends semantic
keys to the owner, which applies the current application-cursor/keypad modes in
order with parser work. It preserves the legacy xterm modifier and function-key
mappings. The native GUI currently normalizes physical keypad keys to ordinary
keys; only clients that supply distinct semantic keypad names get application-keypad
encoding. Plain printable keys pass through the native input context and become
committed-text events exactly once; Ctrl, Option and named editing keys retain
semantic encoding. Option remains Meta, not a native dead-key modifier. Marked
composition text and UTF-16 ranges stay local until commit; preview is not drawn
in the grid. Input before the first baseline is explicitly refused, not buffered
or silently dropped.

Paste strips ESC and U+009B, preserves LF, and uses bracketed-paste markers only
when the authoritative mode requires them. A paste above 64 KiB is rejected
explicitly, not silently truncated. Local admission errors stay visible across
output updates until a later successful user input. Internal resize/resync
failures have a separate operational notice and never overwrite that refusal.
Server input admission or
viewer-protocol errors send a final attachment error and detach only that viewer;
reconnect attaches to the same surviving shell. Reconnect requests keyboard focus
for its replacement pane only while that surface is still focused and visible.
Internal PTY/parser faults remain
terminal faults, not viewer refusals. The wire uses one final Error variant for
both scopes; reconnect/describe resolves resource status. Takeover and network
loss can also share the same uncertain-disconnection message. Input queues and partially written bytes share
bounded credit; query replies have reserved capacity. Reply overflow faults the
terminal instead of dropping replies or blocking the parser.

No mouse reporting, search, hyperlinks, Kitty keyboard, pictures, prompt marks or
remote clipboard access are provided. Bell, notifications and OSC 52 are
deliberately suppressed. DEC double-width/double-height line renditions affect the
emulator but are not stretched by this renderer.

## HTTP API contract

`POST /terminals` takes `{id, session, size}`. The ID is 32 lowercase hex
characters; `size` contains `cols`, `rows`, and optional `cell_width` and
`cell_height` in pixels. Identical creation is idempotent; a conflicting request
returns 409. The shell runs as the reached server user in the session's
host-accessible cwd, never via SSH or a viewer-local fallback.

`GET /terminals` lists resources; `GET /terminals/{id}` describes one, including
`session`, `cwd` and `exited`. `DELETE /terminals/{id}` closes idempotently and
fences a delayed create with the same ID, even when close arrives first. A
closed ID stays fenced for at least 10 minutes, longer than any request lives.
At 4,096 fences the server forgets those older than that; if none is, it
refuses new creation rather than admit a delayed create. Archiving or deleting
a session closes its terminals. Restart loses all shells; attaching a missing
ID returns 404 and never creates a replacement.

`GET /terminals/{id}/attach` upgrades to a binary WebSocket after ordinary
bearer/owner-device and Origin admission. It requires `X-Ev-Client`, uses no
browser Origin exception on the network, and is not an NDJSON stream. A completed
upgrade takes control; malformed or failed upgrades do not fence an existing
controller. EOF detaches without closing the terminal.

The version-1 codec is defined in
[terminal.rs](../../crates/ev-protocol/src/terminal.rs). Baselines and dependent row
patches carry attachment, identity epoch and monotonic render revision. Semantic
key, committed-text, paste, resize, resync and seen-revision commands carry
attachment and sequence; stale controllers are fenced at owner admission. The
owner does not acknowledge input. Uncertain input is never replayed. Frames are bounded
to 8 MiB; text/paste to 64 KiB, with bounded queued and partially written bytes.
At most two state frames remain outstanding, including a send in progress.
Continuously progressing baselines have no total send deadline; writes stalled
for 30 s expire without blocking PTY parsing. Input admission/protocol failures
send a final viewer error with a not-admitted reason and detach, preserving the
shell for reattachment. Final error delivery itself is bounded under backpressure.
The client pings every 5 s and reports the connection lost after 15 s
without a frame or a pong, so a silent partition shows as a disconnected
terminal with its Reconnect control. The server does not time out a silent
viewer; its attachment ends at takeover, a failed write or TCP timeout. See [Bounds and verification](#bounds-and-verification) for resource limits.

## Bounds and verification

A server admits at most 32 starting, retained or closing terminals, 128 concurrent
attachment tasks, and 4,096 closed-ID fences newer than 10 minutes before
refusing new creation. At the 32-terminal limit, a terminal whose shell has
exited is closed to make room for a new one. Dimensions are 2-500 columns, 1-200 rows and at most 50,000
live cells. History uses a 1 MiB engine byte budget and at most 5,000 replicated
rows. A binary frame is at most 8 MiB. Input/reply credit is 256 KiB total, with
ordinary input limited to 128 KiB; client pending input is also limited to 128 KiB.
At most two state frames are outstanding at the socket, including a send in
progress, and at most 64 unreported by the viewer. Writes stalled for 30 s expire;
a progressing baseline has no absolute message deadline. Final admission refusals
have a 2 s delivery bound plus a 2 s close/drain handshake capped at 128 messages
or 1 MiB. Drained commands are never admitted. After an input write failure the
client allows 2 s to read a final server reason; genuine
network loss remains uncertain and is never replayed. A path silent for 15 s
is reported lost by the client. Limits are in
[the codec](../../crates/ev-protocol/src/terminal.rs) and the owner.

Focused checks:

```sh
cargo test -p ev-protocol terminal
cargo test -p ev-client terminal
cargo test -p ev-server terminal:: --lib
cargo test -p ev-view-terminal --lib
cargo test -p ev-view a_saved_workbench_preserves_exact_terminal_identity
```

The server tests use scratch cwd and explicit fixture shells, not personal login
profiles or providers. One opt-in check does use a login shell: with a scratch
server running ([Contributing](../../CONTRIBUTING.md#build-and-scratch-verification))
and a session created in it, `EV_STATE=<its state> EV_TERMINAL_LIVE=<session id>
cargo test -p ev-view live_terminal -- --ignored --nocapture` drives a real
terminal through a flood, the alternate screen, a resize, a reattachment and
its exit, and fails if the viewer's replica rejects any state. The ignored
`terminal_flood_perf` and `terminal_link_perf` server tests time sustained
output locally and over a delayed, rate-limited relay. The ignored `terminal_loopback_perf` test measures local
PTY/WebSocket input-to-identifiable-render-state latency and payload counters.
It is not native presentation, WAN latency or FPS. Native renderer cases named
`terminal.*` use production mono 13 px / 18 px typography;
`terminal.redraw.full-pane` redraws a representative 180x50 grid with distinct
row text. `terminal.render.full-pane` also submits the scene to the offscreen
GPU path. Mock producer work stays outside the timer. These timings do not measure
live display or key-to-photon latency. The cases are registered in `ev-view perf`;
run them only in a quiet, authorized
macOS GUI session. Neither headless tests nor compilation establish native frame
performance.
