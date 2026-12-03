# Sessions

A session is one unit of agent work: a conversation with the model, the
tools it ran, and a working directory. The ev server owns it and records
it in a journal, so a session outlives the client that started it. This
guide covers the session's life from the command line: start, list,
resume, continue from a script, read its answer again, close, and delete.

```sh
ev "fix the failing test"   # start a session in this directory
ev sessions                 # list sessions
ev resume                   # return to the latest one in this directory
ev close last               # close it
```

[Getting started](getting-started.md) explains the server, permissions,
and the keys of the terminal client.

## Start a session

`ev [flags] [PROMPT]` starts a session and opens the terminal client.
`ev ask [flags] PROMPT` starts one, runs the prompt as a single turn,
prints the answer, and exits. Both take the session flags:

| Flag | Meaning | Default |
| --- | --- | --- |
| `--cwd DIR` | The directory the session works in. It must exist. | The current directory |
| `--provider NAME` | The provider connection to use; see [Providers](providers.md). | The server's default |
| `--model ID` | The model. With `--provider` alone, ev takes that provider's first listed model. | The server's default |
| `--effort LEVEL` | The reasoning effort to request from the provider. | The server's default |
| `--permissions MODE` | `full-access`, `ask`, or `read-only`. Fixed for the life of the session. | `full-access` |
| `--input NAME=SOURCE` | Gives the session its own directory, built from copies; see [Inputs](#inputs). Repeatable. Excludes `--cwd`. | None |
| `--id ID` | A session to retry (with `--input`, `--pod`, or `--on`) or to continue (with `ev ask`), instead of a new one. | A new random ID |
| `--compact=false` | Shows expanded tool output in the terminal client. | Compact |
| `--remote NAME` | Uses another server; see [Remote work](remote.md). | The local server |
| `--pod`, `--on`, `--image` | Run the session's tools in a pod: a container, a Kubernetes pod, or a directory on another machine; see [Remote work](remote.md). | None |

**In `full-access`, tool calls run without asking. Pass
`--permissions ask` to approve each call that has an effect, or
`--permissions read-only` to have every such call refused; see
[Read-only sessions](tools.md#read-only-sessions), which also says why
an older server must not load such a session. No mode is a sandbox.**

Flags take `--name value` or `--name=value` and can appear before, after,
or between the words of the prompt. `--` ends the flags; what follows is
prompt text, which is how you send a prompt that starts with `-`. An
empty value for `--cwd`, `--permissions`, or `--remote` is an error, so
an unset shell variable does not silently select a default.

A session that you start on the local server runs its tools with the
environment variables of the shell that ran `ev`.

Words that look like a mistyped command are not sent to the model. For
example, `ev sesions` fails and suggests `ev sessions`; `ev -- sesions`
sends the word as a prompt.

A session ID is 32 lowercase hexadecimal characters. Commands that take
an ID also accept a unique prefix of it, and most accept `last`. If a
prefix matches several sessions, the error lists up to three matching
IDs with their machine names and gives the number of remaining matches.
Use the full machine name and ID to read one match.

```sh
ev show --remote dev.example.net 0123456789abcdef0123456789abcdef
```

A saved remote profile with the same name takes precedence over discovery.

## Inputs

By default a session works directly in a directory of yours. With
`--input`, the server instead creates a new directory for the session,
called a volume, and copies each input into a named subdirectory of it.
Your original files are not changed, and several sessions can work on the
same repository at once without sharing a checkout.

```sh
ev --input app=git:https://github.com/cirocosta/ev.git#main "run the tests"
ev --input app=dir:. --input notes=dir:../notes "compare the two"
```

Inputs are copies made when the session starts. They are never live
attachments: later changes to the source do not reach the session, and
the session's changes do not reach the source.

| Source | Copies | Notes |
| --- | --- | --- |
| `git:ENDPOINT#BRANCH[#COMMIT]` | A Git repository at a branch | `ENDPOINT` is an HTTPS or SSH URL without credentials, or an absolute path on the server. `BRANCH` is a branch name, not a revision or a `refs/` path. `COMMIT`, if given, is a full 40-character lowercase commit ID. |
| `volume:HANDLE[/PATH]` | A volume, or a directory inside it | The session that owns the volume must be closed first. `ev volumes` lists handles; see [Volumes](volumes.md). |
| `dir:PATH` | A directory | A relative path is relative to where you run `ev`. In a Git checkout, files that Git ignores are left out. |
| `github-pr:URL` | A pull request: its discussion and a checkout of its head | The server reaches GitHub with its own credential; see [GitHub](github.md). |
| `jira:https://SITE/browse/KEY` | One Jira ticket in `NAME/issue.json` | The URL must match the [configured Jira site](jira.md#capture-a-ticket-in-a-session). The copy persists independently of Jira permissions. |

For a `git:` input, the server resolves the branch to its current commit
when the session starts and records that commit. In the copy, `HEAD` is a
new branch named `ev/task/SESSION_ID` at that commit.

Rules:

- `NAME` is the subdirectory: 1 to 64 ASCII letters, digits, dots,
  underscores, or dashes, starting with a letter or digit. Names must be
  unique in a session.
- `--input` excludes `--cwd`: the session's directory is its volume.
- A `dir:` input that would copy your home directory, the root directory,
  or ev's own state or configuration is refused.
- With `--remote`, a relative `dir:` path is refused, because the server
  would read its own directory of that name; see
  [Remote work](remote.md).

When the session starts, ev prints its ID and where the volume is:

```text
ev: session ID; if this fails, rerun with --id ID
ev: volume HANDLE at PATH
```

Copying can fail midway, for example when a Git fetch fails. Rerun the
same command with `--id ID` to finish that session instead of creating
another. The ID is bound to the inputs: the same ID with different inputs
fails with `session id belongs to a different request`. `--id` takes the
full ID here, not a prefix.

The volume stays after the session closes, as the session's output. It is
removed when you delete the session.

## List sessions

`ev sessions` prints one tab-separated row per session under this header:

```text
ID	MACHINE	PARENT	STATUS	UPDATED	DIRECTORY	TITLE	PERMISSIONS
```

`MACHINE` is the server that holds the session; for a pod session, the
pod's context follows it after a `/`. `PARENT` is the ID of the session
that started this one as a subagent, or `-`; see
[Subagents](subagents.md). `UPDATED` is in your local time zone,
as month-day and hour:minute. Within a machine, the most recently updated
session comes first. `TITLE` is the session's title, or else the first
line of its first input. `PERMISSIONS` is the session's permission mode,
or `-` from a server that does not report it; it is the last column, so
the columns before it keep their positions.

| Flag | Effect |
| --- | --- |
| `--last N` | Prints up to N matching sessions across the listed machines, newest first. Ties use machine name, then full session ID, in ascending order. N must be a positive integer. Without text search, counts up to 64 let each machine send just its newest candidates. |
| `--search TEXT` | Keeps sessions whose displayed title or working directory contains the phrase, using Unicode case folding. For example, `STRASSE` also matches `Straße`. |
| `--status STATUSES` | Keeps sessions whose status is in the comma-separated list. |
| `--top-level` | Leaves out subagent sessions. |
| `--remote NAME` | Lists only that server. Without it, the listing also covers the other machines your server knows; see [Remote work](remote.md). |

```sh
ev sessions --status approval,question --top-level
ev sessions --search "release notes"
```

### Statuses

```mermaid
stateDiagram-v2
    [*] --> provisioning: inputs or pod
    [*] --> idle
    provisioning --> idle: directory ready
    idle --> running: input
    running --> approval: tool call needs approval
    approval --> running: decision
    running --> question: model asks
    question --> running: answer
    running --> idle: turn ends
    idle --> closed: close
    running --> closed: close
```

| Status | Meaning |
| --- | --- |
| `provisioning` | The server is still preparing the session's volume or pod, or failed to. Rerunning the command with `--id` resumes the preparation. |
| `idle` | No turn runs. The session waits for input. |
| `running` | A turn runs. |
| `approval` | A turn waits for you to allow or deny a tool call. |
| `question` | A turn waits for your answer to a question from the model. |
| `closed` | The session takes no more input. |

## Resume a session

`ev resume` replays history and pending questions or approvals, then follows live events.
It needs a terminal and takes control by default.

```sh
ev resume                 # the same as ev resume last
ev resume --observe 3f9a  # watch a unique prefix without taking control
ev resume --model ID      # change the model from the next turn
```

`last` selects the latest updated open, non-subagent session in the current directory
or `--cwd DIR`. Without `--remote`, ev also searches known machines for an ID absent locally.

Use `--observe` on an existing server to read `/status`, `/files`, or `/edits`.
This terminal stays passive across reconnects and `/resume ID` switches, in any
session permission mode. To take control, detach with Ctrl-D at an empty prompt
and run ordinary `ev resume ID`.

Ordinary resume accepts `--provider`, `--model`, and `--effort` for the next turn.
Existing sessions keep their permissions and directory. Resume refuses `--permissions`,
`--input`, `--id`, and pod flags. Closed sessions accept no more input.

When a fork begins its own work or provider, model, or effort settings change,
the next turn receives a harness boundary notice before its input. The notice
names the fork's source session and title, or the old and new settings, and
states which configured settings apply to that turn. Changes made during a
running turn apply to the next turn. The notice remains available after
conversation compaction; it does not resolve provider-selected `auto` effort.

Resuming leaves a running turn active. The controlling client can interrupt it with Esc.

## Ask about piped text

Without prompt arguments, `ev ask` reads its prompt from redirected stdin
and trims whitespace at both ends.
Use `--stdin` to include both a question and a pipe or file in one message.

```sh
git diff --stat | ev ask --stdin "Summarize this diff"
ev ask --json --id last --stdin "Explain this failure" < test.log
```

ev separates the instruction and the input with a blank line. It preserves
the input's indentation and internal newlines and trims trailing whitespace.
The flag requires nonblank UTF-8 input. The combined message must fit within
1 MiB. With prompt arguments alone, ev continues to ignore redirected stdin.

## Continue a session from a script

`ev ask --id ID|PREFIX|last PROMPT` sends one more prompt to an existing
session instead of creating a new one, and prints the answer as `ev ask`
does. It takes control of the session, so a terminal client that was
attached becomes an observer.

```sh
ev ask "summarize the open TODOs in src/" 2> session.log
ev ask --id last "now write them to TODO.md"
```

The session must be idle. Otherwise the command fails without sending the
prompt:

```text
the session's status is STATUS; ev ask --id needs it idle; ev resume ID shows it
```

`--provider`, `--model`, and `--effort` apply here as they do for
`ev resume`. `--cwd` and `--permissions` are refused, so `last` always
means the latest session of the current directory. Without `--id`,
`ev ask` always creates a new session, and prints its ID on standard
error as `ev: session ID`. Plain `ev ask` also shows live status, such as
MicroVM wake progress, when standard error is a terminal. This status
never goes to standard output and is omitted with `--json` or redirected
standard error.

## Read the result as JSON

`ev ask --json` writes one JSON object and a newline to standard output
when it ends, and nothing else there. Progress, refusals, and the line
`ev: session ID` stay on standard error. The exit status keeps its
meaning: 0 only when `status` is `done`.

```sh
ev ask --json "summarize the open TODOs in src/" > result.json
jq -r .answer result.json
ev ask --json --id "$(jq -r .session result.json)" "now write them to TODO.md"
```

```json
{"session":"ID","turn":"ID","status":"done","answer":"TEXT","usage":{"input_tokens":2093,"output_tokens":51,"cached_input_tokens":0,"reasoning_tokens":0,"cost_usd":0.0}}
```

| Field | Meaning |
| --- | --- |
| `session` | The session's whole ID, to resume or continue it. Always present. |
| `turn` | The ID of the last turn that ended. |
| `status` | How the command ended; see the next table. Always present. |
| `answer` | The text that `ev ask` prints without `--json`, less its last newline: each final assistant message, joined by a newline. |
| `usage` | The [token usage and cost](context.md#token-usage-and-cost) of the turns that ended, added up, under the journal's field names. |
| `error` | Unless `status` is `done`, the message that standard error shows after `ev: `. |

A field that ev does not know is absent, not empty. A turn that ended
has an `answer`, which is `""` if the model said nothing. When no turn
ended, as when the server is lost first, `turn` and `usage` are absent,
and `answer` is present only if a message had arrived. A subagent's
result starts another turn of the same command; `answer` and `usage`
then cover every turn, and `turn` names the last.

| `status` | Meaning |
| --- | --- |
| `done` | The turn, and any subagents it started, finished. |
| `error` | The turn failed. |
| `interrupted` | Something stopped the turn: `ev close`, another client, or a server restart. |
| `signal` | A signal stopped `ev ask`; it still ends as that signal ends a process. |
| `lost` | The server stayed unreachable. The turn may still be running. |
| `busy` | The session was not idle, so the prompt was not sent. |
| `superseded` | Another client's input reached the session, and what follows is its answer. |
| `discarded` | The server dropped the prompt before it ran. |
| `reset` | The session's history was reset during the turn. |
| `closed` | The session closed before the prompt completed. |
| `failed` | Any other failure after the session was found or created. |

`done`, `error`, and `interrupted` are the turn's own status from its
`turn.end` event; a newer server may send others. The rest are ev's
words for a command that did not see its turn end.

After a signal, `error` holds every line that standard error shows, the
later ones with their `ev: `, and `turn`, `answer`, and `usage` hold
only what `ev ask` had read by then. ev ends within about 3 seconds of
the signal even if nothing reads standard output, so a reader that
stalls can find the object cut short.

Before a session exists there is nothing for an object to name. A wrong
command line, a server that cannot be reached, and a session that cannot
be created or found leave standard output empty: the error is on
standard error, and the exit status is 2 or 1.

## Read a session's answer again

`ev show ID|PREFIX` prints the answer of the last turn that ended in a
session, as `ev ask` printed it. Use it when the output of a scripted
`ev ask` was lost: a killed pipe, a closed terminal, a background job.
It reads the session's events and leaves the session as it is: it
claims no control, sends no input, and works on a closed session. The ID
is the one `ev ask` printed as `ev: session ID`, or one `ev sessions`
lists.

```sh
ev show ID
ev show --json ID | jq -r .answer
ev show --transcript ID
ev show --transcript --last 3 last
```

`ev show --json` prints the object that `ev ask --json` prints for that
turn, with the fields of [Read the result as JSON](#read-the-result-as-json).
While the session still works, the object also has `"running": true`: a
later turn runs, or a subagent's result is still to start one. Without
`--json`, a line on standard error says so.

The exit status is 0 only when that turn's `status` is `done`.
Otherwise the turn's failure is on standard error, as with `ev ask`.
When no turn has ended, standard output stays empty and the command
fails:

```text
ev: session ID has no turn that ended
```

The answer and its `usage` are of one turn. An `ev ask` that waited for
subagents printed the final messages of every turn of its prompt, and
added up their usage; `ev show` gives the last turn's, and
`--transcript` has them all. A turn that `/compact` started sends the
model nothing, so the answer is that of the turn before it.

`ev show --transcript` prints every turn in order, the one that runs
included, with an empty line between two turns:

```text
> summarize the open TODOs
> in src/
tool shell: done
tool read: failed
There are three open TODOs.
```

| Lines | Meaning |
| --- | --- |
| `> TEXT` | The turn's input, each of its lines after `>`, or `> /compact`. A turn that a subagent's result started has none. |
| `tool NAME: STATUS` | One line for each tool call, in the order the calls were made. `STATUS` is `done`, `failed`, `interrupted`, `skipped`, or `running`. A `subagent` call has the status of its subagent, so it is `running` until the subagent's work ends. |
| The answer | The turn's final assistant messages, as `ev ask` printed them. |
| `turn ...` | How the turn ended, on one line, unless it ended `done`: `turn interrupted`, `turn error: REASON`, or `turn running`. |

A run or poll that observes a nonzero exit shows it, e.g. `tool shell: failed (exit 7)`.
If no poll reports it, a yielded run shows the exit recorded in the server's lifecycle.
A signal after a recorded stop request leaves the run and its polls `done`.
On a yielded run, `done` means the tool call returned. The process outcome can still be unknown.

Use `--transcript --last N` to print the most recent N turns in the same
order, in plain text or JSON. N must be a positive integer. Each started
turn counts, including a running turn, a local shell command, a reader
compaction, or a turn started by a subagent's result. Queued inputs and
session notes do not count. The command still reads the full history.

The parts of a turn always come in this order. The output has no colors
and does not change with the terminal.

`ev show --transcript --json` prints one array on one line, with an
object for each turn: the fields of `ev ask --json`, and these two. A
turn that still runs has no `turn`, `status`, or `usage`, and no
`answer` before its first final message.

| Field | Meaning |
| --- | --- |
| `input` | The turn's input. When the turn took more than one, each starts a new line. Absent when it took none. |
| `tools` | The turn's tool calls in order, each with `name` and `status`. A shell run or poll that reports a process failure also includes its numeric `exit_code`. Always present, even when empty. |

`ev show` reads once. If the events stop before the server has sent
them all, it fails and prints no answer; it does not wait for the server
to come back. `--remote NAME` names the server, as for `ev resume`.
Without it, an ID that the local server does not have is looked up on
the other machines your server knows.

## Close a session

**Closing stops the session's running turn and ends the shells it
started. A closed session takes no more input and cannot be reopened.**
Its journal, and its volume if it has one, remain until you delete it.

```sh
ev close ID
ev close last                 # the latest open session in this directory
ev close --cwd ~/src/app last
```

`ev close` takes exactly one ID, prefix, or `last`, and prints
`ev: closed ID`. In the terminal client, `/close` does the same for the
attached session.

Closing does not touch a directory of yours that the session worked in.
When closing retains a volume, ev prints where the files are. For a `dir:`
input that is a Git checkout, it also prints the command that brings the
session's commits back into your directory:

```text
ev: the session's files are in volume HANDLE at PATH
ev: to take its commits: git -C YOUR_DIRECTORY fetch COPY HEAD
```

Two flags decide what happens to working files that the server manages.
Give at most one. They change nothing for a session that works directly in
one of your directories.

**`--discard-workspace` permanently removes uncommitted files, unpushed
commits, and build output that exist only in the session's Git-input volume.**
Volume reclaim is available on macOS servers with a supported volume store.
Linux servers do not reclaim owned Git-input checkouts on archive. On Linux,
use `ev close ID` or `ev close --keep-workspace ID` to close and retain the
checkout. On a server that supports volume reclaim, run
`ev close --discard-workspace ID` to reclaim a settled, non-pod session's
owned checkout. The original Git input, the transcript, and attachments stay.
Use `ev close --keep-workspace ID` to keep the checkout. If cleanup does not
finish, repeat the discard command with the same session ID. An older server
that does not understand the reclaim request refuses it.

| Flag | Pod session | Session with a managed workspace |
| --- | --- | --- |
| (none) | Copies the pod's files back into the volume, then removes the pod. | Removes the workspace when its Git checkout is clean: no uncommitted, untracked, or ignored files and no unpushed commits. Otherwise the command fails and the workspace stays. |
| `--keep-workspace` | Refused: a pod session always keeps its volume. | Leaves the workspace in place. |
| `--discard-workspace` | Removes the pod without copying its files back. | Removes the workspace without the cleanliness check. |

**`--discard-workspace` loses work that exists only in the pod or in the
workspace.**

### Managed workspace

A managed workspace is a Git checkout that the server created for one
session and owns. It lives at `managed/workspaces/SESSION_ID` in the
server's state directory, on the branch `ev/task/SESSION_ID`, and the
session's journal records it. It is not a [volume](volumes.md).

No current command, viewer action, or HTTP route creates a managed
workspace. Sessions that you start now work in your own directory, in a
volume, or in a private folder. The server still honors a workspace that
an existing journal records: it verifies the checkout when the session
uses it, and it removes the checkout when the session closes, as the
table above describes. Deleting a session does not remove a workspace
that the close kept.

## Delete a session

**Deleting removes the session's journal and its volume for good. It
cannot be undone.** Take what you need from the volume first; see
[Volumes](volumes.md).

```sh
ev sessions delete ID
ev sessions delete --yes ID   # no confirmation; required without a terminal
```

Deleting has more guards than the other commands:

- The session must be closed. An open one fails with
  `session ID on this machine is open; ev close it first`.
- It takes a full ID or a unique prefix, never `last`. When you give a
  prefix and no `--remote`, the prefix must not match a session on any
  other machine your server knows.
- Without `--yes`, ev asks for confirmation on the terminal and deletes
  only on `y`, `Y`, or `yes`.

On success ev prints `ev: deleted ID on this machine`, or names the
machine that held the session.

## Related

- [Getting started](getting-started.md): concepts, the server, and the
  terminal client.
- [Volumes](volumes.md): inspect, export, and remove volumes.
- [Subagents](subagents.md): sessions that a session starts.
- [Session commands](http-api-commands.md): the same operations over the
  HTTP API.
- Source: [app.rs](../crates/ev-cli/src/app.rs) implements the commands,
  [show.rs](../crates/ev-cli/src/show.rs) implements `ev show`,
  [args.rs](../crates/ev-cli/src/args.rs) parses the flags,
  [selection.rs](../crates/ev-cli/src/selection.rs) resolves `last` and
  prefixes, and [volumes.rs](../crates/ev-session/src/volumes.rs) builds
  a session's volume from its inputs.
