# Use the viewer

The viewer opens sessions from the local server and connected machines. Use it to
send work, follow tool output, review edits, and answer requests for input. The
server owns the session: closing a viewer tab does not stop its work.

Install the viewer with the instructions in [Install](install.md). Configure a
[provider](providers.md) before asking a session to run a model.

## Open a session

From a terminal, open the viewer or select a session:

```sh
ev view
ev view open SESSION_ID
```

Replace `SESSION_ID` with an ID from `ev sessions`. To work in a directory, use
`ev view DIR`, or choose **New Directory Session** in the viewer. See
[Sessions](sessions.md) for creation, resuming, and session ownership.

Select a session in the sidebar, or press Cmd-K to search sessions, commands,
actions, and machines. Cmd-P searches the open session's workspace files. Choose a
scope, type a name or context words, use the arrow keys to select a result, and
press Enter. Escape closes the palette. See [Command palette](command-palette.md)
for ranking, scope shortcuts, suggestions, and live updates.

Cmd-N opens a retained new-session prompt. Nothing is created until **Send**.
Cmd-Shift-N keeps the explicit directory-session workflow.

## Start with a prompt

Write what you want to do, then optionally type `@` to choose context from the
executing server. The highlighted inline tokens carry catalog identities; typing
or pasting the same words alone does not attach anything. Editing inside a token
removes its attachment. The small **+** opens the same picker.

- **Project** organizes the session. At most one can be selected; it does not
  implicitly select a repository.
- **Repository** copies a configured Git resource into the new workspace.
- **Choose folder** uses the native directory picker and is offered only over a
  local Unix socket. The directory is copied, never used as the session's cwd.
- **Previous work** copies a volume from a closed session. The server must also
  confirm the source is settled before allowing the copy.

Multiple different inputs get separate, safely named destination directories.
Repeating the same source mention does not copy it again. Without inputs, Send
starts a general session. The initial message and creation identity are frozen
before provisioning; retries retain them. The server checks a repository's
selected endpoint and base branch against its catalog before resolving the input.
Changed definitions are rejected; retries of accepted sessions keep their recorded
sources even if the catalog changes later.

While suggestions are open, arrows select and Enter accepts a result. Otherwise
Enter sends. Shift-Enter inserts a newline. Tab from this prompt focuses the
actual **Send** button, even with suggestions open; Enter or Space activates it.
Escape closes suggestions without leaving the draft. Normal session composers
keep their existing shortcuts.

**Manage projects** creates and edits a name and optional description, with no
repository field. Its **Repositories** page manages the compatibility Git
resources used as inputs. Project names appear in the sidebar, including empty
projects; a project's **New session** action inserts only its project mention.
See [Projects](projects.md) for the existing CLI and managed-workspace workflows.

Native macOS screenshots below use sample data in an isolated preview.

![Inline project and repository mentions](images/ev-view-session-mentions.png)
![Project and input picker](images/ev-view-context-picker.png)

## Related conversations

The sidebar shows a conversation below the conversation that started it. A
subagent shows below the session that delegated it. A fork shows below its source.
A branch shows in the project of its first conversation.
Each level is indented by a small step, with a faint guide at the left. After
three levels, deeper conversations stay at the third level.

The control after a title shows how many conversations the branch holds. Click
it to fold or unfold the branch; the selection does not change. A folded
conversation shows the most pressing status of its hidden conversations. The
project header counts the live conversations in its branches, and the
conversations in them that wait for you. When you open a conversation, the
sidebar unfolds the conversations above it.

These guides show only where work came from. Archiving a conversation archives
its subagents, but not its forks. Existing tool-free aside sessions remain
readable and retain their legacy close-to-archive behavior. New branches are
ordinary forks. An archived fork or legacy aside shows with the archived conversations,
not in the branch of its source. A fork or aside of an archived conversation
also moves to the top level. A conversation whose source is not listed shows at
the top level too. Each conversation shows once in each list.

## Fork a conversation

Use `/fork` to switch the existing composer to a **New fork** destination.
`/fork PROMPT` seeds the same editor with an editable first prompt; the prompt is
optional. Removing the chip keeps the text and returns to normal messaging.
Choose **Create fork** to branch through the last recorded message. The source
continues unchanged. A fork inherits
the normal conversation context, tools, instructions, and settings. Files stay
shared; a fork is not a separate workspace.

The resulting session appears in a compact preview above the source composer.
Choose **Open in pane** to read or continue it in its own pane, or hide the preview
to keep working in the source. Per-message fork controls still open a pane directly.
Closing a fork's tab only detaches the viewer. Use `/archive` for explicit archive
review, just as with any other session.

