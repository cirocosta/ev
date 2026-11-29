# Commands

The viewer has three ways to run a command without the mouse. An action is
a named operation of the app, such as Close Tab, that a key binding or a
menu item runs. The palette (Cmd-K) searches sessions, actions, commands,
machines, and files in one list. A slash command is a line that starts
with `/` in a session's message box and acts on that session.

The smallest examples: press Cmd-K, type part of a session's title, and
press Enter to open it. Or type `/stop` in the message box and press Enter
to stop the running turn.

Key names on this page use the form the viewer shows, such as
Cmd-Shift-C. Alt is the Option key.

## Application shortcuts

You can change every binding in this table; see
[Change a shortcut](#change-a-shortcut). The ID is the key of the binding
in the shortcuts file. These bindings work wherever the focus is.

| Action | Default | ID |
| --- | --- | --- |
| Quit | Cmd-Q | `app.quit` |
| Open Settings | Cmd-, | `app.settings` |
| Open Palette | Cmd-K | `app.palette` |
| Open File | Cmd-P | `app.files` |
| New Session | Cmd-N | `app.new_session` |
| New Directory Session | Cmd-Shift-N | `app.new_directory` |
| Next Session Needing You | Cmd-J | `app.next` |
| Close Tab | Cmd-W | `app.close_tab` |
| Reopen Closed Tab | Cmd-Shift-T | `app.reopen_tab` |
| Recovery Drafts | Cmd-Alt-Shift-R | `app.recovery_drafts` |
| Minimize | Cmd-M | `app.minimize` |
| Toggle Sidebar | Cmd-B | `app.sidebar` |
| Toggle Details | Cmd-R | `app.inspector` |
| Toggle Files | Cmd-E | `app.explorer` |
| Open Changes | Cmd-Shift-C | `app.changes` |
| Open Preview | Cmd-Shift-V | `app.file_preview` |
| Open Terminal | Ctrl-` | `app.terminal` |
| New Terminal | Cmd-T | `app.new_terminal` |
| Move Tab Left | Cmd-Alt-Shift-Left | `app.move_tab_left` |
| Move Tab Right | Cmd-Alt-Shift-Right | `app.move_tab_right` |
| Move Session Beside | Cmd-Alt-Right | `app.move_beside` |
| Move Tab Beside | Cmd-Alt-Up | `app.promote_surface` |
| Move Tab to Next Column | Cmd-Ctrl-Alt-Right | `app.move_next_column` |
| Move Tab to Previous Column | Cmd-Ctrl-Alt-Left | `app.move_previous_column` |
| Focus Next Pane | Cmd-Alt-] | `app.next_pane` |
| Focus Previous Pane | Cmd-Alt-[ | `app.previous_pane` |
| Widen Pane | Cmd-Alt-= | `app.widen_pane` |
| Narrow Pane | Cmd-Alt-- | `app.narrow_pane` |
| Swap Panes | Cmd-Alt-S | `app.swap_companion` |
| Merge Pane | Cmd-Alt-Down | `app.collapse_auxiliary` |
| Merge Pane (Keep Tabs) | Cmd-Alt-W | `app.close_column` |
| Start or End Voice | none | `app.voice` |
| Focus Message Box | none | `app.focus_composer` |
| Show Turn Prompt | none | `app.turn_prompt` |

These toggles act on the session in focus:

- **Toggle Files** opens the workspace tree to the right of the
  conversation. **Toggle Details** opens the session's Details there.
  Each shortcut returns focus to the conversation when its view already
  has focus.
- **Open Changes** opens or focuses Git review for the session's
  workspace. `/changes` does the same. While a terminal has focus,
  Cmd-Shift-C copies.
- **Open Preview** opens or focuses the separate preview tab for a Markdown
  editor. From the preview, the shortcut returns to the editor. For any
  other file it does nothing.

[Workspace](workspace.md) explains the tab and pane actions,
[Panels](panels.md) the inspector and Changes, and
[Documents](documents.md) the file tab. **Start or End Voice** and
**Focus Message Box** have no default key; run them from the **View** and
**Go** menus, from the palette, or give them a key.

## Message box shortcuts

These apply only while the message box of a session has focus.
[Composer](composer.md) explains sending and queueing. The four basic
message keys are fixed; only Edit Message in Editor can be rebound.
Overrides saved for the retired basic-message IDs are ignored on load and
omitted on the next save, like other retired shortcut IDs.

| Action | Key | Configurable ID |
| --- | --- | --- |
| Send Message | Enter | fixed |
| Queue Message | Cmd-Enter | fixed |
| Insert Newline | Shift-Enter | fixed |
| Stop Turn | Esc | fixed |
| Edit Message in Editor | Ctrl-G | `composer.edit` |

## Fixed keys

The viewer reserves these keys. You cannot change them, and you cannot
assign them to an action above.

| Key | Action |
| --- | --- |
| Cmd-Shift-] | Next tab |
| Cmd-Shift-[ | Previous tab |
| Cmd-1 to Cmd-8 | Tab 1 to 8 of the focused column |
| Cmd-9 | Last tab of the focused column |
| Cmd-[ | Back |
| Cmd-] | Forward |
| Cmd-F | Search the conversation |
| Cmd-S | Save, in an editable file preview |
| Ctrl-W | Close Tab, except in a terminal, where the shell receives it |

Text boxes share one set of editing keys:

| Key | Action |
| --- | --- |
| Left, Right, Up, Down | Move the cursor |
| Alt-Left, Alt-Right | Move by word |
| Cmd-Left or Home, Cmd-Right or End | Move to line start or end |
| Cmd-Up, Cmd-Down | Move to the start or end of the text |
| Shift with Left, Right, Up, Down, Alt-Left, Alt-Right, Cmd-Left, Cmd-Right | Extend the selection |
| Cmd-A | Select all |
| Backspace, Delete | Delete backward, forward |
| Alt-Backspace | Delete the word to the left |
| Cmd-Backspace | Delete to line start |
| Cmd-C, Cmd-X, Cmd-V | Copy, cut, paste |
| Tab | Accept the highlighted suggestion |

Outside the message box, Enter, Cmd-Enter, Shift-Enter, and Esc keep
their default bindings in every text box and are not configurable.

Some surfaces add keys of their own while they have focus:

| Surface | Key | Action |
| --- | --- | --- |
| Terminal | Cmd-C or Cmd-Shift-C | Copy |
| Terminal | Cmd-V | Paste |
| Draft editor (Ctrl-G) | Cmd-Enter | Save and close |
| Draft editor (Ctrl-G) | Cmd-W | Close |

Every other key in a terminal goes to the shell. The file editor has its
own key set; see [Documents](documents.md).

The **Go** menu also has **Home**, which opens the new session page and
has no key.

## Change a shortcut

1. Open Settings (Cmd-,) and choose **Shortcuts**.
2. Find the action. The search box matches names, IDs, and keys.
3. Choose **Record**, press the new key, then choose **Save**. **Cancel**
   discards the recording.

**Clear** leaves an action with no key. **Reset** restores its default.
A changed row reads `Modified`. Changes apply at once to every window and
to the menu bar.

A shortcut is one keystroke; the viewer has no chords. These rules apply:

- An application shortcut must include Cmd or Ctrl. Otherwise:
  `Application shortcuts require Command or Control to protect typing.`
- A message box shortcut on a printable key or Space must include Cmd or
  Ctrl. Keys such as Enter and Esc may stand alone. Otherwise:
  `Printable composer shortcuts require Command or Control.`
- A fixed key, a text editing key, or a file editing key is refused:
  `That shortcut is reserved for text editing, file editing, or tab
  navigation.`
- Two actions cannot share a key: `Quit conflicts with Open Settings.`
  (the names are those of the two actions).

The viewer stores changes in `$EV_STATE/view-shortcuts.json`
(`~/.local/state/ev/view-shortcuts.json` by default). The file is a JSON
object from ID to key, and holds only the bindings you changed. `null`
means no key. Keys use lowercase names joined by `-`, such as
`cmd-shift-p` or `ctrl-alt-left`.

```json
{
  "app.palette": "cmd-shift-p",
  "app.minimize": null
}
```

You can edit the file by hand and then choose **Retry / Reload** in the
Shortcuts tab. The viewer checks the whole file with the rules above. An
unknown ID is an error, for example `Unknown shortcut app.zoom. Correct
the file and Reload.` When the file is invalid, the bindings in use do not
change. If
the file changes on disk while Settings is open, a save fails with
`Shortcuts changed on disk. Reload before saving again.`

The viewer has no other keymap file. The fixed keys, the text editing
keys, and the palette's own keys are not configurable.

## Palette

Cmd-K opens the palette in the **All** scope. Cmd-P opens it in the
**Files** scope when a session is open. Press the same key again, press
Esc, or click outside the panel to close it.

| Scope | Lists | Enter |
| --- | --- | --- |
| Sessions | Every listed session, most recently used tabs first. | Opens the session. |
| Commands | The slash commands, when a session is open. | Writes the command into the message box. It does not run it. |
| Actions | Every action in the application shortcuts table except Open Palette, with its current key. | Runs the action. |
| Machines | Each machine. | Opens the machine's page. |
| Files | The files of the open session's workspace. | Opens the file. |

**All** searches every scope except Files. To change scope, click a scope
name, press Ctrl-1 to Ctrl-6 (All, Sessions, Commands, Actions, Machines,
Files), or start the query with `session:`, `command:`, `action:`,
`machine:`, or `file:`.

With an empty query the palette shows suggestions. The open session and
archived sessions are not suggested, but they appear once you type.

The query is a list of words, and case does not matter. Each word must
match the item's name or its context. For a session, the context is its
project, machine, status, working directory, and ID, so you can paste an
ID prefix to find a session. A word matches a name exactly, as a prefix,
inside it, or as an abbreviation whose letters appear in order. An exact
name ranks first, and a match in the name ranks above a match in the
context only.

Up and Down move the selection and wrap around. Enter or Tab runs the
selected row. If a listing refresh removes the selected row, Enter does
nothing until you select another row.

## Slash commands

Type `/` in a session's message box to see the commands as a row of
suggestions above the box. Keep typing to filter: names that start with
your text come first, then names that contain it. Up and Down move the
highlight, Enter or Tab takes the highlighted suggestion, and Esc clears
the box. A click on a suggestion takes it too.

| Command | Effect |
| --- | --- |
| `/new` | Start a session in this directory. |
| `/model NAME` | Switch the model from the next message. |
| `/effort LEVEL` | Switch the reasoning effort. |
| `/stop` | Stop the running turn. Without one, the viewer reports `No turn is running`. |
| `/goal` | Followed by a space, or picked from its chip, turn the box into Goal mode: Enter sets its text as the objective, and the session works toward it until Jev verifies it. Backspace in the empty box leaves Goal mode. Pause, resume, edit, and clear a goal in Details. |
| `/plan` | Followed by a space, or picked from its chip, turn the box into Plan mode at once; the words after it stay as your next message. Backspace in the empty box leaves Plan mode; the Plan line implements a ready plan. See [Planning](planning.md). |
| `/compact` | Compact earlier messages to free the model's context, once and without a model answer. It waits for a running turn. See [Context](../context.md#compact-on-demand). |
| `/voice`, `/voice on`, `/voice off`, `/voice mute`, `/voice unmute` | Talk to this session. `/voice` alone is `/voice on`. See [Composer](composer.md). |
| `/fold`, `/unfold` | Fold or unfold every turn. |
| `/timeline` | Show or hide the timeline. |
| `/changes` | Open Changes in a tab, or focus it. |
| `/files` | Browse the workspace files. |
| `/search` | Search this chat. |
| `/fork [PROMPT]` | Open the fork composer from the last message. See [Forks](forks.md). |
| `/rename` | Rename this session. |
| `/archive` | Archive this session at once, without a confirmation, and remove its managed workspace if it has one. See [Panels](panels.md). |
| `/help` | List the commands: it writes `/` into the message box. |

`/model` and `/effort` suggest the values the session's provider offers
and mark the one in use. `/voice` offers only what applies now. The
row shows at most 12 suggestions.

A command runs only from a suggestion. If nothing matches, Enter shows
`No command matches; Esc to clear the box`. A line that adds text to a
command that takes none, such as `/new later`, is not a command, and Enter
sends it as an ordinary message.

`/stop`, `/goal`, `/plan`, and starting voice need control of the session.
Typing `/plan` takes control at once. For the others, when another client
has control, the first Enter only arms the command and
the viewer shows a notice that ends with, for example, `Press Enter again
to take control and stop the turn.` A second Enter takes control and runs
the command.

Starting or resuming a goal needs a server that supports goals. Otherwise
the server refuses the objective and says why. See
[Decide](../decide.md) for Jev.

## Source

- [model.rs](https://github.com/cirocosta/ev/blob/144c5067db7de602f8f910b010565f7d159c3669/crates/ev-view/src/shortcuts/model.rs): the shortcut
  catalog, the fixed keys, and validation.
- [store.rs](https://github.com/cirocosta/ev/blob/144c5067db7de602f8f910b010565f7d159c3669/crates/ev-view/src/shortcuts/store.rs): the shortcuts
  file.
- [editor.rs](https://github.com/cirocosta/ev/blob/144c5067db7de602f8f910b010565f7d159c3669/crates/ev-view-ui/src/editor.rs): text editing keys.
- [palette.rs](https://github.com/cirocosta/ev/blob/144c5067db7de602f8f910b010565f7d159c3669/crates/ev-view/src/root/palette.rs) and
  [search.rs](https://github.com/cirocosta/ev/blob/144c5067db7de602f8f910b010565f7d159c3669/crates/ev-view/src/root/palette/search.rs): the
  palette and its ranking.
- [commands.rs](https://github.com/cirocosta/ev/blob/144c5067db7de602f8f910b010565f7d159c3669/crates/ev-view/src/commands.rs): slash commands.
- [window_keys.rs](https://github.com/cirocosta/ev/blob/144c5067db7de602f8f910b010565f7d159c3669/crates/ev-view/src/root/window_keys.rs): what
  each window action runs.
