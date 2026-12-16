# Feed

The feed is the scrolling record of one session in the viewer, ev's macOS
desktop app. A session is one unit of agent work that the ev server owns.
The feed presents your messages, the model's answers, tool calls and
results, approvals, and questions from the session journal.

You read the feed more than you operate it. Click a row with a chevron to
open or close it, hover a message to copy or fork it, press Cmd-F to
search, and answer approvals in place. You write to the session in the
[Composer](composer.md) below the feed.

## How events become rows

The server records a session as a journal: an append-only list of events.
The viewer streams those events and folds them, in order, into a
transcript of turns. A turn runs from the input the model receives to its
final reply. The feed then lays the transcript out as rows and draws a
card for each row near the visible area.

```mermaid
flowchart LR
    J["Session journal"] -->|"events"| T["Transcript: turns and items"]
    T -->|"what you opened or folded"| R["Rows"]
    R -->|"rows in view"| C["Cards"]
```

The viewer never edits the transcript for display. What you open or fold
is local state that the viewer saves with your reading position.

## Turns

Each turn starts with a header: **Turn N**, the start time, and a state
when the turn is not finished normally: `running`, `failed`, or
`interrupted`. Click the header to fold the turn into one line that shows
the first line of its prompt. In ev-desk, the Prompt button in a prompt's
hover controls opens the instructions and prompt the model received for
that turn.

A finished turn ends with a line such as **Worked for 2m 5s** (an
example), followed by the input and output token counts and, when the
turn recorded one, the cost. A failed turn adds its error to that line.

