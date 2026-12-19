# Session tools

A tool is a function that the model can call during a turn: read a file,
run a command, open a web page. ev offers each session a fixed set of
tools, checks every call against the session's permission mode, runs it,
and records the call and its result in the session's journal. You do not
call tools yourself. You ask for work, and the model picks the tools:

```sh
ev --permissions ask "run the tests and fix the first failure"
```

With `--permissions ask`, ev stops before each command or file change and
shows what the call does, for example `run cargo test in /home/me/project`
(an example), and waits for your answer.

**Tools are not sandboxed. They run with the access of the account that
runs the ev server, in every permission mode. Sessions start in
`full-access` unless you pass `--permissions ask` or
`--permissions read-only`.** The working directory
is where relative paths start, not a boundary: the shell and file tools
accept absolute paths and `..`, and can reach any file that account can.

## Tool availability

| Tool | What it does | Offered |
| --- | --- | --- |
| `shell` | Runs a bash command; polls, stops, and lists background processes | Always |
| `experiment` | Runs a bash command with a stated hypothesis and expected observation | Always |
| `read_file` | Reads numbered UTF-8 lines; 200 lines by default, 2000 at most | Always |
| `write_file` | Creates or atomically replaces a file, creating parent directories | Always |
| `edit_file` | Replaces one exact occurrence of a string, or applies an ordered list of such edits, all or none | Always |
| `glob_files` | Lists files that match a glob | Always |
| `grep_files` | Searches UTF-8 files with a regular expression | Always |
| `plan` | Replaces the task plan that clients show | Always |
| `codemode` | Runs a small program that composes other tools; see [Code mode](#code-mode) | Always |
| `session_self`, `session_list`, `session_read`, `session_send`, `session_attention`, `session_context` | Inspect this session and other sessions, and send them mail; see [Subagents](subagents.md) | Always |
| `session_update` | Save a title or working summary for this session. Replacing a human-set title requires controller confirmation. Saving a summary does not archive or review the session. | Native model turns only |
| `skill` | Reads an installed skill; see [Skills](#skills) | When the session found at least one skill |
| `ask` | Asks you one to four questions and waits | Sessions that are not subagents |
| `ask_async` | Posts a durable question card and continues | Wherever `ask` is offered |
| `memory` | Keeps short durable facts; see [Memory](memory.md) | Unless memory is turned off |
| `subagent` | Delegates a task to a child session; see [Subagents](subagents.md) | Not in a pod |
| `present_plan` | Presents the saved plan draft for your review; see [Plan mode](ev-view/planning.md) | Not in a pod |
| `browser` | Drives a private headless Chrome; see [Browser](#browser) | Not in a pod |
| `computer` | Controls native desktop windows | Not in a pod |
| `record` | Records a region of the main display to a video file (macOS only) | Not in a pod |
| `view_artifact` | Shows the model a PNG, JPEG, or GIF from the workspace or this session's attachments | Not in a pod |
| `save_attachment` | Copies a delivered chat attachment to a new workspace file | Not in runner-backed sessions |
| `mcp_search`, `mcp_select_tool` | Find and enable tools from external servers | Not in a pod |
| `decide`, `verify_claim`, `rank_evidence` | Ask the Decisions model for a typed second opinion; see [ev decide](decide.md) | Not in a pod, and only when a Decisions provider with a key is configured |
| `report_bug` | Queues an investigation of a suspected ev defect | Not in a pod |

The `computer` tool has its own guide, [Computer control](computer.md).
The Model Context Protocol (MCP) tools are covered in [MCP servers](mcp.md).

To use an uploaded image in a document, find its `ref` in
`session_context` with `section: "messages"`, then call `save_attachment`
with the ref and a workspace-relative path. The parent must exist on the
executing server. The tool sets the extension from the stored MIME type,
which may differ from the display name, and reports the actual path. It
saves the stored bytes, not necessarily the original clipboard image, and
refuses symlinks and existing entries. A known ref still works after
compaction. Pasting or submitting an image alone never creates workspace
files. In Markdown, link to the saved file relative to the document.
The tool rechecks the workspace and destination directory before publishing.
It rejects replacement symlinks, but those checks do not lock the directory
hierarchy. A concurrent rename can move the destination directory, even
outside the workspace, after the check or during publication.

On macOS, the destination must be on the same volume as the server state
directory, and that volume must support file cloning (for example, APFS).
The server stages the file in its private state directory, not in the
destination directory. As with journals and blobs, this does not protect
against processes that can modify server state.

On Linux, the destination filesystem must support linkable `O_TMPFILE`
files. If the server cannot link directly from the file descriptor, it
needs access to `/proc/self/fd` to link from that same descriptor. On both
platforms, the save fails if the required support is unavailable. It does
not fall back to publishing from a named temporary file.

Two things change the set.

**Where the session runs.** Most sessions run their tools on the server
machine, in the session's working directory. A pod session runs them
elsewhere: in a Docker container, a Kubernetes pod, or on a machine over
SSH (see [Remote work](remote.md)). There, the shell and file tools run
inside the pod's working directory. The tools marked "Not in a pod" act on
the server machine itself, so a pod session does not get them.

**The provider.** The table describes sessions whose provider lets ev run
the tool loop. A provider connection that uses the `claude` adapter is
different: Claude Code runs its own Read, Edit, Write, Bash, and search
tools on the server, and ev offers none of the tools above. ev still
applies the permission mode to each of Claude's tool calls; in
`read-only` it lets only `Read`, `Glob`, and `Grep` run. Such a
provider cannot work in a pod; the turn fails with "Claude runs its own
tools on the server, so it cannot work in a pod; choose another provider
for this session". See [Providers](providers.md).

**`report_bug` can publish.** It queues an investigation of the session's
recorded evidence that may open an issue in the public `cirocosta/ev`
repository through the `gh` command on the server. In `ask` mode you
approve the report first. In `full-access` mode you are not asked. In
`read-only` mode a new report is refused.

Use `action: "status"` with the returned report ID to check progress.
A report can reserve up to three attempts before publication. If the
result of publishing cannot be confirmed, up to three further attempts
look for the original issue without creating another one. `failed` and
`publication_unknown` stop automatic work; the latter does not mean no
issue was created. Repeating the same report returns its existing
receipt, including either terminal result.

## Permission checks and approvals

Before a call runs, ev asks the tool what the call would change. A call
that changes nothing runs at once. A call with an effect runs at once in
`full-access` mode. In `ask` mode, ev records an approval request that
names the effect and waits for your decision. In `read-only` mode, ev
fails the call without running it and asks no one.

```mermaid
flowchart TD
    call["Model calls a tool"] --> effect{"Does the call change anything?"}
    effect -- no --> run["Run the call"]
    effect -- yes --> mode{"Permission mode"}
    mode -- "full-access" --> run
    mode -- "read-only" --> refuse
    mode -- ask --> request["Record an approval request and wait"]
    request -- approved --> run
    request -- declined --> refuse["Fail the call without running it"]
    run --> record["Record the result in the journal"]
    refuse --> record
```

| Call | Effect shown for approval |
| --- | --- |
| `shell` or `experiment` that runs a command | `run COMMAND in DIRECTORY` |
| `shell` with `action: "stop"` | `stop ID` |
| `write_file` | `write PATH` |
| `save_attachment` | `create workspace attachment PATH from REF` |
| `edit_file` | `edit PATH`, plus `(a link to TARGET)` when the path is a symbolic link |
| `browser` actions that act on a page | `browser ACTION URL SELECTOR TAB` |
| A selected MCP tool | `call MCP tool TOOL on SERVER` |
| `record` | `record region X,Y WxH for N s into .agi.local/computer-recordings/` |
| `report_bug` with a new report | The investigation and possible public issue |

These never ask: `read_file`, `glob_files`, `grep_files`, `plan`, `skill`,
`view_artifact`, `mcp_search`, `mcp_select_tool`, the Decisions tools,
`memory`, `subagent`, `shell` with `poll` or `list`, and the `browser`
actions `snapshot`, `wait`, `read`, `screenshot`, `tabs`, `console`, and
`errors`. A subagent needs no approval to start because the child session
inherits the parent's permission mode and asks for its own approvals.

In the terminal, the prompt changes to `approve [y/N]> `. `y` or `yes`
approves; an empty line, `n`, or `no` declines. When you decline, the
model receives "the user declined this action; do not retry it unchanged"
with a reminder that reads still work. If the turn ends before you
decide, the request is recorded as declined. `ev ask` runs without anyone
to answer, so it refuses each request and prints
`ev: refused TOOL: no one attends this session to approve it`.

The session tools follow a separate policy, `approvals.sessions`, which
can require your approval even in `full-access` mode. See
[Subagents](subagents.md).

## Read-only sessions

`--permissions read-only` starts a session that may observe and report,
and may not change anything outside its own journal. Use it for a review
or an audit:

```sh
ev ask --permissions read-only "review the error handling in src/"
```

ev refuses each call below before it runs. It records no approval
request and asks no one, attended or not. The session's prompt states
the mode, so the model reads and reports instead of retrying. Native
requests do not offer `experiment`, `write_file`, or `edit_file` in this
mode. Attempts to call them directly or through `codemode` fail as unavailable.
Other refused calls name the mode in their result.

| Refused | Still works |
| --- | --- |
| `shell` and `experiment` that run a command; `shell` with `stop` | `shell` with `poll` or `list` |
| `write_file`, `edit_file`, `save_attachment` | `read_file`, `glob_files`, `grep_files`, `skill`, `view_artifact` |
| The same calls inside a `codemode` program | A `codemode` program that only reads |
| `memory` with `add`, `update`, or `forget` | `memory` with `search` |
| `session_send` | The other session tools |
| A session read that `approvals.sessions` sets to `ask`: `session_list` with `scope: "machine"`, `session_read` outside the task tree | The same reads when the setting is `allow`; reads inside the tree |
| A new `report_bug` | `report_bug` with `action: "status"` |
| `browser`, `computer`, and `record` actions that act; every selected MCP tool | Their actions that only observe; `mcp_search`, `mcp_select_tool` |
| With the `claude` adapter, every Claude Code tool but the three reads | `Read`, `Glob`, `Grep` |

No shell command runs, because ev cannot tell a command that only reads
from one that writes. `plan`, `ask`, and `present_plan` work as in other
modes; they change only the session's journal. A plan draft is a file,
so a read-only session cannot save one.

Some allowed calls change no file but still reach outside the session.
They stay allowed because they act only through configuration you
trusted:

- The Decisions tools send text from the session to the Decisions
  provider and spend its shared hourly budget.
- `mcp_search` starts every configured MCP server, or contacts it over
  HTTP, to list its tools. `mcp_select_tool` does the same for the server
  it names. A tool selected this way is still refused when called.
- `subagent` starts a child session, which is read-only too.

The mode is fixed when the session starts. No command changes it,
`ev ask --id` and `ev resume` keep it, and a fork is read-only too.
`subagent` works, and every child is read-only: a task cannot ask for
more, and a server too old to know the mode refuses to create the child
rather than run it with more access.

**The mode holds only on a server that knows it.** A server from before
this mode refuses to create a `read-only` session, but it does not check
the mode of a journal it loads. If an older `ev serve` runs on a state
directory that holds read-only sessions, it treats them as `ask`: a call
with an effect waits for a person, and `memory` writes and
`session_send` run. Do not downgrade the server on such a directory.

**Read-only is a guardrail on ev's tools, not an OS sandbox.** It stops
the model's calls; it does not restrict the server account, a process
that already runs, or a person who edits files or uses a terminal through
a client.

## How calls run

ev runs the calls of one model response in order. A call to a tool that
the session does not offer fails without running. Consecutive calls that
only read (`read_file`, `glob_files`, `grep_files`, `skill`, and `shell`
with `list` or `poll`) run together, up to four at a time. Every other
call runs alone, after its approval.

If you send a message while a response's calls are still running, ev
stops before the next call. Each remaining call is recorded as failed with
"skipped because new steering input arrived before this call ran", and the
model reads your message next.

A result holds at most 64 KiB of text. A longer result keeps its start
and end, with `[N bytes omitted]` in the middle.

### Tool-run labels

When a turn request offers tools, the server asks providers that support a
commentary phase, such as Codex, for a short preamble.
A preamble alongside tool calls needs no extra request. A commentary-only
response can trigger a separate provider request before any tool runs; an
unphased text-only response can end the turn without running a tool.

In either [event view](http-api.md), use nonblank `message.text` from an
uninterrupted assistant message whose `phase` is `commentary`. It labels
that message's `tool_calls`, or the next assistant message's `tool_calls`
in the same turn if the preamble has no calls. Ignore intervening
`reasoning` records. Do not carry a preamble into another run. Codex can
combine text from multiple output items into one message and keep only the
last phase. The phase is not item-level attribution; use the tool tally if
the label is missing or ambiguous. Display the label as model-written
intent, not as an approval effect or a result; keep the actual outcome badges.

## File and search tools

Paths are relative to the session's working directory unless they are
absolute. All five tools work on UTF-8 text only.

| Tool | Behavior and limits |
| --- | --- |
| `read_file` | `start_line` is one-based. `line_count` defaults to 200 and caps at 2000. One read returns at most 64 KiB, and shows the first 4 KiB of a longer line. A shorter page ends with `[more lines available; next start_line=N]`. The file must be a regular file of at most 16 MiB with no NUL bytes. |
| `write_file` | Writes a temporary file beside the target, then renames it over the target. Keeps the target's permission bits. Replaces a symbolic link with a regular file instead of writing through it. |
| `edit_file` | `old_string` must occur exactly once, or the call fails with "old_string was not found" or "old_string occurs N times; include more context". With `edits`, each replacement applies to the text the previous one left, and the file is written once or not at all. Follows a symbolic link and edits its target. Same 16 MiB limit as a read. |
| `glob_files` | Returns paths relative to `path` (default: the working directory), 200 at most unless `limit` says otherwise. A pattern without `/` matches file names at any depth; `**` crosses directories. |
| `grep_files` | Rust `regex` syntax, matched line by line. Returns `path:line: text`, 200 matches at most unless `limit` says otherwise, each line cut at 300 bytes. `include` is a glob over file names. Skips files over 4 MiB or not UTF-8, and reports how many. |

Both searches skip what the repository's ignore files (`.gitignore`,
`.ignore`, `.git/info/exclude`) exclude, and the directories `.git`,
`node_modules`, and `.agi.local`. They search hidden files and do not
follow symbolic links. To search an ignored or skipped directory, name it
as `path`. A search that stops at its limit ends with
`[limit reached; narrow the search]`.

`write_file` and `edit_file` refuse a file that the server's account owns
but cannot write, with `read-only (mode NNNN)`: the rename would otherwise
replace a file that you marked read-only.

When you save a file in the viewer's editor, the model's copy is out of
date. Its next `write_file` or `edit_file` to that file fails with "file
changed in the native human editor; read_file again and reconcile the
saved content before writing" until it reads the file again.

## Shell and background processes

`shell` runs `bash` in its own process group, in the session's working
directory unless the call gives `cwd`. A call waits for the command for
`yield_ms` milliseconds: 10000 by default, 30000 at most. If the command
is still running then, the call returns with `running: true`, an `id`
such as `sh1`, and the output so far. The process keeps running in the
background. A larger `yield_ms` is cut to 30000, and the result says so in
`effective_yield_ms`.

The command gets exactly the session's environment: the variables that
the client captured when it created the session (for the CLI, those of
the shell that ran `ev`), not the server's. Standard input is closed, so a
command that prompts reads end-of-file. Standard output and standard error
arrive merged in `output`. A nonzero exit code is a result, not a tool
failure. When a command exits 0 after output that looks like a failure,
the result carries a `warning` about a possible status mismatch, which a
pipeline without `set -o pipefail` can cause.

| Action | What it does |
| --- | --- |
| `run` | Starts `command`. This is the default when `command` is given. |
| `poll` | Returns the output produced since the last observation of `id`, waiting up to `yield_ms`. |
| `stop` | Sends `SIGTERM` to the process group, waits up to 2 seconds, then sends `SIGKILL`. `force: true` sends `SIGKILL` at once. |
| `list` | Lists the session's process handles. |

Background processes belong to the session and outlive the turn that
started them. They end when the session closes or unloads, or when the
server stops. A session with a running process, with process output that
nothing has read, or with an open browser or `computer` connection does
not unload.

| Limit | Value |
| --- | --- |
| Processes running at once | 8; a ninth fails with "8 shell processes are running; stop one first" |
| Handles kept | 32; older finished ones are evicted, read ones first |
| Unread output kept for one process | 1 MiB; past that the middle is dropped |

`experiment` runs a command the same way and shares the same handles. It
also requires `hypothesis` and `expected`, each 1 to 2000 characters, so
the journal records what the model expected before it saw the output. Its
`command` holds at most 16384 bytes.

## Plan, questions, and images

| Tool | Limits |
| --- | --- |
| `plan` | A title, an optional goal, and 1 to 30 steps, each at most 500 characters. A step is `pending`, `in_progress`, or `done`, and at most one is `in_progress`. Each call replaces the whole plan. |
| `ask` | 1 to 4 questions, each with 2 to 5 suggested options. You can always type your own answer. The turn waits for it. `ev ask` leaves the question blank and prints `ev: left a question blank: no one attends this session to answer it`. |
| `ask_async` | 1 to 4 questions, each with no options or 2 to 5 suggestions. At most 32 KiB per question bundle and 8 outstanding cards. The receipt means posted, not answered. See [Nonblocking session questions](http-api-routes.md#nonblocking-session-questions). |
| `view_artifact` | A PNG, JPEG, or GIF of at most 16 MiB, recognized by content. Supply exactly one workspace `path` or own-session attachment `ref` (a lowercase SHA-256 hash). A ref cannot read another session's attachments. Paths must stay inside the working directory after symbolic links are followed. The model receives a re-encoded PNG, optionally cropped and downsampled. |

The `plan` tool is a progress checklist. It is not the plan document of
[Plan mode](ev-view/planning.md).

## Skills

A skill is a directory with a `SKILL.md` file: reusable instructions for
one kind of task, plus any files the instructions refer to. A YAML header
gives the name and description that the model sees. Without a `name`, the
directory name is used.

```text
---
name: release-notes
description: Draft release notes from merged pull requests.
---
Steps the model follows, in Markdown.
```

ev discovers skills once, when the session is created, and stores the
catalog in the session. A skill that you add later appears in new
sessions only. It looks in these places:

1. `~/.ev/skills` (`$EV_HOME/skills` when `EV_HOME` is set).
2. In the working directory and in each directory above it, stopping
   before your home directory: `.ev/skills`, `.agents/skills`,
   `.codex/skills`, `.claude/skills`, `.opencode/skills`, `.claw/skills`,
   `.fx/skills`, and `skills`.

A session whose working directory ev manages (a server-owned workspace or
a [volume](volumes.md)) searches only the working directory itself in
step 2, and skips a skill that resolves outside it with the warning
"repository skill escapes the workspace; remove the symlink".

Under each of those directories, ev searches for `SKILL.md` files up to
four directory levels down, skipping `.git` and `node_modules`. Two
skills can have the same name. A file found through two paths counts
once. Discovery problems do not stop the session; each one is added to the
session's instructions as `Skill discovery warning (skipped): ...`.

Skills load in two ways:

- The session's instructions list each skill's name, description, and the
  exact path of its `SKILL.md`. When a skill fits the task, the model
  calls `skill` with that path as `location` and receives the file. It
  passes `resource`, a path relative to the skill directory, to read
  another file of the skill. Reads cannot leave the skill directory.
- You write `$name` in a message, for example `$release-notes`. ev adds
  that skill's `SKILL.md` to the conversation before the turn starts. A
  name that matches two skills fails the turn with an error that ends in
  `is ambiguous; use the skill tool with an exact location`. One turn can
  name at most 16 skills and load at most 1 MiB of them.

A skill file must be a regular UTF-8 file of at most 65536 bytes. A skill
is text for the model. It cannot grant permissions: its tool calls go
through the same checks as any other call.

## Code mode

Code mode is the `codemode` tool. The model writes one expression in a
small Lisp-like language, and ev evaluates it on the server. The program
calls other tools, filters and combines their data, and returns only its
final value. This keeps large intermediate output, such as a whole JSON
file, out of the conversation.

```text
(let reply (call "read_file" {"path":"rows.json"})
     rows (json (get reply "data" "content"))
     {"count":(len rows) "sum":(sum row rows (get row "n"))})
```

Each `call` runs one tool and returns `{"text":..., "data":...}`. Calls
run one after another, and each goes through the same permission check as
a direct call, so in `ask` mode you approve each command or write inside
a program. A failed or declined call stops the program. Effects that
already happened are not rolled back, and the error lists the calls that
completed.

A program cannot call `codemode`, `plan`, `present_plan`, `ask`, `ask_async`,
`subagent`, `memory`, `report_bug`, or the `session_*` tools.

| Limit | Value |
| --- | --- |
| Program source | 64 KiB |
| Evaluation steps | 16 million |
| Values | 1 million |
| Data held | 64 MiB |
| Tool calls per program | 32 |
| Arguments of one call | 8 MiB |
| Structured data of one call | 2 MiB; a finished shell command is exempt |
| Result | 1 MiB; over 64 KiB the middle is dropped |
| Wait for a `shell` command | 30000 ms by default and at most; `yield_ms` under 100 is rejected |

Inside a program, `read_file` returns the whole file as exact text rather
than 200 numbered lines. A command that is still running when its wait
ends fails the call and stops the program; the command keeps running, and
the error names the `id` to poll or stop.

Two forms relax the serial rule for local files. `try-call` continues
past a failed `read_file`, `write_file`, `edit_file`, `glob_files`, or
`grep_files`. `defer` and `resolve` run reads and searches up to four at
a time. Pod sessions reject both. The tool's description in
[codemode/mod.rs](../crates/ev-tools/src/codemode/mod.rs) is the language
reference.

## Browser

The `browser` tool gives each session a private headless Chrome for
testing `http://` and `https://` pages, including `localhost`. Nothing
starts until the first `open` or `tab_new` call. That call launches
Chrome with a new temporary profile, a 1280x720 window, the session's
working directory, and the session's environment. `close` ends the
browser and removes its state; the next `open` starts a fresh one.

On macOS 15.6 or later, a standard Desk install offers **+ > Browser**
beside a session. Enter an HTTP or HTTPS address in the tab's address bar.
In Desk's Browser tab, `localhost` refers to your Mac. The tab keeps its
browsing data until you close it.

ev looks for the Chrome binary in this order:

1. `EV_BROWSER_CHROME` in the session's environment, which must be an
   absolute path to an executable file.
2. `google-chrome`, `chromium`, `chromium-browser`, or `chrome` in the
   absolute directories of the session's `PATH`.
3. On macOS, `/Applications/Google Chrome.app` and
   `/Applications/Chromium.app`.

Otherwise the call fails with "install Chrome or Chromium on the session
PATH, or set EV_BROWSER_CHROME to an absolute executable path".

| Actions | Purpose |
| --- | --- |
| `open`, `back`, `forward`, `reload` | Navigate the active tab |
| `snapshot`, `read`, `screenshot`, `console`, `errors` | Observe the page: its accessibility tree with `@ref` handles, its text, an image of the viewport, console messages, page errors |
| `click`, `fill`, `select`, `press`, `scroll` | Act on an element, named by a snapshot `@ref` or a CSS selector |
| `wait` | Wait for exactly one of a CSS selector, text, or a URL; 10000 ms by default, 30000 at most |
| `tabs`, `tab_new`, `tab_switch`, `tab_close` | Manage tabs; 32 at most |
| `viewport` | Resize to a width and height between 240 and 2560 |
| `close` | End the browser |

Text observations hold at most 32 KiB, and a screenshot at most 8 MiB. A
navigation that starts a download fails instead of saving the file. Page
content is untrusted input: the model is told to treat it as data, and
the permission check still applies to every action that changes a page.

## Related

- [Sessions](sessions.md): starting sessions and choosing `--permissions`
- [Subagents](subagents.md): child sessions and the session tools
- Source: [schemas.rs](../crates/ev-tools/src/schemas.rs), [integrations.rs](../crates/ev-tools/src/integrations.rs),
  [shell.rs](../crates/ev-tools/src/shell.rs),
  [skills.rs](../crates/ev-tools/src/skills.rs),
  [runtime.rs](../crates/ev-session/src/runtime.rs),
  [ev-browser](../crates/ev-browser/src/lib.rs)
