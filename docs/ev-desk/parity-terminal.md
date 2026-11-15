# Parity: terminal

The interactive shell tab next to a session. How to read the columns is
in [Parity](parity.md). Paths are relative to `crates/`.

Nothing of the terminal exists in the new tree: no terminal model, no
screen replica, no attach request in `ev-live`, no terminal tab. The
architecture page names the terminal as a retained model that the UI
thread edits, not as a surface. The server side (the PTY, the limits,
the colors it keeps) is unchanged and is not part of this rewrite; the
rows below are about the viewer that must attach to it. Only the key
bindings and the `EV_VIEW_THEME` variable exist.

## Open, close, restore

| Scenario | Old behavior | New | Test | Capture | Notes |
| --- | --- | --- | --- | --- | --- |
| Ctrl-` with a session open opens a terminal tab in the session's column and directory and takes the keyboard | [Terminal](../ev-view/terminal.md) | Missing | None | None | The binding is in the catalog |
| `exit` ends the shell and closes the tab | [Terminal](../ev-view/terminal.md) | Missing | None | None | |
| The viewer asks the server that owns the session to start the shell and shows that shell's screen; it opens no SSH connection | [Terminal: Where the shell runs](../ev-view/terminal.md#where-the-shell-runs) | Missing | None | None | |
| The shell runs on the server's host as the server's user, with the server's full access, not bound by the permission mode | [Terminal: Where the shell runs](../ev-view/terminal.md#where-the-shell-runs) | Missing | None | None | Server behavior; the old warning must stay |
| The session's directory must exist; there is no fallback and the terminal fails to start | [Terminal: Where the shell runs](../ev-view/terminal.md#where-the-shell-runs) | Missing | None | None | |
| The server starts `$SHELL -l` (or `/bin/sh -l`) with `TERM`, `COLORTERM`, `TERM_PROGRAM`, `TERM_PROGRAM_VERSION`, `EV_TERM`, `EV_SESSION` | [Terminal: Where the shell runs](../ev-view/terminal.md#where-the-shell-runs) | Missing | None | None | Server behavior |
| The status line shows the server's name and directory (`mac · /Users/you/project`), `connecting` until the server answers | [Terminal: Where the shell runs](../ev-view/terminal.md#where-the-shell-runs) | Missing | None | None | |
| Open Terminal shows the live terminal of the focused column or starts one; New Terminal (Cmd-T) starts another in the same column | [Terminal: Open and close](../ev-view/terminal.md#open-and-close) | Missing | unit: `ev-desk/src/shortcuts/tests.rs` `the_defaults_are_the_documented_table` | None | Only the bindings |
| With no session open the viewer reports `No session open`; a closed session takes no new terminal | [Terminal: Open and close](../ev-view/terminal.md#open-and-close) | Missing | None | None | |
| The tab's title is the title the running program sets, or the start directory's name | [Terminal: Open and close](../ev-view/terminal.md#open-and-close) | Missing | None | None | |
| Closing removes the tab at once and ends the shell in the background (SIGHUP, SIGTERM, SIGKILL) | [Terminal: Open and close](../ev-view/terminal.md#open-and-close) | Missing | None | None | |
| One transient close failure is retried; if it still fails the viewer reports `Terminal close uncertain` and restores the tab in the background without moving focus | [Terminal: Open and close](../ev-view/terminal.md#open-and-close) | Missing | None | None | |
| Until the server answers the terminal ID stays in the saved workbench; restoration never starts a replacement shell | [Terminal: Open and close](../ev-view/terminal.md#open-and-close) | Missing | unit: `ev-desk/src/record/workbench/tests.rs` `unknown_tabs_and_fields_survive` | None | The record keeps terminal tabs |

## Keys, selection, scrolling

| Scenario | Old behavior | New | Test | Capture | Notes |
| --- | --- | --- | --- | --- | --- |
| Every key goes to the shell unless it uses Command; Ctrl-C interrupts, Ctrl-W deletes a word, Option acts as Meta | [Terminal: Keys, selection, and scrolling](../ev-view/terminal.md#keys-selection-and-scrolling) | Missing | None | None | |
| The viewer sends key names, not bytes; the server encodes them for the program's mode | [Terminal: Keys, selection, and scrolling](../ev-view/terminal.md#keys-selection-and-scrolling) | Missing | None | None | |
| Cmd-C or Cmd-Shift-C copies the selection; Cmd-V pastes | [Terminal: Keys, selection, and scrolling](../ev-view/terminal.md#keys-selection-and-scrolling) | Missing | None | None | |
| In a terminal Cmd-Shift-C copies and does not open Changes; Ctrl-W goes to the shell | [Commands: Fixed keys](../ev-view/commands.md#fixed-keys) | Implemented (`ev-desk/src/shortcuts/catalog.rs`, `Scope::OutsideTerminal`) | unit: `shortcuts/tests.rs` `scope_decides_where_a_key_applies` | None | The scope rule only; there is no terminal |
| A left-button drag selects text | [Terminal: Keys, selection, and scrolling](../ev-view/terminal.md#keys-selection-and-scrolling) | Missing | None | None | |
| The wheel or trackpad moves through the scrollback; any key or typed text returns to the live screen and then sends | [Terminal: Keys, selection, and scrolling](../ev-view/terminal.md#keys-selection-and-scrolling) | Missing | None | None | |
| A paste is wrapped in bracketed-paste markers when the program asked; the server strips escape characters | [Terminal: Keys, selection, and scrolling](../ev-view/terminal.md#keys-selection-and-scrolling) | Missing | None | None | |
| Text composed with an input method is sent when committed; the composition preview is not drawn in the grid | [Terminal: Keys, selection, and scrolling](../ev-view/terminal.md#keys-selection-and-scrolling) | Missing | None | None | The text field handles composition; the terminal is not built |

## Lifetime and attachment

| Scenario | Old behavior | New | Test | Capture | Notes |
| --- | --- | --- | --- | --- | --- |
| Closing the window or quitting leaves the shell running on the server | [Terminal: What happens when the viewer or the session closes](../ev-view/terminal.md#what-happens-when-the-viewer-or-the-session-closes) | Missing | None | None | |
| A restored tab attaches to the same terminal by its ID; the viewer never starts a replacement | [Terminal: What happens when the viewer or the session closes](../ev-view/terminal.md#what-happens-when-the-viewer-or-the-session-closes) | Missing | None | None | |
| A dropped connection shows the error and a "Reconnect" control | [Terminal: What happens when the viewer or the session closes](../ev-view/terminal.md#what-happens-when-the-viewer-or-the-session-closes) | Missing | None | None | |
| A shell that exits with a status (`exit`, Ctrl-D) closes the tab at once | [Terminal: What happens when the viewer or the session closes](../ev-view/terminal.md#what-happens-when-the-viewer-or-the-session-closes) | Missing | None | None | |
| A shell that dies on a signal keeps its last screen and shows `exited on a signal` | [Terminal: What happens when the viewer or the session closes](../ev-view/terminal.md#what-happens-when-the-viewer-or-the-session-closes) | Missing | None | None | |
| Archiving or deleting the session closes its terminals | [Terminal: What happens when the viewer or the session closes](../ev-view/terminal.md#what-happens-when-the-viewer-or-the-session-closes) | Missing | None | None | |
| After a server restart the tab reports `terminal no longer exists; the server may have restarted; no replacement was created` | [Terminal: What happens when the viewer or the session closes](../ev-view/terminal.md#what-happens-when-the-viewer-or-the-session-closes) | Missing | None | None | |
| Terminal output is not in the journal; the agent does not see it | [Terminal: What happens when the viewer or the session closes](../ev-view/terminal.md#what-happens-when-the-viewer-or-the-session-closes) | Missing | None | None | Server behavior |
| One viewer controls a terminal at a time; a second viewer takes control and the earlier input is refused | [Terminal: What happens when the viewer or the session closes](../ev-view/terminal.md#what-happens-when-the-viewer-or-the-session-closes) | Missing | None | None | |

## Colors and limits

| Scenario | Old behavior | New | Test | Capture | Notes |
| --- | --- | --- | --- | --- | --- |
| The terminal uses light or dark colors with the viewer's appearance; `EV_VIEW_THEME` applies | [Terminal: Light and dark colors](../ev-view/terminal.md#light-and-dark-colors) | Model only (`ev-desk/src/paths.rs`, `Env.theme`) | unit: `paths.rs` `theme_sounds_and_dictation` | None | The variable is parsed; no theme uses it |
| A system appearance change recolors each terminal this viewer controls at once, keeping the shell, scrollback, selection and position | [Terminal: Light and dark colors](../ev-view/terminal.md#light-and-dark-colors) | Missing | None | None | |
| An errored or ended tab keeps its colors until it attaches again | [Terminal: Light and dark colors](../ev-view/terminal.md#light-and-dark-colors) | Missing | None | None | |
| The viewer sends its appearance at create or attach; the server answers OSC 10, 11 and 4 with the shown colors | [Terminal: Light and dark colors](../ev-view/terminal.md#light-and-dark-colors) | Missing | None | None | |
| Default foreground, background, cursor and ANSI 0 to 15 follow the appearance; the 256-color cube, program-set and RGB colors do not | [Terminal: Light and dark colors](../ev-view/terminal.md#light-and-dark-colors) | Missing | None | None | |
| Light ANSI colors 0 to 14 have a contrast of at least 4.5:1 on the light background | [Terminal: Light and dark colors](../ev-view/terminal.md#light-and-dark-colors) | Missing | None | None | |
| If a second viewer takes control the terminal uses its appearance; the first viewer's change is ignored; an older server is always dark | [Terminal: Light and dark colors](../ev-view/terminal.md#light-and-dark-colors) | Missing | None | None | |
| At most 32 terminals per server and 128 viewer attachments; at the limit `terminal resource limit reached`; an exited shell gives up its place | [Terminal: Limits](../ev-view/terminal.md#limits) | Missing | None | None | Server limits |
| Scrollback keeps 5000 rows; the grid is 2 to 500 columns, 1 to 200 rows, at most 50,000 cells; it starts at 80 x 24 | [Terminal: Limits](../ev-view/terminal.md#limits) | Missing | None | None | |
| One paste or text input, and one composition, is at most 64 KiB | [Terminal: Limits](../ev-view/terminal.md#limits) | Missing | None | None | |
| The grid follows the tab's size; the viewer tells the shell when columns or rows change | [Terminal: Limits](../ev-view/terminal.md#limits) | Missing | None | None | |
| Input errors show in red on the status line; `Terminal not ready or disconnected; input was not sent. Wait for attachment or reconnect.` | [Terminal: Limits](../ev-view/terminal.md#limits) | Missing | None | None | |
