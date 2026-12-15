# Composer

The composer is the message input under a session's [feed](feed.md) in
the viewer, ev's macOS desktop app. A session is one unit of agent work
that the ev server owns. Type a message and press Enter to send it. The
same field also runs slash commands, takes image attachments, answers the
model's questions, and collects review comments.

The smallest example: click the field (its placeholder reads **Send a
message, or / for commands**), type `explain this repository`, and press Enter. The model
starts a turn, which runs from the input it receives to its final reply,
and the answer streams into the feed.

## Keys

Enter, Cmd-Enter, Shift-Enter and Esc have fixed meanings in the message
field. Ctrl-G can be rebound; see [Commands](commands.md).

| Key | Action |
| --- | --- |
| Enter | Sends the message. During a turn, it steers the turn. |
| Cmd-Enter | Queues the message for the next turn. |
| Shift-Enter | Inserts a newline. |
| Esc | Closes the topmost open panel over the feed, such as the timeline; otherwise stops the running turn. While the field holds a slash command, clears the field. |
| Ctrl-G | Opens the draft in a larger editor; see [The draft editor](#the-draft-editor). |
| Cmd-V | Pastes text, or attaches a copied image. |

## Send, steer, or queue

What Enter does depends on what the field holds, who controls the
session, and whether a turn runs:

```mermaid
flowchart TD
    K["Enter or Cmd-Enter"] --> S{"Field holds a slash command?"}
    S -->|"yes"| R["Run the highlighted command"]
    S -->|"no"| C{"Another client has control?"}
    C -->|"yes"| A["Ask first, then take control"]
    C -->|"no"| T{"A turn runs?"}
    A --> T
    T -->|"no"| N["Start a turn"]
    T -->|"yes, Enter"| E["Steer the running turn"]
    T -->|"yes, Cmd-Enter"| Q["Queue for the next turn"]
```

- No turn runs: Enter and Cmd-Enter both start a turn with your message.
- A turn runs: Enter steers it. The model receives your message at its
  next step, and tool calls that have not started are skipped. The empty
  field reads **Steer the running turn, or / for commands**.
- A turn runs: Cmd-Enter queues the message. It runs as its own turn
  after the current one ends.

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

If a send fails, the viewer puts the text and images back in the field
and shows `Could not send: <error>. Your message is back in the box.`
Send it again yourself: an unchanged retry reuses the same input ID, so a
message that reached the server after all is not recorded twice. Two
failures have their own text: `Another client took control first; your
message is back in the box`, and `This session is closed`. A closed
session accepts no input.

### When another client has control

One client at a time controls a session and may send input; the others
observe. A client is this viewer, another viewer, a terminal client, or
the parent of a child session. When another client has control, the
input shows, for example, **Control retained by a terminal** above the
field.

Press Enter once and the viewer asks you to confirm; press Enter again to
take control and send. The same confirmation applies to `/stop`, `/goal`, `/plan`, and starting
voice. Esc, approvals, and question answers take control on the first
action.

## Slash commands

Type `/` to list the commands as chips above the field. Keep typing to
filter. Up and Down move the highlight, Tab or Enter runs the
highlighted chip, and Esc clears the field. While the chips show, the
line below the input describes the highlighted command. When no command
matches, Enter explains how to clear the field.
A command runs only from a chip, and a command never goes to the model
as a message. Text that matches no chip is different: `/new later` is
not a command, so Enter sends it as an ordinary message.
[Commands](commands.md) has the rules.

| Command | Action |
| --- | --- |
| `/new` | Starts a session in this directory. |
| `/model <name>` | Filters models across providers. Each choice names its provider and applies from the next message. |
| `/effort <level>` | Switches the reasoning effort. |
| `/stop` | Stops the running turn. |
| `/draw` | Reports that drawing a canvas is not built yet. It sends no message and generates no image. |
| `/goal` | With a space after it, turns the box into Goal mode: Enter sets its text as the objective, and the session works toward it until Jev, ev's completion judge, verifies it. See [Goals](../goals.md). |
| `/plan` | With a space after it, turns the box into [Plan mode](planning.md) at once and keeps the words typed after it. |
| `/compact` | Compacts earlier messages to free the model's context. See [Context](../context.md#compact-on-demand). |
| `/voice`, `/voice on`, `/voice mute`, `/voice unmute`, `/voice off` | Starts, mutes, or ends [voice](#voice). `/voice` alone is `/voice on`. |
| `/fold`, `/unfold` | Folds or unfolds every turn in the feed. |
| `/timeline`, `/changes`, `/files` | Shows or hides the timeline, opens the Changes tab, or browses the workspace files. See [Panels](panels.md). |
| `/search` | Searches this session's feed. |
| `/fork [prompt]` | Composes a [fork](forks.md) from the last message. |
| `/rename` | Renames the session. |
| `/archive` | Archives the session at once, without a confirmation, and removes its managed workspace if it has one. See [Panels](panels.md). |
| `/help` | Lists the commands. |

A goal's objective, `/stop`, `/compact`, and `/voice` send a request to
the server and keep their text in the field until the server accepts
it, so a failure leaves the text for another try. `/plan` leaves the
field at once and keeps the words after it. `/fork` turns its
text into the fork's prompt. The other commands clear the field at once.

Starting or resuming a goal needs a completion judge on the server. When
it is missing, the server refuses the objective and says what to
enable; see [ev decide](../decide.md). Pausing or clearing an existing
goal in Details works without it.

## Modes

The composer has one field, and its label and accent color show where
your next Enter goes.

| Label | When |
| --- | --- |
| **Message** | The default: Enter sends to this session. |
| **Search this chat** | Feed search is open; see [Feed](feed.md). |
| **Answering question** | You answer a question from the model. |
| **Adding a comment** | You write a review comment; see [Feed](feed.md). |
| **Fork** | Fork mode: Enter creates a [fork](forks.md). |
| **Plan** | [Plan mode](planning.md) is on, or you typed `/plan`. The box says no words; its placeholder asks what to plan. |
| **Goal** | A goal is working or being checked, or you typed `/goal`. |
| **Goal paused** | The session's goal is paused. |
| **Shell mode** | The first character of the session draft is a literal `!`. |

Search, answers, and comments use their own field. Your message draft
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
read-only**. A session keeps the mode it started with, and `/new` starts
its session in the same mode. In fork mode the
pickers are replaced by **Inherited session settings**.

## Attachments

You can attach images to a message. Paste a copied image with Cmd-V, or
drop image files (`png`, `jpg`, `jpeg`, `gif`, `webp`, `bmp`, `tif`,
`tiff`) on the session. Other files are skipped with **Only images can be
attached**. Pasted images are named **Screenshot 1**, **Screenshot 2**,
and so on.

Each image becomes a chip above the field. The viewer scales an image
whose longer side exceeds 2048 pixels down to that size, encodes it to
fit an 8 MiB budget, and uploads it to the session's server. The chip
shows **Preparing**, an upload percentage, the size when ready, or
**Failed** with retry and remove controls. A message does not send while
an image is still uploading or has failed. The viewer says which, for
example `NAME is still uploading` or `NAME did not upload. Retry it or
remove it.` Wait, retry the image, or remove it.

`/draw` currently reports that drawing a canvas is not built yet. It does
not create an attachment or generate an image. [Canvas](canvas.md)
describes the retired viewer's drawing workflow.
[Documents](documents.md) covers how images are prepared and previewed.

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

In Desk, `@dir:` offers recent working directories on the selected machine
and starts browsing in its home folder. Type an absolute path or a path
under `~/` to filter the folders there. Start the current segment with `.`
to see hidden folders. Tab accepts the suggested completion when the
server listed the whole folder. Right or `/` opens the highlighted folder.
Left after a trailing slash moves up, and Enter uses the highlighted path:
the row on screen, even if a listing arrives as you press it. A folder
spelled exactly as typed comes before one that differs in case. Up and Down
list the folder they rest on in the background, so opening it is immediate.
Choose **Use this path** to use exactly what you typed, even while the
listing is pending or the server does not offer browsing.

Repositories used on the selected machine appear in the picker and as
suggestions in the Repository field. The suggestions use recent session
inputs, with frequently used repositories first. Selecting one prefills
its endpoint and last-used branch for confirmation. It never reuses a
previous session's pinned commit. SSH and HTTPS endpoints remain separate.
Previous sessions are not searched here; use the session's fork action or
an archive's **Start from context** for conversation context.

Desk shows the machine, project, and directory above the input. Choose a
segment to change it. For an explicit selection, hover or focus the segment
to find its remove control. Accepting a selection leaves the prompt text
in the input. Incompatible choices explain what must be removed first.

Tab and Shift-Tab traverse visible controls. Model and effort menus use
Up and Down to browse, Enter to select, and Esc to dismiss. In the
Repository field, Tab or Enter accepts its highlighted suggestion before
the form can add a copy. Esc dismisses those suggestions first, then
closes setup on the next press. Adding context returns to the prompt.

The viewer refuses combinations that cannot work, and keeps your prompt:

- `Only one project can organize a session. Remove the existing project
  mention first.`
- `Only one directory can be used. Remove the existing directory mention
  first.`
- `Directory sessions work in place and cannot use copied inputs or
  managed outputs.`

The new-session screen has no slash commands: a first message that
starts with `/` is sent as text.
[Workspace](workspace.md) describes the new-session screen, and
[Sessions](../sessions.md) describes inputs.

## Questions and approvals

When the model calls its `ask` tool, the session waits for your answer.
The composer turns into an answer form on its own when that would not
displace anything: no message text, attachments, pending send, fork
draft, or review comments, with Plan mode off and no active goal.
Otherwise the feed row reads **Answer in composer** and the composer
shows **Question waiting · Resume answering**; click either one.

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

Comments that you add in the feed wait as drafts. While any wait, a chip
above the field reads, for example, **2 comments · Send review**. Press
Enter or click the chip to send them as one review; the text in the field
becomes the review's summary. See [Feed](feed.md) for adding comments.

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

Open a session and click the microphone above its message box, or enter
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

## For contributors

- [composer.rs](https://github.com/cirocosta/ev/blob/144c5067db7de602f8f910b010565f7d159c3669/crates/ev-view/src/composer.rs): the presentation:
  `Mode`, `Control`, the chips, pickers, footer, and send button. It
  holds no state of its own.
- [composing.rs](https://github.com/cirocosta/ev/blob/144c5067db7de602f8f910b010565f7d159c3669/crates/ev-view/src/session/composing.rs): the
  behavior: `SessionView::send`, slash command dispatch in
  `execute_command`, and the waiting rows.
- [commands.rs](https://github.com/cirocosta/ev/blob/144c5067db7de602f8f910b010565f7d159c3669/crates/ev-view/src/commands.rs): the slash command
  catalog and its suggestions.
- [steering.rs](https://github.com/cirocosta/ev/blob/144c5067db7de602f8f910b010565f7d159c3669/crates/ev-view/src/session/steering.rs): control,
  stopping, and approval decisions.
- [attaching.rs](https://github.com/cirocosta/ev/blob/144c5067db7de602f8f910b010565f7d159c3669/crates/ev-view/src/session/attaching.rs): image
  chips and uploads; preparation is in
  [images.rs](https://github.com/cirocosta/ev/blob/144c5067db7de602f8f910b010565f7d159c3669/crates/ev-view-document/src/images.rs).
- [asking.rs](https://github.com/cirocosta/ev/blob/144c5067db7de602f8f910b010565f7d159c3669/crates/ev-view/src/session/asking.rs) and
  [question.rs](https://github.com/cirocosta/ev/blob/144c5067db7de602f8f910b010565f7d159c3669/crates/ev-view/src/question.rs): the answer form.
- [draft_editor.rs](https://github.com/cirocosta/ev/blob/144c5067db7de602f8f910b010565f7d159c3669/crates/ev-view/src/draft_editor.rs): the draft
  editor. [new_session.rs](https://github.com/cirocosta/ev/blob/144c5067db7de602f8f910b010565f7d159c3669/crates/ev-view/src/new_session.rs):
  mentions.
- [voicing.rs](https://github.com/cirocosta/ev/blob/144c5067db7de602f8f910b010565f7d159c3669/crates/ev-view/src/session/voicing.rs) and
  [voice.rs](https://github.com/cirocosta/ev/blob/144c5067db7de602f8f910b010565f7d159c3669/crates/ev-view/src/voice.rs): voice.
- [editor.rs](https://github.com/cirocosta/ev/blob/144c5067db7de602f8f910b010565f7d159c3669/crates/ev-view-ui/src/editor.rs): the text field and
  its editing keys; the remaining configurable editor shortcut is in
  [model.rs](https://github.com/cirocosta/ev/blob/144c5067db7de602f8f910b010565f7d159c3669/crates/ev-view/src/shortcuts/model.rs).
