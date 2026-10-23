# Viewer

`ev-view` is the native desktop client. It shows sessions from connected
machines and lets you send input, answer approvals, inspect changes, and edit
files. Install it using [the installation guide](install.md).

## Open work

```sh
ev view
ev view .
ev view open SESSION_ID
ev view . --resume SESSION_ID
```

`ev view` opens the viewer and starts the local server if needed. `ev view DIR`
creates a fresh session directly in that existing local directory. It does not
create a Git workspace. `--resume` checks that the selected local session uses
that directory and never creates a new session if the check fails.

In the app, use **New directory session** to choose a machine and directory.
Paths refer to that machine. Use **Projects** when you need a fresh managed
workspace instead. The sidebar groups work by machine and project; Cmd-K opens
the palette to find sessions, commands, and machines.

## Conversations and attention

The transcript follows live messages and tool activity. Expand a tool group for
its calls and results. The inspector shows metadata, the plan, milestones, and
files. Generated summaries are observations, not proof of completion. Supported browser
snapshots show their page title, URL, and accessibility rows. **Raw response**
and **Copy original** retain access to the exact recorded output. Unsupported
or malformed snapshots keep their plain-text presentation.

Question calls that have not opened an answer form show the question text
instead of tool arguments. Expand the row to read its context and options.
Questions skipped by a new message remain a quiet trace in the conversation.

Cmd-J opens a session needing attention. Approvals and question choices can also
be answered from their notifications. Question cards grow with their content,
within the window's available space. Select choices, continue through any
remaining questions, then send the complete answer. **Context** reveals supporting
explanations without moving the choices. Suggestions are never preselected.
**Open session** opens the full form for an answer in your own words; choices
made in a notification are separate from that session form. If another client
owns control, the notification asks for confirmation before taking control and
sending. You may also need to take control before sending input or saving a file.

Enter sends a message and steers a running turn. Cmd-Enter queues it for a later
turn. Shift-Enter inserts a newline. Esc interrupts the turn when no overlay or
editor handles it. Use Ctrl-G to edit a long draft in the built-in editor.
Saving that draft returns it to the composer; it does not send it.

Use conversation tabs and peer columns to follow several sessions. `/btw`
opens a recorded side question, and child sessions can appear beside their
parent. Closing an ordinary tab hides it without archiving. Closing a recorded
`/btw` tab requests archival after its current answer settles. Forking copies
conversation context but shares the original directory's files.
See [sessions](sessions.md) for lifecycle and [subagents](subagents-and-routines.md)
for child delivery and cancellation.

## Archive a session

Type `/archive` or choose **Archive** in the session's sidebar menu. Both open
an in-pane review before closing the session or cleaning up its workspace.
Edit the summary, labels, and learning preference, then approve the archive.
**Full record** and **Timeline** let you inspect the work and return to the same
review without losing edits.

Archiving retains the session record and attempts normal managed-workspace
cleanup. It never removes an existing directory used by a directory session.
If uncommitted files or unpushed commits prevent cleanup, the approved record
stays saved and cleanup remains pending. **Inspect workspace** opens the actual
Files view, including manual and untracked files. **Discard changes…** opens a
separate permanent-loss confirmation, initially focused on **Keep changes**.

Tab and Shift-Tab follow the visible controls; Enter or Space activates only
the focused action. Enter adds a newline while editing the summary. Esc first
backs out of discard confirmation, then leaves the review. After success,
**Archive** shows the saved summary, labels, learning preference, and full record.
An approved review is immutable; retrying cleanup does not rewrite it.

## Inspect loaded instructions

Expand **Session setup** to see the instruction file paths loaded into a managed
workspace and how many skills were available. **Inspect instructions and prompt**
opens a read-only inspector. Directory sessions expose the same inspector under
**Instructions** in the right pane. **Prompt** on a turn header opens that turn's
recorded instructions, rather than today's files or ev defaults.

The inspector separates the exact system instruction text, frozen instruction
file contents and skill catalog, and native tool definitions. **Copy** copies the
entire selected page, not just the visible text. A turn can have multiple recorded
revisions when its tool definitions change. Reopen the inspector to see revisions
recorded after it opened. Esc closes it without interrupting the session.

These records describe instructions prepared for dispatch, not proof that a
provider received or answered a request. Claude Code exposes only ev's appended
instructions; its built-in prompt, native tools and internal context are not
available. Recalled memory, planning guidance and loaded skill bodies are supplied
as conversation context, separate from the system text. Auxiliary requests such
as compaction and companion work are not included. Older logs explicitly report
missing prompt or source metadata; the viewer never reconstructs it from current
files. Session journals can contain sensitive instruction text.