A turn that sent nothing because its connection has no API key shows a
recovery block headed **No API key for connection ID**, where ID is the
connection's ID, with **Open connection settings**. The button opens
Settings on the Providers tab, with the session's machine and that
connection selected. The recovery block keeps the ordinary Worked/time
and input/output counts beneath the button, including zero counts.
Unsaved edits in Settings stay: when they block the
selection, the status line there says why. Save the key, then try
again; the session keeps its conversation. A terminal `/compact` request
on such a connection ends the same way, not with **Compaction failed**. See
[Where credentials come from](../providers.md#where-credentials-come-from).

When you open a session, the viewer opens every turn once. Later it opens
only each new turn as it starts, and keeps the folds you chose.

## Messages

| Row | Behavior |
| --- | --- |
| Your message | A prompt longer than 9 lines shows its first 6 with **Show more (N lines)**; **Show less** folds it again. Attached images show as thumbnails; click one to preview it. |
| Answer | The model's Markdown reply. The latest answer is always shown in full. An older answer taller than 240 px shows a preview with **View more**; **View less** folds it again. An answer cut short by a stop is marked **Interrupted**. |
| Streaming answer | While the model writes, the text appears at the end of the running turn and is replaced by the recorded answer. |

[Documents](documents.md) explains how answers render Markdown, diagrams,
and images.

## Tool calls

A neutral verb such as **Ran** or **Read** uses muted ink, the tone of
an activity group's title such as **3 commands**. The target after it,
such as the command, query, path, or task, uses faint ink, the tone of
the group's breakdown. Both appearances follow this rule. A path is
faint as a whole, directory and file name alike. Outcome colors, links,
and diff colors remain distinct.

A tool call is one line: a chevron, an icon, a verb, and a hint such as
the command or file path. The verb follows the outcome. For `edit_file`
it reads **Editing** while the call runs, **Edited** when it succeeds,
**Attempted to edit** when it fails or is interrupted, and **Skipped
editing** when the server skipped it. A failed call shows its reason in
red. A call skipped because you sent new input shows `skipped for new
input`.

Click the line to show the result. Long output shows a preview of at most
15 lines with **Show full output** and **Show less**. An expanded result
lays out at most 20,000 bytes of text and then states how many characters
remain. Some tools have their own cards:

| Tool call | What the feed shows |
| --- | --- |
| `edit_file`, `write_file` | A diff with old and new line numbers. It is open by default when the file is inside the session's directory. A diff longer than 11 lines shows 10 and **Show N more lines**. |
| `shell`, `experiment` | One output surface per process; see [Shell output](#shell-output). A test run adds a line such as **Ran 12 tests** (an example) with one row per test file and case; failed ones start open. |
| `plan` | The turn's progress checklist, at the turn's first `plan` call. Later calls update that row in place. It stays open after the turn ends; a click folds it. |
| `subagent` | The child session's steps, under the call, when you open it. See [Subagents](../subagents.md). |
| `ask` | The question row; see [Approvals and questions](#approvals-and-questions). |
| Memory recall | **Recalled N memories**: the facts ev showed the model. See [Memory](../memory.md). |

[Session tools](../tools.md) describes what each tool does.

### Shell output

A `shell` call can start a process that outlives the call. Later `shell`
calls report on it. The feed merges those reports into the call that
started the process, so one command has one surface. A later report keeps
its own row only when it failed, was interrupted or skipped, or carries
test results or attachments.

The surface starts folded with a short preview of the command. Open it to
see the command, its output, and a status:

| Status | Meaning |
| --- | --- |
| (none) | The process ended with exit code 0, or without a code; the row stays quiet. |
| **Failed · exit N** | The process ended with a nonzero exit code. |
| **Running when last observed** | The last report said that the process still ran. |
| **Status not reported** | A report arrived without a running state. |
| **Awaiting observation** | No report has arrived yet. |

The viewer does not poll the process. Output arrives only when the model
checks on it. The surface keeps the last 16 KiB of output and previews 12
lines or 1,600 bytes, whichever is less; **Show more · N bytes hidden**
shows the kept output. **Original observations** opens the underlying
calls as separate rows. To copy the full recorded command and output,
hover the shell call and press Cmd-C.

This surface is read-only. The interactive shell is the
[Terminal](terminal.md) tab.

## Activity groups

Consecutive tool calls, thinking, and commentary attached to work can
appear under one header. Questions, approvals, user messages, and ordinary
assistant prose separate work runs. The group header summarizes the work
and can show running or failed status. Open it to inspect its items.

Groups start collapsed. Use **Toggle Compact** in the command palette to
open or collapse groups across conversations. This resets individual group
choices; it does not fold turns or change individual call-result folds.
The viewer saves the setting and individual choices. A search or timeline
jump can open the group containing its target. See
[Desk work grouping](../ev-desk/activity-grouping.md) for the detailed rules.

Compact changes only the display. To shorten the history sent to the
model, use [`/compact` in the terminal](../context.md#compact-on-demand).

### Thinking rows

A thinking row is closed by default. Open it to read the text.

| Label | State |
| --- | --- |
| **Thinking...** | The segment still receives text. |
| **Thought for 3s** | Complete, with a duration (an example). Under one second the label shows milliseconds. |
| **Thought** | Complete, without a duration. |
| **Thought (interrupted)** | The turn stopped during the segment. |

**(capture limit reached)** after the label means that the server stopped
recording that segment's text at its size limit.

## Approvals and questions

An approval asks you to allow or deny one pending tool call, for example
in a session that runs in the `ask` permission mode. The row shows
**Requested approval**, the tool, what the call would do (4 lines, with
**Show all (N more lines)** for longer effects), and **Approve** and
**Deny**. If another client controls the session, the row says
**Answering takes control from** that client. A decided approval folds to
one line: **Approved**, **Denied**, or the recorded reason, then the tool
and the first line of the effect.

A question comes from the model's `ask` tool. While it waits, the row
reads **Answer in composer**; click it to answer in the
[Composer](composer.md). Once answered, the row folds to a line such as
**Asked 2 questions**; open it to read your answers.

## Reading position and live output

The feed follows new output only when you ask for it, by one of two
actions, and stops when you scroll up. When a session opens, the viewer
scrolls once to your latest message, unless it saved a position for that
session or you already scrolled.

- Sending a message scrolls to the end and starts following.
- Pressing the down-arrow button (tooltip **Jump to latest**, shown at
  the bottom right while the end is out of view) scrolls to the end and
  starts following.
- Scrolling up stops following. Reaching the end by scrolling by hand
  does not start it.

While following, the end stays in view as rows arrive, stream, grow or
shrink (an approval card that collapses). Without it, new rows and
streaming text leave your place where it is.

Typing while the feed has focus starts a message: the message box takes
the keyboard and the typed words. Space still scrolls, and while a
search runs `n` and `N` move between its matches.

## Search

Press Cmd-F, or `/` while the feed has focus, or run `/search`. A
**Search this chat** bar opens over the feed. Matching is exact and case
sensitive. It covers your messages, answers, the streaming answer, and
tool output, including text in folded groups. Diff and review rows are
not searched.

| Key | Action |
| --- | --- |
| Enter, Shift-Enter | Next and previous match in the search bar. |
| `n`, `N` | Next and previous match while the feed has focus. |
| `/` | Selects the search query while the feed has focus. |
| Esc | Closes search and returns keyboard focus. It leaves the feed at the current match, or restores the previous position if there is no match. |

The field shows the position and count, such as `3/12`, `no match`, or a
count ending in `+` when it reaches 100,000 matches. A query is limited
to 4 KiB.

## Copy

- Hover a message or an answer and click the copy icon. Your message is
  copied without surrounding space; an answer is copied as its Markdown
  source.
- Hover near the top of a text code block to reveal **Copy code** at its upper right. The
  button copies the full block as plain text, including offscreen lines.
  It keeps indentation and blank lines and uses LF line endings.
- Drag across rendered prose, code, or tool output and press Cmd-C to copy
  the selected text. Double-click selects a word. Triple-click selects
  the displayed paragraph or logical code line, without its terminating
  newline. Drag after either click to extend by the same unit. These
  gestures and **Copy code** also work in Markdown file previews. A
  plain click opens a link. Drag across its text to select it.
- Hover a shell call and press Cmd-C to copy its command and recorded
  output. Cmd-C over another feed row copies that row's text.

The fork icon beside the copy icon starts a [fork](forks.md) from that
message.

## Comments

The feed does not currently provide the review-comment workflow for
attaching draft comments to rows and sending them as a review.

## For contributors

- [transcript.rs](../../crates/ev-protocol/src/transcript.rs) folds the journal.
- [row](../../crates/ev-live/src/row/) derives feed rows and grouping.
- [feed](../../crates/ev-desk/src/feed/) draws the feed, handles search,
  selection and copy, and tracks reading position.
- [Desk architecture](../ev-desk/README.md) describes the viewer's crate
  boundaries.
