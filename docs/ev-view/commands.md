# Commands, shortcuts and the palette

This page covers every way you issue a command in ev-view: keyboard shortcuts,
the menu bar, the Cmd-K palette and the `/` commands of the message box. You
learn where actions are declared, where the one list of key bindings is
assembled, how user overrides are validated and saved, and how to add a
shortcut without breaking typing. The framework side (keystroke matching, key
contexts, dispatch order) is in [input.md](../ev-gui/input.md); the message
box itself is in [composer.md](composer.md).

## Mental model

Everything runs through ev-gui *actions*: small types declared with the
`actions!` macro. A key binding maps one keystroke, optionally scoped to a key
context, to an action. The menu bar, the palette and the keymap all produce
the same action values, so the same handlers run whichever one fired.

```mermaid
flowchart LR
  K["Keystroke"] --> M["Keymap (model::bindings)"]
  M --> A["Action value"]
  Menu["Menu item"] --> A
  P["Palette Actions scope"] --> A
  A --> D["Dispatch along the focus path"]
  D --> E["Element on_action handlers"]
  D --> G["App-wide cx.on_action handlers"]
```

Slash commands are the exception: they are parsed from the message box text
by [commands.rs](../../crates/ev-view/src/commands.rs), not dispatched.

## Declaring and handling actions

Actions live next to the code that owns their behavior:

| Module | Actions |
| --- | --- |
| [main.rs](../../crates/ev-view/src/main.rs) | `Quit` |
| [root.rs](../../crates/ev-view/src/root.rs) | tabs, panes, `NewSession`, `Back`, `Forward`, `Home`, `TogglePalette`, `OpenFilePicker`, `NextNeedingYou`, `FocusComposer`, `RecoveryDrafts`, ... |
| [session.rs](../../crates/ev-view/src/session.rs) | `ToggleChanges`, `ToggleFilePreview`, `OpenExplorer`, `FindFeed` |
| [layout.rs](../../crates/ev-view/src/layout.rs), [settings.rs](../../crates/ev-view/src/settings.rs), [voice.rs](../../crates/ev-view/src/voice.rs) | `ToggleInspector`, `ToggleSidebar`, `OpenSettings`, `ToggleVoice` |
| [draft_editor.rs](../../crates/ev-view/src/draft_editor.rs) | `SaveAndClose`, `Close` |
| [editor.rs](../../crates/ev-view-ui/src/editor.rs) (ev-view-ui) | text editing, `Send`, `Queue`, `Newline`, `Interrupt`, `Complete`, `EditDraft`, clipboard |
| [file_editor.rs](../../crates/ev-view-editor/src/file_editor.rs) (ev-view-editor) | file editing, `Save`, `Undo`, `Redo`, `VisualBlock`, ... |

Handlers attach in two ways, and the choice matters:

- **App-wide**, with `cx.on_action`. `layout::init` handles the sidebar and
  inspector toggles, `main.rs` handles `Quit` and `OpenSettings`, and
  `window_keys` in [root/tabs.rs](../../crates/ev-view/src/root/tabs.rs)
  registers the File, Window, tab and pane actions through an `on::<A>`
  helper. Its comment gives the reason: these keys "act on the window wherever
  the focus is, even in a view that is not drawn". The helper does nothing
  while the recovery drafts overlay is open.
- **On an element**, with `.on_action`. In
  [root/frame.rs](../../crates/ev-view/src/root/frame.rs),
  `Root::session_actions` forwards `ToggleChanges`, `OpenExplorer`,
  `ToggleFilePreview` and `ToggleVoice` to the selected session, and
  `Root::render` handles `FindFeed`, plus `NextTab` and `PreviousTab` only
  when tabs exist. The session view handles its own actions first while it
  holds the focus.

## Where the bindings live

There is one keymap function, `bindings` in
[shortcuts/model.rs](../../crates/ev-view/src/shortcuts/model.rs). It
concatenates `editor::bindings()`, `file_editor::bindings()`,
`draft_editor::bindings()`, `session::search_bindings()` (Cmd-F),
`fixed_bindings()` (keys users cannot change), and every `CATALOG` entry whose
effective key is not unbound. `shortcuts::init`, called from `open_window` in
[main.rs](../../crates/ev-view/src/main.rs), binds the defaults once, stores
an `Owner` entity in the `Shared` global, then loads user overrides in the
background.

