# Desk

Use Desk to follow a turn, edit files or run a terminal on the session's
server. The viewer runs on your computer. The session keeps running when
you quit.

## Open and create sessions

On macOS, build the viewer beside the CLI. From the shell in
[First session](quickstart.md), list sessions without opening a window.

```sh
cargo build --locked -p ev-desk --bin ev-view
ev view sessions
```

| Command | Effect |
| --- | --- |
| `ev view` | Open the workbench or raise its window. |
| `ev view open ID` | Open an existing session. Use the full ID to avoid ambiguous prefixes. |
| `ev view .` | Create a session in the current directory. |
| `ev view . --resume ID` | Resume a local session in this directory by ID or unique prefix. |
| `ev open README.md` | Edit a local file without creating a server session. |
| `ev view review .` | Inspect local repository changes. |
| `ev view showcase --feed` | Try the viewer with sample conversations and no server. |

Use `./settings` for a directory named `settings`. A bare `settings`
opens the settings page. On Linux, try the experimental X11 viewer
with `ev view --linux-preview --demo`.

### Mentions in a new session

Press Cmd-N. Type `@` to choose a machine, a directory on that machine
or a repository to copy. The chip sets the session context. Backspace
removes it. Remove a directory before changing machines. Choose a
directory to edit in place or a repository for a separate copy.
**Archiving deletes an owned copy.** [Save your work first](workspaces.md).

Opening the page creates nothing. Send the first message or use the
directory page (Cmd-Shift-N) to start. After a lost reply, check the
opened draft before sending it.

### Organize sessions

Enter labels as comma-separated pairs, for example
`project=ev, area=macOS`. Use a different key for each pair.
Edit **Labels** in session details to change them. In the sidebar,
filter by an exact pair or choose **Unlabeled** for sessions with no
labels. The [Mac app](macos.md#organize-sessions-and-assistants) uses
the same labels to group sessions with assistants.

## Application shortcuts

| Keys | Action |
| --- | --- |
| Cmd-K / Cmd-P | Search commands and sessions / open a workspace file |
| Cmd-B / Cmd-E | Toggle sidebar / files |
| Cmd-J / Cmd-R | Go to a session needing you / toggle details |
| Cmd-Shift-C | Open Changes. In a terminal this copies. |
| Cmd-Shift-V | Open Preview or return to source |
| Cmd-W / Cmd-Shift-T | Close a tab / reopen the last closed tab |
| Cmd-T | Open a new terminal on the session's server |
| Cmd-, | Open Settings |

### Sidebar

Use the arrow keys to move, Enter to open and Esc to return. New results
stay marked until you open the session. Cmd-J skips offline machines.

### Tabs

Drag a tab to a pane edge to split the view. Use Cmd-Alt-] to focus
the next pane. Desk remembers the last 12 closed tabs for reopening.

### Palette

Press Cmd-K and type an action name. Try **Show Transcript** or
**Toggle Timeline**. The palette also finds actions without a key.
Use Cmd-P to search the current workspace by file name.

### Settings

Use the shortcuts page or edit `$EV_STATE/view-shortcuts.json`.
Store just the overrides. For example, to move the palette and clear
the Minimize binding, use the following keys and reload.

```json
{"app.palette":"cmd-shift-p","app.minimize":null}
```

See the [command IDs and defaults](../crates/ev-desk/src/shortcuts/catalog.rs).
A conflict leaves the active bindings in place.

## Message box shortcuts

| Keys | Action |
| --- | --- |
| Enter | Send a message. During a turn, steer the running turn. |
| Cmd-Enter | Queue a message for the next turn. |
| Shift-Enter | Insert a newline. |
| Esc | Stop a running turn or return focus to the feed. |
| Ctrl-G | Open the draft editor. |

Wait for acceptance. If a send fails, the text stays in the box.
Retrying the same text reuses the input ID.

### The draft editor

Press Ctrl-G for a long prompt. In normal mode, `:w` copies the text
back to the message box. `:wq` or Cmd-Enter copies it back and closes
the editor. `:q!` discards the edits. Send from the message box.

### Attachments

Paste an image or drop a file on the box. Check the attachment chip
before sending. Desk scales images to at most 2,048 pixels on the long
side and uploads them to the session's server.

### Slash commands

Type `/` for suggestions or `/help` for the list. Try `/model` and
`/effort` to change how the next answer runs. `/fork` starts a draft
from the last message. `/changes` opens a diff. `/compact` frees model
context. **Toggle Compact** in the palette changes the display.

`/voice on` starts [Live Voice](voice-room-protocol.md). The session
server forwards your microphone audio to Codex and saves final lines in
the session. Use `/voice mute` to silence the microphone, `/voice unmute`
to resume, `/voice cut` to interrupt playback and `/voice off` to end.

### Draft and review

