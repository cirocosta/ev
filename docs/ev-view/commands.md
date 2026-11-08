# Commands, shortcuts, and the palette

The viewer is ev's macOS desktop app. Keys, menus, the command palette,
and slash commands in the composer (message input) direct sessions, units
of agent work the ev server owns. Read [Viewer overview](README.md) first.
Read [Composer](composer.md) for input and [Input](../ev-gui/input.md) for keys.

## Mental model

An *action* is a named command, such as **Open Palette**. In code, it is a
type declared with the `actions!` macro in ev-gui, the viewer's user
interface framework ([ev-gui overview](../ev-gui/README.md)). A key binding
maps a keystroke to an action. A key context restricts it by names on the
focus path: elements from the window's root to the focused element. Menus,
palette picks, and key bindings reach the same action handlers.

```mermaid
flowchart LR
  K["Keystroke"] -->|matches| M["Keymap"]
  M -->|produces| A["Action value"]
  Menu["Menu item"] -->|produces| A
  P["Palette action pick"] -->|produces| A
  A -->|dispatches| D["Focus path"]
  D -->|handled by| E["Element action handlers"]
  D -->|falls back to| G["App-wide action handlers"]
```

Slash commands parse `/` text in the composer rather than dispatching an
ev-gui action; they change a session's work or its presentation.

## Default shortcuts