An interrupted creation retains its target, message boundary, and exact first
prompt. **Retry saved fork** explicitly reconciles that target and resubmits the same
input identity, taking control of the target if a prompt needs delivery. Restoring
the viewer never sends it automatically. Conflicting recovered composers are kept
separately; resume one explicitly without losing the other. The target link lets
you inspect a fork that may already exist after a partial failure. Edited text is
not part of a retry of the frozen prompt and remains unsent. Fork creation accepts
a plain first prompt; remove attachments and review comments before creating it.
Old unfinished aside creation records remain visible with their original IDs;
they are not retried or converted.

Native screenshots use synthetic local sessions:
[composer](images/forks/composer.png), [preview](images/forks/preview.png),
[separate panes](images/forks/panes.png),
[Stop and Send](images/forks/actions.png), and
[Stop source while composing a fork](images/forks/stop-source.png).

## Arrange the workspace

Sessions open in tabs. Cmd-Shift-] and Cmd-Shift-[ move between tabs. Cmd-1 through
Cmd-8 select a tab by position; Cmd-9 selects the last tab. Cmd-Shift-T reopens a
closed tab.

Use Cmd-B to show or hide the sidebar and Cmd-R to show or hide the inspector.
Drag pane edges to resize them. The command palette also offers actions to move a
session beside another, move tabs between columns, and focus a neighboring pane.

Cmd-W closes the current surface. An open file or message editor can receive that
action before the session tab. Unsaved edits can require a decision before the
surface closes.

While work is running, **Stop** sits beside **Send** inside the composer. It does
not send or clear the draft. If another client controls the session, the action is
labeled **Take control and stop** and claims control before interrupting. With
**New fork** selected,
**Stop source** refers to the source session, not the fork being composed.

Closing a tab removes it from the workspace. To finish a session and review its
workspace cleanup, use `/archive`; read the review before confirming removal.
See [Sessions](sessions.md) and [Projects](projects.md) for those effects.

## Shell output

Each shell process has one terminal surface. Its original command appears once;
recorded `run`, `poll`, and `stop` observations append output there, including
observations in later turns. The viewer does not poll or execute commands on its
own. Output arrives at recorded observation boundaries, not as a live PTY.
Independent processes keep separate terminals.

The transcript is inline on a transparent background with a thin left rule and a
compact command/status header. Actions sit behind a menu rather than alongside
the output. There is no nested vertical scrolling, **Latest** control, or
terminal-specific follow behavior; use the conversation's scrolling to read.

The output preview is bounded to 12 lines and 1,600 UTF-8 bytes. Choose **Show
more** to expand to the retained 16 KiB tail, then **Show less** to restore the
preview. Expansion stays inline rather than opening a scrollable viewport.
Truncated or unavailable output is explicitly marked; a running observation is
labelled **Running when last observed**, not proof that it is still running.

In the menu, **Copy transcript** copies the command and all available recorded
output, not just the preview or retained tail. **Original observations** exposes
the individual recorded tool calls and their results, with **Copy original
result** for the exact result text. Errors,
structured test results, and attachments remain visible as their own activity.
Search temporarily exposes original calls; evidence links to a poll reveal that
specific observation rather than silently redirecting to its command.

## Send, steer, and queue messages

Click the message box and type a request. These are the default composer keys:

| Key | Action |
| --- | --- |
| Enter | Send a message; steer the current turn if it is running |
| Cmd-Enter | Queue a message for the next turn |
| Shift-Enter | Insert a newline |
| Escape | Interrupt the turn when the message box handles the key |
| Ctrl-G | Open the message draft in the larger editor |

An overlay, search field, dictation session, or editor can handle Escape first.
Use `/stop` when you need an explicit turn-stop command.

When another client controls the session, the viewer asks you to confirm taking
control before sending. Read the notice and confirm only if you intend to take
that client's place. Other clients can continue to observe the same session.

Ctrl-G opens a larger editor for a long draft. Cmd-Enter saves that draft back to
the message box and closes the editor; it does not submit the prompt. Review the
box before sending. A failed send returns the input to the box.

Type `/` to see command suggestions. `/help` lists the commands. Use `/model` and
`/effort` to choose settings for subsequent messages. Provider choices depend on
the server's [provider configuration](providers.md).

## Follow the conversation and tool output

The transcript shows messages, tool calls, results, and session activity. Open a
tool card to inspect the work behind a summary. Shell output, file edits, browser
observations, and other tools have different presentations; read the actual result
when a summary does not explain a failure.

See [Compact activity and long replies](viewer-feed.md) for command groups, timings, bounded replies, session results, and **Latest**.

Use `/fold` to collapse turns and `/unfold` to expand them. `/timeline` toggles the
[timeline](timeline.md). Follow a child-session activity link to inspect delegated work in its
own session. See [Tools](tools.md) for execution and permission boundaries.

Click a rendered Mermaid or SVG diagram in chat to inspect it in a window-sized
preview. Choose **Close**, press Escape or Space, or click the backdrop to return
to the same reading position and draft. **Source** switches to the original text
without opening the preview. Preparing or failed SVGs are not clickable.

To leave feedback, use a comment control beside supported transcript content or a
diff location. Save the comment as a draft, then send the review from the message
box. Text in the box becomes the review summary. Draft comments can be edited or
deleted before sending; saving a comment alone does not submit the review.

## Search the conversation

Press Cmd-F to open **Search this chat**. Type a term to search messages, review
text, and tool output in the current conversation. Press Enter to keep the search.
Search can find content inside folded turns and reveal the matching location.

With transcript focus, `/` also opens search. After committing a search, use `n`
for the next result and Shift-N for the previous result. Escape leaves search.
These transcript keys do not apply while typing in the message box.

Search is for the current conversation. Use Cmd-K to find a different session, or
Cmd-P to find a workspace file.

## Browse and edit files

Cmd-E or `/files` opens the workspace file browser. Cmd-P opens the file picker.
Choose a file to inspect it without leaving the session.

See [File read activity and editor changes](viewer-activity.md#file-read-activity-and-editor-changes)
for blue filename read counts and Git HEAD-based editor markers.

Markdown files open in Preview with serif headings, larger sans-serif prose, and
a centered reading column. Tables and diagrams have a wider measure; nested tables
stay within their list or quote, with horizontal scrolling when needed. Code
fences retain syntax colors and show their language above the source. This
presentation follows the light or dark theme without changing conversation text.

The text editor has a small Vim-style command set. Press `i` to insert text and
Escape to return to normal mode. Use Cmd-S to save. The editor also supports
`:w`, `:q`, `:wq`, and `:q!`; use the visible save and discard controls if you are
unsure which edits remain in the draft.

Saving changes the file on the session's machine. The viewer can require you to
take control and wait until the session is idle before saving. If the file changed
elsewhere, resolve the reported conflict rather than assuming the draft replaced
it. A draft can stay open after a failed save.

Save or explicitly discard an unsaved draft before opening another file or closing
its surface. If you type while a save is in progress, newer edits can remain
unsaved after that save completes; check the editor's status.

## Review changes

Cmd-Shift-C or `/changes` opens **Changes**. Select a file to inspect edits recorded
by the session and its subagents.

- **Net** shows the combined change when the server can provide it.
- **Steps** shows individual edits and their originating activity.
- **Show in transcript** returns to the corresponding edit.
- **Edit** opens the file in the workspace editor.

A file can have recorded edit steps without a current net change. The panel shows
that distinction. Changes is a review of session edits, so use your repository
workflow to check the complete working tree before committing.

## Use images and diagrams

Paste an image into the message box or drop an image file onto the session. The
viewer uploads it to that session's server and shows an attachment chip. Wait for
the upload before sending. Retry a failed upload or remove the attachment.

Open an image to inspect it. The image, filename, and controls share an opaque
preview panel. Choose **Arrow**, **Rectangle**, or a color to annotate directly
in that preview. **Apply** saves the marked image; **Cancel** returns to the
unmodified preview. Finish or cancel annotation before sending. Sent attachments
appear with the message, and tools can also return images for inspection.

Supported Mermaid content renders as a diagram. Wide diagrams can scroll
horizontally to keep labels readable. Inspect the accompanying text or source
when the diagram alone does not explain the result.

## Respond to attention requests

Open the bell to see **Notifications**, grouped into **Today** and **Earlier**.
Select an item to inspect its session or respond to a request. **Mark all read**
clears the unread state; it does not answer questions or stop work.

Cmd-J selects the next session needing your attention. Answer a pending question
with its offered choices or text field. Review approval requests before allowing
the action. See [Sessions](sessions.md) for questions, control, and permissions.

Goals and planning appear in the session workflow. `/goal` opens the goal controls;
`/plan` changes the planning workflow. Availability depends on the server. See
[Automation](automation.md) for goal behavior and configuration.

Use `/voice` or Cmd-Shift-V to start or end a voice conversation with the session.
Voice and message dictation have separate setup and permission requirements; see
[Voice](voice.md).

## Check machines and running commands

Open a machine from the sidebar or command palette to inspect its host and sessions.
See [Machine health and running commands](viewer-activity.md#machine-health-and-running-commands)
for disk capacity, configured providers, provider call metrics, and process details.

## Change viewer settings

Open **Settings** with Cmd-, or run `ev-view settings`.

- **General** includes notification sounds and worker settings.
- **Providers** manages provider connections.
- **Defaults** selects service defaults.
- **Shortcuts** records, removes, or resets configurable key bindings.

The shortcuts shown above are defaults. Check **Shortcuts** and the action's
current hint if a binding differs. Notification sound preferences belong to the
viewer. Provider and service changes can affect work on the selected server;
see [Configuration](configuration.md) and [Providers](providers.md).

Use the visible save controls for settings changes. If a concurrent change causes
a conflict, reload before editing again. For connection errors or missing
capabilities, follow [Troubleshooting](troubleshooting.md).
