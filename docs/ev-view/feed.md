# Feed

The feed is the scrolling record of one session in the viewer, ev's macOS
desktop app. A session is one unit of agent work that the ev server owns.
The feed shows everything the session recorded: your messages, the model's
answers, each tool call (one use of a capability offered to the model) and
its result, approvals, and questions.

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
again; the session keeps its conversation. A `/compact` request on such
a connection ends the same way, not with **Compaction failed**. See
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
| `edit_file`, `write_file` | A diff with old and new line numbers. It is open by default when the file is inside the session's directory. A diff longer than 11 lines shows 10 and **Show N more lines**. The file name opens the file (tooltip **Open in editor**). |
| `shell`, `experiment` | One output surface per process; see [Shell output](#shell-output). A test run adds a line such as **Ran 12 tests** (an example) with one row per test file and case; failed ones start open. |
| `plan` | The turn's progress checklist, at the turn's first `plan` call. Later calls update that row in place. It stays open after the turn ends; a click folds it. |
| `subagent` | The child session's steps, under the call, when you open it. See [Subagents](../subagents.md). |
| `ask` | The question row; see [Approvals and questions](#approvals-and-questions). |
| `skill` | A link that opens the skill file instead of a copy of its text. |
| Memory recall | **Recalled N memories**: the facts ev showed the model. See [Memory](../memory.md). |

[Session tools](../tools.md) describes what each tool does.

### Shell output

A `shell` call can start a process that outlives the call. Later `shell`
calls report on it. The feed merges those reports into the call that
started the process, so one command has one surface. A later report keeps
its own row only when it failed, was interrupted or skipped, or carries
test results or attachments.

The surface starts folded to a structural preview of the script: up to
three top-level statements in source order, separated by `; `. A leading
`set -e`, `set -u`, `set -x`, or `set -o pipefail` (and clusters of
those) is setup, so it is not the preview; the expanded surface still
shows the exact command. If nothing but that setup remains, the surface
keeps its first line. `&&`, `||` and pipelines stay in the preview, and
a trailing `&` ends its statement, so the next statement follows after a
space rather than a `; `. Supported forms summarize: a standalone loop,
conditional or function definition with a one-line header shows that
header and an ellipsis, and a heredoc shows only the invoking command.
A single foreground `python` or `python3` command using `-` and one quoted
stdin heredoc instead shows `python3 · embedded script` (or `python`),
retaining the optional `-u` and `-B` flags when each appears once. The
quoted delimiter must contain only letters, digits or underscores. Other
options, arguments, redirects, operators and unquoted delimiters keep the
usual structural preview. This label describes the syntax, not the script's
purpose or execution. A single foreground simple command with literal
command-scoped assignments shows `env(N) ·` before the command when its
assignment prefix exceeds 24 Unicode characters, including separating
whitespace. `N` counts assignments, including duplicates and empty values.
Short prefixes stay visible. Plain names use ASCII letters, digits and
underscores, and cannot start with a digit. Unquoted values accept letters,
digits and `_-./,:@%`; literal single- and double-quoted values are also
accepted. Double-quoted expansions and escapes, unquoted tilde, ambiguous
escapes, dynamic commands, redirects, lists and pipelines keep the usual
structural preview. This is not redaction: the original command remains
available. A script with more statements ends with `+N more`, which is never
cut; a body cut to fit the line ends with an ellipsis, before that count
when both appear. A multiline header or body that the preview cannot read
with confidence falls back rather than joining lines: a standalone
`for f in a b` with `do … done` below it, or `if true` with `then … fi`
below it, keeps the first-line fallback. In the terminal surface title,
that fallback may also keep a `+N lines` suffix. Input that cannot be
previewed faithfully, such as malformed syntax, an inline comment inside
a multiline construct, a compound form inside a larger statement, or a
script over 16 KiB, also falls back to its first line. Open the surface
to see the command, its output, and a status:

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
shows the kept output. **Copy transcript** copies the command with the
recorded output. **Original observations** shows each underlying call as
its own row, with **Copy original result** and a **Return to terminal**
link.

This surface is read-only. The interactive shell is the
[Terminal](terminal.md) tab.

## Activity groups

This section describes the classic viewer's grouping rules. For current Desk
rules and the comparison with iOS, see [Desk work grouping](../ev-desk/activity-grouping.md).

Within a turn, the feed folds a run of consecutive tool calls and thinking
segments under one header when the run has at least two visible items. A
thinking segment is reasoning text that the model provider streams. An
illustrative open group:

```text
v 3 commands  1 thought                                   4.2s
    Thought for 2s
    Ran cargo check
    Ran cargo test
    Ran git status
```

Anything else ends the run: an answer, a message from you, an approval, a
question and its `ask` call, a memory recall, a note, a `session_send`
call, and the turn's plan row. Merged shell reports, diffs, test rows, and
child sessions do not count toward the two items.

The header shows, in order:

- A label: **N commands** when every call is `shell` or `experiment`,
  **N memory actions** when every call is `memory`, **N tool calls**
  otherwise, and **N thoughts** for a run with no calls. A run with both
  adds the thought count.
- A preview of the last call while it has no result yet; otherwise a
  short tally of the calls and any test results.
- **N calls failed**, when calls failed.
- Lines added and removed by file changes, and the time from the first
  call's start to the last call's end.

The header icon shows running work while any item in the group is live,
and a failure when a call failed, so a folded group still tells you its
state.

In Desk, groups start collapsed. Click a header to open just that group.
Closing it does not change which call results you opened inside. A search
or transcript jump can open the group that contains its target without
changing the default for other groups.

Use **Toggle Compact** in Desk's palette to open all groups or collapse
all groups again. This bulk action resets individual group choices, not
whole-turn or call-result folds. Desk remembers the bulk setting and
individual choices across launches. Without a saved workbench compact
preference, groups start collapsed.

In the classic viewer, groups start open. Click a header to fold or open
one group without changing which call results you opened inside it.

The classic viewer's **Compact** toggle in the session bar collapses every
activity group in every turn, and shows as selected while it is on. While
Compact is on, groups that appear later start collapsed: groups of the
running turn, of new turns, of conversations you open, and of loaded
subagent activity. Compact never folds a whole turn and never hides an
answer. It is one viewer-wide setting: every open conversation follows
it, and the viewer remembers it across launches; see
[What persists](workspace.md#what-persists).

| Action | Effect |
| --- | --- |
| Turn Compact on | Every group collapses, including groups you opened. |
| Turn Compact off | Every group opens, including groups you folded. |
| Open a collapsed group while Compact is on | That group opens and Compact turns off. Every other group stays collapsed; later groups start open. |
| Jump to an item, from the timeline or a search | The group that holds the item opens; Compact stays on. Streaming and switching tabs never change Compact. |

`/fold` and `/unfold` in the composer, also listed in the palette's
**Commands** scope, fold and unfold every turn; they do not change
Compact. Compact is unrelated to `/compact`, which compacts the model's
context.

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

Press Cmd-F, or `/` while the feed has focus, or run `/search`. The
composer becomes a **Search this chat** field. Matching is exact and case
sensitive. It covers your messages, answers, the streaming answer, review
comments, and tool output, including merged shell reports and the
contents of folded groups.

| Key | Action |
| --- | --- |
| Enter | Keeps the query and moves focus to the feed. |
| `n`, `N` | Next and previous match. |
| `/` | Edits the query again. |
| Esc | Leaves search and returns to your message draft and position. While you edit a kept query, restores that query. |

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
- Use **Copy transcript** and **Copy original result** on shell output,
  and **Copy original arguments** and **Copy original result** on calls
  to external tools.

The fork icon beside the copy icon starts a [fork](forks.md) from that
message.

## Comments

A comment attaches a note to a specific place in the feed and reaches the
model with your next message, as a review. You can comment on a block of
an answer, a line or range of a diff, your own prompt, a tool call, a
test, a plan step, or a question.

1. Hover the place. A comment button appears beside it.
2. Click the button. The composer changes to **Adding a comment** and
   keeps your message draft.
3. Write the comment and press Enter, or click **Add comment**. Esc
   cancels.
4. Repeat for other places. Draft comments show at their anchors with
   **Edit** and **Delete**.
5. Send. A chip above the composer reads, for example, **2 comments ·
   Send review**. Click it or press Enter; the text in the composer
   becomes the review's summary.

Draft comments are saved on your machine, per session, in the
`view-reviews` directory of ev's state directory. Sent comments are part
of the session, so every viewer shows them at their anchors.

## For contributors

- [transcript.rs](../../crates/ev-protocol/src/transcript.rs): `Transcript`
  folds events into entries, turns, and items.
- [rows.rs](https://github.com/cirocosta/ev/blob/144c5067db7de602f8f910b010565f7d159c3669/crates/ev-view/src/session/rows.rs): the `Row` enum and
  which rows the transcript shows;
  [activity.rs](https://github.com/cirocosta/ev/blob/144c5067db7de602f8f910b010565f7d159c3669/crates/ev-view/src/session/rows/activity.rs) holds
  the grouping rules and
  [folds.rs](https://github.com/cirocosta/ev/blob/144c5067db7de602f8f910b010565f7d159c3669/crates/ev-view/src/session/rows/folds.rs) the saved
  disclosures and their defaults.
- [cards.rs](https://github.com/cirocosta/ev/blob/144c5067db7de602f8f910b010565f7d159c3669/crates/ev-view/src/cards.rs): the cards for turns,
  messages, tool calls, approvals, and thinking.
  [group_summary.rs](https://github.com/cirocosta/ev/blob/144c5067db7de602f8f910b010565f7d159c3669/crates/ev-view/src/cards/group_summary.rs)
  labels group headers; [labels.rs](https://github.com/cirocosta/ev/blob/144c5067db7de602f8f910b010565f7d159c3669/crates/ev-view/src/tools/labels.rs)
  holds the verbs.
- [terminal.rs](https://github.com/cirocosta/ev/blob/144c5067db7de602f8f910b010565f7d159c3669/crates/ev-view/src/terminal.rs) and
  [session/terminal.rs](https://github.com/cirocosta/ev/blob/144c5067db7de602f8f910b010565f7d159c3669/crates/ev-view/src/session/terminal.rs):
  shell output. [diff.rs](https://github.com/cirocosta/ev/blob/144c5067db7de602f8f910b010565f7d159c3669/crates/ev-view/src/diff.rs): diffs.
  [question.rs](https://github.com/cirocosta/ev/blob/144c5067db7de602f8f910b010565f7d159c3669/crates/ev-view/src/question.rs): question rows.
- [listing.rs](https://github.com/cirocosta/ev/blob/144c5067db7de602f8f910b010565f7d159c3669/crates/ev-view/src/session/listing.rs): layout and
  reading position;
  [folding.rs](https://github.com/cirocosta/ev/blob/144c5067db7de602f8f910b010565f7d159c3669/crates/ev-view/src/session/folding.rs): toggles and
  Compact, whose saved setting lives in
  [layout.rs](https://github.com/cirocosta/ev/blob/144c5067db7de602f8f910b010565f7d159c3669/crates/ev-view/src/layout.rs). A group is collapsed
  when Compact differs from its entry in the folds' exception set.
- [search_ui.rs](https://github.com/cirocosta/ev/blob/144c5067db7de602f8f910b010565f7d159c3669/crates/ev-view/src/session/search_ui.rs) and
  [search.rs](https://github.com/cirocosta/ev/blob/144c5067db7de602f8f910b010565f7d159c3669/crates/ev-view/src/session/search.rs): search.
- [review.rs](https://github.com/cirocosta/ev/blob/144c5067db7de602f8f910b010565f7d159c3669/crates/ev-view/src/review.rs),
  [reviewing.rs](https://github.com/cirocosta/ev/blob/144c5067db7de602f8f910b010565f7d159c3669/crates/ev-view/src/session/reviewing.rs), and
  [comments.rs](https://github.com/cirocosta/ev/blob/144c5067db7de602f8f910b010565f7d159c3669/crates/ev-view/src/comments.rs): comments.

Use the [Feed showcase](https://github.com/cirocosta/ev/blob/144c5067db7de602f8f910b010565f7d159c3669/docs/ev-view/showcase.md) to compare card states without
running a model, and read [Viewer internals](https://github.com/cirocosta/ev/blob/144c5067db7de602f8f910b010565f7d159c3669/docs/ev-view/architecture.md) before you
change how rows are laid out.
