# Parity: terminal

The interactive shell tab next to a session. How to read the columns is
in [Parity](parity.md). Paths are relative to `crates/`.

The terminal tab is built: `ev-live` opens, attaches, closes and streams
terminals, `ev-ui` draws the grid, and `ev-desk/src/term_tabs.rs` is the
tab. The server side (the PTY, the limits, the colors it keeps) is
unchanged; the rows below are about the viewer that attaches to it. Not
done: the tab strip does not scroll, the wheel and bracketed paste are
not driven through the tab, and archiving a session is not followed.

## Open, close, restore

| Scenario | Old behavior | New | Test | Capture | Notes |
| --- | --- | --- | --- | --- | --- |
| Ctrl-` with a session open opens a terminal tab in the session's column and directory and takes the keyboard | [Terminal](../ev-view/terminal.md) | Implemented (`ev-desk/src/term_ops.rs` `open_terminal`) | interaction: `ev-desk/tests/terminal_tab.rs` `ctrl_backquote_opens_a_shell_in_the_session_and_what_is_typed_reaches_it` | None | Poses `93-terminal-colors-dark` to `98-terminal-two-light`; no paired capture with the old viewer |
| `exit` ends the shell and closes the tab | [Terminal](../ev-view/terminal.md) | Implemented | interaction: `ev-desk/tests/terminal_tab.rs` `a_shell_that_exits_with_a_status_closes_the_tab_and_a_signal_keeps_it` | None | Synthetic shell |
| The viewer asks the server that owns the session to start the shell and shows that shell's screen; it opens no SSH connection | [Terminal: Where the shell runs](../ev-view/terminal.md#where-the-shell-runs) | Implemented (`ev-live/src/terminal/client.rs`) | interaction: `ev-desk/tests/terminal_real_server.rs` `a_real_shell_survives_the_viewer_and_closing_the_tab_ends_it` | None | Real in-process server and a real `sh` |
| The shell runs on the server's host as the server's user, with the server's full access, not bound by the permission mode | [Terminal: Where the shell runs](../ev-view/terminal.md#where-the-shell-runs) | Missing | None | None | Server behavior; the old warning must stay |
| The session's directory must exist; there is no fallback and the terminal fails to start | [Terminal: Where the shell runs](../ev-view/terminal.md#where-the-shell-runs) | Missing | None | None |  |
| The server starts `$SHELL -l` (or `/bin/sh -l`) with `TERM`, `COLORTERM`, `TERM_PROGRAM`, `TERM_PROGRAM_VERSION`, `EV_TERM`, `EV_SESSION` | [Terminal: Where the shell runs](../ev-view/terminal.md#where-the-shell-runs) | Missing | None | None | Server behavior |
| The status line shows the server's name and directory (`mac · /Users/you/project`), `connecting` until the server answers | [Terminal: Where the shell runs](../ev-view/terminal.md#where-the-shell-runs) | In progress (`ev-desk/src/term_tabs.rs` `status_line`) | None | None | Shown in the poses; the `connecting` state has no test |
| Open Terminal shows the live terminal of the focused column or starts one; New Terminal (Cmd-T) starts another in the same column | [Terminal: Open and close](../ev-view/terminal.md#open-and-close) | Implemented (`ev-desk/src/keys.rs` `Action::OpenTerminal`) | interaction: `ev-desk/tests/terminal_tab.rs` `new_terminal_starts_another_shell_and_each_keeps_its_own_screen`; interaction: `ev-desk/tests/terminal_tab.rs` `the_palette_lists_the_terminal_commands_with_their_keys_and_runs_them` | None | Both are palette rows |
| With no session open the viewer reports `No session open`; a closed session takes no new terminal | [Terminal: Open and close](../ev-view/terminal.md#open-and-close) | In progress | interaction: `ev-desk/tests/terminal_tab.rs` `a_terminal_needs_a_session` | None | The closed-session refusal has no test |
| The tab's title is the title the running program sets, or the start directory's name | [Terminal: Open and close](../ev-view/terminal.md#open-and-close) | In progress | None | None | The strip shows the snapshot's title; no test |
| Closing removes the tab at once and ends the shell in the background (SIGHUP, SIGTERM, SIGKILL) | [Terminal: Open and close](../ev-view/terminal.md#open-and-close) | Implemented (`ev-desk/src/term_tabs.rs` `close`) | interaction: `ev-desk/tests/terminal_real_server.rs` `a_real_shell_survives_the_viewer_and_closing_the_tab_ends_it` | None | The tab waits for the server's answer out of the strip |
| One transient close failure is retried; if it still fails the viewer reports `Terminal close uncertain` and restores the tab in the background without moving focus | [Terminal: Open and close](../ev-view/terminal.md#open-and-close) | Implemented | interaction: `ev-desk/tests/terminal_tab.rs` `closing_the_tab_ends_the_shell_and_an_uncertain_close_restores_it_unshown` | None | The retry is in the data plane (`ev-live/tests/terminal.rs`) |
| Until the server answers the terminal ID stays in the saved workbench; restoration never starts a replacement shell | [Terminal: Open and close](../ev-view/terminal.md#open-and-close) | Implemented (`ev-desk/src/persist.rs`) | interaction: `ev-desk/tests/terminal_restore.rs` `closing_the_tab_ends_the_shell_and_forgets_the_id_once_the_server_answered`; interaction: `ev-desk/tests/terminal_restore.rs` `the_workbench_keeps_the_old_shape_and_the_fields_it_does_not_know` | None | The old viewer itself was not run on the file |

## Keys, selection, scrolling

| Scenario | Old behavior | New | Test | Capture | Notes |
| --- | --- | --- | --- | --- | --- |
| Every key goes to the shell unless it uses Command; Ctrl-C interrupts, Ctrl-W deletes a word, Option acts as Meta | [Terminal: Keys, selection, and scrolling](../ev-view/terminal.md#keys-selection-and-scrolling) | In progress (`ev-ui/src/grid/view.rs`) | interaction: `ev-desk/tests/terminal_tab.rs` `ctrl_backquote_opens_a_shell_in_the_session_and_what_is_typed_reaches_it` | None | Text and Enter are driven; Ctrl and Option combinations are not |
| The viewer sends key names, not bytes; the server encodes them for the program's mode | [Terminal: Keys, selection, and scrolling](../ev-view/terminal.md#keys-selection-and-scrolling) | Implemented (`ev-live/src/terminal/handle.rs`) | data: `ev-live/tests/terminal.rs` `input_reaches_the_server_in_the_order_it_was_given` | None |  |
| Cmd-C or Cmd-Shift-C copies the selection; Cmd-V pastes | [Terminal: Keys, selection, and scrolling](../ev-view/terminal.md#keys-selection-and-scrolling) | In progress (`ev-ui/src/grid/view.rs`) | toolkit: `ev-desk/tests/terminal_grid.rs` `a_drag_over_the_screen_and_command_c_copy_what_the_shell_printed` | None | Tested on the demo window, not in the tab |
| In a terminal Cmd-Shift-C copies and does not open Changes; Ctrl-W goes to the shell | [Commands: Fixed keys](../ev-view/commands.md#fixed-keys) | Implemented (`ev-desk/src/shortcuts/catalog.rs`, `Scope::OutsideTerminal`) | unit: `shortcuts/tests.rs` `scope_decides_where_a_key_applies` | None | The scope rule only; there is no terminal |
| A left-button drag selects text | [Terminal: Keys, selection, and scrolling](../ev-view/terminal.md#keys-selection-and-scrolling) | In progress (`ev-ui/src/grid/view.rs`) | toolkit: `ev-desk/tests/terminal_grid.rs` `a_drag_over_the_screen_and_command_c_copy_what_the_shell_printed` | None | Tested on the demo window, not in the tab |
| The wheel or trackpad moves through the scrollback; any key or typed text returns to the live screen and then sends | [Terminal: Keys, selection, and scrolling](../ev-view/terminal.md#keys-selection-and-scrolling) | Missing | None | None |  |
| A paste is wrapped in bracketed-paste markers when the program asked; the server strips escape characters | [Terminal: Keys, selection, and scrolling](../ev-view/terminal.md#keys-selection-and-scrolling) | Missing | None | None |  |
| Text composed with an input method is sent when committed; the composition preview is not drawn in the grid | [Terminal: Keys, selection, and scrolling](../ev-view/terminal.md#keys-selection-and-scrolling) | Missing | None | None | The text field handles composition; the terminal is not built |

## Lifetime and attachment

| Scenario | Old behavior | New | Test | Capture | Notes |
| --- | --- | --- | --- | --- | --- |
| Closing the window or quitting leaves the shell running on the server | [Terminal: What happens when the viewer or the session closes](../ev-view/terminal.md#what-happens-when-the-viewer-or-the-session-closes) | Implemented | interaction: `ev-desk/tests/terminal_restore.rs` `a_restart_attaches_the_same_shell_and_shows_what_it_retained_and_quitting_ends_nothing`; interaction: `ev-desk/tests/terminal_real_server.rs` `a_real_shell_survives_the_viewer_and_closing_the_tab_ends_it` | None |  |
| A restored tab attaches to the same terminal by its ID; the viewer never starts a replacement | [Terminal: What happens when the viewer or the session closes](../ev-view/terminal.md#what-happens-when-the-viewer-or-the-session-closes) | Implemented (`ev-desk/src/term_ops.rs` `restore_terminals`) | interaction: `ev-desk/tests/terminal_restore.rs` `a_restart_attaches_the_same_shell_and_shows_what_it_retained_and_quitting_ends_nothing` | None | A terminal that was in the background returns in the background |
| A dropped connection shows the error and a "Reconnect" control | [Terminal: What happens when the viewer or the session closes](../ev-view/terminal.md#what-happens-when-the-viewer-or-the-session-closes) | Implemented | interaction: `ev-desk/tests/terminal_tab.rs` `a_lost_connection_is_said_in_the_tab_and_reconnect_attaches_the_same_terminal` | None | Pose `96-terminal-gone-dark` shows the error line and Reconnect |
| A shell that exits with a status (`exit`, Ctrl-D) closes the tab at once | [Terminal: What happens when the viewer or the session closes](../ev-view/terminal.md#what-happens-when-the-viewer-or-the-session-closes) | Implemented | interaction: `ev-desk/tests/terminal_tab.rs` `a_shell_that_exits_with_a_status_closes_the_tab_and_a_signal_keeps_it` | None |  |
| A shell that dies on a signal keeps its last screen and shows `exited on a signal` | [Terminal: What happens when the viewer or the session closes](../ev-view/terminal.md#what-happens-when-the-viewer-or-the-session-closes) | Implemented | interaction: `ev-desk/tests/terminal_tab.rs` `a_shell_that_exits_with_a_status_closes_the_tab_and_a_signal_keeps_it` | None | Pose `97-terminal-signal-dark` |
| Archiving or deleting the session closes its terminals | [Terminal: What happens when the viewer or the session closes](../ev-view/terminal.md#what-happens-when-the-viewer-or-the-session-closes) | Missing | None | None |  |
| After a server restart the tab reports `terminal no longer exists; the server may have restarted; no replacement was created` | [Terminal: What happens when the viewer or the session closes](../ev-view/terminal.md#what-happens-when-the-viewer-or-the-session-closes) | Implemented | interaction: `ev-desk/tests/terminal_restore.rs` `a_terminal_the_server_lost_is_said_in_the_tab_and_never_replaced` | None | Pose `96-terminal-gone-dark` |
| Terminal output is not in the journal; the agent does not see it | [Terminal: What happens when the viewer or the session closes](../ev-view/terminal.md#what-happens-when-the-viewer-or-the-session-closes) | Missing | None | None | Server behavior |
| One viewer controls a terminal at a time; a second viewer takes control and the earlier input is refused | [Terminal: What happens when the viewer or the session closes](../ev-view/terminal.md#what-happens-when-the-viewer-or-the-session-closes) | Missing | None | None |  |

## Colors and limits

| Scenario | Old behavior | New | Test | Capture | Notes |
| --- | --- | --- | --- | --- | --- |
| The terminal uses light or dark colors with the viewer's appearance; `EV_VIEW_THEME` applies | [Terminal: Light and dark colors](../ev-view/terminal.md#light-and-dark-colors) | In progress (`ev-desk/src/term_tabs.rs`) | None | None | Pose `94-terminal-colors-light`; the pane follows the server's colors |
| A system appearance change recolors each terminal this viewer controls at once, keeping the shell, scrollback, selection and position | [Terminal: Light and dark colors](../ev-view/terminal.md#light-and-dark-colors) | In progress (`ev-desk/src/app.rs` `set_dark`) | None | None | Sent to every terminal; no test |
| An errored or ended tab keeps its colors until it attaches again | [Terminal: Light and dark colors](../ev-view/terminal.md#light-and-dark-colors) | Missing | None | None |  |
| The viewer sends its appearance at create or attach; the server answers OSC 10, 11 and 4 with the shown colors | [Terminal: Light and dark colors](../ev-view/terminal.md#light-and-dark-colors) | Missing | None | None |  |
| Default foreground, background, cursor and ANSI 0 to 15 follow the appearance; the 256-color cube, program-set and RGB colors do not | [Terminal: Light and dark colors](../ev-view/terminal.md#light-and-dark-colors) | Missing | None | None |  |
| Light ANSI colors 0 to 14 have a contrast of at least 4.5:1 on the light background | [Terminal: Light and dark colors](../ev-view/terminal.md#light-and-dark-colors) | Missing | None | None |  |
| If a second viewer takes control the terminal uses its appearance; the first viewer's change is ignored; an older server is always dark | [Terminal: Light and dark colors](../ev-view/terminal.md#light-and-dark-colors) | Missing | None | None |  |
| At most 32 terminals per server and 128 viewer attachments; at the limit `terminal resource limit reached`; an exited shell gives up its place | [Terminal: Limits](../ev-view/terminal.md#limits) | Missing | None | None | Server limits |
| Scrollback keeps 5000 rows; the grid is 2 to 500 columns, 1 to 200 rows, at most 50,000 cells; it starts at 80 x 24 | [Terminal: Limits](../ev-view/terminal.md#limits) | Missing | None | None |  |
| One paste or text input, and one composition, is at most 64 KiB | [Terminal: Limits](../ev-view/terminal.md#limits) | Missing | None | None |  |
| The grid follows the tab's size; the viewer tells the shell when columns or rows change | [Terminal: Limits](../ev-view/terminal.md#limits) | Implemented (`ev-desk/src/term_tabs.rs`) | interaction: `ev-desk/tests/terminal_tab.rs` `the_grids_size_reaches_the_shell` | None |  |
| Input errors show in red on the status line; `Terminal not ready or disconnected; input was not sent. Wait for attachment or reconnect.` | [Terminal: Limits](../ev-view/terminal.md#limits) | In progress | None | None | The note and the refused-input line are drawn; no test |
