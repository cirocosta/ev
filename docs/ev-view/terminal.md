# Terminal

The terminal tab in the viewer, ev's macOS desktop app
([Viewer overview](README.md)), gives you an interactive shell beside your
sessions, with keyboard input, text selection, and scrollback. The shell
runs on the viewer's machine, even when the adjacent session runs elsewhere.
Read [Workspace](workspace.md) first for tabs and columns, and
[Architecture](architecture.md) for how the viewer updates the screen.

## Mental model

A session is one unit of agent work owned by
[the ev server](../getting-started.md#the-ev-server), the process `ev serve`
runs. The terminal is a separate shell owned by the viewer process, not a
shell the server starts for the agent. Its output does not enter the
session's journal, the server's append-only durable record. For the agent's
shell output in the session feed, read [Feed](feed.md).

The terminal occupies a tab in the workbench, the viewer's columns and tabs.
The bottom status line labels the shell **viewer-local**, shows its starting
directory, and names the session's machine for both local and remote sessions.
That machine name is context, not the shell's location.

`Surface::Terminal` in
[workbench.rs](../../crates/ev-view/src/root/workbench.rs) represents the tab;
`Terminal` in [lib.rs](../../crates/ev-view-terminal/src/lib.rs) owns its
screen and shell connection.

## Open and close a terminal

Open a session first. The terminal belongs to the focused session tab, or
to the selected session when the focused tab is not a session, and opens as
a tab in the focused column. Without a session, the viewer reports
**No session open** and starts nothing.

| Default key | Effect |
| --- | --- |
| Ctrl-Backtick | Show a live terminal for that session in the focused column, or start one if none exists. |
| Cmd-T | Start another terminal, even if one is already open. |
| Cmd-W | Close the focused terminal tab. Ctrl-W goes to the shell instead. |

These shortcuts come from the catalog in
[model.rs](../../crates/ev-view/src/shortcuts/model.rs). You can rebind them in
**Settings**; [Commands](commands.md) explains key bindings and the
`Terminal` key context, which scopes actions to a focused terminal.

Closing the tab drops its shell connection. `ShellSession::drop` in
[pty.rs](../../crates/ev-view-terminal/src/pty.rs) requests event-loop
shutdown and sends `SIGHUP`, the hangup signal, to the shell's process group.
A job that ignores the signal can outlive the tab. Quitting the viewer drops
all its terminal connections; it does not archive the server's sessions.

## Where the shell runs

The terminal starts `$SHELL -l`, or `/bin/zsh -l` when `SHELL` is unset, on a
new pseudoterminal (PTY). A PTY connects a program's input and output to a
terminal emulator. `ShellSession::spawn` in
[pty.rs](../../crates/ev-view-terminal/src/pty.rs) uses `alacritty_terminal`,
the terminal-emulation library from the Alacritty terminal emulator, to
create it and make it the shell's controlling terminal.

The shell starts in the session's directory when the session runs on the
viewer's own machine (the server the viewer reaches over its local socket)
and that directory exists. Otherwise, the shell starts in `$HOME`, or `/`
when `HOME` is unset. `terminal_directory` in
[terminal.rs](../../crates/ev-view/src/root/terminal.rs) makes this choice;
it never opens a shell on another machine.

The shell inherits the viewer's environment with terminal-specific values
set by `start_terminal` in the same file:

| Variable | Value or meaning |
| --- | --- |
| `TERM` | `xterm-256color` |
| `COLORTERM` | `truecolor` |
| `TERM_PROGRAM` | `ev` |
| `TERM_PROGRAM_VERSION` | The viewer crate's version |
| `EV_TERM` | `1` |
| `EV_SESSION` | The ID of the session the terminal opens from |
| `EV_SESSION_MACHINE` | That session's machine, not the shell's machine |

`ShellSession::spawn` in
[pty.rs](../../crates/ev-view-terminal/src/pty.rs) passes a per-terminal
counter to `alacritty_terminal`, which sets `ALACRITTY_WINDOW_ID` and
`WINDOWID` to that value. A program that checks for `ALACRITTY_WINDOW_ID` may
treat this terminal as Alacritty.

## How output becomes a grid

`alacritty_terminal` runs the PTY reader and parser on a separate thread.
It applies output bytes to a shared `Term`, the terminal grid state, behind
a lock (`alacritty_terminal`'s `FairMutex`). The viewer takes copies of that
state to draw, rather than parsing shell output on the main thread.

```mermaid
flowchart LR
  Shell["Viewer-local shell"] -->|"Output bytes"| Parser["PTY reader and parser thread"]
  Parser -->|"Update under lock"| Grid["Shared Term grid"]
  Grid -->|"Try to copy visible cells"| Snapshot["Snapshot of styled runs"]
  Snapshot -->|"Shape and cache text"| Rows["Terminal::paint_state"]
  Rows -->|"Pass shaped rows"| Element["TerminalElement"]
  Element -->|"Paint backgrounds, cursor, and text"| Window["Viewer window"]
```

`Screen::snapshot` in
[screen.rs](../../crates/ev-view-terminal/src/screen.rs) tries to copy visible
cells without waiting for the parser's lock. It groups adjacent cells with
the same resolved style into runs. If the lock is busy, the viewer draws the
previous snapshot and schedules another attempt on the next frame.
After a successful snapshot, `Terminal::paint_state` reuses the shaped rows
until a change, such as new output, scrolling, a selection change, or
resizing, requires another snapshot.

`Terminal::paint_state` shapes these runs and caches them by text, style, and
font size, dropping cache entries the current frame does not use.
[element.rs](../../crates/ev-view-terminal/src/element.rs) paints each run's
non-default background, then the cursor, then the text. Bold, italic,
underline, strikethrough, inverse colors, and selection reach the display.

The pane uses `theme::MONO` at 13 px with an 18 px line height. `measure` in
[element.rs](../../crates/ev-view-terminal/src/element.rs) takes the font's
advance for `M` as the cell width, falling back to 8 px if measurement fails.
Resizing the pane fits the grid to the available space and reports its new
size to a running shell.

Scrollback retains up to 5,000 lines above the screen, fixed by `HISTORY` in
[screen.rs](../../crates/ev-view-terminal/src/screen.rs). The scroll wheel
moves through those lines and clears any selection. The next keystroke that
the terminal encodes returns to the live screen.

## Replies to programs

Besides drawing, the terminal answers requests that programs write as
escape sequences.

`Proxy` in [screen.rs](../../crates/ev-view-terminal/src/screen.rs) converts
parser events into `Signal` values (defined in
[pty.rs](../../crates/ev-view-terminal/src/pty.rs)) and sends them on a
channel that holds 64 signals. A viewer task drains batches and calls
`Terminal::apply` in
[lib.rs](../../crates/ev-view-terminal/src/lib.rs) to update titles, record
exits, and send replies back to the PTY. Cursor-position and device-attribute
queries need these replies so the requesting program can continue. When the
channel is full, a redraw request or title change may be dropped; replies,
color queries, exits, and clipboard writes wait for room instead. Dropping
a redraw request does not remove parsed output from the shared grid.

Programs can set the system clipboard with the Operating System Command
(OSC) 52 escape sequence. Requests to read the clipboard receive no answer.
Queries for one of the 256 indexed colors (OSC 4) are answered from the
viewer's palette through `palette::rgb_of` in
[palette.rs](../../crates/ev-view-terminal/src/palette.rs).

## Keys and pasted text

The keymap handles keyboard events before the grid receives them. Bindings
in [actions.rs](../../crates/ev-view-terminal/src/actions.rs) give Cmd-C and
Cmd-Shift-C to copy, and Cmd-V to paste. Ctrl-C reaches the shell as `0x03`.
The global Ctrl-W and Cmd-Shift-C bindings use the `!Terminal` predicate, so
they do not close the tab or toggle [Changes](panels.md#changes-and-diffs),
the session's diff pane, while a terminal has focus. Ctrl-W reaches the
shell; Cmd-Shift-C copies the selection.

[keys.rs](../../crates/ev-view-terminal/src/keys.rs) encodes unmodified
printable text as itself. For printable text without Ctrl, Option adds an
escape prefix; Ctrl letters map to control characters. Cursor, paging, and
function keys use escape sequences:

- Unmodified arrows and Home and End use `ESC [` sequences, switching to
  `ESC O` when the program enables application cursor mode.
- Modified arrows and Home and End keep the `ESC [1;N` form, where `N`
  encodes the modifiers.
- Insert, Delete, Page-Up, Page-Down, and F5 through F12 use `ESC [` forms.
  Unmodified F1 through F4 use `ESC O P` through `ESC O S` in every mode;
  their modified forms use `ESC [`.

Pasting removes Escape (`U+001B`) and the Control Sequence Introducer
(`U+009B`). When the program enables bracketed paste, the terminal surrounds
the text with paste markers; removing those characters prevents pasted text
from ending the bracket early. Other control characters and newlines pass
through unchanged. Without bracketed paste, a pasted newline can execute a
shell command. `Screen::paste` in
[screen.rs](../../crates/ev-view-terminal/src/screen.rs) implements this
behavior.

Text that the platform resolves without a key event, such as an input
method's committed text or a composed character, reaches the shell through
`EntityInputHandler` in
[lib.rs](../../crates/ev-view-terminal/src/lib.rs). The terminal does not draw
composition text before it commits.

## Limitations

- The terminal has no search, clickable hyperlinks, or mouse reporting.
  Dragging selects text even when a program requests mouse input.
- The terminal does not support the kitty keyboard protocol. The parser
  ignores its requests and does not answer its query. Keyboard input uses
  legacy sequences.
- Program color overrides such as OSC 4 and OSC 10 do not change the
  rendered grid. It resolves colors from the viewer's palette.
- Foreground, background, and cursor color queries (OSC 10, 11, and 12) are
  all answered with the theme's accent color, which differs from the
  foreground and background the grid renders. A program that picks a light
  or dark scheme from OSC 11 receives the wrong color. This is a bug.
- A wide glyph occupies two grid cells, but a shaped run can mix wide and
  narrow characters. Alignment depends on fallback-font advances, which
  CoreText, the macOS text layout library, does not guarantee will match
  those cell widths.

The input and rendering paths are in
[element.rs](../../crates/ev-view-terminal/src/element.rs),
[keys.rs](../../crates/ev-view-terminal/src/keys.rs), and
[palette.rs](../../crates/ev-view-terminal/src/palette.rs).

## Testing it

Run the terminal crate's tests from the repository root:

```sh
cargo test -p ev-view-terminal
```

`Screen::feed` drives the parser without starting a shell. Tests in
[screen.rs](../../crates/ev-view-terminal/src/screen.rs) cover text order,
styled runs, wide glyphs, cursor state, the alternate screen, scrollback,
selection text, paste bracketing, and resizing.
[keys.rs](../../crates/ev-view-terminal/src/keys.rs) tests key encoding;
[palette.rs](../../crates/ev-view-terminal/src/palette.rs) checks the ends of
the color cube and grayscale ramp.

[element.rs](../../crates/ev-view-terminal/src/element.rs) tests cursor
placement. A headless test in
[lib.rs](../../crates/ev-view-terminal/src/lib.rs) verifies that a contended
snapshot retries without more terminal output. In the viewer,
[workbench.rs](../../crates/ev-view/src/root/workbench.rs) tests that saved
layouts exclude terminals, and
[tests.rs](../../crates/ev-view/src/root/tabs/tests.rs) tests that closing a
terminal returns keyboard focus to the session. Run `make view-test` for the
complete viewer test suite; [Development](development.md) covers its setup.
The PTY module has no tests of its own. These tests do not verify a live
shell or native font alignment.

## Pitfalls and invariants

- Treat the terminal as local access to the viewer's machine, regardless of
  the session machine named in its status line or environment.
- A terminal tab is not saved with the workbench. Reopening the viewer does
  not restore its shell; Ctrl-Backtick opens a new terminal.
- A shell exit with any numeric status closes its terminal tab. This includes
  Ctrl-D after Ctrl-C, when the shell can return status 130. Signal terminations
  keep the grid's last contents, with the outcome in the bottom status line.
  Ctrl-Backtick selects another live terminal in the column or starts a fresh
  one; it does not restart the exited process.