## Search the conversation

Press Cmd-F to search the current conversation, or `/` while the transcript
has focus. The message field becomes a search field. Your original draft,
attachments, selection, and editing history stay intact.

Search matches literal, case-sensitive text in user messages, answers, review
text, and original textual tool results, including folded content. It does not
search sibling chats, inline child histories, images, or diagram internals.
Matches do not cross rendered blocks or table cells.

| Key | While searching |
| --- | --- |
| Enter | Confirm the query and focus the transcript |
| `n`, `N` | Next or previous occurrence, wrapping at either end |
| `/` or Cmd-F | Edit the confirmed query |
| Esc in the query | Restore the confirmed search, or leave if none was confirmed |
| Esc in the transcript | Leave search and restore the original reading position and folds |
| Cmd-E | Leave search at the current reading position and return to the draft |

Typing `n` or `N` in the query edits the query. An empty query followed by Enter
repeats the last confirmed query. No-match feedback keeps the conversation in
place. Search pauses following new messages; Cmd-E keeps following paused.

Query input is limited to 4 KiB at a UTF-8 boundary. Search retains at most
100,000 occurrences and reports `100000+` when more exist. A tool occurrence
reveals up to 16 KiB of original text around the match, including text beyond
the normal display cap.

## Arrange conversations

Use **Go > Move Session Beside** or Cmd-Alt-Right to move the focused session
into a new column. Drag the right divider to resize it. **Focus Next Pane**
and **Focus Previous Pane** change the active column; tab shortcuts act within
that column. Check focus before sending a message.

Use **Move Tab to Next Column** or **Move Tab to Previous Column** to transfer
a conversation. **Close Column (Move Tabs)** moves its tabs into a neighbor
without stopping them. When columns no longer fit, scroll the workbench
horizontally; Cmd-B and Cmd-R can hide the sidebar and inspector.

The viewer restores selected tabs, placement, reading positions, composer text,
and uploaded attachment references from `$EV_STATE/view-workbench`. Restoration
does not send a draft or restart a model turn. **File > Recovery Drafts** exposes
saved text that needs explicit recovery. This is separate from unsaved file
editor drafts, which remain in memory only.

## Mark up a screenshot

![Native arrow and rectangle tools on a fixture image](images/ev-view-image-annotation.png)

Paste an image or drop an image file into the composer. Click its attachment
chip to preview it, then choose **Annotate**. Drag to draw a straight **Arrow**
(`A`) or an outline **Rectangle** (`R`), and choose red, blue, or yellow.
**Undo** / **Redo** also accept Cmd-Z / Cmd-Shift-Z (Ctrl on Linux).

**Done** bakes the marks into a lossless PNG and uploads it in the background.
For an unsent attachment, it replaces that chip only after upload succeeds;
for an image already in the conversation, it adds a new attachment to your
draft. Neither operation sends a message or changes conversation history.
The model receives the marked pixels when you send the draft. If you started
from a search result, a successful save returns to the composer with the new
attachment; canceling or a failed save preserves the search.

**Cancel** leaves the original unchanged. Esc cancels an unfinished stroke
first, then the annotation editor. Outside clicks and Space do not dismiss an
edit. If saving fails, the marks stay available so you can retry or cancel.
Finish or cancel annotation before sending the draft.

Annotation uses the viewer's image size limit (2048 pixels on the longest
side), with up to 256 shapes. Marks are flattened on Done, not retained as
editable objects; unfinished marks do not survive restarting the app. If the
PNG exceeds 8 MiB, saving reports an error rather than silently switching to
lossy compression.

## Review changes

Open **Changes** with Cmd-Shift-C. It shows edits recorded for the session and
its children, grouped by machine and directory. **Net** shows the combined diff;
**Steps** shows individual edits. Changes made by external commands or Claude
Code are not a complete session-attributed change history.

Add anchored comments to a diff line, tool call, answer, or plan step. Comments
collect in a review draft. **Send review** sends them and your summary as one
message to the session; it does not post a GitHub review.

The **Files** pane shows current Git status, including staged, unstaged, and
untracked changes from outside the session. Those badges describe the working
tree, while **Changes** describes recorded edits. Use **Refresh** for a new
listing; file browsing does not continuously poll Git.

## Edit a file

Open **Files**, a file reference, or **Edit** in Changes. Markdown opens in
**Preview**; switch to **Edit** to change it. Files are read and saved on their
originating session's machine, including references from children.

