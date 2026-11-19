# Subagents

A subagent is a child session: an ordinary ev session that another
session starts to do one self-contained task. The model delegates with
the `subagent` tool when work benefits from a fresh context or from
running in parallel, for example reviewing a change while the parent
keeps editing, or building on another machine. You do not call the tool
yourself. You can ask for it:

```sh
ev "review the diff on this branch with two subagents, one for tests"
```

The model then makes a call such as this one, and receives the child's
session ID at once:

```json
{"task": "Review the uncommitted diff in /home/me/project for bugs. Do not edit files. Report findings with file and line."}
```

The child starts with none of the parent's conversation, so the task
text must carry everything the child needs.

**A child is not isolated. It runs tools with the same server account as
its parent, by default in the same directory, and two sessions that
write to one checkout can overwrite each other's work.**

## How a delegation runs

```mermaid
sequenceDiagram
    participant P as Parent session
    participant S as ev server
    participant C as Child session
    P->>S: subagent call with a task
    S-->>P: child ID, status starting
    S->>C: create session, queue the task
    C->>C: run the task as one turn
    S->>P: result message, at a safe turn boundary
```

1. The parent records the delegation in its journal. The call returns
   the child's ID with status `starting`; it does not wait for the child.
2. The server creates the child session and queues the task as the
   child's first input. The child's ID is derived from the parent's ID
   and the tool call, so a retry after a restart finds the same child.
3. The server follows the child's journal. It shows the child's tool
   activity to clients of the parent and updates the delegation's status.
4. When the turn that ran the task ends, the server records the outcome
   in the parent. The parent reads it as a message that starts with
   `Subagent ID on MACHINE (STATUS):`, followed by the child's report:
   its final answer and any error. If the parent is idle, the result
   starts a new turn. If the parent is working, it arrives between steps.

A result is labeled as data from a child. The model is told that it is
not a request from you and grants no new authorization.

The parent's journal records up to 64 KiB of a report, and the message
in the journal carries all of it, so a client of any version reads the
same record. The model reads at most the first 8 KiB of that message,
cut between characters, so that many children do not fill the parent's
context. A report that was cut ends with one line:

```text
[report clipped: 8192 of 44167 bytes delivered; the full report is the final answer of session ID: read the rest with session_read, report true, after 8192]
```

The report of a child that did not end `done` closes with the error
that ended its turn. Its message keeps the last 1 KiB of the report as
well, after a line `[N bytes omitted]`, within the same 8 KiB.

The child's ID is the handle to the rest, and the cut adds no other
store: the parent already holds the report in its journal. The model
reads on with `session_read`, giving the child's ID, `report: true`, and
`after`, the byte offset the line names:

```json
{"session": "ID", "report": true, "after": 8192}
```

Each call returns the next part of the report as `text`, as much as
fits 16 KiB once JSON escapes it, with `next_after`, `has_more`, and
`total_bytes`. Only the session that started the child can make this
read.

The read answers from the parent's own record of the report, so it works
alike for a child on this machine, on another, or since deleted. A
report of more than 64 KiB was stored with its middle left out, as
before, and the line counts that stored copy. When the stored copy is
long enough to have been cut, the read takes the report from the child's
journal instead: without loading a child on this machine, and by
replaying the journal of a child on another machine, once for each
page. If that journal cannot be read, the page holds the stored copy
and a `note` that says so.

A child is told to lead its report with the outcome, decisions,
blockers, and verification. A report of 8 KiB or less arrives whole.

| Status | Meaning |
| --- | --- |
| `starting` | Recorded; the child is not confirmed running yet |
| `running` | The child accepted the task |
| `unreachable` | The server cannot reach the child or the tree's root right now; it keeps trying |
| `done` | The task's turn finished, also when a stop request ended it early |
| `error` | The launch or the task's turn failed |
| `interrupted` | The task's turn was interrupted, as by a stop that got no report; the task was discarded; or the child closed first |

## The `subagent` tool

The tool has three uses, selected by its arguments. `task` and `session`
are mutually exclusive, as are `task` and `sessions`.

