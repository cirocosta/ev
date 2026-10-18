# ev-view

ev-view is a native macOS viewer for ev sessions. It shows the sessions of
every machine that runs an ev server, follows the selected session live,
and draws how sessions reach across machines through subagents. It only
reads: it never claims control, sends input, interrupts a turn, or decides
an approval.

It is written in Rust with [GPUI](https://www.gpui.rs), the UI framework of
the Zed editor, which draws the window on the GPU through Metal.

## Build and run

Install Rust with [rustup](https://rustup.rs). The toolchain version is
pinned in `rust-toolchain.toml`; rustup installs it on first use. Full
Xcode is not needed: GPUI compiles its Metal shaders when the app starts.

From the repository root:

```sh
make view        # build target/release/ev-view
make view-run    # build and open the window
make view-check  # rustfmt and clippy, warnings are errors
make view-test   # unit and fixture tests
```

Or from `view/` with cargo:

```sh
cargo run --release                       # the window
cargo run --release -- open 3f2a          # start on a session (id prefix)
cargo run --release -- canvas             # start on the canvas
cargo run --release -- sessions           # list sessions of every machine
cargo run --release -- dump --live 3f2a   # print a session as text
cargo run --release -- dump FILE.jsonl    # print a session log file
```

ev-view connects to the local server at `$EV_STATE/ev.sock` (by default
`~/.local/state/ev/ev.sock`) and never starts one; run `ev` or `ev serve`
first. The local server lists the machines of the tailnet. Each machine's
own server answers for its sessions, without a token, because Tailscale
identifies the owner.

## Use

| Key | Action |
|---|---|
| Cmd-1 | Transcript of the selected session |
| Cmd-2 | Canvas of all machines |
| Cmd-0 | Fit the canvas to the window |
| Cmd-= and Cmd-- | Zoom the canvas in and out |
| Cmd-Q | Quit |

In the transcript, click a tool card to expand it, click "open ..." on a
subagent call to open its session, and use "copy" to copy a message. The
timeline above the transcript shows one turn; click a bar to scroll to its
call, and use the arrows to move between turns. On the canvas, scroll or
drag to pan, hold Cmd while scrolling to zoom, and click a card to open it.

## How it works

A session is its event log. The server streams the log as JSON lines from
`GET /v1/sessions/ID/events?after=N`; ev-view folds each event with the
same rules as `internal/event` in Go and groups the result into turns.

Following a session loads it into the server's memory, and loading a log
that a crash left open appends recovery events. So ev-view follows only
the selected session. The sidebar and the canvas use only
`GET /v1/sessions`.

```
crates/
  ev-protocol/   event types, the fold, and the transcript model; no I/O
  ev-client/     a blocking HTTP/1.1 client with the standard library:
                 session lists, machine discovery, and the live follow
  ev-view/       the GPUI app
    src/main.rs        commands, key bindings, and the window
    src/root.rs        the window: sidebar, mode switch, canvas controls
    src/session.rs     one followed session: the transcript list
    src/cards.rs       transcript rows: messages, tool cards, notes
    src/timeline.rs    the turn timeline strip
    src/inspector.rs   the details pane
    src/overview.rs    the canvas layout and drawing
    src/summary.rs     time split, tool counts, files, linked sessions
    src/tools.rs       how each ev tool reads: hint, status, body
    src/markdown.rs    Markdown to blocks, and blocks to elements
    src/feed.rs        threads that talk to servers
    src/cli.rs         sessions and dump
```

The client blocks, so each request or stream runs on a thread of its own
and sends results over a channel. A GPUI task receives them on the main
thread, applies everything that waits in one batch, and redraws once.

## Reading the code as a Go developer

The code uses a small set of Rust ideas. Each has a close Go relative:

| Rust | Go | Where |
|---|---|---|
| `Result<T, E>` and `?` | `(T, error)` and `if err != nil { return }` | everywhere |
| `Option<T>` | a pointer that can be nil, checked by the compiler | event payloads |
| `enum` with data, `match` | an interface plus a type switch | `Item`, `Row`, `Signal` |
| `impl Trait for Type` | a method set that satisfies an interface | `Render for SessionView` |
| `&T` and `&mut T` | a pointer, but the compiler proves no one else writes while you do | function parameters |
| `.clone()` | copying a value; explicit because copies of strings and vectors allocate | closures |
| `Rc<Cell<T>>` | a shared variable on one goroutine | `at_tail`, canvas bounds |
| `thread::spawn` + channel | `go func()` + `chan` | `feed.rs` |
| `#[derive(Deserialize)]` | struct tags for `encoding/json` | `event.rs` |
| `#[cfg(test)] mod tests` | `_test.go` in the same package | most files |

GPUI ideas to know:

- An `Entity<T>` owns state. A view is an entity whose type implements
  `Render`. `cx.notify()` asks GPUI to draw that view again.
- `div()` builds an element with a Tailwind-like style API: `flex()`,
  `px_3()`, `text_sm()`, `bg(...)`. Layout is flexbox.
- `list(...)` draws only the visible rows of a long list and caches their
  heights; `ListState::splice` tells it which rows changed.
- `cx.listener(...)` turns a click into a method call on the view, and
  `cx.spawn(...)` runs async work that can update the view later.

Good first reads: `ev-protocol/src/state.rs` (the fold, next to
`internal/event/state.go`), then `ev-client/src/follow.rs` (next to
`internal/client/follow.go`), then `ev-view/src/session.rs`.

## Fonts

The app bundles IBM Plex Sans and IBM Plex Mono, licensed under the SIL
Open Font License 1.1 (`crates/ev-view/assets/fonts/OFL.txt`), so that text
looks the same on every machine.