Key contexts keep these sets from colliding:

| Context | Set by | Bindings |
| --- | --- | --- |
| `Editor` | every ev-view-ui `Editor` | editing keys |
| `Editor Composer` | `Editor::composer()` | composer catalog entries (`Editor && Composer`) |
| `FileEditor` | the file editor viewport | file editing keys |
| `DraftEditor` | [draft_editor.rs](../../crates/ev-view/src/draft_editor.rs) | Cmd-Enter, Cmd-W |
| `FilePreviewSave` | file preview, [session/files.rs](../../crates/ev-view/src/session/files.rs) | Cmd-S |

The editor binds Enter, Shift-Enter, Cmd-Enter and Escape only under
`Editor && !Composer`. Plain fields (search boxes, forms) keep a fixed "Enter
submits" behavior, while the composer's submit keys come from the
customizable catalog. `noncomposer_retains_legacy_submit` in
[shortcuts/tests.rs](../../crates/ev-view/src/shortcuts/tests.rs) pins this.

## Default shortcuts

From `CATALOG` and `fixed_bindings` in
[shortcuts/model.rs](../../crates/ev-view/src/shortcuts/model.rs). `CATALOG` is
the full configurable list; editing keys are in each editor's `bindings`.

### Application (configurable)

| Key | Action | Catalog id |
| --- | --- | --- |
| Cmd-K | Open Palette | `app.palette` |
| Cmd-P | Open File | `app.files` |
| Cmd-N / Cmd-Shift-N | New Session / New Directory Session | `app.new_session`, `app.new_directory` |
| Cmd-W | Close Tab | `app.close_tab` |
| Cmd-Shift-T | Reopen Closed Tab | `app.reopen_tab` |
| Cmd-J | Next Session Needing You | `app.next` |
| Cmd-B | Toggle Sidebar | `app.sidebar` |
| Cmd-R | Toggle Inspector | `app.inspector` |
| Cmd-E | Toggle Files | `app.explorer` |
| Cmd-Shift-C | Toggle Changes | `app.changes` |
| Cmd-Shift-V | Toggle File Preview | `app.file_preview` |
| Cmd-, | Open Settings | `app.settings` |
| Cmd-M / Cmd-Q | Minimize / Quit | `app.minimize`, `app.quit` |
| Cmd-Alt-Shift-R | Recovery Drafts | `app.recovery_drafts` |
| (unbound) | Start or End Voice | `app.voice` |
| (unbound) | Focus Message Box | `app.focus_composer` |

Pane and tab placement (see [workspace.md](workspace.md)), also configurable
`CATALOG` entries with ids such as `app.swap_companion`:

| Key | Action |
| --- | --- |
| Cmd-Alt-Shift-Left / Right | Move Tab Left / Right |
| Cmd-Ctrl-Alt-Left / Right | Move Tab to Previous / Next Column |
| Cmd-Alt-Right / Cmd-Alt-Up | Move Session Beside / Move Tab Beside |
| Cmd-Alt-Down / Cmd-Alt-W | Merge Pane / Merge Pane (Keep Tabs) |
| Cmd-Alt-S | Swap Panes |
| Cmd-Alt-= / Cmd-Alt-- | Widen / Narrow Pane |
| Cmd-Alt-] / Cmd-Alt-[ | Focus Next / Previous Pane |

### Composer (configurable, `Editor && Composer`)

| Key | Action | Catalog id |
| --- | --- | --- |
| Enter | Send Message | `composer.send` |
| Cmd-Enter | Queue Message | `composer.queue` |
| Shift-Enter | Insert Newline | `composer.newline` |
| Escape | Stop Turn | `composer.interrupt` |
| Ctrl-G | Edit Message in Editor | `composer.edit` |
| hold left Option-Space | Dictate (handled by the composer, not configurable) | none |

### Fixed

| Key | Action |
| --- | --- |
| Cmd-Shift-] / Cmd-Shift-[, Cmd-} / Cmd-{ | Next / Previous Tab |
| Cmd-1 ... Cmd-8, Cmd-9 | Select tab 1 to 8, select last tab |
| Cmd-[ / Cmd-] | Back / Forward |
| Ctrl-W | Close Tab |
| Cmd-F | Find in the feed (`FindFeed`) |
| Cmd-S | Save, in the file preview |
| Cmd-Enter / Cmd-W | Save and close / close, in the draft editor |

Next/Previous Tab traverse panes left to right and wrap at workspace ends; numbered tabs stay local.
Both bracket pairs handle macOS Shift-folded punctuation (`fixed_bindings`). `Home` has no key.

## Customizing shortcuts

**Settings > Shortcuts** shows the `Shortcuts` view from
[shortcuts.rs](../../crates/ev-view/src/shortcuts.rs): one row per catalog
entry with its group, effective key or "Unbound", "Default" or "Modified", and
**Record**, **Clear** and **Reset**. A search field filters by name, id, key.

**Record** focuses the panel and installs `cx.intercept_keystrokes`, so the
next keystroke never reaches the keymap; even Cmd-Q or Escape becomes a
candidate instead of quitting or closing. The first non-held, non-modifier key
is the candidate. After that only Tab, Shift-Tab, Enter and Space pass through
so you can reach **Save** or **Cancel**. Recording stops if the window
deactivates or the panel loses focus.

Overrides are a `BTreeMap<String, Option<String>>` (`Overrides`): a catalog id
maps to a key, or to `null` for unbound; a missing id means the default.
`model::validate` rejects unknown ids, chords and modifier-only keys,
application keys without Command or Control ("to protect typing"), printable
composer keys (one character or Space) without Command or Control, keys
reserved by the fixed bindings, Cmd-F or text editing (`fixed_conflict`;
application keys are also checked against file editing, composer keys are
not), and duplicate keys.

### Persistence

The file is `view-shortcuts.json`, located by `record::path` in
[record.rs](../../crates/ev-view/src/record.rs): beside the local server's
socket (`default_socket` in
[ev-client](../../crates/ev-client/src/lib.rs)), so in `$EV_STATE`, or
`~/.local/state/ev` when that is unset. For example (illustrative),
`{ "composer.send": "ctrl-enter", "app.quit": null }` rebinds send and
unbinds quit.

[shortcuts/store.rs](../../crates/ev-view/src/shortcuts/store.rs) reads and
writes it on the background executor. `save` compares the bytes on disk with
the bytes it loaded, writes a temporary file, checks again and renames; if the
file changed elsewhere it fails with "Shortcuts changed on disk. Reload before
saving again." Its comment calls this external-change detection, not a
cross-process compare-and-swap.

After a load or save, `Owner::finish` clears the key bindings, binds
`model::bindings(&active)` again and calls `cx.set_menus(crate::menus())`,
because native menu accelerators snapshot the keymap at install time.

### Hints

UI text never hardcodes a key.
[shortcuts/hints.rs](../../crates/ev-view/src/shortcuts/hints.rs) derives
labels from the same effective bindings used for dispatch: `hints::key(id, cx)`
returns, say, `Cmd-Shift-C`, or `None` when unbound. Helpers build sentences
such as the composer placeholder "Enter to send, Cmd-Enter to queue, Ctrl-G to
edit", with fallbacks when a key is cleared. Palette rows use the same labels.

## The command palette

Cmd-K (`TogglePalette`) opens the palette over the window. Cmd-P
(`OpenFilePicker`) opens it in the Files scope; it works while a session is
open, or when the palette is already open. Pressing either key while the
palette is open switches to its scope, or closes the palette if it is
already there. The code is
[root/palette.rs](../../crates/ev-view/src/root/palette.rs) with its `search`
and `view` submodules. `Root::palette_items` builds the candidates:

| Kind | Source | Enter does |
| --- | --- | --- |
| Session | machine listing, recently used tabs first | opens the session |
| Command | `commands::catalog()`, only with a session open | writes `/name ` into the message box; never runs it |
| Action | `shortcuts::actions(cx)`: catalog minus composer entries and `app.palette` | focuses the composer, then `window.dispatch_action` |
| Machine | machine listing | shows the machine page |
| File | `client.all_files(session)`, loaded on demand | opens the file in the session |

Scopes are **All**, **Sessions**, **Commands**, **Actions**, **Machines** and
**Files**, selected by click or Ctrl-1 through Ctrl-6; All excludes files. A
query may start with `session:`, `command:`, `action:`, `machine:` or `file:`;
an unknown prefix is ordinary text. Arrows move the selection and wrap, Enter
runs it, and Escape or a click outside closes the palette.

Matching in [root/palette/search.rs](../../crates/ev-view/src/root/palette/search.rs)
is case-insensitive and token-based: every whitespace-separated token must
match the name or, failing that, the context text. `Rank` orders exact names
first, then results needing fewer context matches, then by match class
(prefix, word boundary, substring, greedy subsequence) and gaps. An empty
query hides the current and archived sessions in every scope; in All it also
interleaves sessions, actions, commands and machines round-robin.

Results render in a `uniform_list` of at most ten 36px rows. The palette
closes if the session it opened for changes, so a file result cannot open
in another session. When the listing refreshes, the
selection follows its target's identity; if the target is gone, Enter is
disarmed until you move or edit the query.

## Slash commands

Typing `/` in the message box shows suggestion chips from
[commands.rs](../../crates/ev-view/src/commands.rs):

| Command | What it does |
| --- | --- |
| `/new`, `/stop` | Start a session in this directory; stop the running turn |
| `/model`, `/effort` | Switch the model or reasoning effort; lists choices |
| `/goal` | Keep working toward an objective until Jev verifies it |
| `/plan` | Plan before implementing; `on`, `off`, [`implement`, or `implement goal`](planning.md) |
| `/voice` | Talk to this session |
| `/fold`, `/unfold`, `/timeline` | Fold or unfold every turn; toggle the timeline |
| `/changes`, `/files` | Toggle Changes; browse the workspace files |
| `/fork` | Compose a fork from the last message, optional prompt |
| `/rename`, `/archive` | Rename; archive directly and remove the managed workspace |
| `/help` | List the commands |

While chips show, the editor is in "suggesting" mode: arrows move the
highlighted chip, Enter, Cmd-Enter or Tab picks it, and Escape clears the box
(`slash_key` in [session/composing.rs](../../crates/ev-view/src/session/composing.rs)).
A `/goal` the server cannot run shows its reason instead
(`Pick::Unavailable`).

## Adding a shortcut

```rust
// illustrative: a new configurable application action
// 1. declare the action beside its owner, e.g. in root.rs
actions!(ev_view, [ToggleSomething]);
// 2. add a catalog entry in shortcuts/model.rs
entry!("app.something", "Toggle Something", "cmd-shift-y", crate::root::ToggleSomething),
// 3. register a handler: app-wide in window_keys, or .on_action on an element
on::<super::ToggleSomething>(root, cx, Root::toggle_something);
```

The defaults must still validate (`defaults_unbind_reset_and_conflicts`), and
the default key needs a borrowed label in `hints::label`
(`catalog_labels_are_borrowed`). Add a `MenuItem` in `menus()` if it belongs
in the menu bar. The palette's Actions scope picks the entry up automatically.

## Invariants and pitfalls

- Never default to Cmd-Alt-D: macOS takes it for the Dock
  (`workbench_defaults_leave_the_macos_dock_shortcut_alone`).
- Composer entries bind under `Editor && Composer`; an editor that should use
  them must be built with `Editor::composer()`.
- Modal surfaces block actions with `capture_action` and
  `cx.stop_propagation()`: `Root::recovery_actions` (recovery overlay) and
  `connection_actions` (connection dialog). App-wide handlers registered
  through `window_keys`' `on` helper already skip while the recovery overlay
  is open; a new element-level action that must be inert there belongs in
  their `capture!` lists.
