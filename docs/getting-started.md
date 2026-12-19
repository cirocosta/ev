# Getting started

ev is a coding agent: a large language model reads and changes code and
runs commands for you. This guide explains the few concepts ev is built
on, how its server starts and stops, and how to run a first session from
the terminal. It assumes `ev` is installed and a model provider is set
up; the [README](../README.md) covers both.

The smallest working example, from the directory you want to work in:

```sh
ev --permissions ask "explain this repository"
```

## Concepts

```mermaid
flowchart LR
    C["Client: terminal or viewer"] -->|requests| S["ev server"]
    S -->|events| C
    S -->|appends| J["Session journal"]
    S -->|calls| M["Model provider"]
    S -->|runs| T["Tools: files, shell, ..."]
```

| Term | Meaning |
| --- | --- |
| Session | One unit of agent work: a conversation with the model, the tools it ran, and a working directory. A session has a 32-character hexadecimal ID. |
| Server | The `ev serve` process. It owns every session, calls the model, and runs the tools. |
| Journal | The session's append-only record of messages, tool calls, and approvals. The server writes it to `sessions/ID.jsonl` in the state directory. |
| Client | A program that shows a session's events and sends requests: the terminal client (`ev`), the desktop viewer (`ev view`), or a script (`ev ask`). |
| Turn | One run of the model on your input, including the tool calls it makes, until it stops and waits for you. |
| Permissions | The session's permission mode, `full-access`, `ask`, or `read-only`, fixed when the session starts. |
| Approval | In `ask` mode, the server's request that you allow or deny one tool call before it runs. |

Because the server owns the session, closing a client does not stop the
work. You can detach from a running session and attach again later from
the terminal or the viewer.

## Permissions

