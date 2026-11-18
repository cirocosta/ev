# Terminal

A terminal tab is an interactive shell that opens next to a session in the
ev viewer. Use it to look at the session's directory yourself: run a build,
check `git status`, or try a command before you ask the agent to run it.

With a session open, press `` ctrl-` ``. A terminal tab opens in the same
column as the session, in the session's working directory, and takes the
keyboard. Type `exit` to end the shell and close the tab.

**The shell runs with the full access of the account that runs the ev
server. It is not sandboxed, and it is not bound by the session's
permission mode.**

## Where the shell runs

The viewer does not start a shell on your Mac. It asks the ev server that
owns the session to start one, and then shows that shell's screen.

```mermaid
flowchart LR
    V["Viewer: draws rows, sends keys"] <-->|"WebSocket"| S["ev server of the session"]
    S -->|"owns the PTY"| P["Login shell in the session directory"]
```

A PTY (pseudo-terminal) is the operating system device that connects a
shell to a terminal. The server owns it, so the shell keeps running when
the viewer disconnects.

| Session lives on | The shell runs |
| --- | --- |
| The local server | On your machine, as the server's user |
| A remote server | On that remote host, as that server's user. The viewer opens no SSH connection of its own |

The shell is always a process on the server's host. It does not start
inside a pod or on another machine that the session's tools use; see
[Remote work](../remote.md) for those. For a pod session, the directory
is the session's volume on the server's host, which holds the pod's files
as the server last copied them back, not the pod's live workspace. For a
shell inside the pod, use `ev pod SESSION_ID`.

The session's directory must exist on the server's host: there is no
fallback to a home directory, and the terminal fails to start when the
directory is missing.

The server starts `$SHELL -l` (a login shell), or `/bin/sh -l` when
`SHELL` is not set, with the server's environment plus:

| Variable | Value |
| --- | --- |
| `TERM` | `xterm-256color` |
| `COLORTERM` | `truecolor` |
| `TERM_PROGRAM` | `ev` |
| `TERM_PROGRAM_VERSION` | The server's version |
| `EV_TERM` | `1` |
| `EV_SESSION` | The session ID |

The status line at the bottom of the tab shows the server's name and the
directory, for example `mac · /Users/you/project`. It reads `connecting`
in place of the directory until the server answers.

## Open and close

| Action | Default key | Result |
| --- | --- | --- |
| Open Terminal | `` ctrl-` `` | Shows the live terminal of the focused column, or starts one when the column has none |
| New Terminal | `cmd-t` | Starts another terminal in the same column |

Both are entries in the shortcut catalog; see [Commands](commands.md) to
rebind them. A terminal belongs to a session, so with no session open the
viewer reports `No session open`. A closed (archived) session takes no new
terminal.

The tab's title is the title the running program sets, or the name of the
start directory.

Closing removes the tab immediately and ends the shell in the background.
The server signals the shell's process
group and the foreground process group with `SIGHUP`, then `SIGTERM`, then
`SIGKILL`. The viewer retries one transient failure. If closing still fails,
it reports `Terminal close uncertain` and restores the tab in the background
without moving keyboard focus; close it again to retry the same terminal ID.
Until the server answers, that ID stays in the saved workbench. Quitting
during an uncertain close can therefore restore the tab on restart, even if
the shell has since ended. Restoration never starts a replacement shell.

## Keys, selection, and scrolling

In live input, every key goes to the shell unless it uses Command. `ctrl-c` interrupts
the program, `ctrl-w` deletes a word, and Option acts as Meta. The viewer
sends key names, not bytes: the server encodes them for the mode the
running program selected, such as application cursor keys.

| Key or gesture | Effect |
| --- | --- |
| `cmd-c` or `cmd-shift-c` | Copy the selection |
| `cmd-v` | Paste the clipboard text |
| Drag with the left button | Select text |
| Scroll wheel or trackpad | Move through the scrollback |
| `cmd-shift-y` | Toggle Browse Scrollback in the focused terminal |
| Any key or typed text in live input | Return to the live screen, then send the input |

Use **Browse Scrollback** in the terminal footer to read output with Vim
motions. The footer displays `cmd-shift-y` when no other shortcut uses it.
`Esc` returns to live input. Mouse selection and Command-copy work while you
browse.

| Browse key | Effect |
| --- | --- |
| `ctrl-y` / `ctrl-e` | Scroll one row toward older / newer output |
| `ctrl-u` / `ctrl-d` | Scroll half a page toward older / newer output |
| `ctrl-b` / `ctrl-f` | Scroll a page toward older / newer output |
| `gg` / `G` | Go to the oldest / newest retained output |
| `{` / `}` | Jump to the previous / next block separated by empty lines |

A paste is wrapped in bracketed-paste markers when the program asked for
them, and the server removes escape characters from pasted text first.
While a terminal has focus, `cmd-shift-c` copies and does not open the
Changes tab.

Text you compose with an input method (for example an accented letter or
Japanese text) is sent when you commit it. The composition preview is not
drawn in the grid.

## What happens when the viewer or the session closes