Choose `/plan` and enter a request such as `Plan how to split the CSV
parser from the view. Include the tests.` Click the draft path above
the box. Read the plan, edit it and save. If the saved version changed,
ask the model to review the changes.

### Implement the plan

Click the refresh icon (**Recheck plan**) if the saved file differs
from the version the model presented.
Choose **Implement until complete** when the version you reviewed is
ready. If a later edit prevents the start, check the file again.

## Reading position and live output

Desk restores your place or opens at your latest message. Scroll up
to read while the answer grows. **Jump to latest** follows new output
until you scroll up. Sending also starts following. Scrolling to the
bottom by hand leaves your place fixed.

### Turns

Click a turn header to fold it. New turns open independently. Use
`/fold` and `/unfold` for all turns.

### Messages

Use **Show more** on a long prompt or expand an older answer to read
past the preview. Copy a code block separately to keep the surrounding
prose out of the clipboard.

### Activity groups

Expand a group to inspect the individual tool calls and their results.
Use **Toggle Compact** to reduce the rows between messages. Select a
child session in the sidebar to inspect it in its own workspace.

### Thinking rows

When a model supplies a thinking summary, expand its collapsed row to
read it. Search skips these rows.

### Shell output

Expand a shell call to read its recorded result. A background process
can keep running without updating that row. Desk shows more output when
the model checks the process. To watch a command yourself, use a terminal.

### Search

Press Cmd-F and type an exact, case-sensitive string. Desk selects the
first match at or below the top visible row. If the only visible hit
is the last of three, the counter starts at `3 of 3`. Press Return to
wrap to `1 of 3` or Shift-Return to go back. With focus in the feed
use `n` and `N`.

Search includes folded messages, answers and tool output. It skips
thinking. Press Cmd-F again to replace the query. Esc leaves you at
the selected match or restores your old position if nothing matched.

A new match above the one you selected can change its number without
moving you. `100,000+` means Desk stopped counting. For a text copy,
use `ev view dump --full --live ID`. It prints visible text without
redaction and counts attachments. Check the output before sharing it.

## Edit and preview files

Open a workspace file with Cmd-P. In the modal editor, press `i` to
insert and Esc to return to normal mode. Use `:w` to save. In normal
mode `yy` copies a line, `dd` cuts it and `p` puts it below the cursor.
Yanks and deletes change the system clipboard.

Press Cmd-Shift-V or choose **Open Preview**. Previewing never saves
the file. Use the same command to return to the source.

* **Markdown** opens a companion tab that follows unsaved edits. Drag
  it beside the editor to see both. If the saved file changes on the
  server, the visible preview shows the saved version and keeps the
  editor draft intact. A failed read can leave the last rendering on
  screen. Closing the editor leaves the preview on the saved file.
* **Pictures** in Markdown resolve relative to the document inside the
  owning workspace. Desk previews up to sixteen distinct image paths per
  document (PNG, JPEG, GIF, WebP or bounded static SVG). It does not fetch
  web images or external SVG resources.
  Open a child session in its own tab to
  see its workspace images. Click a picture to zoom. Esc returns.
* **JSON** uses the same tab and the current draft. Click an object or
  array header to fold it. Choose **Edit** or, on a read-only file,
  **Source** for the full text. The limits
  are 2.5 MiB, 10,000 display rows and 64 container levels. A large
  `.json` document can fail as a whole. For `.jsonl` and `.ndjson`,
  Desk shows complete records up to the limit and marks invalid lines.
* **CSV and TSV** show the draft as a read-only grid. Formulas are text.
  Use **Earlier columns** and **Later columns** to page across a wide
  file. The last page can overlap the previous page. The limits are
  2.5 MiB, 10,000 rows, 256 columns and 65,536 cells. Long values
  can appear clipped. The focused grid exposes each
  visible cell's coordinates and full decoded value to accessibility.
  An empty field has an empty value. A missing field has no cell.
* **HTML** takes a snapshot of the current draft on the viewing Mac
  (up to 512 KiB). Inline styles and embedded data images work. Scripts,
  external resources and navigation are disabled. Choose **Back to
  source**, then reopen the preview to see later edits.

For a diagram in a message, use a fenced `mermaid` or `svg` block.
Desk accepts a static SVG subset up to 256 KiB and 1,024 nodes. Keep
it self-contained. Scripts, external references and `<image>` elements
are unsupported.

## What persists

Desk saves workbench state and drafts locally. Writes can take 750 ms
to reach disk. If a draft is missing, look for **Recovery Drafts** in
the palette. The server holds the session history.

### What happens when the viewer or the session closes

Closing a conversation tab leaves the session running. Quitting Desk
leaves the server terminal running too. Reopening can
[reattach to the same shell](http-terminals.md#attach-a-client).
Closing the terminal tab ends that shell. To finish a
session, review the [archive and delete rules](workspaces.md) first.

[Documentation](README.md)