**A session starts in `full-access` unless you pass `--permissions ask`
or `--permissions read-only`. These modes control approval, not isolation.
Without a pod, tools run with the server account's access.** See
[Pods](remote.md#pods) to run tools in a separate environment.

In `full-access`, the model's tool calls run without asking. In `ask`,
the server requests your approval before a tool call that has an effect,
such as running a shell command, stopping a shell, or writing or editing
a file. Calls that only read, such as reading or searching files, run
without an approval.

In `read-only`, the server refuses each call that has an effect, without
asking anyone, and tells the model why. Use it for a review or an audit
that must not change the checkout; see
[Read-only sessions](tools.md#read-only-sessions).

You cannot change the mode of an existing session. `ev resume` and
`ev ask --id` refuse the flag:

```text
--permissions applies when a session starts; an existing session keeps its own
```

## The ev server

You do not start the server yourself. A command that needs the local
server connects to its Unix socket; when no server listens there, the
command starts `ev serve` in the background, waits up to 15 seconds for it
to answer, and continues. The server keeps running after the command
exits.

| Command | Effect |
| --- | --- |
| `ev serve` | Runs the server in the foreground. Use it to see the server's output directly or to pass network flags; see [Remote work](remote.md). |
| `ev stop` | Asks the local server to shut down and waits up to 15 seconds for it to exit. Succeeds when no server runs. |
| `ev restart` | Stops the local server and starts a new one. Refuses when sessions have active work. |
| `ev restart --force` | Restarts even with active work. |

**`ev stop` and `ev restart --force` do not check for active work. They
cut short running turns, sessions that wait for an approval or an answer,
and the shells that sessions started.** The journals stay, so you can
resume those sessions after the server starts again. Plain `ev restart`
refuses instead:

```text
the local server has active work; finish it or use ev restart --force
```

Only one server can own a state directory. A second `ev serve` on the
same directory fails with `another ev server owns this state directory`.

After you install a new build, commands such as `ev resume ID` replace a
local server of a different build only when no session has active work.
Otherwise the old server keeps running until you run
`ev restart`. The commands `ev show`, `ev sessions` and `ev top` reuse
a compatible server and start one if it is missing. Viewer windows
opened with `ev view` do the same.
Switching sessions with `/resume ID` inside an attached terminal keeps
the running server in place.
A build from a checkout with uncommitted changes leaves a running server
in place. If the API version differs, the command fails and tells you
to run `ev stop`.

To watch during an upgrade, use `ev resume --observe ID`. It connects to the
running server and leaves its build in place. Guarded sends require an updated
server. See [input recovery](http-api-routes.md#recover-input).

A terminal client that is attached when the server stops prints
`ev: disconnected: ...` and reconnects when a server answers again.

### Watch the server

`ev top [--remote NAME] [--interval SECONDS] [--once]` reads the
server's [timing metrics](http-api-routes.md#timing-metrics) about once
a second (`--interval`, jittered by a quarter either way) and redraws a
table from the difference between two readings. Each session with turn
time in that interval, a model call or tool still running included, gets
a row under the first 12 characters of its id: its shares of model,
tools, a person, journal, lock waits and the rest, and its worst journal
sync since it loaded: `-` before its first record's sync, and empty from
a server that does not report it. Above the rows are the shares of all
the rows together, the `journal_sync` and `lock_wait` p50 and p99
buckets, routes whose p99 starts at 67 ms or later, and the subscriber
losses. A failed reading is shown and tried again at the next period.
Press q or Ctrl-C to quit. `--once`, or an output that is not a
terminal, prints one table and exits.

### Where state and configuration live

| Variable | Default | Holds |
| --- | --- | --- |
| `EV_STATE` | `~/.local/state/ev` | Server state: the socket, the lock, the log, journals, and volumes. |
| `EV_HOME` | `~/.ev` | Configuration, including `settings.json`; see [Providers](providers.md). |
| `CODEX_HOME` | `~/.codex` | The Codex CLI login that the default provider reads. |

A relative value is resolved against the current directory. The client
passes all three to the server it starts, so setting `EV_STATE` and
`EV_HOME` gives you a separate ev instance with its own server and
sessions.

Files in the state directory that you may need:

| Path | Purpose |
| --- | --- |
| `ev.sock` | The Unix socket that local clients connect to. Only your account can use it. |
| `server.lock` | The lock that marks the directory as owned by a running server. |
| `server.log` | Output of a server that a command started in the background. Read it when the server does not start or stop in time. |
| `logs/view.log` | Panics of the desktop viewer, and its stderr when `ev view` started it; each record is one line with the UTC time, thread, source location, and message, and `RUST_BACKTRACE=1` adds a backtrace; see [log.rs](../crates/ev-desk/src/log.rs). |
| `login-path` | The `PATH` of your login shell as the macOS app last read it; see [PATH in the app](ev-view/README.md#path-in-the-app). |
| `sessions/` | One journal per session, `ID.jsonl`. |
| `volumes/` | Session directories that the server owns; see [Volumes](volumes.md). |

A Unix socket path has a short length limit. If the server reports that
the path is `too long for a Unix socket`, set `EV_STATE` to a shorter
directory.

## A first interactive session

1. Change to the directory you want the agent to work in.
2. Start a session. The prompt is optional; without it, ev waits for your
   first message.

   ```sh
   ev --permissions ask "explain this repository"
   ```

3. Check the permission mode, model, and working directory in the banner.
   A configured effort appears after `#`.

   ```text
   ev  ·  ask  ·  model: MODEL#EFFORT
   cwd: DIRECTORY
   session: ID
   /help commands  ·  Ctrl-R history  ·  Ctrl-T files  ·  Ctrl-D detach
   ```

   Pod sessions show `pod:` in place of `cwd:`. Narrow panes show fewer
   shortcuts. Use `/help` for the full list.

4. Type a message at the `> ` prompt and press Enter. The line above the
   draft previews the reply or names the running tool. During a turn,
   it also shows the queue count and keyboard hints when space permits.
5. When the prompt changes to `approve [y/N]> `, a tool call waits for
   you. Read `TOOL requests approval: EFFECT` above the prompt.
   For file changes, the controlling terminal previews the proposed
   text when it can identify the call. A write shows the proposed file
   contents. An edit shows the text to match (`-`) and its replacement
   (`+`). The preview uses the tool arguments without opening the file.
   It marks truncation and shows at most two edits. When an edit adds
   or removes a trailing newline, `[ends in \n]` marks the side with the
   newline if that ending is visible.
   Type `y` or `yes` and press Enter to allow it. `n`, `no`, an empty line, or
   Esc denies it. Any other text is refused and kept as your draft.
   If you were composing a message, press Ctrl-X to cut the whole draft.
   Answer the approval, then press Ctrl-Y to paste your text back.
   While `deciding> ` is displayed, ev waits for confirmation. Repeated
   Enter, Tab or Esc leaves the pending decision and any new draft alone.
   If the request fails, `retry yes [Enter]> ` or `retry no [Enter]> `
   shows the saved choice. Enter retries that choice for the same approval.
   Esc returns to the approval prompt. Both actions preserve the new draft.
6. When the prompt changes to `answer [blank skips]> ` or `?> `, the
   model asked you a question. For multiple questions, the status row
   shows your position. Type an option number, several numbers separated by
   commas when the question allows it, or an answer in your own words. To
   give a port number such as `9090` as text, type `=9090`. The terminal
   removes this prefix, so `==port` sends `=port`. An empty line skips
   the question.
7. Press Ctrl-D on an empty line to detach. ev prints the command that
   returns to the session, for example `ev resume ID`.

Detaching stops nothing. If a turn is running, it keeps running on the
server. To stop the work, press Esc before you detach, or close the
session with `/close` or `ev close`; see [Sessions](sessions.md).

### Keys

| Key | Action |
| --- | --- |
| Enter | Sends the draft. During a turn, the input steers: the model receives it at its next step, and tool calls that have not started are skipped. |
| Tab | Sends the draft as a queued input: it runs as its own turn after the current one ends. |
| Ctrl-J, Alt-Enter, Shift-Enter | Inserts a newline. |
| Esc | Denies a pending approval; otherwise interrupts the running turn. |
| Up, Down | Recalls earlier inputs of this client, up to 100. |
| Ctrl-R | Searches those inputs for the text you type. In search, Ctrl-R or Up shows an older match and Down shows a newer one. Enter selects the match for editing. Esc or Ctrl-C returns to your draft. |
| Ctrl-T | Inserts a workspace path at the cursor. Type part of the path and press Enter to search the attached server. Use Up/Down to select a match and Enter to insert it. Esc or Ctrl-C returns to the draft. Observers can use the picker. |
| Ctrl-C | Clears the draft. On an empty draft, detaches. |
| Ctrl-D | On an empty draft, detaches. |
| Ctrl-Z | Suspends the client, as in a shell. |
| Ctrl-P, Ctrl-N | Moves to the previous or next line in the draft. Crossing a shorter line preserves the original column. |
| Home or Ctrl-A, End or Ctrl-E | Moves to the start or end of the current line in the draft. |
| Ctrl-Home, Ctrl-End | Moves to the start or end of the whole draft. |
| Ctrl-W or Alt-Backspace | Cuts the word before the cursor. |
| Ctrl-X | Cuts the entire draft, including all lines, to the local cut buffer. |
| Alt-D | Cuts the word after the cursor. |
| Ctrl-U, Ctrl-K | Cuts to the start or end of the current line. At that boundary, cuts the adjacent newline to join the lines. |
| Ctrl-Y | Inserts the last cut at the cursor. The draft and search queries share one cut buffer in this running client. |

Ctrl-P and Ctrl-N count terminal cells one grapheme at a time. A tab counts
as four cells. If the column falls inside a wide character or joined emoji,
the cursor lands before it. Combining marks stay with their base character.

To refine a file search, press Ctrl-T again while waiting for results,
looking at a match, or reading a notice. Edit the original query and
press Enter to search again. Esc returns to your message.

The path picker shows up to eight matches. A `+` after the count means more
paths matched. `partial` means the server returned an incomplete listing.
For pod sessions, the picker searches the server copy of the workspace.
Use Left, Right, Home, or End to inspect a long path. Enter inserts the
whole path. Spaces and ordinary Unicode characters are inserted literally.
Backslashes, control characters, and directional marks use printable escapes.

For long drafts, search queries and file matches, the prompt shows where more text
is hidden. `«` means left, `»` means right, and `↔` means both.
Moving the caret reveals the rest of the text.

For a multiline draft, the idle status row shows your current line and
the total, such as `line 2/3`. Use Ctrl-P and Ctrl-N to move between lines.
For drafts over 16 KiB, the row shows the size in bytes.

While you compose a direct `/shell` command at an idle prompt, `[shell]`
stays visible even when the start of the draft scrolls out of view.
When space permits, the hint identifies read-only access, Plan mode, or
a pod. Use `//shell` to send a message that starts with `/shell`.

When no turn runs, Enter and Tab do the same thing: they start a turn. A
message can hold at most 1 MB of text.

The `loading> ` prompt appears while the terminal reads session history. The status row shows the last journal event read. You can edit a draft, read `/help`, or detach with `/quit` or `/exit`. Once the live prompt appears, press Enter or Tab to send the draft.

When a question or approval changes while Enter, Tab, or Esc is queued,
the terminal keeps the draft. Read the new prompt and press the key again
to act on it. Esc also stays bound to the displayed turn when a new turn
starts.

### Commands

Type `/` at an idle prompt to see common commands. Keep typing to narrow
the matches. For example, type `/mo` and press Right when the hint offers
`/model [ID]`. Right completes the name. The hint shows its arguments
and a short description when space permits. Enter runs the command.

Type `$` at the start of a word to see matching [skills](tools.md#skills).
For example, if the only match for `Use $rel` is `$release-notes`, press
Right to complete the name. Enter sends the message. The session loads
the skill before the model starts its turn.

The client handles lines that start with `/`. Double the first slash to
send it literally. Typing `//etc/hosts` sends `/etc/hosts`. A leading space
is also sent as part of the text.

| Command | Effect |
| --- | --- |
| `/help [COMMAND]` | Lists keys and commands. Use `/help close` or `/help /close` to read what one command does. |
| `/skills [TEXT]` | Lists up to eight skills from the session's catalog. Search names, descriptions and paths with `/skills TEXT`. Use an exact name to see its location. If two entries share a name, ask the agent to use the full path shown for the one you want. |
| `/files TEXT` | Searches paths in the attached session's workspace, ignoring case. For example, `/files build script` finds paths containing those words together. Copy a path from the list, or use Ctrl-T to insert one while composing. For a pod, both use the server copy. |
| `/output [shID]` | Reads the last direct shell command's recorded output or a recent process by ID. Controllers and observers can read it. At a question use `=/output` to answer with that literal text. |
| `/shell COMMAND` | Press Enter to run a command directly in the attached session’s workspace when you control the idle session. Plan mode, read-only sessions and pods do not allow direct shell commands. Tab keeps the draft. If confirmation is lost, press Enter on the same command to retry the original request. Bare `/shell` forgets an uncertain retry locally. After a history reset, check the session before deliberately submitting a new command. |
| `/edits [--all]` | Lists up to eight files with recorded edits in this session, in first-edit order. Each row shows the edit count and net lines added and removed when available. Observers can read the list. Use `--all` for every file. |
| `/edits [--all] --file PATH` | Shows one recorded net patch from the attached session, including its server copy for a pod. Paste the path as printed by `/edits`, including spaces and backslash escapes. Observers can read it. The compact preview fits lines to the terminal and shows up to 24 patch rows. With `--all --file`, up to 1,024 retained rows wrap at the terminal edge. Both views show up to 4 KiB per row and report omissions. The server can omit patch lines or shorten long ones. |
| `/queue [--all]` | Shows recorded inputs that are still waiting, oldest first. Use `--all` to see more than eight. |
| `/queue edit [ID]` | Withdraws the latest waiting message sent by this terminal, or one with the given full input ID. The recorded withdrawal returns the message to an empty input prompt. Submitting it again gives it a new queue position. |
| `/status` | Shows the session ID, server, workspace, model settings, permissions, and token counts for ended turns. Includes [prompt cache](prompt-cache.md) reads and writes when providers report positive counts. Cached input is part of total input. Observers can read it while another client works. |
| `/quit`, `/exit` | Detaches. |
| `/close` | Closes the session and exits. |
| `/new` | Starts another session in the same directory with the same settings and switches to it. |
| `/resume [ID \| [--all] [--search TEXT]]` | Lists up to eight recent open, top-level sessions. An ID or unique prefix switches to an open session. `--search TEXT` matches titles and directories on this server, including child and closed sessions. Use `--all` alone for the full list or before `--search` for every match. |
| `/provider [NAME [MODEL]]`, `/model [ID]`, `/effort [LEVEL]` | Shows the setting, or changes it from the next turn; see [Providers](providers.md). |
| `/fork [PROMPT]` | Copies the session through its last recorded message. The prompt waits for the new session to replay and uses its Plan setting. |
| `/plan [on\|off\|show\|implement]` | Toggles Plan mode, shows the saved plan, or starts implementing a presented plan. Observers can read the plan. |
| `/goal [OBJECTIVE\|pause\|resume\|clear]` | Shows the goal and its token usage, or starts, pauses, resumes, or clears it. Observers can read the summary. See [Goals](goals.md) for editing an objective or setting a token cap. |
| `/compact` | Compacts earlier messages to free the model's context; see [Context](context.md#compact-on-demand). |
| `/voice [status\|mute\|unmute\|off]` | Without an argument, starts voice input for the session. The arguments show its status, mute or unmute it, or stop it. |

If a fork request loses its reply, retry the same command or use
`/resume ID` to inspect the target. Resuming keeps the prompt for review
in the draft or history. `/fork --forget` drops the local retry without
deleting any session on the server.

If a withdrawal arrives while you are editing another draft, the terminal
keeps your text and caret. It prints a command with the exact input ID
that restores the most recently held message from this session. If you use Up to recall the withdrawal command, Down returns to the draft
you parked.

If the connection drops, `/status` labels the snapshot as last known and
keeps the command in the draft. Press Enter to check again. The snapshot
is current once the event stream catches up. While loading the session
for the first time, or rebuilding its history, the terminal reports that
the full status is pending.

### When another client controls the session

One client at a time controls a session. To watch from another terminal,
open the session on its running server with `ev resume --observe ID`.
You can read `/status` and `/edits --file PATH` while the controller works.
To take control from this watcher, detach with Ctrl-D at an empty prompt,
then run `ev resume ID`. For a named server, add `--remote NAME` to both
resume commands.

An ordinary `ev resume ID` takes control on attachment. If another
client later takes control, the ordinary terminal prints:

```text
ev: another client controls this session; Enter on a draft takes control and keeps the draft
```

Type a message and press Enter to take control back. Press Enter again to
send the message. For a [goal change](goals.md#lifecycle), the first
Enter asks for confirmation. Control moves only when the server accepts
the change. Read-only commands such as `/status` keep the current controller.

### Reading replies

While the model writes, ev updates a single preview line above your draft.
When a message finishes, ev adds it to the terminal's scrollback once.
It formats Markdown headings, lists, quotes, and code at the current pane
width. It keeps line breaks in prose and wraps long lines. Links show
their targets. A `┊` beside code marks the continuation of a long line.
In tables, a blank line separates wrapped rows. Wide tables switch to
labeled rows in narrow panes.

Resuming a session lays out recent messages at the new width. Resizing
leaves earlier scrollback alone. Your input, tool output, questions, and
approval requests stay literal. Set `NO_COLOR` to any value to keep the
layout without terminal styles. To get the original text of the last
completed answer, run `ev show ID` in a shell.

When earlier items are omitted, copy the `ev show --transcript ID`
command to read the inputs, tool statuses, and answers for all turns.
Progress starts with `•`. Use `--transcript --plain` for the same plain
text that goes to a pipe, with one line per tool call.
For full tool output from a local session, use
`ev view dump --full --live ID` with a matching [viewer](ev-view/README.md).

### Tool output

The compact display previews up to four lines from each direct shell run
or poll. If the shell flags possible errors despite exit zero, the row
says `exit 0 | check output`. A separate diagnostic can come from later
in the log. Expected failures in fixtures can also trigger this warning.

For a simple command such as `/shell cargo test --lib`, ev can show the
recorded counts and the first failed assertion in place of the runner
banner. Commands with multiple steps and runs that span polls keep their
previews. Pass `--compact=false` to see expanded tool output.

After `/shell make check`, enter `/output` to see the end of the recorded
output and its last reported status. To inspect an earlier command or one
the agent ran, type `/output` and a space to see recent IDs. Type part
of an ID to narrow them down. For example, `/output sh3`
shows the observations of `sh3`, including later polls. Both forms read
local history without rerunning the command or taking control. The
`Command (escaped)` label marks commands with line breaks or controls.

The terminal keeps the last direct command and the eight most recently
observed processes. It keeps up to 64 KiB per process and shows the last
128 logical lines. Output lines start with `│` and continuations with `┊`.
Separate notices identify missing earlier observations, local limits, and
output the shell owner truncated. During replay or a disconnect the status
describes the history this terminal has received.

## One-shot and scripted use

`ev ask` runs one prompt in a new session and exits when the turn, and
any subagents it started, are done. It needs no terminal.

```sh
ev ask "list the public functions in src/lib.rs" > answer.txt
git diff | ev ask "review this diff"
```

`ev ask` writes the model's text to standard output, and everything else,
including the line `ev: session ID`, to standard error. It reads the
prompt from standard input when you give none as arguments; the limit
there is 2 MiB. Put `--` before prompt text that starts with `-`.

With `--json`, standard output is instead one JSON object with the
session, the turn, its status, the answer, and the token usage; see
[Read the result as JSON](sessions.md#read-the-result-as-json). If the
output was lost, `ev show ID` prints the answer again; see
[Read a session's answer again](sessions.md#read-a-sessions-answer-again).

No person attends an `ev ask` session, so it cannot approve anything.
With `--permissions ask`, each call that needs approval is refused and
reported on standard error, and a question from the model is left blank:

```text
ev: refused TOOL: no one attends this session to approve it
```

For a run that must not change anything, pass `--permissions read-only`
instead. The session refuses those calls itself, so nothing is reported
on standard error, and the model knows the mode from the start.

Ctrl-C or SIGTERM asks the server to stop work on this input, then ends
`ev ask` with that signal. If another input has reached the model, the
client leaves its work alone. A second signal exits immediately. If ev
cannot confirm cancellation, check the session before submitting again.
`ev ask --id` continues the session and `ev resume ID` opens it in the
terminal client. [Sessions](sessions.md) explains both.

If the local server stops during the turn, `ev ask` retries for up to 30
seconds and then fails; the message names the `ev resume` command that
returns to the session.

| Exit status | Meaning |
| --- | --- |
| 0 | The turn finished. |
| 1 | The turn did not finish, or ev could not run it. |
| 2 | The command line was wrong. |

`ev PROMPT` without a terminal on standard input and output, or with
`TERM=dumb`, behaves like `ev ask PROMPT`. For a yes-or-no answer with an
exit status a script can test, see [ev decide](decide.md).

## Find a command

| Command | Guide |
| --- | --- |
| `ev`, `ev ask`, `ev resume`, `ev sessions`, `ev show`, `ev close` | [Sessions](sessions.md) |
| `ev serve`, `ev stop`, `ev restart` | [The ev server](#the-ev-server) |
| `ev top` | [Watch the server](#watch-the-server) |
| `ev decide` | [ev decide](decide.md) |
| `ev view` | [Viewer overview](ev-view/README.md) |
| `ev mcp` | [MCP servers](mcp.md) |
| `ev volumes` | [Volumes](volumes.md) |
| `ev remote`, `ev machines`, `ev compute`, `ev pod` | [Remote work](remote.md) |
| `ev vm` | [MicroVMs](microvms.md) |
| `ev dictate` | [Dictation](ev-view/dictation.md) |

`ev version`, `ev --version`, and `ev -v` print `ev` and the build ID.
`ev help`, `ev --help`, and `ev -h` show common invocations and a command
index. Use `ev help flags` for session flags and workspace inputs. Scripts
that used the full `ev --help` output can read the same text with
`ev help --all`. For one command, use `ev help COMMAND`.
For example, `ev help show` and
`ev show --help` show how to retrieve an answer or transcript.
A sentence such as `ev help me fix this` is a prompt.

## Related

- [Sessions](sessions.md): session flags, inputs, listing, resuming,
  closing, and deleting.
- [Providers](providers.md): model providers, credentials, and the configuration files.
- [Tools](tools.md): what the model can do in a session.
- [Viewer overview](ev-view/README.md): the desktop viewer.
- Source: [paths.rs](../crates/ev-cli/src/paths.rs) starts and stops the
  server, [lib.rs](../crates/ev-server/src/lib.rs) runs it, and
  [terminal.rs](../crates/ev-cli/src/terminal.rs) is the terminal client.