| Event | The shell |
| --- | --- |
| You close the window or quit the viewer | Keeps running on the server. Output continues with no viewer attached |
| You reopen the viewer | The restored tab attaches to the same terminal by its ID. The viewer never starts a replacement |
| The connection drops | The tab shows the error and a **Reconnect** control |
| The shell exits with a status (`exit`, `ctrl-d`) | The tab closes at once |
| The shell dies on a signal | The tab keeps its last screen and shows `exited on a signal` |
| You archive or delete the session | The server closes the session's terminals |
| The server stops or restarts | The shell ends. The tab reports `terminal no longer exists; the server may have restarted; no replacement was created` |

Terminal output is not part of the session's journal. The agent does not
see what you type or what the shell prints, and nothing of it survives a
server restart.

One viewer controls a terminal at a time. When a second viewer attaches to
the same terminal, it takes control, and input from the earlier attachment
is refused.

## Light and dark colors

The terminal uses the viewer's appearance: light colors when the viewer
is light, dark colors when it is dark. `EV_VIEW_THEME` applies to the
terminal in the same way it applies to the rest of the viewer. When the
system appearance changes, each terminal that this viewer controls
changes its colors at once. The shell does not restart, and the
scrollback, selection, and scroll position stay the same. A tab that
shows an error or an ended shell keeps its colors until it attaches
again.

The server keeps the colors, not the viewer. A program that asks the
terminal for its foreground, background, or an ANSI color (OSC 10, 11,
and 4) gets the color that the tab shows. The viewer sends its
appearance when it creates or attaches to a terminal, so the login
shell gets the correct answer when it starts.

| Color | Follows the appearance |
| --- | --- |
| Default foreground, background, and cursor | Yes |
| ANSI colors 0 to 15 | Yes |
| The 256-color cube and gray ramp (16 to 255) | No |
| Colors that a program sets with an escape sequence | No: the program's color stays until the program resets it, and the reset returns to the current appearance |
| Explicit RGB text colors | No |

The light ANSI colors come from the viewer's light theme. Colors 0 to 14
have a contrast of at least 4.5:1 on the light background. Bright white
(15) is a light gray that is less visible than the other colors.

The viewer that controls the terminal sets its colors. If a second
viewer takes control, the terminal uses the second viewer's appearance.
A change from the first viewer, which lost control, is ignored. A
program that keeps its own copy of the colors (some full-screen
programs read them only when they start) changes only after it starts
again. A server that is older than the viewer always uses dark colors.

## Limits

| Limit | Value |
| --- | --- |
| Terminals per server (starting, running, or closing) | 32 |
| Viewer attachments per server, across all terminals | 128 |
| Scrollback kept | 5000 rows |
| Grid size | 2 to 500 columns, 1 to 200 rows, at most 50,000 cells |
| Starting size, before the tab measures itself | 80 x 24 |
| One paste or text input | 64 KiB |
| One input-method composition | 64 KiB |

At the terminal limit the server reports `terminal resource limit
reached`. A terminal whose shell already exited gives up its place to a
new one. The grid follows the size of the tab: the viewer tells the shell
each time the number of columns or rows changes.

Input errors appear in red on the status line. `Terminal not ready or
disconnected; input was not sent. Wait for attachment or reconnect.` means
the viewer has no live connection yet; nothing you typed reached the
shell.

## For contributors

- [lib.rs](https://github.com/cirocosta/ev/blob/144c5067db7de602f8f910b010565f7d159c3669/crates/ev-view-terminal/src/lib.rs): the `Terminal`
  entity. It turns keys, text, pastes, and resizes into `Intent` values
  and holds the local selection and scroll position.
- [screen.rs](https://github.com/cirocosta/ev/blob/144c5067db7de602f8f910b010565f7d159c3669/crates/ev-view-terminal/src/screen.rs): the viewer's
  replica of the server's screen, built from row updates.
- [element.rs](https://github.com/cirocosta/ev/blob/144c5067db7de602f8f910b010565f7d159c3669/crates/ev-view-terminal/src/element.rs): painting
  and mouse handling.
- [actions.rs](https://github.com/cirocosta/ev/blob/144c5067db7de602f8f910b010565f7d159c3669/crates/ev-view-terminal/src/actions.rs): the copy and
  paste bindings of the `Terminal` key context.
- [root/terminal.rs](https://github.com/cirocosta/ev/blob/144c5067db7de602f8f910b010565f7d159c3669/crates/ev-view/src/root/terminal.rs): how the
  viewer creates, attaches, restores, and closes terminals, and the tab
  body with its status line.
- [terminal.rs](../../crates/ev-protocol/src/terminal.rs): the wire types
  and limits shared by viewer and server.
- [terminal.rs](../../crates/ev-server/src/terminal.rs),
  [owner.rs](../../crates/ev-server/src/terminal/owner.rs), and
  [pty.rs](../../crates/ev-server/src/terminal/pty.rs): the server's
  registry, the thread that owns one PTY, and the shell process.
- [projection.rs](../../crates/ev-server/src/terminal/projection.rs):
  the rows and palette the server sends, and the light and dark default
  colors. The light colors repeat roles of the viewer's light theme in
  [theme.rs](https://github.com/cirocosta/ev/blob/144c5067db7de602f8f910b010565f7d159c3669/crates/ev-view-ui/src/theme.rs); the server cannot
  depend on that crate, so change both together.

The session feed also shows the agent's own shell commands as cards. Those
are a different component,
[terminal.rs](https://github.com/cirocosta/ev/blob/144c5067db7de602f8f910b010565f7d159c3669/crates/ev-view/src/terminal.rs); see [Feed](feed.md).
