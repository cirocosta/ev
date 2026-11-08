# The terminal

This page explains the terminal tab: where its shell runs, how its output
becomes a grid the viewer draws, which keys reach it, and what it does not do
yet. Read [Workspace](workspace.md) first for tabs and columns, and
[Architecture](architecture.md) for how the window redraws.

## What it is

A terminal is a shell the viewer starts. It is a third kind of workbench
surface (`Surface::Terminal` in
[workbench.rs](../../crates/ev-view/src/root/workbench.rs)), so it gets a tab
in the focused column, takes focus the way any surface does, and closes with
the keys that already close tabs.

`ctrl-\`` shows the focused column's terminal, starting one when the column has
none. `cmd-t` starts another whether or not one is open. Both are
[shortcut catalog](../../crates/ev-view/src/shortcuts/model.rs) entries and can
be rebound in Settings.

The header above the grid reads `viewer-local · <directory>`, and adds
`· session on <machine>` when the session it sits beside belongs to another
machine. That line is the point: the shell always runs where the viewer runs,
and a session does not. `EV_SESSION_MACHINE` tells a program which session it
was opened from; there is no variable claiming this shell runs there.

## Where the shell runs

[crates/ev-view-terminal](../../crates/ev-view-terminal/src/lib.rs) starts a
login shell on a new pty with `tty::new` from `alacritty_terminal`, which calls
`setsid` and makes the pty the child's controlling terminal. Closing the tab
sends `Msg::Shutdown`, then `SIGHUP` to the shell's process group, then drops
the pty; a job in its own process group gets the hangup when the master side
closes, and a job that ignores `SIGHUP` can outlive the tab.

The shell starts in the session's directory when that session runs on this
machine, and in this machine's home directory otherwise. It inherits the
viewer's environment, then gets `TERM=xterm-256color`, `COLORTERM=truecolor`,
`TERM_PROGRAM=ev`, `TERM_PROGRAM_VERSION`, `EV_TERM=1`, `EV_SESSION`, and
`EV_SESSION_MACHINE`. `TERM` stays conventional because that entry is on every
machine; the viewer ships no terminfo of its own.

The viewer is a client, and this shell is the one thing it runs itself: no
request to the server, no stream, no session ownership. Closing the viewer ends
every terminal with it.

## How output becomes a grid

`alacritty_terminal` owns the read side. Its event loop runs on its own thread
(`"PTY reader"`), parses what the shell writes into a shared `Term` behind a
`FairMutex`, and reports what a program asked of the terminal through
`EventListener`. The viewer never parses bytes on the main thread; the only
parser it runs itself is `Screen::feed`, which exists for tests.

[pty.rs](../../crates/ev-view-terminal/src/pty.rs) turns those reports into
`Signal` values on a bounded channel. A `cx.spawn` task drains them and calls
`Terminal::apply`, which is where a title change, an exit, and the parser's own
`PtyWrite` replies go. Those replies matter: a program that asks for the cursor
position (`\e[6n`) or the device attributes waits for an answer, so the bytes
the parser generates are written straight back to the pty. A wakeup may be
dropped when the channel is full; a reply or an exit never is.

[screen.rs](../../crates/ev-view-terminal/src/screen.rs) copies the visible
cells under `try_lock_unfair` into a `Snapshot`: rows of runs, where a run is
adjacent cells that share a color, an attribute set, and whether they are
selected. A snapshot taken while the loop holds the lock is skipped and the
previous frame is drawn. Scrollback is five thousand lines.

[element.rs](../../crates/ev-view-terminal/src/element.rs) shapes each run once
and caches it by its text and style, then paints a quad behind the runs that
are not the default background and the shaped line on top, with the cursor
between them so its glyph stays readable. Underline, strikethrough, bold,
italic, inverse, and a selection all reach the screen. A frame with nothing new
in it reuses the last one: output sets a dirty flag, and only a dirty terminal
copies and shapes again.

The cell size comes from the font's own advance for `M` at the terminal's size,
so a column is exactly as wide as the shaper says. A wide glyph claims two
cells; a run that mixes wide and narrow characters leans on the fallback font
being exactly two cells wide, which CoreText does not promise.

## Keys

A keyboard event reaches the grid only after the keymap has had it. `cmd-c`,
`cmd-shift-c`, and `cmd-v` are bound to `Terminal` actions in
[actions.rs](../../crates/ev-view-terminal/src/actions.rs); `ctrl-c` is not
bound and arrives as `0x03`, which is what a shell expects. Two global keys are
gated with `!Terminal` so the shell keeps them: `ctrl-w` (erase a word, not
close the tab) and `cmd-shift-c` (copy, not toggle Changes).

[keys.rs](../../crates/ev-view-terminal/src/keys.rs) encodes one keystroke:
printable text as itself, `alt` as an escape prefix, `ctrl` letters folded into
the control range, and the `ESC [ …` forms for the editing keys, which switch to
`ESC O …` while the program has application cursor mode set. Pasting strips
`ESC` and `CSI` bytes so a pasted sequence cannot send keys of its own, and
wraps the text in bracketed-paste markers when the program asked for them.

Text the platform resolves without keys — an input method's commit, a composed
character — arrives through `EntityInputHandler` and goes to the shell as typed
text. Composition itself is not drawn before it commits.

The kitty keyboard protocol is tracked by the parser but not encoded: keys go
the legacy way, which every shell and full-screen program understands.

## What it does not do yet

- No search, no hyperlinks, and no mouse reporting: a drag is always a
  selection, so a program that asks for the mouse gets none.
- No composition preview, as above.
- Program colour overrides (`OSC 4`, `OSC 10`) are parsed but the grid resolves
  from the viewer's palette, so they have no effect yet.
- A terminal tab is not saved with the workbench. Its shell belongs to the
  viewer process, so a restored tab would be a lie; `ctrl-\`` starts a new one.
- After the shell exits the grid stays as its last frame, the header says how it
  ended, and `ctrl-\`` starts a fresh terminal in the same column.

## Testing it

The grid and the key encoder are ordinary tests:

```sh
cargo test -p ev-view-terminal
```

A screen is driven without a shell through `Screen::feed`, which parses bytes
straight into the grid: the tests in `screen.rs` use it for runs, wide glyphs,
the alternate screen, selection text, paste bracketing, and resize, and
`palette.rs` checks the colour cube's ends. The pty itself, the element, and the
viewer wiring have no tests; they were exercised by hand in a scratch server.
