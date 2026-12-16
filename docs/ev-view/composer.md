# Composer

The composer is the message input under a session's [feed](feed.md) in
the viewer, ev's macOS desktop app. A session is one unit of agent work
that the ev server owns. Type a message and press Enter to send it. The
same field also runs slash commands, takes image attachments, answers the
model's questions, and starts Live Voice.

The smallest example: click the field (its placeholder reads **Send a
message, or / for commands**), type `explain this repository`, and press Enter. The model
starts a turn, which runs from the input it receives to its final reply,
and the answer streams into the feed.

## Keys

Enter, Cmd-Enter, Shift-Enter and Esc have fixed meanings in the message
field. Ctrl-G can be rebound; see [Commands](commands.md).

| Key | Action |
| --- | --- |
| Enter | Sends the message. During a turn, it steers that turn; a pending Plan switch can change this to queue. |
| Cmd-Enter | Queues the message for the next turn. |
| Shift-Enter | Inserts a newline. |
| Esc | Closes the topmost open panel over the feed, such as the timeline; otherwise stops the running turn. While the field holds a slash command, clears the field. |
| Ctrl-G | Opens the draft in a larger editor; see [The draft editor](#the-draft-editor). |
| Cmd-V | Pastes text, or attaches a copied image. |

## Send, steer, or queue

What Enter does depends on what the field holds, who controls the
session, and whether a turn runs:

- No turn runs: Enter and Cmd-Enter both start a turn with your message.
- A turn runs: Enter steers it. The model receives your message at its
  next step. The request names that turn; if it has ended, the server
  refuses the steer rather than sending it to a later turn.
- A turn runs: Cmd-Enter queues the message. It runs as its own turn
  after the current one ends. A pending Plan switch also makes Enter queue;
  choose **Steer current turn** to address the current turn explicitly.
  See [Plan mode](planning.md).

Input that has not run yet shows as a row above the field:

| Label | Meaning |
| --- | --- |
| **Sending** | The viewer sent the input, and the server has not recorded it yet. |
| **Steering** | The server recorded an Enter input for the running turn. |
| **Queued** | The server recorded the input, and it waits for a turn. |

A recorded row has a remove control (tooltip **Remove pending input**)
that discards the input before it runs.

The normal composer is one input, without a permanent control row. To
stop the turn, press Esc or use `/stop`. A model or effort selected through
`/model` or `/effort` applies from the next message.

For a new session, the viewer checks the created session's identity and
live history before it uploads photos or automatically sends the first
draft. If the identity cannot be confirmed or the session changed, the
draft and photos stay for review. Editing the handed-off draft cancels its
automatic send. The initial send waits for its photos to finish uploading.
If an upload fails, retry or remove the photo before sending.

If a send fails, the viewer puts the text and images back in the field
and shows `Could not send: <error>. Your message is back in the box.`
If delivery is unknown, check the feed and use the offered retry for the
original draft and mode. It retains the input ID and owner. Confirm before
forgetting that retry: the earlier attempt may already have been accepted.
Two refusals have their own text: `Another client took control first; your
message is back in the box`, and `This session is closed`. A closed
session accepts no input.

### When another client has control

One client at a time controls a session and may send input; the others
observe. A client is this viewer, another viewer, a terminal client, or
the parent of a child session. When another client has control, the
input shows, for example, **Control retained by a terminal** above the
field.

Press Enter once and the viewer asks you to confirm; press Enter again to
take control and send. `/stop`, `/goal`, implementing a plan, and starting
voice also ask before taking control. Typing `/plan` takes control at once.
Esc, approvals, and question answers take control on the first action.

## Slash commands

Type `/` to show suggestions, then use Up and Down to select one and
Enter or Tab to take it. Esc clears the field. A command runs only from a
suggestion; unmatched text can remain a message. See the
[slash command catalog](commands.md#slash-commands) for available actions.

`/plan` and `/goal` followed by a space change the box's mode and keep the
words after them. Plan mode queues while a switch is pending; a goal's
objective starts or changes the goal. A goal cannot include photos; remove
them or send them in a message. See [Plan mode](planning.md) and
[Goals](../goals.md).

## Modes

The composer has one field, and its label and accent color show where
your next Enter goes.

| Label | When |
| --- | --- |
| **Message** | The default: Enter sends to this session. |
| **Search this chat** | Feed search is open; see [Feed](feed.md). |
| **Answering question** | You answer a question from the model. |
| **Fork** | Fork mode: Enter creates a [fork](forks.md). |
| **Plan** | [Plan mode](planning.md) is on, or you typed `/plan`. The box says no words; its placeholder asks what to plan. |
| **Goal** | A goal is working or being checked, or you typed `/goal`. |
| **Goal paused** | The session's goal is paused. |
| **Shell mode** | The first character of the session draft is a literal `!`. |

Search and answers use their own field. Your message draft
stays as it was and returns when you leave them.

## Run a shell command

In an open session, type `!` as the very first character, followed by a
shell command, for example `!pwd`. The composer changes its border and
shows **Shell mode**. Delete the leading `!` to return to the
session's normal composer. A space before `!` keeps the draft a message.

Press Enter to run on the machine and in the workspace that own the session,
not on the machine running Desk. The command goes straight to the session's
shell tool and never starts a model request. Its output and exit status
appear in the feed. While it runs, you can queue a message but cannot steer
the shell command. Cmd-Enter does not queue a shell command, and shell
commands do not take image attachments. An occupied session, Plan mode,
or read-only permissions prevent execution. Shell mode is not available for
pod-backed sessions. Taking over another client's
session uses the same explicit confirmation as sending a message.

If the connection drops during submission, check the feed before trying
again. Enter with the same retained draft reuses the request ID in the open
composer; changing the draft is a new command.

## Model and effort

Use `/model` and `/effort` to inspect or change the next message's settings.
The current choice is marked, each model names its provider, and selecting
a choice confirms the next message's settings above the input. The effort levels are `minimal`, `low`, `medium`,
and `high`; a provider that uses the `claude` adapter offers `low`,
`medium`, and `high`. See [Providers](../providers.md).

The composer has no permission picker: it changes only the provider,
model, and effort of a session. The inspector panel shows the session's
permission mode, for example **Permissions: ask** or **Permissions:
read-only**. In fork mode the
pickers are replaced by **Inherited session settings**.

## Attachments

You can attach images to a message. Paste a copied image with Cmd-V, or
drop image files (`png`, `jpg`, `jpeg`, `gif`, `webp`, `bmp`, `tif`,
`tiff`) on the session. Other files are skipped with **Only images can be
attached**. Pasted images are named **Screenshot 1**, **Screenshot 2**,
and so on.

Each image becomes a chip above the field. The viewer scales an image
whose longer side exceeds 2048 pixels down to that size, encodes it to
fit an 8 MiB budget, and uploads it to the session's server. Images over
50 million pixels are rejected. The chip
shows **Preparing**, an upload percentage, the size when ready, or
**Failed** with retry and remove controls. A message does not send while
an image is still uploading or has failed. The viewer says which, for
example `NAME is still uploading` or `NAME did not upload. Retry it or
remove it.` Wait, retry the image, or remove it.

Use `/draw` to open the drawing canvas and make an attachment. See
[Canvas](canvas.md) and [Documents](documents.md).

## Mentions in a new session

On the new-session screen the composer holds the first message. Choose
**Add context** or type `@` to open a
picker, and keep typing to filter it. Up and Down move the highlight,
Tab or Enter accepts the highlighted entry as a mention in the text, such as
`@project:Research`, and Esc dismisses the picker.
Actions also match what you type: `@git` offers Git setup. When no entry
matches, accepting does not send the prompt. Setup errors appear beside
the affected field; Esc closes setup and retains its typed values.

| Group | Mention | What it adds |
| --- | --- | --- |
| **Projects** | `@project:NAME` | The project that organizes the session. It implies no repository. |
| **Repositories (copies)** | `@repo:OWNER/NAME` or `@repo:OWNER/NAME#BRANCH` | A writable copy of a GitHub repository. |
| **Folders (copies)** | `@folder:NAME` | A copy of a folder. |
| **Directory (in place)** | `@dir:PATH` | An existing directory on the selected machine; the session works in it directly. |

The picker offers **Copy a folder...** (only for the local server),
**Use existing directory...**, and **Add repository...** when they match
the query. Repository setup asks for a repository and branch. Expand
**Pin to commit** to enter a full 40-character commit hash.

In Desk, type `@repo:OWNER/NAME` or append `#BRANCH`, then accept the
picker row to add a chip. Without a branch, the executing server reads the
repository's default branch. When you submit, Desk waits for a writable
checkout in a named subdirectory of the session volume. If preparation
fails, Desk shows the error and keeps the prompt instead of sending it to an
empty workspace. A repository copy cannot be combined with `@dir:`.

For `@dir:`, browse directories on the selected machine or type an
absolute path or a path under `~/`. **Use this path** accepts the typed
path even if browsing is unavailable. Repository suggestions draw on
recent session inputs; choosing one still requires confirmation and does
not reuse a previous pinned commit. See [Workspace](workspace.md).

Desk shows the machine, project, and directory above the input. Choose a
segment to change it. For an explicit selection, hover or focus the segment
to find its remove control. Accepting a selection leaves the prompt text
in the input. Incompatible choices explain what must be removed first.

Tab and Shift-Tab traverse visible controls. Model and effort menus use
Up and Down to browse, Enter to select, and Esc to dismiss. In the
Repository field, Tab or Enter accepts its highlighted suggestion before
the form can add a copy. Esc dismisses those suggestions first, then
closes setup on the next press. Adding context returns to the prompt.

The viewer refuses incompatible selections, such as combining an
in-place directory with copied inputs, and keeps your prompt.

On the new-session screen, `/plan` and `/goal` followed by a space
select the first message's mode. Other slash text is sent as a message.
[Workspace](workspace.md) describes the new-session screen, and
[Sessions](../sessions.md) describes inputs.

## Questions and approvals

When the model calls its `ask` tool, the session waits for your answer.
The composer can show the answer form while preserving your message draft.
Choose **Message mode** to return to the draft, then **Question waiting ·
Resume answering** or the feed row to return to the form.

The form shows one question at a time, with its position, such as
**Answering question · 1 of 2**.

| Key or control | Action |
| --- | --- |
| A letter (`a`, `b`, ...) | Picks that option while the options have focus. A multiple-choice question keeps several picks; picking again removes one. |
| Esc | Moves focus from the answer field to the options. Click the field to type again. |
| Enter, **Next question** | Goes to the next question. On the last one the button reads **Send answers**, and Enter sends them. |
| Left (while the options have focus), **Back** | Returns to the previous question. |
| **Message mode** | Leaves the form and returns to your message draft. |

You can write your own answer in the field instead of, or in addition to,
picking an option.

Approvals are not answered in the composer. Click **Approve** or **Deny**
on the approval's row in the [feed](feed.md).

## Review comments

The session composer does not submit feed review comments.

## The draft editor

Ctrl-G opens the message draft in a larger editor in the lower part of
the session, under the feed. Drag the divider to resize it.

- Cmd-Enter, or **Save and Close**, writes the text back to the composer.
- Cmd-W closes it. With unsaved changes it asks **Save changes before
  closing?** with **Keep Editing**, **Discard Changes**, and **Save and
  Close**.
- `:w` saves and `:q!` discards, as in the viewer's file editor; see
  [Documents](documents.md).

## Voice

Open a session and click the microphone in its message box, or enter
`/voice`. You can also bind **Start or End Voice** in Settings > Shortcuts.
On the first start in a viewer run, confirm the session and machine. The Mac
running the viewer supplies the microphone and plays the reply. The selected
ev server relays audio to Codex and saves the final voice lines in that session.
If macOS asks for microphone access, allow it to join the conversation.

You can type while listening or speaking. **Mute** closes your microphone
input and **Unmute** opens it again. **Cut In** stops the current spoken
reply. **End** leaves the room. The corresponding slash commands are
`/voice on`, `/voice mute`, `/voice unmute`, and `/voice off`.

Switching tabs, hiding the window, or using another app keeps the call
in its original session. Open ev's menu bar item to show that session,
mute, unmute, or end the call. It shares the dictation menu and works when
dictation is disabled. Starting voice in another session asks you to confirm
the move and waits for the first room to release. Closing the owning session
tab ends the call. If the call is interrupted, use **Rejoin** to try again.

Voice is separate from [Dictation](dictation.md), which types what you
say into any app.