The compact **Conversation / filename** row switches back without discarding
unsaved text. The filename's close button, Cmd-W, and Ctrl-W close the visible
editor before the session tab. A dirty close offers **Save**, **Cancel**, and
**Discard draft**. Full file location and origin are in the filename tooltip;
**Take control**, **Reload from disk**, and **Copy draft** are under **…**.
Narrow panes also put **Save** and **Preview / Edit** in that menu.

The editor starts in Normal mode and supports a subset of Vim commands:

| Key | Action |
| --- | --- |
| `h`, `j`, `k`, `l` | Move |
| `w`, `b`, `gg`, `G` | Move by word or to document ends |
| `i`, `a`, `o` | Enter Insert mode before, after, or on a new line |
| Esc; typed `kj` within 200 ms | Return to Normal mode |
| `dd`, `dw`, `yy`, `v` | Delete line/word, copy line, select text |
| `u`, Ctrl-R | Undo, redo |
| `/`, `n`, `N` | Literal case-sensitive search, next/previous match |
| Normal-mode Enter, `:w`, Cmd-S | Save without closing |
| `:q`, `:quit` | Close if clean; refuse unsaved changes |
| `:q!`, `:quit!` | Discard unsaved changes and close |
| `:wq`, `:wq!`, `:x`, `:exit` | Save as needed, then close after success |
| Normal-mode Space | Hide search highlights; `n` or `N` shows them again |

The `kj` mapping applies only to typed lowercase keys. A lone `k` appears
immediately. A slower `j`, pasted text, and input-method composition remain
literal. Other keys, cursor movement, or focus changes cancel the sequence.
These mappings also apply in the built-in draft editor, where saving updates
the original composer without sending or queueing the message.

A successful close restores the session's input focus, including a retained
conversation search. A failed save or newer typing during save-and-close keeps
the file editor open with your text intact.

Saves are explicit; there is no autosave. Saving requires control of an open,
idle session. If the server reports `busy`, wait for active work to finish.
Drafts stay in memory while you switch views, but do not survive a crash or
forced exit. Save or discard a dirty draft before opening another file in the
same session. Window close is blocked while retained drafts are dirty or saving.

If a file changed on disk, save returns a conflict and retains your draft.
Use **Copy draft**, then **Reload from disk**, and reconcile the text. A lost
connection or `saved_unrecorded` / `saved_uncertain` result can mean the write
already happened. Inspect the file before retrying; saves do not retry themselves.

The editor accepts existing UTF-8 regular files up to 1 MiB under the session
directory. It refuses symlinks, `.git` paths, multiple hardlinks, and files with
unsupported ownership or metadata. It is not a general editor for arbitrary
paths. Ordinary permissions are preserved when replacing a saved file.

## Settings and keys

Open **Settings...** with Cmd-,. **Providers** manages connections;
**Defaults** selects their roles. **General** holds notification and SSH worker
settings. **Shortcuts** records custom bindings for supported actions.
Recording a shortcut does not apply it until **Save**; **Clear** and **Reset**
apply immediately. Conflicting or reserved bindings report an error.

| Default key | Action |
| --- | --- |
| Cmd-N / Cmd-Shift-N | New session / choose a directory |
| Cmd-W / Ctrl-W | Close the visible editor first; otherwise close the tab |
| Cmd-Shift-T | Reopen the last closed tab |
| Cmd-1 through Cmd-9 | Select a conversation tab |
| Cmd-K | Open palette |
| Cmd-P | Open a workspace file |
| Cmd-E | Toggle Files; return to the draft while searching |
| Cmd-F | Search the current conversation |
| Cmd-B / Cmd-R | Toggle sidebar / inspector |
| Cmd-[ | Go back from a page or pane |
| Cmd-J | Next session needing attention |
| Cmd-Shift-C | Toggle Changes |
| Cmd-Shift-V | Start or end voice |
| Hold left Option-Space | Dictate on macOS |

Cmd-E opens the Files tab and focuses its tree. If Files is already visible,
it closes the inspector and restores session focus. **Focus Message Box** is
available in the Go menu and shortcut settings without a default key.

Shortcuts apply inside the viewer, not as system-wide hotkeys. Editor commands,
tab navigation, Ctrl-W, and the dictation gesture have fixed bindings. Saved
shortcuts are local to this viewer in
`$EV_STATE/view-shortcuts.json`, even for remote sessions.

## Export visible history

```sh
ev view dump --live SESSION_ID
ev view dump --full --live SESSION_ID
ev view dump --full session.jsonl
```

The default summary truncates long text. `--full` preserves visible message and
tool-result text. It omits private model reasoning and attachment bytes, but it
is not a secret redactor. Inspect exports before sharing.

See [voice](voice.md) for audio controls and [diagrams](diagrams.md) for rendered
Mermaid and SVG output.