| Argument | Use |
| --- | --- |
| `task` | Start a child with this task: 1 to 32768 bytes |
| `session` | With no `task`: wait for that child. With `action: "stop"`: stop it |
| `now` | With `action: "stop"`: interrupt the child at once |
| `sessions` | With no `task`: wait for any of these children |
| `action` | `stop`, or `models` to list provider, model, and effort choices |
| `machine` | Run the new child on another machine, or list that machine's models |
| `cwd` | Working directory of the new child |
| `provider`, `model`, `effort` | Model settings of the new child |
| `max_active_subagents` | Change the tree's limit, with a new task only |
| `owns`, `excludes` | With a new task: what the child must answer, and what it must leave alone; see [Give a task a scope](#give-a-task-a-scope) |

A wait covers the children that `session` and `sessions` name together.
A call with no `task`, no `action`, and neither of them waits on every
child of the session whose result is not delivered yet. The wait returns
as soon as one of those children has a finished result to deliver, and
its result names that child and counts the awaited children still
running:

```text
subagent ID: results are delivered automatically at a safe turn boundary; status done
awaited subagents still running: 1
```

A child that finished before the wait began ends it at once. The wait
also returns when no awaited child is still running, after 60 seconds,
or earlier when new input from you or peer mail is waiting; with several
children awaited and none finished it says "no awaited subagent has
finished". A wait that times out does not stop a child. A wait on one
child reports that child's status. Children on this machine and on
others are awaited alike. Several `subagent` calls in one model response
start children that run in parallel.

Wait, stop, and results belong to the session that started the child.
Another session, including a grandparent, gets "session is not an owned
delegation".

### Give a task a scope

A new task can name the questions or deliverables the child owns, in
`owns`, and what it must leave alone, in `excludes`. Each is a list of at
most 16 items; an item is one line of 1 to 200 bytes once trimmed. Any
other call that names a non-empty list fails. The server adds the lists
to the end of the task text, after the 32768-byte limit is checked, in a
fixed form:

```text
TASK

You own these items: answer each one, or say why not.
- question A
- question B
Leave these alone:
- question E
Begin your report with one line per owned item: the item exactly as given above, then done, partial, or not done, and a few words.
```

The parent's journal records this text as the task, so a child on this
machine and one on another receive the same bytes. A task without either
list reaches the child unchanged.

The server does not parse the report. When the child's result arrives,
the model's copy of it ends with one more line if the stored report does
not contain the exact text of an owned item:

```text
[owned items the report does not mention: "question A"]
```

The check is a case-sensitive substring match, nothing more. A short
item such as `A` occurs in almost any report, so give each item a
distinct phrase. A mention does not prove an answer, and an item that
occurs only in the middle of a report over 64 KiB, which the parent
stores without its middle, counts as missing. The journal's delivery
stays as before, without the line, so a client of any version folds it.

### Stop a child

A stop asks the child for a report before it interrupts the child, so
the parent keeps what the child found:

1. The server sends the child one message, as steering input: "Stop
   request from your parent session: stop now and start nothing new. End
   this turn with a short report of what is done, what is not, and where
   the work is." The child reads it at its next step, after the model
   call or the tool call that runs now. Tool calls that it had asked for
   and not started are skipped.
2. The stop call waits until the child's turn ends, for 30 seconds at
   most. The child's answer is its report. It reaches the parent like
   any result: at a safe turn boundary, clipped to 8 KiB, with the
   status `done`.
3. If the turn has not ended after 30 seconds, the server interrupts it.
   The delegation ends with the status `interrupted`, and the parent
   receives only what the child had answered before.

The 30 seconds cover a model call in flight and the call that writes
the report. A child in a long command does not read the request in that
time, and is interrupted.

The parent records the request in its journal before it sends it. If
the parent's server restarts during the 30 seconds, the stop call ends
with the parent's turn, and there is no grace left to wait for. Once the
server loads the parent again and reaches a child on another machine
that it asked to stop, and whose task has not ended, it interrupts that
child once. Like any stop of a child on another machine, the interrupt
names the turn of the child's task, so a later turn that started in the
child is left alone. If that interrupt fails, the server logs the error
and does not try again. A child on the same machine needs no interrupt: the
restart ended its turn.

`now: true` skips the request and interrupts at once. Use it for a child
that must not run another step. Interrupting the parent's turn during
the wait ends the wait and interrupts the child too. The request is
bound to the child's running turn: a turn that ends without reading it,
for any reason, withdraws it, so it never starts a new turn in the
child.

The result of the stop call says which of these happened:

| Result | Meaning |
| --- | --- |
| `its turn ended after the stop request` | The child's turn ended within the 30 seconds. Its report arrives as the delegation's result, with the status the result names. |
| `sent no report within 30 s of the stop request; interrupted` | The child kept working and was interrupted |
| `interrupted with this turn, before it reported` | The parent's turn was interrupted during the wait |
| `interrupted at once` | The call gave `now: true`, or the child could not be sent the request |
| `stop requested` | The child ran no turn to ask: it was idle, or its task had finished. Nothing is sent to it. |

A child on another machine is stopped the same way. If its server
refuses the request, as a server too old to bind input to a turn does,
the child is interrupted at once.

The tool is not offered in pod sessions or with providers that run their
own tools; see [Session tools](tools.md).

## What a child inherits

| Property | Child's value |
| --- | --- |
| Conversation | None. The task text is its only context. |
| Working directory | The parent's, unless the call gives `cwd` |
| Environment variables | The parent's (a child on this machine) |
| Permission mode | The parent's, always. The call has no field for it, and a `read-only` parent's server refuses a child in any other mode. |
| Provider, model, effort | The executing server's defaults, not the parent's selection, unless the call gives them. A `provider` without a `model` uses that provider's default model. |
| Instructions and skills | Discovered for the child's own working directory, as for any new session |
| Tools | The same as any session, except `ask` |

A child cannot ask you questions. It is not offered the `ask` tool, and
its instructions tell it to return open decisions to its parent, which
can ask you if it is the root. A child can delegate to children of its
own.

In the `ask` permission mode, a child still needs your approval for
commands and file changes. The server forwards the child's pending
approval to its parent session, so you answer it where you already are,
and the decision goes back to the child. The parent shows one approval
at a time.

## The shared budget

A task tree is a root session, which you started, and all of its
descendants. The whole tree shares one limit on active subagents: 50 by
default. The root's journal decides every admission, including those of
grandchildren and of children on other machines, so the count cannot be
exceeded by parallel launches.

A subagent holds a slot from its admission until its task ends. When the
tree is full, a new delegation ends with status `error` and "shared tree
capacity reached; wait for or stop an owned child, then start a new task
or raise max_active_subagents".

Any session in the tree can pass `max_active_subagents`, a positive
integer, with a new task. It replaces the limit for the whole tree.
Lowering it stops nothing; it only refuses new tasks until enough
children finish. A fork of a session is a new root with its own budget.

The model can read the tree's root, limit, and active count with the
`session_self` tool.

## Lifetimes

A child is a full session with its own journal. It keeps running when
the parent's turn ends and when you detach your client. After a server
restart, a parent that loads again resumes following its unfinished
children.

Interrupting the parent's turn does not stop its children, except a
child whose stop that turn waits on. It pauses the delegations: finished
results are held and do not start a new turn until you send the parent
its next input.

The server refuses to close a session while one of its children is
unfinished: "subagent ID is STATUS; wait for it, stop it through its
immediate parent, or reconnect before closing or archiving". Closing a
root also requires that the whole tree has no active subagent. Once a
root is closed, its tree admits no new tasks: a delegation from a member
that is still open ends with status `error` and "tree root is closed;
this task was not admitted; fork this session to start a new independent
tree".

Children appear in `ev sessions` like any other session. The `PARENT`
column holds the parent's session ID, and `-` for a root:

```sh
ev sessions              # roots and children
ev sessions --top-level  # hide children
```

[Sessions](sessions.md) explains the other columns and how to attach to
a session by its ID.

## Children on other machines

With `machine`, the child runs on another ev server that this server
knows. `ev machines` lists the names; [Remote work](remote.md) explains
how servers find each other. The local server creates the child through
the other server's API, then asks for its progress once a second.

A remote child sees that server's files, environment, credentials,
skills, and defaults, not yours. Local edits and local services are not
there. Its working directory is the `cwd` of the call, or the remote
server's own directory when the call gives none, so the task must say
how to get the exact revision and how to return results. It keeps the
parent's permission mode, and its approvals are forwarded to the parent
like a local child's. A remote server too old to know the `read-only`
mode refuses to create the child, so the delegation fails rather than
run with more access. That holds at creation only; see
[Read-only sessions](tools.md#read-only-sessions) for a server that is
downgraded later.

If ev cannot resolve the target before admission, the delegation fails
without taking a slot. After admission, contact failures give the
delegation status `unreachable`. The local server retries the launch with
a growing delay, under the same child ID, and observes work that already
started.

Both remote stop modes can cancel before admission. The root can also cancel
its own delegation after reserving a slot, up to the first dispatch claim.
Tree reconciliation releases that slot locally. For an uncertain dispatch,
the parent tries to record the stop before contacting the child. A recorded
stop prevents new create and task submission attempts, even after reconnect
or restart. An attempt already in flight may still reach the child. An
existing slot stays occupied while that outcome is uncertain. If the stop
could not reach the child, retry it through the immediate parent once the
original server is reachable.

## Session tools and peer mail

Six tools let a session inspect itself and other sessions without
loading or waking them. They are offered to every session whose provider
lets ev run the tools.

| Tool | What it does |
| --- | --- |
| `session_self` | Reports the session's ID, machine, parent, directory, permissions, model settings, offered tools, active children, and the tree budget |
| `session_list` | Lists the sessions of its tree on every machine, or with `scope: "machine"`, all sessions of one machine |
| `session_read` | Reads a page of another session's public records, or with `report: true`, of the report this session holds for its own child |
| `session_send` | Sends one message to 1 to 20 sessions |
| `session_attention` | Shows what waits on this session: mail, children and their results, background processes, a forwarded approval |
| `session_context` | Shows the latest recorded instructions and tools and a separate projection of the conversation |

Lists and reads return 10 items by default and 20 at most.

Each record that `session_read` returns, and each message of
`session_context`, has an `origin` that says who wrote it. A person's
input is `human`. Input that no person wrote is `parent`, a parent
session's task or stop request; `plan`, the wrapper of an accepted plan;
`voice`, a voice assistant's delegation; `goal`, a goal's resume or
continuation prompt; or `notification`, the text of a notification
action such as Retry. Input journaled before ev recorded this reads as
`human`.

Mail is the only way a session writes to another one. A message holds at
most 8 KiB of text, plus up to five excerpts of records the sender read
with `session_read`. Mail never wakes an idle session and never takes
control of it. A recipient that is running a turn sees the mail at its
next step, as a quoted block that starts with `[ev peer message ` and
states that it is data from another session, not a request from you. A
turn receives at most 20 messages. Each send carries a `key`: a retry
with the same key and content is recognized as the same message, and
different content under the same key is refused.

### Approvals for access outside the tree

A session can always list, read, and mail the sessions of its own tree.
Access to other sessions follows three settings in `settings.json` in
the server's configuration directory (`~/.ev` by default). This policy
is separate from the permission mode.

```json
{
  "approvals": {
    "sessions": {
      "list_machine": "allow",
      "read_outside_tree": "ask",
      "send_outside_tree": "deny"
    }
  }
}
```

| Setting | Governs |
| --- | --- |
| `list_machine` | `session_list` with `scope: "machine"` |
| `read_outside_tree` | `session_read` of a session outside the tree, and mail excerpts taken from one |
| `send_outside_tree` | `session_send` to a recipient outside the tree |

| Value | Effect |
| --- | --- |
| `allow` | The call runs. This is the default for all three. |
| `ask` | The call waits for your approval, even in `full-access` mode. The request shows what would be listed, read, or sent. A `read-only` session asks no one, so its call fails instead. |
| `deny` | The call fails with "cross-session access denied by approvals.sessions.SETTING" |

The server reads the file on each call, so a change applies without a
restart. A file that cannot be parsed blocks these calls rather than
allowing them.

## Related

- [Session tools](tools.md): the other tools and the permission modes
- [Providers](providers.md): provider names and the configuration files
- [Remote work](remote.md): machines and remote servers
- Source: [delegation.rs](../crates/ev-session/src/delegation.rs),
  [follow.rs](../crates/ev-session/src/delegation/follow.rs),
  [coordination.rs](../crates/ev-session/src/coordination.rs),
  [subagent_budget.rs](../crates/ev-protocol/src/subagent_budget.rs),
  [peers/tools.rs](../crates/ev-session/src/peers/tools.rs),
  [peers/policy.rs](../crates/ev-session/src/peers/policy.rs)