A catalog id, such as `app.palette`, names a configurable shortcut in
**Settings** and the [override file](#customizing-shortcuts). These tables
omit editing keys from the shared text editor and file editor.

### Application (configurable)

| Key | Action | Catalog id |
| --- | --- | --- |
| Cmd-K | **Open Palette** | `app.palette` |
| Cmd-P | **Open File** | `app.files` |
| Ctrl-Backtick | **Open Terminal** | `app.terminal` |
| Cmd-T | **New Terminal** | `app.new_terminal` |
| Cmd-N and Cmd-Shift-N | **New Session** and **New Directory Session** | `app.new_session`, `app.new_directory` |
| Cmd-W | **Close Tab** | `app.close_tab` |
| Cmd-Shift-T | **Reopen Closed Tab** | `app.reopen_tab` |
| Cmd-J | **Next Session Needing You** | `app.next` |
| Cmd-B | **Toggle Sidebar** | `app.sidebar` |
| Cmd-R | **Toggle Inspector** | `app.inspector` |
| Cmd-E | **Toggle Files** | `app.explorer` |
| Cmd-Shift-C outside a terminal | **Toggle Changes** | `app.changes` |
| Cmd-Shift-V | **Toggle File Preview** | `app.file_preview` |
| Cmd-, | **Open Settings** | `app.settings` |
| Cmd-M and Cmd-Q | **Minimize** and **Quit** | `app.minimize`, `app.quit` |
| Cmd-Option-Shift-R | **Recovery Drafts** | `app.recovery_drafts` |
| Unbound | **Start or End Voice** | `app.voice` |
| Unbound | **Focus Message Box** | `app.focus_composer` |

**Next Session Needing You** jumps to a session awaiting approval or an answer,
or with an unread result. **Recovery Drafts** opens drafts and interrupted
[fork requests](forks.md#retry-and-recover) the viewer could not restore.

The following application entries move tabs and panes in the workbench,
the viewer's columns and tabs, described in [Workspace](workspace.md).
The terminal tab is in [Terminal](terminal.md).

| Key | Action | Catalog id |
| --- | --- | --- |
| Cmd-Option-Shift-Left and Cmd-Option-Shift-Right | **Move Tab Left** and **Move Tab Right** | `app.move_tab_left`, `app.move_tab_right` |
| Cmd-Ctrl-Option-Left and Cmd-Ctrl-Option-Right | **Move Tab to Previous Column** and **Move Tab to Next Column** | `app.move_previous_column`, `app.move_next_column` |
| Cmd-Option-Right and Cmd-Option-Up | **Move Session Beside** and **Move Tab Beside** | `app.move_beside`, `app.promote_surface` |
| Cmd-Option-Down and Cmd-Option-W | **Merge Pane** and **Merge Pane (Keep Tabs)** | `app.collapse_auxiliary`, `app.close_column` |
| Cmd-Option-S | **Swap Panes** | `app.swap_companion` |
| Cmd-Option-= and Cmd-Option-- | **Widen Pane** and **Narrow Pane** | `app.widen_pane`, `app.narrow_pane` |
| Cmd-Option-] and Cmd-Option-[ | **Focus Next Pane** and **Focus Previous Pane** | `app.next_pane`, `app.previous_pane` |

### Composer (configurable)

| Key | Action | Catalog id |
| --- | --- | --- |
| Enter | **Send Message** | `composer.send` |
| Cmd-Enter | **Queue Message** | `composer.queue` |
| Shift-Enter | **Insert Newline** | `composer.newline` |
| Escape | **Stop Turn** | `composer.interrupt` |
| Ctrl-G | **Edit Message in Editor** | `composer.edit` |

When enabled, computer-wide [Dictation](dictation.md) listens for held left
Option-Space outside the viewer's keymap, so you cannot rebind it here.

### Fixed

| Key | Action |
| --- | --- |
| Cmd-Shift-] or Cmd-}, and Cmd-Shift-[ or Cmd-{ | Next tab and previous tab |
| Cmd-1 through Cmd-8; Cmd-9 | Select tab 1 through 8; select the last tab |
| Cmd-[ and Cmd-] | Back and forward |
| Ctrl-W outside a terminal | Close tab |
| Cmd-F | Find in the feed, the session's event display |
| Cmd-S | Save in the file preview |
| Cmd-Enter and Cmd-W | In the [draft editor](composer.md#the-draft-editor), the larger editor opened by Ctrl-G by default: save and close, or close |

Tab cycling wraps across panes left to right; numbered keys use the focused
pane. The **Home** menu item opens the new-session draft and has no key.

## Customizing shortcuts

Open **Settings**, then **Shortcuts**. Each entry shows its group, current
key (default or override) or **Unbound**, and **Default** or **Modified**.
Use **Record**, **Clear**, and **Reset**, or search by name, id, or key.

**Record** captures the next key you press before any shortcut runs, so
Cmd-Q and Escape are recorded instead of acted on. It ignores key repeats
and modifier keys pressed alone. Only Tab, Shift-Tab, Enter, and Space reach
**Save** or **Cancel**. Recording stops if the window or panel loses focus.

The viewer stores `view-shortcuts.json` in `$EV_STATE`, ev's state directory
(default `~/.local/state/ev`). The directory also holds the socket described
in [Reach the server](../http-api.md#reach-the-server). See `record::path` in
[record.rs](../../crates/ev-view/src/record.rs). Illustrative override:

```json
{"composer.send": "ctrl-enter"}
```

Overrides map catalog ids to keys, or to `null` to unbind. An omitted id
uses its default. The `model::validate` function rejects:

- Unknown ids, multi-keystroke chords, and modifier-only keys.
- Application keys without Command or Control, to protect typing.
- Printable composer keys, including Space, without Command or Control.
- Keys reserved by fixed bindings, Cmd-F, or text editing. Application
  entries also cannot take file-editing keys; composer entries can.
- Duplicate keys across catalog entries.

[store.rs](../../crates/ev-view/src/shortcuts/store.rs) loads and saves in
the background. If saving detects external changes, it reports
"Shortcuts changed on disk. Reload before saving again."

Successful loads and saves update shortcuts, menu keys, and on-screen hints.

## The command palette

The command palette is a searchable overlay with scope tabs for sessions,
slash commands, actions, machines (reachable hosts running an ev server),
and files. By default, Cmd-K opens **All**; Cmd-P opens **Files**, but does
nothing unless a session or the palette is already open. Either shortcut
switches scope, or closes the palette if that scope is selected.
Implementation: [palette.rs](../../crates/ev-view/src/root/palette.rs).

| Kind | Candidates | Enter does |
| --- | --- | --- |
| Session | Sessions listed by discovered servers, recently used tabs first | Opens the session |
| Command | Slash commands, when a session is open | Writes `/name ` into the composer; does not run it |
| Action | Application actions, except **Open Palette** | Focuses the composer, then dispatches the action |
| Machine | Discovered servers | Opens the machine page |
| File | The session's files, loaded when **Files** first opens | Opens the file in the session |

Select **All**, **Sessions**, **Commands**, **Actions**, **Machines**, or
**Files** by click or Ctrl-1 through Ctrl-6. **All** excludes files.
A leading `session:`, `command:`, `action:`, `machine:`, or `file:` narrows
the query; unknown prefixes remain text. Arrows wrap the selection. Enter
activates it; Escape or a click outside closes the palette.

Matching ignores case. Each whitespace-separated token must match the
name or searchable details, such as a session's status, directory, or ID.
Rank favors exact names, fewer detail matches, then prefix, word-boundary,
substring, and greedy-subsequence matches, with gaps breaking ties. Empty
queries hide the selected session and archived sessions, which stay
searchable. With no query, **All** interleaves sessions, actions, commands,
and machines. Typed queries sort all matches by rank. See
[search.rs](../../crates/ev-view/src/root/palette/search.rs).

The result list shows at most ten 36 px rows; scroll to reach the rest.
The palette closes when the selected session changes. Refreshes retain the
selected target; if it disappears, Enter is disarmed until you navigate
or edit the query. See [view.rs](../../crates/ev-view/src/root/palette/view.rs).

## Slash commands

Type `/` in the composer to show suggestion chips from
[commands.rs](../../crates/ev-view/src/commands.rs). In the table, a turn is
one model turn, from the input sent to the model through its final reply.

While chips show, arrows move the highlight. Tab or the **Send Message**
or **Queue Message** key picks the highlighted command, running it or
showing its choices; **Stop Turn** clears the composer. Only Tab is fixed.
`slash_key` is in [composing.rs](../../crates/ev-view/src/session/composing.rs).

| Command | What it does |
| --- | --- |
| `/new`, `/stop` | Start a session in this directory; stop the running turn |
| `/model`, `/effort` | Choose the model or reasoning effort for subsequent messages |
| `/goal` | Work toward an objective until Jev, ev's judge, verifies it; an unavailable goal shows a reason. For setup, read [Enable Jev](../decide.md#enable-jev) |
| `/plan` | Enter Plan mode to draft before implementing; accepts `on`, `off`, and `implement`. Read [Plan mode](planning.md) for implementation |
| `/voice` | Start a spoken conversation with the session (not Dictation); read [Voice and sound](composer.md#voice-and-sound) |
| `/fold`, `/unfold`, `/timeline` | Fold or unfold every turn; toggle the [**Timeline**](panels.md#timeline) |
| `/changes`, `/files`, `/search` | Toggle [**Changes**](panels.md#changes-and-diffs), the diff panel; browse session files; search the feed |
| `/fork` | Compose a fork, an independent continuation from the last recorded message, with an optional prompt; read [Forks](forks.md) |
| `/rename` | Rename the session |
| `/archive` | Archive the session and remove its managed workspace, subject to the review rules that follow |
| `/help` | List commands |

Archiving sets a session's status to `closed`, removes its managed workspace
(the Git checkout provisioned from its Git input), and archives descendants:
child sessions started with the `subagent` tool and their children. Descendants
archive first; the first failure stops the sequence, keeping a parent from
archiving before descendant cleanup is confirmed. Only one client controls
a session at a time; the viewer takes control first if another client has it.
If every request succeeds, the session archives directly. Any failure opens
[Archive review](panels.md#archive-review), listing failed sessions and errors,
such as dirty workspaces with uncommitted files or unpushed commits, control
changes since the last listing, or network errors. **Discard permanently**
appears only for `workspace_dirty`; the server sends 409 `conflict` for a
dirty workspace instead, so that control does not appear. This is a bug.
See [archive_review.rs](../../crates/ev-view/src/root/archive_review.rs) and
[error.rs](../../crates/ev-server/src/error.rs).

## Declaring and handling actions

The rest is for contributors. Modules declare actions with `actions!`:

| Source | Actions |
| --- | --- |
| [main.rs](../../crates/ev-view/src/main.rs) | `Quit` |
| [root.rs](../../crates/ev-view/src/root.rs) | tabs, panes, navigation, palette, and terminal actions |
| [session.rs](../../crates/ev-view/src/session.rs) | `ToggleChanges`, `ToggleFilePreview`, `OpenExplorer`, `FindFeed` |
| [layout.rs](../../crates/ev-view/src/layout.rs), [settings.rs](../../crates/ev-view/src/settings.rs), [voice.rs](../../crates/ev-view/src/voice.rs) | sidebar, inspector, settings, and voice actions |
| [draft_editor.rs](../../crates/ev-view/src/draft_editor.rs) | `SaveAndClose`, `Close` |
| [editor.rs](../../crates/ev-view-ui/src/editor.rs) | text editing, `Send`, `Queue`, `Newline`, `Interrupt`, `Complete`, `EditDraft` |
| [file_editor.rs](../../crates/ev-view-editor/src/file_editor.rs) | file editing, `Save`, `Undo`, `Redo`, `VisualBlock` |
| [actions.rs](../../crates/ev-view-terminal/src/actions.rs) | terminal `Copy`, `Paste` |

`window_keys` in [window_keys.rs](../../crates/ev-view/src/root/window_keys.rs)
uses `cx.on_action` for window, tab, pane, and terminal actions at any focus.
Its `on::<A>` helper skips execution while **Recovery Drafts** is open. The
`layout.rs` and `main.rs` files register other app-wide handlers.

In [frame.rs](../../crates/ev-view/src/root/frame.rs), `Root::session_actions`
uses `.on_action` for the selected session, which handles actions first when
focused. The root frame forwards `FindFeed` to that session unless a page,
**Settings**, the connection dialog, or archive review is showing. It handles
`NextTab` and `PreviousTab` when the workbench has a column.

## Where the bindings live

The `model::bindings` function in
[model.rs](../../crates/ev-view/src/shortcuts/model.rs) assembles the keymap:
`editor::bindings()`, `file_editor::bindings()`,
`ev_view_terminal::actions::bindings()`, `draft_editor::bindings()`,
`session::search_bindings()` (Cmd-F), `fixed_bindings()`, and bound entries
of `CATALOG`, the shortcuts you can rebind. The effective key is the default
or your override; unbound entries add no binding.

Once at startup, before the first window opens, `shortcuts::init` in
[shortcuts.rs](../../crates/ev-view/src/shortcuts.rs) binds defaults, stores
state as an `Owner` entity in the app-wide `Shared` global, and loads overrides
in the background. Read [App and entities](../ev-gui/app-and-entities.md).

`Owner::finish` rebuilds bindings and menus after a successful load or save.
`hints::key` in [hints.rs](../../crates/ev-view/src/shortcuts/hints.rs) follows
current bindings; unbound keys get fallbacks, while fixed hints may be literal.

Key contexts separate editing, composer, file, and terminal behavior:

| Context or predicate | Set by | Bindings |
| --- | --- | --- |
| `Editor` | every shared `Editor` | text editing and completion |
| `Editor && Composer` | `Editor::composer()` sets `Editor Composer` | configurable composer entries |
| `Editor && Find` | `Editor::find_input()` sets `Editor Find` | Shift-Enter emits `Queue` for the previous match |
| `FileEditor` | file editor viewport | file editing |
| `DraftEditor` | draft editor | Cmd-Enter and Cmd-W |
| `FilePreviewSave` | file preview | Cmd-S |
| `Terminal` | terminal tab | Cmd-C and Cmd-Shift-C copy; Cmd-V pastes |

Any `Editor` that is not the composer keeps fixed Enter, Cmd-Enter, and
Escape bindings under `Editor && !Composer`. Shift-Enter adds a newline
only under `Editor && !Composer && !Find`; composer keys use the catalog.
Cmd-Shift-C (**Toggle Changes**) and Ctrl-W use `!Terminal`, preserving
terminal copy and shell word erase.

## Adding a shortcut

Declare an action beside its behavior and add a `CATALOG` entry. Register
an app-wide handler in `window_keys` or an element's `.on_action` handler.
For a menu-bar action, add a `MenuItem` in `menus()` in
[main.rs](../../crates/ev-view/src/main.rs). The palette's **Actions** scope
picks up application entries automatically. Cover defaults and conflicts in
[tests.rs](../../crates/ev-view/src/shortcuts/tests.rs).

## Pitfalls and invariants

- Do not default to Cmd-Option-D: macOS consumes it for the Dock.
- Build an editor with `Editor::composer()` to use composer catalog keys.
- Modal surfaces block actions with `capture_action` and
  `cx.stop_propagation()`. When a modal must block a new element-level
  action, add it to that modal's `capture!` list in
  [frame.rs](../../crates/ev-view/src/root/frame.rs).
  Use `recovery_actions` for recovery drafts and `connection_actions` for
  the connection dialog; the lists differ.
