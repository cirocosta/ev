# Desk

Desk is ev's desktop workbench for conversations, workspace files, and repository review. It runs on
your computer; the owning server stores session history and runs tools. See [Remote work](remote.md)
to connect another server, or [iOS](ios.md) to use a phone.

Start with [sessions](#start-a-session) and [sending work](#send-a-message-or-run-work). For everyday
navigation, see [the workbench](#organize-the-workbench) and [shortcuts](#settings-and-shortcuts).

## Install and open Desk

On **macOS 14 or later**, `make install` installs `ev` and the `ev-view` wrapper in `~/.cargo/bin`
and the app in `~/Applications` (override with `BINDIR` and `APPDIR`). Run `ev view` or open the app.
Use `make install INSTALL_VIEW=` for the CLI alone; reinstall if you move it. `make macos-app` builds
a self-contained, locally signed but not notarized bundle and zip in `dist/`.

On **Linux**, the experimental SDL2/OpenGL 4.3 X11 preview runs in the foreground; see the
[development build](../README.md#run-a-local-development-build). Use `ev view --linux-preview --demo`
(no server) or `ev view --linux-preview --socket /absolute/path/to/ev.sock`. Wayland and mixed-DPI
are not covered.

| Command | Opens or prints |
| --- | --- |
| `ev view` | Opens or raises the workbench. |
| `ev view open ID` | Opens a session on any listed machine. Use the full ID when in doubt: a shared prefix selects the first match. |
| `ev view DIR` | Starts a local session in an existing directory and opens it. |
| `ev view DIR --resume ID` | Opens an existing local session in that directory; the lowercase hexadecimal prefix must uniquely match. |
| `ev open PATH` | Opens a local file or directory in a separate warm editor window, without starting or connecting to a server. |
| `ev view review [DIRECTORY]` | Opens local [Repository Changes](#review-a-repository). |
| `ev view monitor …` | Opens a dedicated pull request [monitor](#monitor-a-pull-request). |
| `ev view settings` | Opens Settings. |
| `ev view sessions` | Prints sessions from all listed machines and exits. |
| `ev view dump [--full] FILE` or `ev view dump [--full] --live ID` | Prints saved events or a live session as text without a window. |
| `ev view showcase` or `ev view showcase --feed` | Opens Desk with synthetic data and no server. Use `--feed` for five conversation tabs covering review, edits and tests, running work, steering, and prose. |

`open`, `review`, `settings`, `monitor`, `sessions`, `dump`, `perf`, and `showcase` are reserved
subcommands. If a directory has one of those names, use `ev view -- NAME`.

On macOS, Desk uses the local Unix socket at `$EV_STATE/ev.sock` (`~/.local/state/ev/ev.sock` by
default) and starts the local server if absent. It asks that server which other machines to show. A
second launch with the same state, settings, `CODEX_HOME`, and `HOME` hands the request to the running
workbench. If the CLI cannot find `ev-view`, install it beside `ev` or on `PATH`.

A server started from Finder or the Dock normally uses your login shell's `PATH`; a running server's
environment does not change. Check the owning server's environment for missing tools. Opt out with
`open --env EV_LOGIN_PATH=0 ~/Applications/ev.app`.

## Start a session

Open Home with **Cmd-N**. Pick the machine and type what you want to do, or use **Start** to create an
idle session. Opening Home doesn't create one. **Cmd-Shift-N** is for an existing directory on the
selected machine, or a new persistent folder. An in-place directory is not a copy: the session edits
that directory directly. See [Sessions](sessions.md) for what archiving does to each kind of workspace.

On Home, enter comma-separated **Labels** such as `release, backend`. Labels organize sessions without
changing the prompt or workspace. Desk trims spaces, preserves case, and reuses matching label identities,
including labels migrated from work projects. Edit labels in **Details**. If the server lacks label support, Desk refuses the
start or edit and retains your draft. **Retry** after an uncertain start preserves the original labels and
creation request.

Use **Add context** or `@` to choose a machine, add a writable copy (`@repo:OWNER/NAME[#BRANCH]`), or
use an in-place directory (`@dir:PATH` or `@PATH`; absolute or under `~/`). Without a branch, a
repository mention uses the default branch. You cannot combine a copy with an in-place directory.

Paste a GitHub repository, pull request, or Jira browse URL right after `@` in the Home message.
For example, use `@https://github.com/acme/app/pull/42` or `@gh-pr:acme/app#42`. Press Space or Tab
to attach it, or Esc to keep it as text. Click an attached source to edit or remove it.

Choose **Add sources** for multiple inputs. Use a unique folder name and URL. Git needs an explicit
**Branch**; **Advanced** can pin a full 40-character lowercase commit hash. **Add source** saves locally.
Finish or cancel edits before sending. In **Advanced > Edit batch**, use one line per input, then choose **Apply batch** (Cmd-Enter):

```text
code=git:https://github.com/acme/app.git#main
review=github-pr:https://github.com/acme/app/pull/42
ticket=jira:https://acme.atlassian.net/browse/APP-42
```

A second `#` after a Git branch pins a commit. Pull requests add a pinned head checkout and captured
discussion. Jira adds `issue.json`, not comments or attachments. The selected server uses its own
credentials. Capture only what session readers should see: captures persist after upstream access changes.

If you try to replace or close Home, or quit Desk, while a plain session create is unresolved,
Desk shows the original setup. **Continue setup** resumes it without creating another session.
After a lost reply, **Retry** uses the original request and connection. **Discard setup** keeps
the draft in memory on Home without sending it. It does not cancel a session already created on the
server.

On normal **Quit**, Desk saves the unsent Home draft, even if you put the page away.
Open Home after relaunch to resume it. Restoring the draft does not start a session or send a
message. The draft keeps the message, labels, mode, source pills, literal text and the machine Home
would have used, if known. A different default at relaunch does not replace that machine.
A pull request staged from Changes needs its current route selected again. Images come
back as named, unavailable selections in their original order, not as file paths or uploads.
Remove them and attach the images again before starting.

Desk waits for the Workbench save. If the draft exceeds 1 MiB encoded or 256 image selections, or the
writer fails, Quit is refused and the draft stays open. If a saved reference cannot be read,
Home offers explicit discard instead of overwriting it. To recover it instead, restore the
original payload and manifest and relaunch. Only normal host Quit waits for this save. Fallback
shutdown, force quit, a crash, or interrupted submission does not guarantee recovery.

A source-backed start opens the conversation with your first message and setup progress. Network-source sessions
are recorded before fetching; local-only sessions are recorded when ready. Enter queues ordered turns even in hidden tabs.
Unsubmitted text stays a draft; shell and slash commands wait. On refusal or uncertain create, unsent text returns.

**Retry** prepares the same sources or resends a failed create with the same session ID. **Edit sources** opens a new
start with those sources and your first message, leaving any recorded session alone. First send or clear other Home
drafts (including labels or context only). Closing Desk doesn't cancel accepted setup; words still waiting for an
unrecorded session aren't restored.

## The assistant

Open a conversation from **Assistants**. On a supported server, use **+** to pick a name, machine,
optional project folder (fixed after creation), and instructions. Each assistant keeps its own history on that machine.
Open **Assistant details** from the tab's context menu, or from the palette (Cmd-K) while the assistant is on screen, to rename it or edit instructions for the next turn. If settings change elsewhere,
select **Use latest revision** to refresh the form without losing your edits. Named assistants have no schedules or triggers.

The assistant has no **Archive** action. Keep typing in the same tab, even after a restart.
Desk carries your draft, images, and model choice forward. Scroll up to read or copy earlier messages.

### The panel in the menu bar

On macOS, click ev's menu-bar waves. The number counts sessions waiting for approval or an answer.
**Needs You** lists the newest of these, and **Working** lists running sessions, not their helpers.
Choose an assistant by name and machine: the local Default opens in quick chat; others open in Desk.
The panel grows with the latest exchange. Scroll for older messages, or paste or drop images.

- **Esc**, **Cmd-W**, or a click elsewhere hides the panel. A running turn goes
  on; **Stop** in the header ends it.
- **Open in ev** continues in the main window. Files, changes, other sessions, and settings open there too.
- Plain unsent text can follow you between windows if the other box is available.
  Drafts with images, a model or effort choice, or Plan or Goal mode stay where you wrote them.
- **More** in the panel opens the native menu again.

**Window > Assistant Panel** shows or hides the local Default's panel. The command has no default
shortcut; [bind one](#settings-and-shortcuts) to `app.assistant_panel`.

## Send a message or run work

| Key | Result |
| --- | --- |
| Enter | Starts a turn if idle; otherwise steers the current model turn. |
| Cmd-Enter | Queues a separate turn after active work, or starts a turn if idle. |
| Shift-Enter | Inserts a newline. |
| Esc | Stops an active turn or leaves the current composer interaction. |
| Ctrl-G | Opens the larger draft editor; Cmd-Enter there saves and closes. Cmd-W asks before dropping unsaved changes. |

A steer names the running turn; if it already ended, it is refused rather than sent to the next turn.
**Sending**, **Steering**, and **Queued** distinguish unconfirmed input, recorded steer, and recorded
input awaiting a turn. The pending row's remove control discards input that hasn't run. If the response
is uncertain, check the feed and use the offered retry. It keeps the original draft, mode, owner, and
input ID; an earlier request may already have been accepted.

Only one client controls a session at a time. If another viewer, terminal client, or parent session has
control, Enter first asks you to confirm; Enter again takes control and sends. `/stop`, setting a goal,
implementing a plan, and starting voice may likewise ask first. Typing `/plan` takes control
immediately; Esc to stop, approvals, and question answers can also take control on the first action.

Type `/` to see suggestions. Use Up/Down and Enter or Tab to choose one. Use `/model` and `/effort` to
set the next message's model or reasoning effort, `/stop` to interrupt, `/rename` to change the title,
and `/help` to show suggestions. Desk does not change permissions in the composer; the Details tab
reports the current mode.

A running model turn shows **Thinking...** until its first reply, thought, or tool call.

### Run one shell command

In an established session, type `!` as the first character, for example `!pwd`, to switch to **Shell
mode**. Enter runs directly on the owning server in the session workspace, without asking a model.
Leading space keeps it an ordinary message. While it runs, you may queue a normal message but cannot
steer the shell. Shell mode itself doesn't queue or accept images and is unavailable in Plan mode
and read-only sessions. If delivery was uncertain, check the feed; retrying the
unchanged retained draft keeps the request ID. For an interactive shell, [open a
terminal](#open-a-terminal).

### Plan before implementing, or set a goal

1. Type `/plan ` or select its chip, then describe the work. Turning the
   mode on doesn't start a turn or create a file. A mode switch during a
   turn takes effect afterward; while it waits, Enter queues instead of
   steering. Use **Steer current turn** if that's what you intend.
2. The model edits `.ev.local/plans/<session-id>.md` and uses
   `present_plan` to present the saved version. Open the path on the Plan
   line to review it. **Recheck plan** after an external edit; ask the
   model to present a changed draft again.
3. When **Plan ready** appears, clear unsent text, pending input, and
   unsaved editors before choosing **Implement until complete**. The
   session must be idle and have no unfinished child work or paused
   goal. The server checks the version and exact text. The accepted
   text becomes the goal's objective; later file edits don't change it.
   Presentation accepts up to 256 KiB; implementation accepts up to
   16 KiB. If acceptance is uncertain, use **Retry implementation**.

To leave Plan without implementing, press Backspace in its empty box; the file stays. A working goal
blocks changing Plan mode. Presenting a plan isn't approval, and the `plan` tool's progress checklist is
separate. The Claude Code adapter cannot present a plan for this handoff.

To run a goal without a plan, type `/goal ` and an objective, then press Enter. Goals need server and
provider support and can't include photos. The composer shows **Goal active** even as you type. Enter still
steers a running model turn. Under **Goal** in Details, see usage and objective or choose
**Pause**, **Resume**, **Edit**, or **Clear**. A stop, failure, or restart pauses the goal.
Resuming preserves usage. Set an optional token cap with [goal commands](http-api-routes.md#goals).

### Answer, approve, or attach an image

The turn waits for a blocking answer. **Decline to answer** tells the model you declined the entire question without taking control.
On servers without guarded answers, Desk asks you to upgrade instead of sending the decline. The model keeps working during `ask_async`; your later reply steers or starts a turn.
Choose Approve or Deny on approval cards. The bell returns to awaiting sessions; **Mark all read** updates their servers.

Paste a copied image with Cmd-V or drop image files onto a session. The chip reports preparation,
upload, and failure; wait for completion or retry/remove a failed chip before sending. Desk scales the
long side to at most 2,048 px and encodes to an 8 MiB limit. Use the chip's pencil to annotate an unsent
image, **Annotate** on a transcript image preview to attach a marked copy, or `/draw` for a blank sheet
in an established session. The original stored image doesn't change. Select/Arrow/Rectangle/
Ellipse/Line/Freehand/Text use `v a r e l p t`; Cmd-Z undoes. **Apply** or **Attach** requires a mark;
canceling doesn't attach anything.

## Read, search, or fork a conversation

The feed keeps your reading position while new output arrives. Send a message or click **Jump to
latest** to follow streaming output; scrolling up stops following. Scrolling to the end by hand does not
resume following. Expand a group, then a commentary heading to see its calls. With the feed focused,
Tab and Shift-Tab move through visible fold headings; Enter or Space toggles the focused heading.
**Toggle Compact** resets groups but preserves commentary folds. Groups start closed. Shell rows aren't terminals.

An **Edited files** card lists a turn's file-tool edits. Click **Review changes** to read the recorded
patches, or click a file to start there. Missing patches are marked. This is not the current Git diff.
The duration and tokens show while the pointer is on the answer or its end line, and always on failure.

Use **Cmd-F**, `/search`, or `/` while the feed has focus. Search is case sensitive and includes folded
output, not diff or review rows. Enter/ Shift-Enter navigate matches in the search field, and `n`/`N` do
so in the feed. Escape returns focus without clearing your message draft. Hover a message's copy icon to
copy it (answers use Markdown source), use **Copy code** for the whole block, or drag-select and press
Cmd-C. When you return to a session with an empty message box, Cmd-C still copies that session's
retained feed selection. A draft or an image attachment keeps its normal copy behavior.
Right-click a Markdown link to **Copy Link Address**; a read, create, write, or edit path to **Open in Editor** in the call's workspace (at the recorded line if available, not a synthetic preview line); or a child's name or scheduling task to **Open Session** after Desk confirms the exact child on its bound machine. Unconfirmed wait entries are inert. Narrow wait rows prefer compact IDs and count entries that don't fit.

A fork starts a new top-level session with conversation history through a recorded message. Use the
message's fork icon for an earlier point or `/fork [PROMPT]` for the latest eligible message. Bare
`/fork` starts idle unless it has an image. The original continues under its current controller. The
fork opens alongside it **and shares the same directory**; use a separate checkout for isolation. Goals,
Plan selection, child delegations, voice, and ownership of a session volume do not transfer. The
origin's cleanup can still affect a shared path.

If the reply was lost, choose **Review unresolved fork** and check whether the fork exists. **Retry
saved fork input** keeps the original request, **Restore saved draft** recovers the text and images for
editing without sending, and **Discard saved fork** drops the local request.

## Edit and preview files

Use **Cmd-P** to find a workspace file, or **Cmd-E** / `/files` for the tree. Session files come from
the owning server; `ev open PATH` is a separate local editor. Opening a file again focuses its existing
tab. Files open in the editor; Markdown links in answers open a rendered companion tab.

**Cmd-Shift-V** or **Open Preview** previews a draft. Open a picture in **Files** or click an inline
image to zoom. See [File previews](desk-previews.md) for formats and limits.

The editor opens in Vim NORMAL mode. Use `i` to type, Esc to return, and `/` then `n`/`N` to search.
Select with `v`/`V`/Ctrl-V; use `u`/Ctrl-R to undo/redo. Yanking or deleting replaces the clipboard.
Over a selection, `p` also copies the replaced text; `P` keeps the clipboard. A single-line paste of
characters fills each row a block reaches. Save with Cmd-S, `:w`, or NORMAL Enter.
`:q` refuses unsaved edits; `:wq`/`:x` save and close. **`:q!` and Discard draft discard local edits.**

Versioned saves refuse to overwrite newer disk changes. **Copy draft** preserves your text before
**Reload from disk**. **Take control to save** retries that same save after control is granted. The
editor opens UTF-8 files up to 2.5 MiB with a current server; older builds may enforce smaller limits.
Git change marks require both versions to be no larger than 2 MiB.

## Open a terminal

In an open session, use `` Ctrl-` `` (**Open Terminal**) to focus its terminal or start one to its
right. **Cmd-T** starts an additional terminal. It runs a login shell in the session directory on the
owning server, not on the viewer's computer. Terminal keystrokes and output are not part of the
transcript, and the agent does not see them.

Ctrl-C interrupts the shell program; Ctrl-W goes to the shell. Scroll back or drag to select, Cmd-C or
Cmd-Shift-C copies, and Cmd-V pastes. A key returns to the live screen before sending input. A second
viewer that attaches to the same terminal takes control of it.

Closing a terminal tab ends the shell; quitting Desk leaves it running. When the focused terminal tab
closes, Desk keeps the keyboard in its session if the conversation is open. Reopening Desk attaches to
the same terminal ID; use **Reconnect** after a network drop. A server restart or archiving ends the
terminal. For **Terminal close uncertain**, close the restored tab again to retry the same ID.

## Open a browser

On macOS, if the native browser is available, use **+ > Browser** to open or focus the browser tab
beside the session. Use the address bar and Back, Forward, or Reload. It runs in Desk, unlike the
server's [browser tool](tools.md#browser-and-desktop).

For a local, read-only rendering of the current draft, use [HTML preview](desk-previews.md#html).

## Review a repository

Use **Cmd-Shift-C** outside Terminal, `/changes`, or **+ > Changes** from a host session, or `ev view
review [DIRECTORY]` from a shell. Changes reads Git on that machine. Click the repository name to choose
a different checkout there.

**History** opens the current branch (or detached `HEAD`), newest first. It selects uncommitted work and lists its files beside the commits. **Search commit messages** matches literal text regardless of case and hides uncommitted changes until cleared.

**Staged changes** compares HEAD to the index. **Unstaged changes** compares the index to the worktree and includes untracked files. Partly staged files can appear twice. **Unresolved conflicts** are separate and have no two-tree patch.

Click a file or the selected row again to open its tab; in a narrow window, the first click opens it. Open a commit or group as a read-only diff. **Jump to file** navigates the diff; use **Unified** if **Split** is too narrow. Diffs count skipped lines and highlight changed words. Merge commits show the first-parent patch.

History refreshes while visible, less often for large lists. **Refresh Changes** refreshes immediately or retries a failed read. If a read fails, History keeps prior counts and the tab keeps its last file list, even if empty. An unavailable notice marks the data as stale.

Use matching builds and update Desk first if upgrading separately. A server that cannot report conflicts leaves History counts and Changes unavailable; update the server. Older Desk builds may reject file lists with a `conflicted` entry.

**Pull Requests** uses the selected checkout's GitHub origin and the owning server's access. Each row
has the title, number, author, state and the age of the last update. Select a PR to open its tab;
selecting it again focuses the same tab. Switching between **Summary** and **Changes** doesn't open
another tab.

**Summary** shows, from top to bottom:

- The state, title, author, age, and head and base branches.
- A read-only card with reviews, checks and labels. The checks row is one
  line, such as "2 of 12 checks failed". Select it to list each check with its
  state, and select a check to open it on GitHub.
- **Description**. A long one is cut; **View more** shows the rest.
- **Activity**: the opening, commits, comments, reviews, inline review threads
  with their path and line, and the merge or close, in time order.

Ages are short ("12m", "3d"); the full local date is their accessible name. The server reads commits and
checks together with the review threads. It gives the newest 100 commits and the first 100 checks of the
head. A server that doesn't send one of these facts leaves its row or entries out, so Desk never reads a
missing fact as an empty one.

**Changes** reads the PR's changed files from the owning server, one page at a time. Select a file to
see its patch. Use **Files on GitHub** for patches that are unavailable or too large to show in Desk.

**Refresh** keeps the last visible conversation while rereading, and refuses a checkout whose origin now
resolves to a different repository. **Copy GitHub link** copies the resolved PR URL. **Start session**
stages the PR as an input; reading it doesn't create a checkout or volume. Check logs are not part of
this desktop reader.

Below the conversation, Desk offers what the server says your account may do: **Comment**, **Approve**,
and a merge by squash, merge commit, or rebase. **Approve** sends the text in the box with the review. A
merge asks you to confirm. Both apply to the commit you are reading. If GitHub's answer is lost, **Check
again** asks about the same write and does not send it twice.

If Quit would lose a local comment or unanswered operation, Desk shows its recovery dialog, even
for a closed PR tab or unavailable server. **Copy draft** copies all the text, and **Copy operation
details** preserves the original write identity when present. Keep working or explicitly discard the
local work, then quit again. Discarding a receipt does not undo an operation that may already have
been applied; the dialog never sends anything.

### Monitor a pull request

```sh
ev view monitor --root DIR --repo OWNER/NAME --number N [--machine NAME]
```

DIR must be an absolute path as seen by that machine. The target pins the checkout, expected
owner/repository, and PR number. Repeating the same launch raises that monitor; **Refresh** rereads the
PR. A monitor has no workbench persistence, settings writes, or dictation, and closing it doesn't close
the main workbench.

## Inspect the transcript and context

Right-click a message, or Tab to its actions button and press Return, to copy the message or fork
from it. **Show in Transcript** selects the recorded message in **Journal**; **Show Turn Context**
shows the turn's first model request. Without a connection the menu offers only copy actions.
**Inspect transcript and context** in Details or **Show Transcript** opens the journal.

- **Context** lists one request: instructions, tools, and conversation with their sizes and shares,
  then what it left out. Sizes are bytes of text; token counts come from the provider.
- **Journal** lists every recorded line and whether the request had it. Filter by **All**, **Sent**,
  or **Not sent**, and use **Cmd-F** to find. **Esc** clears, then closes search.

With the list focused, **Up/Down**, **Page Up/Page Down**, and **Home/End** move between lines.
**Left/Right** change requests. Use the first or latest button, or select **Request N of M** and type a number; **Enter** jumps and **Esc** cancels. With three or more requests, click a bar to open its first request.
Select a line to read **Readable** text or **JSON**, **Copy**, or **Show in conversation**. Drag the split for more detail or rows.
Claude Code builds its own requests: **Context** is empty, **Journal** is complete.

## Inspect a session and its timeline

**Cmd-R** opens Details: model and permissions, goal and checklist, and working directory. A session with
timers or tickers lists them under **Schedules**, each with its next run and latest results; pause,
resume, or cancel them there. The [session guide](sessions.md) explains how to create them. Use the title
editor to rename a session. Click the session ID there to copy it. Its context menu also has **Open
Transcript**, which opens the journal file read-only in the editor (up to 2.5 MiB). From the sidebar
filter, choose **Machine page** for host load, memory, disk, counts, and server information; **Refresh**
keeps the last report if a poll fails. You can also open a machine page from the **Machines** scope in
Cmd-K. To connect a machine use [Remote work](remote.md); the in-app Connect machine dialog is not
implemented.

Use `/timeline` to inspect a session. **Chart** shows chronological spans and overlap; drag to set a
range and use **Refresh time** to resample open activity. **Breakdown** folds work by **Hot paths** or
shows it **By turn**, scoped by the Chart range. Focus a bar, inspect the smaller frames, or jump to the
transcript when the selection has one unique destination. Breakdown includes eligible direct subagents
automatically; Chart's subagent toggle applies only to Chart. Neither view measures CPU usage or
establishes a critical path. Activity time can sum overlapping work; covered time counts each moment
once. Detached processes appear only in Chart.

## Talk to a session or dictate into an app

**Live Voice** talks to an established session. Enter `/voice` (or `/voice on`) to start. Both suggestions
name the machine that receives your microphone audio, relays it to Codex, and saves final lines in this
session. They also say when starting here ends a call in another session. macOS asks for microphone
access if needed. You can type while talking.
While the owner check is pending, `/voice off` cancels it. A muted microphone shows a crossed-out
microphone in place of the waveform. The blue composer border and waveform show the room is open; click
the square button or enter `/voice off` to end it. Use `/voice mute`, `/voice unmute`, or `/voice cut`
to control the call. Switching tabs doesn't move the call. Use the menu-bar item to return to it, or
**Rejoin** after an interruption. Closing the owning tab ends the call.

**System-wide dictation** types into the focused macOS app; it is not a session or live conversation. In
Settings > General enable it and save, then grant Microphone and Accessibility to ev. Hold
**left Option + Space** with no other modifiers, speak, and release to finalize. Esc while holding
cancels and removes what it typed if the app still has focus. Moving focus stops it and leaves typed
text. It does not submit forms or chat. Closing the last window leaves dictation running; quitting ev stops it.

Dictation is off by default. Enabled dictation installs a keyboard tap for the login session; a
dictation sends audio to `chatgpt.com` under the local machine's configured Codex Dictation role and
`codex login`. If the hotkey does nothing, check that the setting was saved, macOS grants are present,
and the Dictation role is enabled. `~/Library/Logs/ev-dictation.log` records status, errors and
transcript lengths, not the words. The CLI `ev dictate --stdio [--input FILE]` transcribes without
typing: send `finish` or `cancel` on stdin. On Linux supply a 16-bit mono 24 kHz PCM WAV with `--input`.
The microphone cannot be shared with a voice room.

## Organize the workbench

The sidebar starts with **New session** and the [Assistants](#the-assistant) section. **Archive** and
**Settings** are at the bottom. Under **Sessions**, **Filter sessions** uses the top session's machine
and labels. Each search word must match the title or machine name of the same session. A child match
shows its top session. Use **Archive** to find archived work. Each row shows the title, then its state
(**Approval**, **Question**, **Working**, **Failed**, **New result**, **Offline**) or age, and the
machine name for remote work when there is room. Open child sessions from their parent conversation;
their approvals and questions show on the listed session. Open a session from the list or **Cmd-K**;
**Cmd-J** goes to a session needing you, even if the sidebar filters hide it. It clears only the filters that hide that session. **Cmd-B** toggles the sidebar. Click a tab to focus it, drag to
a pane's center to move it, or to an edge to split that pane. Drag the divider to resize the neighbors.
Esc cancels a drag. Cmd-W closes the focused surface first; closing a conversation tab does not archive
it. Cmd-Shift-T reopens the most recently closed tab. While Desk runs, a half-written answer to a question
comes back with its tab; quitting drops it.

Desk keeps tab layout, reading positions, and drafts in private workbench files under `$EV_STATE`,
beside but separate from the server's journal. Terminals, files, and Changes restore by their original
identities. If saving a draft fails, Desk keeps the window open on Quit so you can copy or retry. An unsaved
Details edit also stops Quit: Desk reveals its editor, even for a closed tab, so you can finish the
edit or press Esc to discard it. Use separate state directories when running an older viewer.

For finished work, use `/archive` or **Archive** from the session menu. Archiving stops work, closes the
session and its unarchived children. It keeps history and directories you chose, but discards EV-owned session workspaces, including uncommitted changes. Publish or copy work you want to keep before archiving.
Unsaved file edits or a pending save can block archiving.

Choose **Archive** at the bottom of the sidebar to open **Archives**. Search archived records, open **Full
record**, or use **Start from context** to stage a reviewed summary in a new-session draft. Check one or
more records, then **Delete** and **Delete permanently** to remove their history and attachments for
good, including archived children and unsaved editor drafts. Permanent deletion removes an ev-owned
volume belonging to the deleted session, not a directory you chose. A live child or an offline machine
that could hide a child blocks deletion. Archive review isn't available in Desk.

## Settings and shortcuts

Open Settings with **Cmd-,**. General covers local dictation and SSH worker settings; `EV_HOME` changes
the local settings directory. Providers and Defaults belong to the selected machine and apply to new
work. On a remote machine provider connections and login are read-only; Defaults remain editable. Each
Settings tab saves independently. Reload or close with unsaved edits requires confirmation. Notification
sounds are saved but Desk does not yet play them.

**Cmd-K** opens the **All** palette; it includes sessions, slash commands and actions, and lists
machines. **Cmd-P** searches files in the current workspace and may show partial results while folders
load. Use Up/Down and Enter or Tab to select; Esc closes. A slash command from the palette is inserted
into the message box, not run.

On macOS the app shows keys with Apple's symbols, so Cmd-Shift-C reads ⇧⌘C in menus, the palette,
Settings and hints. This page and the shortcuts file use words, and search accepts them.

Remap the following actions in Settings > **Shortcuts**. The overrides live in
`$EV_STATE/view-shortcuts.json` (action ID to chord such as `"cmd-shift-p"`, or `null` to unbind). On
invalid files or concurrent edits, Desk keeps the current bindings; correct the file or reload before
saving. Fixed composer, tab navigation, and text-editing keys cannot be rebound. `composer.edit`
(Ctrl-G) can be rebound. **Ctrl-W** ordinarily closes a tab, but a terminal gets the key. Cmd-[ and
Cmd-] go back and forward; Cmd-Shift-[ and Cmd-Shift-] cycle tabs; Cmd-1 through Cmd-8 select a tab in
the focused pane, and Cmd-9 selects its last tab.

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
| Recovery Drafts (not built yet) | Cmd-Alt-Shift-R | `app.recovery_drafts` |
| Minimize | Cmd-M | `app.minimize` |
| Toggle Sidebar | Cmd-B | `app.sidebar` |
| Toggle Details | Cmd-R | `app.inspector` |
| Toggle Files | Cmd-E | `app.explorer` |
| Open Changes | Cmd-Shift-C | `app.changes` |
| Open Preview | Cmd-Shift-V | `app.file_preview` |
| Open Terminal | `` Ctrl-` `` | `app.terminal` |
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
| Show or Hide the Assistant Panel | none | `app.assistant_panel` |
| Toggle Compact | none | `app.compact` |
| Toggle Timeline | none | `app.timeline` |
| Focus Message Box | none | `app.focus_composer` |
| Show Turn Context | none | `app.turn_prompt` |
| Show Transcript | none | `app.transcript` |

For contributors, see [Architecture](architecture.md), the [Desk smoke
script](../scripts/desk-smoke.sh), and the [Desk crate](../crates/ev-desk/).