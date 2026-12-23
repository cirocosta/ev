# Desk

Desk is ev's desktop workbench. Use it to start and follow sessions, edit
their files, review checkouts, and keep several conversations in view. Desk
runs on your computer; the ev server that owns a session stores its history
and runs its tools. See [Remote work](remote.md) to connect another server,
or [iOS](ios.md) to use a phone.

- [Install and open Desk](#install-and-open-desk)
- [Start a session](#start-a-session)
- [The assistant](#the-assistant)
- [Send a message or run work](#send-a-message-or-run-work)
- [Read, search, or fork a conversation](#read-search-or-fork-a-conversation)
- [Edit and preview files](#edit-and-preview-files)
- [Open a terminal](#open-a-terminal)
- [Review a repository](#review-a-repository)
- [Inspect the transcript and context](#inspect-the-transcript-and-context)
- [Inspect a session and its timeline](#inspect-a-session-and-its-timeline)
- [Talk to a session or dictate into an app](#talk-to-a-session-or-dictate-into-an-app)
- [Organize the workbench](#organize-the-workbench)
- [Settings and shortcuts](#settings-and-shortcuts)

## Install and open Desk

On **macOS 14 or later**, run `make install` in the repository, then run
`ev view` or open `~/Applications/ev.app`. The install puts the CLI/server
`ev` and the `ev-view` wrapper in `~/.cargo/bin`. Use `BINDIR` and `APPDIR`
to change those directories; `make install INSTALL_VIEW=` installs only the
CLI. If you move the installed CLI, reinstall: the app remembers its path.
`make macos-app` instead builds a self-contained, locally signed bundle and
zip in `dist/`; they are not notarized.

On **Linux**, the experimental X11 preview uses SDL2 and desktop OpenGL 4.3
and runs in the foreground. See [the local development build](../README.md#run-a-local-development-build).
Run `ev view --linux-preview --demo` for a synthetic workspace, or
`ev view --linux-preview --socket /absolute/path/to/ev.sock` for an existing
local Unix socket. The demo needs no server. Wayland and mixed-DPI are not
covered by the preview.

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
| `ev view showcase` | Opens Desk with synthetic data and no server. |

`open`, `review`, `settings`, `monitor`, `sessions`, `dump`, `perf`, and
`showcase` are reserved subcommands. If a directory has one of those names,
use `ev view -- NAME`.

On macOS, Desk uses the local Unix socket at `$EV_STATE/ev.sock`
(`~/.local/state/ev/ev.sock` by default) and starts the local server if
absent. It asks that server which other machines to show. A second launch
with the same state, settings, `CODEX_HOME`, and `HOME` hands the request
to the running workbench. If the CLI cannot find `ev-view`, install it
beside `ev` or on `PATH`.

When the app starts a new server from Finder or the Dock, it normally uses
your login shell's `PATH`; it does not restart a running server to update
that environment. If a tool is missing, check the owning server's
environment, not just the current terminal's. To opt out of login-shell
PATH discovery for the app, launch with
`open --env EV_LOGIN_PATH=0 ~/Applications/ev.app`.

## Start a session

Open Home with **Cmd-N**. Pick the machine and type what you want to do, or
use **Start** to create an idle session. Opening Home doesn't create one.
**Cmd-Shift-N** is for an existing directory on the selected machine, or a
new persistent folder. An in-place directory is not a copy:
the session edits that directory directly. See [Sessions](sessions.md) for
what archiving does to each kind of workspace.

On Home, enter names such as `release, backend` in **Labels**. Labels do
not become part of the first message and do not affect where the session
runs or what it checks out. Desk trims spaces around each name, keeps case
significant, and uses the same identity when you type the same name again,
including that of a label another listed session already has. Work projects
show as labels; edit a session's labels from its **Details** view. If the
selected server does not support labels, Desk keeps your draft and refuses
the start or the edit instead of dropping the labels. After an uncertain
start, **Retry** keeps the original labels and creation request.

Use **Add context** or `@` to choose a machine, add a writable repository
copy (`@repo:OWNER/NAME[#BRANCH]`), or use a directory on that machine
(`@dir:PATH` or just `@PATH`; absolute or under `~/`). Copies cannot be
combined with an in-place directory. A repository mention without a branch
uses the default branch.

For multiple named inputs, choose **Add sources**. Give each source a
unique folder name and a URL. A Git source requires an explicit **Branch**;
**Advanced** can pin a full 40-character lowercase commit hash. Choose
**Add source** to accept the entry locally; finish or cancel pending edits
before sending. You can also use **Advanced > Edit batch**, one input per
line, and **Apply batch** (Cmd-Enter):

```text
code=git:https://github.com/acme/app.git#main
review=github-pr:https://github.com/acme/app/pull/42
ticket=jira:https://acme.atlassian.net/browse/APP-42
```

A second `#` after a Git branch pins a commit. A pull request contributes a
pinned head checkout and captured discussion; Jira contributes an
`issue.json`, not comments or attachments. The selected server's credentials
fetch the source. Capture only material the session's readers should see:
the capture doesn't disappear if upstream access changes.

A start with sources opens the conversation at once, with your first message
and a line that says what is being fetched or checked out. When a source
comes from the network, the server records the session before it fetches
anything; a pod session, or one with only local sources, is recorded when
it is ready.

While sources are prepared, each Enter queues the message as a turn of its
own. Desk sends queued messages in order, also when the tab is hidden. Text
you have not entered stays a draft. Shell and slash commands wait until the
session is ready. If the server refuses a queued message, or Desk can't
confirm the session, the unsent messages return to the box for review.

If a source fails, **Retry** prepares the same sources again. **Edit
sources** opens a new start with those sources and your first message; a
recorded session stays as it is. If the create request itself fails,
**Retry** sends the same request with the same session ID. Closing Desk
doesn't cancel accepted setup, but words still waiting for a session that
was not recorded yet aren't restored.

## The assistant

Each machine whose server has an [assistant](sessions.md#the-assistant) gets
a row under **New session** in the sidebar. Click it to open that machine's
conversation; the first click creates it. With more than one machine, the
row names the machine. The row shows **Approval**, **Question**, **Working**,
**Offline**, or a new result, and **Cmd-J** goes to it when it needs you.

The assistant never ends, so it has no **Archive** action. A long
conversation goes on in a new chapter, which starts empty. Desk asks for one
only after you read the last answer and leave the page. The tab then moves
with your draft, images, and model choice, and **Show earlier messages**
opens the chapter before. If another client starts the chapter while you
type, the tab moves with what you typed. If you only read, the page stays,
and **Continue conversation** goes to the new chapter.

### The panel in the menu bar

On macOS, ev's waves stay in the menu bar while Desk runs. Click them to open
this machine's assistant in a small panel, over any application. It opens as
high as your last message and its answer, and grows as an answer arrives.
Scroll back for the rest. You can paste images, or drop image files
anywhere on it.

- **Esc**, **Cmd-W**, or a click elsewhere hides the panel. A running turn goes
  on; **Stop** in the header ends it.
- **Open in ev** goes on in the main window. Files, changes, other sessions and
  settings open there too.
- Text you did not send follows you between the panel and the main window. A
  draft with images stays in the window where you attached them.
- **More**, or a right-click on the waves, opens the menu.

**Window > Assistant Panel** opens it from the application. The command has no
default shortcut; [bind one](#settings-and-shortcuts) to `app.assistant_panel`.

## Send a message or run work

| Key | Result |
| --- | --- |
| Enter | Starts a turn if idle; otherwise steers the current model turn. |
| Cmd-Enter | Queues a separate turn after active work, or starts a turn if idle. |
| Shift-Enter | Inserts a newline. |
| Esc | Stops an active turn or leaves the current composer interaction. |
| Ctrl-G | Opens the larger draft editor; Cmd-Enter there saves and closes. Cmd-W asks before dropping unsaved changes. |

A steer names the running turn; if it already ended, it is refused rather
than sent to the next turn. **Sending**, **Steering**, and **Queued**
distinguish unconfirmed input, recorded steer, and recorded input awaiting a
turn. The pending row's remove control discards input that hasn't run.
If the response is uncertain, check the feed and use the offered retry.
It keeps the original draft, mode, owner, and input ID; an earlier request
may already have been accepted.

Only one client controls a session at a time. If another viewer, terminal
client, or parent session has control, Enter first asks you to confirm;
Enter again takes control and sends. `/stop`, setting a goal, implementing
a plan, and starting voice may likewise ask first. Typing `/plan` takes
control immediately; Esc to stop, approvals, and question answers can also
take control on the first action.

Type `/` to see suggestions. Use Up/Down and Enter or Tab to choose one.
Use `/model` and `/effort` to set the next message's model or reasoning
effort, `/stop` to interrupt, `/rename` to change the title, and `/help`
to show suggestions. Desk does not change permissions in the composer;
the Details tab reports the current mode.

A turn that has started and shown nothing yet says **Thinking...** in the
feed until its first reply, thought, or tool call.

### Run one shell command

In an established session, type `!` as the first character, for example
`!pwd`, to switch to **Shell mode**. Enter runs directly on the owning
server in the session workspace, without asking a model. Leading space
keeps it an ordinary message. While it runs, you may queue a normal message
but cannot steer the shell. Shell mode itself doesn't queue or accept images
and is unavailable in Plan mode, read-only sessions, and pod-backed sessions.
If delivery was uncertain, check the feed; retrying the unchanged retained
draft keeps the request ID. For an interactive shell, [open a terminal](#open-a-terminal).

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

To leave Plan without implementing, press Backspace in its empty box; the
file stays. A working goal blocks changing Plan mode. Presenting a plan
isn't approval, and the `plan` tool's progress checklist is separate. Pod
sessions and the Claude Code adapter cannot present a plan for this handoff.

To run a goal without a plan, type `/goal ` and an objective, then press
Enter. Goals need server and provider support and can't include photos.
The **Goal** section of Details shows usage and objective, and offers
**Pause**, **Resume**, **Edit**, and **Clear**. A stopped or failed turn or a
restart pauses the goal. Resuming preserves usage; manage an optional token
cap through [goal commands](http-api-routes.md#goals).

### Answer, approve, or attach an image

Answer a blocking question from its card; the turn waits. A nonblocking
`ask_async` card lets the model continue while you answer later; your
reply steers the running turn, or starts one. Choose
Approve or Deny on an approval card. The notification bell can take you
back to an awaiting session; **Mark all read** updates the owning servers.

Paste a copied image with Cmd-V or drop image files onto a session. The
chip reports preparation, upload, and failure; wait for completion or
retry/remove a failed chip before sending. Desk scales the long side to
at most 2,048 px and encodes to an 8 MiB limit. Use the chip's pencil to
annotate an unsent image, **Annotate** on a transcript image preview to
attach a marked copy, or `/draw` for a blank sheet in an established
session. The original stored image doesn't change. Select/Arrow/Rectangle/
Ellipse/Line/Freehand/Text use `v a r e l p t`; Cmd-Z undoes. **Apply** or
**Attach** requires a mark; canceling doesn't attach anything.

## Read, search, or fork a conversation

The feed keeps your reading position while new output arrives. Send a
message or click **Jump to latest** to follow streaming output; scrolling
up stops following. Scrolling to the end by hand does not resume following.
The **Toggle Compact** action folds routine activity into
expandable groups. Open a group to inspect commentary, tool calls, plans,
and results. A running shell call in the feed is not an interactive terminal.

A turn that edited files with the file tools ends with an **Edited files**
card. Click a file to open its diff, or **Review changes** to see all. The
line with the turn's duration and tokens shows while the pointer is on the
answer or the line; a failed turn always shows it.

Use **Cmd-F**, `/search`, or `/` while the feed has focus. Search is case
sensitive and includes folded output, not diff or review rows. Enter/
Shift-Enter navigate matches in the search field, and `n`/`N` do so in
the feed. Escape returns focus without clearing your message draft.
Hover a message's copy icon to copy it (answers use Markdown source), use
**Copy code** for the whole block, or drag-select and press Cmd-C.

A fork starts a new top-level session with conversation history through a
recorded message. Use the message's fork icon for an earlier point or
`/fork [PROMPT]` for the latest eligible message. Bare `/fork` starts idle
unless it has an image. The original continues under its current controller.
The fork opens alongside it **and shares the same directory**; use a separate
checkout for isolation. Goals, Plan selection, child delegations, voice, and
ownership of a managed volume or pod do not transfer. The origin's cleanup
can still affect a shared path.

If the reply was lost, choose **Review unresolved fork** and check whether
the fork exists. **Retry saved fork input** keeps the original request,
**Restore saved draft** recovers the text and images for editing without
sending, and **Discard saved fork** drops the local request.

## Edit and preview files

Use **Cmd-P** to find a workspace file, or **Cmd-E** / `/files` for the tree.
Session files come from the owning server; `ev open PATH` is a separate
local editor. Opening a file again focuses its existing tab. Ordinary file
opens start in Edit. A Markdown link in an answer opens Preview.

Use **Cmd-Shift-V** or **Open Preview** in the palette to preview a draft.
Open a workspace picture in **Files** or click an inline image to zoom.
See [File previews](desk-previews.md) for supported formats and limits.

The editor opens in Vim NORMAL mode. Use `i` to type, Esc to return, `/`
then `n`/`N` to search, `v`/`V`/Ctrl-V for visual selection, and
`u`/Ctrl-R for undo/redo. Cmd-S, `:w`, or NORMAL Enter saves.
`:q` refuses unsaved edits; `:wq`/`:x` save and close. **`:q!` and
Discard draft permanently discard local edits.**

Versioned saves refuse to overwrite newer disk changes. **Copy draft**
preserves your text before **Reload from disk**. **Take control to save**
retries that same save after control is granted. The editor opens UTF-8
files up to 2.5 MiB with a current server; older builds may enforce smaller
limits. Git change marks require both versions to be no larger than 2 MiB.

## Open a terminal

In an open session, use `` Ctrl-` `` (**Open Terminal**) to focus its
terminal or start one to its right. **Cmd-T** starts an additional terminal.
It runs a login shell in the session directory on the owning server's host,
not on the viewer's computer and not inside a pod. For a shell inside a pod,
use `ev pod SESSION_ID`. Terminal keystrokes and output are not part of the
transcript, and the agent does not see them.

Ctrl-C interrupts the shell program; Ctrl-W goes to the shell. Scroll back
or drag to select, Cmd-C or Cmd-Shift-C copies, and Cmd-V pastes. A key
returns to the live screen before sending input. A second viewer that
attaches to the same terminal takes control of it.

Closing a terminal tab ends the shell; quitting Desk leaves the server
terminal running. Reopening Desk attaches to the same terminal ID, not a
new shell. Use **Reconnect** after a network drop. A server restart or
archiving the session ends the terminal. For **Terminal close uncertain**,
close the restored tab again to retry the same ID.

## Open a browser

On macOS, if the native browser is available, use **+ > Browser** to
open or focus the browser tab beside the session. Use the address bar
and Back, Forward, or Reload. It runs in Desk, unlike the server's
[browser tool](tools.md#browser-and-desktop).

For a local, read-only rendering of the current draft, use
[HTML preview](desk-previews.md#html).

## Review a repository

Use **Cmd-Shift-C** outside Terminal, `/changes`, or **+ > Changes** from a host session, or
`ev view review [DIRECTORY]` from a shell. Changes reads Git on that
machine. Click the repository name to choose a different checkout there.

**History** opens the current branch (or detached `HEAD`), newest first.
**Staged changes** compares HEAD to the index; **Unstaged changes** compares
the index to the worktree and includes untracked files. A partly staged file
can appear twice. Unresolved paths appear separately under **Unresolved conflicts**;
they do not show a two-tree patch. When there is uncommitted work, History
selects it and lists its files beside the commits; click a file to open the
tab there, or click the selected row again. A narrow window opens the tab at
the first click. Open a commit or group as its own read-only diff tab, use
**Jump to file**, and choose **Unified** when **Split** is too narrow. A diff
says how many unmodified lines it skips and highlights the words that differ
between a replaced line and its replacement.
A merge commit shows its first-parent patch. History refreshes while
visible. The full list in a large change reader refreshes less often; use
**Refresh Changes** when you need it immediately or to retry an unavailable
list. If a refresh fails after a successful read, the tab keeps the last known
list and marks it as stale, even when that list was empty.

Use matching Desk and server builds that both support conflict reporting. When
updating separately, update Desk first. On an older server, the newer Desk
cannot verify the History summary or the Changes list and shows them as
unavailable rather than reporting no conflicts. An older Desk may reject a
newer server's file list if it contains a `conflicted` entry.

**Pull Requests** uses the selected checkout's GitHub origin and the owning
server's access. Each row has the title, number, author, state and the age of
the last update. Select a PR to open its tab; selecting it again focuses the
same tab. Switching between **Summary** and **Changes** doesn't open another
tab.

**Summary** shows, from top to bottom:

- The state, title, author, age, and head and base branches.
- A read-only card with reviews, checks and labels. The checks row is one
  line, such as "2 of 12 checks failed". Select it to list each check with its
  state, and select a check to open it on GitHub.
- **Description**. A long one is cut; **View more** shows the rest.
- **Activity**: the opening, commits, comments, reviews, inline review threads
  with their path and line, and the merge or close, in time order.

Ages are short ("12m", "3d"); the full local date is their accessible name.
The server reads commits and checks together with the review threads. It gives
the newest 100 commits and the first 100 checks of the head. A server that
doesn't send one of these facts leaves its row or entries out, so Desk never
reads a missing fact as an empty one.

**Changes** reads the PR's changed files from the owning server, one page at a
time. Select a file to see its patch. Use **Files on GitHub** for patches that
are unavailable or too large to show in Desk.

**Refresh** keeps the last visible conversation while rereading, and
refuses a checkout whose origin now resolves to a different repository.
**Copy GitHub link** copies the resolved PR URL. **Start session** stages the
PR as an input; reading it doesn't create a checkout or volume. Check logs
are not part of this desktop reader.

Below the conversation, Desk offers what the server says your account may
do: **Comment**, **Approve**, and a merge by squash, merge commit, or rebase.
**Approve** sends the text in the box with the review. A merge asks you to
confirm. Both apply to the commit you are reading. If GitHub's answer is
lost, **Check again** asks about the same write and does not send it twice.

### Monitor a pull request

```sh
ev view monitor --root DIR --repo OWNER/NAME --number N [--machine NAME]
```

DIR must be an absolute path as seen by that machine. The target pins the
checkout, expected owner/repository, and PR number. Repeating the same
launch raises that monitor; **Refresh** rereads the PR. A monitor has no
workbench persistence, settings writes, or dictation, and closing it
doesn't close the main workbench.

## Inspect the transcript and context

**Context** on your message opens the **Transcript** page on what that turn's
first model request held. **Inspect transcript and context** in Details, or
the **Show Transcript** action, opens the page on the journal.

- **Context** lists one request: instructions, tools, and conversation, each
  with its size and share, then what was not in it. Sizes are bytes of text;
  token counts come from the provider. Step through requests with the arrows.
- **Journal** lists every recorded line and whether the request had it.
  Filter by **All**, **Sent**, or **Not sent**, and use **Cmd-F** to find.

Select a line to read it as **Readable** text or **JSON**, **Copy** it, or
**Show in conversation**. Claude Code builds its own requests, so **Context**
is empty for its sessions; the journal is still complete.

## Inspect a session and its timeline

**Cmd-R** opens Details: model and permissions, goal and checklist, and
working directory. Use the title editor to rename a session.
Click the session ID there to copy it. Its context menu also has **Open
Transcript**, which opens the journal file read-only in the editor (up to
2.5 MiB).
From the sidebar filter, choose **Machine page** for host load, memory,
disk, counts, and server information; **Refresh** keeps the last report if
a poll fails. You can also open a machine page from the **Machines**
scope in Cmd-K. To connect a machine use [Remote work](remote.md);
the in-app Connect machine dialog is not implemented.

Use `/timeline` to inspect a session. **Chart** shows chronological spans
and overlap; drag to set a range and use **Refresh time** to resample open
activity. **Breakdown** folds work by **Hot paths** or shows it **By turn**,
scoped by the Chart range. Focus a bar, inspect the smaller frames, or
jump to the transcript when the selection has one unique destination.
Breakdown includes eligible direct subagents automatically; Chart's
subagent toggle applies only to Chart. Neither view measures CPU usage
or establishes a critical path. Activity time can sum overlapping work;
covered time counts each moment once. Detached processes appear only in
Chart.

## Talk to a session or dictate into an app

**Voice** talks to an established session. Click its microphone or enter
`/voice` (equivalent to `/voice on`), then confirm the session and machine
on the first start. The local Mac provides microphone and playback, while
the owning server relays audio to Codex and stores final voice lines in the
session. Type while talking, use **Mute**, **Cut In**, or **End**, or
`/voice mute`, `/voice unmute`, and `/voice off`. Switching tabs doesn't
move the call. Use the menu-bar item to return to it, or **Rejoin** after
an interruption. Closing the owning tab ends the call.

**System-wide dictation** types into the focused macOS app; it is not a
session or live conversation. In Settings > General enable it and save,
then grant Microphone and Accessibility to ev. Hold **left Option + Space**
with no other modifiers, speak, and release to finalize; Esc while holding
cancels and removes what it typed if the app still has focus. Moving focus
stops it and leaves text already typed. It does not submit forms or chat.
Closing the last window leaves dictation running; quitting ev stops it.

Dictation is off by default. Enabled dictation installs a keyboard tap for
the login session; a dictation sends audio to `chatgpt.com` under the
local machine's configured Codex Dictation role and `codex login`.
If the hotkey does nothing, check that the setting was saved, macOS grants
are present, and the Dictation role is enabled. `~/Library/Logs/ev-dictation.log`
records status, errors and transcript lengths, not the words. The CLI
`ev dictate --stdio [--input FILE]` transcribes without typing: send
`finish` or `cancel` on stdin. On Linux supply a 16-bit mono 24 kHz PCM WAV
with `--input`. The microphone cannot be shared with a voice room.

## Organize the workbench

The sidebar starts with **New session**, a row for each
[assistant](#the-assistant), and **More**: **New in directory…**,
**Archive**, and **Settings…**. Under **Sessions**, **Filter sessions**
narrows the list by machine, project, or label, and the search icon finds
old work.
Each session is one line: its title, then its state (**Approval**,
**Question**, **Working**, **Failed**, **New result**, **Offline**) or its
age, with the machine's name for work on another machine when there is
room. Sessions that another session started aren't listed: open them from
that conversation. Their approvals and questions show on the listed
session, and searching for one finds it. Open a session from the list or
**Cmd-K**; **Cmd-J** goes to a session needing you. **Cmd-B** toggles the
sidebar.
Click a tab to focus it, drag to a pane's center to move it, or to an edge
to split that pane. Drag the divider to resize the neighbors. Esc cancels a
drag. Cmd-W closes the focused surface first; closing a conversation tab
does not archive it. Cmd-Shift-T reopens the most recently closed tab.

Desk keeps tab layout, reading positions, and drafts in private workbench
files under `$EV_STATE`, beside but separate from the server's journal.
Terminals, files, and Changes restore by their original identities. If
saving a draft fails, Desk keeps the window open on Quit so you can copy
or retry. Use separate state directories when running an older viewer.

For finished work, use `/archive` or **Archive** from the session menu.
Archiving stops work, closes the session and its unarchived children, and
may remove clean managed workspaces. It keeps history and doesn't remove
a chosen in-place directory or a session volume. If dirty or unpushed
files block cleanup, inspect them before using **Finish archive cleanup**.
Unsaved file edits or a pending save can block archiving.

Choose **More > Archive** in the sidebar to open **Archives**. Search archived records,
open **Full record**, or use **Start from context** to stage a reviewed
summary in a new-session draft. Check one or more records, then **Delete**
and **Delete permanently** to remove their history and attachments for
good, including archived children and unsaved editor drafts. The deletion
doesn't remove workspace files. A live child or an offline machine that
could hide a child blocks deletion. Archive review isn't available in Desk.

## Settings and shortcuts

Open Settings with **Cmd-,**. General covers local dictation and SSH
worker settings; `EV_HOME` changes the local settings directory. Providers
and Defaults belong to the selected machine and apply to new work. On a
remote machine provider connections and login are read-only; Defaults
remain editable. Each Settings tab saves independently. Reload or close
with unsaved edits requires confirmation. Notification sounds are saved
but Desk does not yet play them.

**Cmd-K** opens the **All** palette; it includes sessions, slash commands
and actions, and lists machines. **Cmd-P** searches files in the current
workspace and may show partial results while folders load. Use Up/Down and
Enter or Tab to select; Esc closes. A slash command from the palette is
inserted into the message box, not run.

On macOS the app shows keys with Apple's symbols, so Cmd-Shift-C reads
⇧⌘C in menus, the palette, Settings and hints. This page and the shortcuts
file use words, and search accepts them.

Remap the following actions in Settings > **Shortcuts**. The overrides live
in `$EV_STATE/view-shortcuts.json` (action ID to chord such as
`"cmd-shift-p"`, or `null` to unbind). On invalid files or concurrent edits,
Desk keeps the current bindings; correct the file or reload before saving.
Fixed composer, tab navigation, and text-editing keys cannot be rebound.
`composer.edit` (Ctrl-G) can be rebound. **Ctrl-W** ordinarily closes a
tab, but a terminal gets the key. Cmd-[ and Cmd-] go back and forward;
Cmd-Shift-[ and Cmd-Shift-] cycle tabs; Cmd-1 through Cmd-8 select a tab
in the focused pane, and Cmd-9 selects its last tab.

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

For contributors, see [Architecture](architecture.md), the
[Desk smoke script](../scripts/desk-smoke.sh), and the
[Desk crate](../crates/ev-desk/).
