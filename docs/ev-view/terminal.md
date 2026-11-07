# The terminal

This page explains the terminal tab: where its shell runs, how its output
becomes a grid the viewer draws, which keys go to the shell and which stay with
the viewer, and what it deliberately does not do yet. Read
[Workspace](workspace.md) first for tabs and columns, and
[Architecture](architecture.md) for how the window redraws.

## What it is

A terminal is a shell the viewer starts, in the session's directory, on the
machine the viewer runs on. It is a third kind of workbench surface
(`Surface::Terminal` in [workbench.rs](../../crates/ev-view/src/root/workbench.rs)),
so it has a tab in the session's column, takes focus the way any surface does,
and closes with the keys that already close tabs.

The header above the grid says `local · viewer-local · <directory>`. That line
is the point: a session can belong to another machine, and a terminal opened
beside it does **not** run there. Nothing about the workbench should suggest
otherwise.

`ctrl-\`` opens the column's terminal, or focuses it when it is already open.
`cmd-t` opens another one. Both are entries in the
[shortcut catalog](../../crates/ev-view/src/shortcuts/model.rs) and can be
rebound in Settings.

## Where the shell runs

[crates/ev-view-terminal](../../crates/ev-view-terminal/src/lib.rs) starts a
login shell on a new pty with `tty::new` from `alacritty_terminal`, which calls
`setsid` and makes the pty the child's controlling terminal. That is what makes
one signal reach the whole job tree when the tab closes: the viewer sends
`SIGHUP` to the process group, then drops its own handles.

The child inherits the viewer's environment, and then gets
`TERM=xterm-256color`, `COLORTERM=truecolor`, `TERM_PROGRAM=ev`,
`EV_TERM=1`, `EV_MACHINE`, and `EV_SESSION`. `TERM` stays the conventional
`xterm-256color` because that entry is on every machine; the viewer does not
ship a terminfo database of its own.

The viewer is a client, and a shell in it is the one thing it runs itself.
It never talks to the server for this: no request, no stream, no session
ownership. Closing the tab kills the shell, and closing the viewer kills every
terminal with it.

## How output becomes a grid

`alacritty_terminal` owns the read side. Its event loop runs on its own thread
(`"PTY reader"`), parses what the shell writes into the shared
`Term` behind a `FairMutex`, and reports what a program asked of the terminal
through `EventListener`. The viewer never parses bytes on the main thread.

[pty.rs](../../crates/ev-view-terminal/src/pty.rs) turns those reports into
`Signal` values on a bounded channel. A `cx.spawn` task drains them and calls
`Terminal::apply`, which is where a title change, a bell, an exit, and the
`PtyWrite` replies go. Those replies matter: a program that asks for the cursor
position (`\e[6n`) or the device attributes waits for an answer, so the bytes
the parser generates are written straight back to the pty.

[content scrolls back](#what-it-does-not-do-yet) five thousand lines.

[screen.rs](../../crates/ev-view-terminal/src/screen.rs) copies the visible
cells under `try_lock` into a `Snapshot`: rows of runs, where a run is adjacent
cells that share a color and a set of attributes. A snapshot taken while the
loop holds the lock is skipped, and the previous frame is drawn instead.

[element.rs](../../crates/ev-view-terminal/src/element.rs) shapes each run once
and caches it by its text and style (`Terminal::paint_state`), then paints a
quad behind the runs that are not the default background and the shaped line on
top. The cell size comes from the font's own advance for `M` at the terminal's
size, so a column is exactly as wide as the shaper says.

## Keys

A keyboard event reaches the grid only after the keymap has had it. That is why
`cmd-c` copies and `cmd-v` pastes — they are bound to `Terminal` actions in
[actions.rs](../../crates/ev-view-terminal/src/actions.rs) — while `ctrl-c`
is not bound at all and arrives as `0x03`, which is what the shell expects.

[keys.rs](../../crates/ev-view-terminal/src/keys.rs) encodes one keystroke:
printable text as itself, `alt` as an escape prefix, `ctrl` letters folded into
the control range, and the `ESC [ …` forms for the editing keys, which switch to
`ESC O …` while the program has the application cursor mode set. Pasting wraps
the text in bracketed-paste markers when the program asked for them, and strips
escapes so a pasted sequence cannot send keys of its own.

The kitty keyboard protocol is not implemented: the parser tracks the modes,
but keys are encoded the legacy way, which every shell and full-screen program
still understands.

## What it does not do yet

- No scrollback browsing beyond the wheel, no search, and no hyperlinks.
- No composition preview: an input method's text is sent when it commits, so
  CJK input works but the marked text is not drawn before that.
- A terminal tab is not saved with the workbench. Its shell belongs to the
  viewer process, so a restored tab would be a lie; reopening one is `ctrl-\``.
- The terminal is drawn only where the element is measured: a column narrower
  than a few cells simply has fewer columns, and very small panes clamp at two.

## Testing it

The pty, the grid, and the key encoder are ordinary tests:

```sh
cargo test -p ev-view-terminal
```

A screen can be driven without a shell through `Screen::feed`, which parses
bytes straight into the grid; the tests in `screen.rs` use it to check runs,
wide glyphs, the alternate screen, selection text, and paste bracketing. Nothing
in the crate needs a window until the element draws.
