# Getting started

The ev coding agent keeps its sessions on a server, so work outlives your
terminal or desktop viewer. You can run many sessions at once and run them on
other machines. This guide is for your first command-line session. Start with
[Build and install](../README.md#build-and-install) for prerequisites; no other
ev guide is required.

## Core concepts

The ev server owns the work. Clients display it and send requests; leaving a
client does not stop a session.

| Term | Meaning | Details |
| --- | --- | --- |
| Server | The process that `ev serve` runs. It owns sessions and executes their work. | [HTTP API](http-api.md) |
| Session | One unit of agent work, owned by the server and independent of every client. | [Sessions](sessions.md) |
| Journal | The server's append-only, durable record of a session's events. | [Sessions](sessions.md) |
| Turn | One model turn, from the input the model gets to its final reply. | [Sessions](sessions.md) |
| Client | Anything that calls the server's application programming interface (API): the command-line interface (CLI), the viewer, or another server. | [HTTP API](http-api.md) |
| Control | The right to submit changes to a session. Only one client can control it at a time; others observe. | [Control](#control) |
| Tool | A capability a session offers the model. A tool call is one use of it. | [Session tools](tools.md) |
| Machine | A reachable host that runs an ev server. | [Remote machines and pods](remote.md) |
| Provider | A model backend that supplies the model's replies. | [Providers and settings](providers.md) |

The server keeps one journal per session. A host session runs its tools on
the server's own machine, in the session's working directory. A session can
instead run in a pod, an isolated place where its core tools (the shell and
file tools) run: a Kubernetes pod, a Docker container, or a directory on a
machine reached over Secure Shell (SSH). Such a session is a pod session. Read
[Remote machines and pods](remote.md) for placement options and
[Session tools](tools.md#tool-availability) for which tools each environment
offers.

```mermaid
flowchart LR
    T["Terminal client"] -->|requests| S["ev server"]
    V["Viewer client"] -->|requests| S
    S -->|journals events| A["Session A journal"]
    S -->|journals events| B["Session B journal"]
    S -->|"runs tools (host session)"| M["Server's machine"]
    S -->|"runs core tools (pod session)"| P["Session's pod"]
```

## Install

The CLI and server run on macOS and Linux; the viewer is a macOS app. Follow
[Build and install](../README.md#build-and-install) for dependencies and
installation commands. Use the [Viewer overview](ev-view/README.md) for
viewer launch options.

## The ev server

You do not need to start the server yourself. The CLI starts the local
server on demand, and the viewer uses the CLI to do the same. Closing
either client leaves sessions running, so ordinary use needs no separate
server terminal.

A session is busy if it has an active turn, has shell processes, or has
status `running`, `approval`, or `question`. Finish that work before
restarting unless you intend to interrupt it. Stopping the server is
different from detaching a client: stopping cuts off execution.

Use these commands to manage the local server:

| Command | Effect |
| --- | --- |
| `ev serve` | Run the server in the foreground. Ctrl-C or SIGTERM stops it. |
| `ev stop` | Stop the server, even if sessions are busy; their work is cut short. |
| `ev restart` | Stop and start the server, refusing if any session is busy. |
| `ev restart --force` | Restart even with active work, cutting that work short. |
| `ev version` | Print the CLI build version, not the running server's version. |

When a command such as `ev ask` or `ev resume` finds a running local server
from a different build that speaks the same API version, it replaces that
server only if no session is busy and the CLI version does not contain
`-dirty`. That marker normally means the CLI was built with uncommitted
changes. The viewer keeps a compatible running server. If the running
server speaks an incompatible API version, run `ev stop` first.

`Paths::local`, `Paths::restart`, and `busy` in
[paths.rs](../crates/ev-cli/src/paths.rs) implement these lifecycle checks.
Read [Reach the server](http-api.md#reach-the-server) for the socket, token,
and listener.

## Sign in to a provider

The default provider reads the Codex CLI login on the machine running the
server. Install the [Codex CLI](https://github.com/openai/codex#quickstart),
then sign in on that machine:

```sh
codex login
```

The server reads `$CODEX_HOME/auth.json`, with `$CODEX_HOME` defaulting to
`~/.codex`. It never writes or refreshes that login. If it reports an expired
or rejected login, run `codex login` again. `CodexAuth::credentials` in
[auth.rs](../crates/ev-provider/src/auth.rs) implements this read-only access.
Read [Providers and settings](providers.md) to choose another provider or
model.

## First session

Open a terminal in the repository you want the agent to work in. Start an
interactive session with the `ask` permission mode, which asks you to approve
commands and file changes before they run:

```sh
ev --permissions ask "explain this repository"
```

Read the reply at the interactive prompt. To return to your shell without
stopping the session, enter `/quit`, or press Ctrl-D on an empty draft. Then
list sessions and reattach to the most recent one in this directory:

```sh
ev sessions
ev resume
```

The list includes session IDs so you can choose a specific session with
`ev resume ID`. On macOS, you can also open the desktop viewer:

```sh
ev view
```

Read [Permissions and approvals](#permissions-and-approvals) before omitting
`--permissions ask`. For more ways to find and continue work, read
[Sessions](sessions.md).

## The interactive prompt

At the `>` prompt, type a message and press Enter. While a turn runs, Enter
sends the message to steer that turn, and Tab queues it for after the turn.
When you control the session, Escape refuses a pending approval or, if none
is pending, interrupts the current turn. Ctrl-C clears a nonempty draft;
Ctrl-C or Ctrl-D on an empty draft detaches without stopping the session.
`/help` lists commands and editing keys.

Interactive sessions summarize tool calls in compact rows: a short verb,
the run time when recorded, and a short hint such as a file name or a test
total. Full tool results stay in the journal.

[Code mode](tools.md#code-mode) lets the model combine several tool calls in
a code-mode program. It shows as a `λ program` row with its calls indented
beneath it. The closing row counts the calls and gives a failure's reason.

Context that ev adds for the model also takes one line. A memory fact is a saved
piece of information that a session can recall; compact notices show `memory: N
recalled` for facts recalled from [Memory](memory.md). `/plan` (`on`, `off`, or
`implement`) controls [Plan mode](ev-view/planning.md), where the session drafts
a plan for you to review before implementation; its notice reads `plan mode
context`. A skill is a directory with a `SKILL.md` that a session can load; its
notice reads `skill: NAME`. Read [Skills](tools.md#skills) for details.

To see expanded tool previews and the recalled fact text, start with
`ev --compact=false` or `ev resume --compact=false`. Approval and question
prompts work the same in both modes.

`/model`, `/provider`, and `/effort` show current settings without arguments.
Add an argument to change one; `/provider NAME MODEL` can choose both a
provider and model. Changes apply from the next turn. Effort is the model's
reasoning-effort setting. An unrecognized `/` line stays in the draft.

A pending approval or question takes the input line before ordinary messages:

- `approve [y/N]>` accepts `y` or `n`; blank input refuses. Other text stays
  in the draft rather than becoming an approval.
- `answer [blank skips]>` accepts option numbers or your own words. Blank
  input skips the question. Read-only commands such as `/help` and `/quit`
  still work; other recognized command lines are refused as answers. To
  send such a line as your answer, start it with a space. A line that starts
  with `/` but is not a command, such as `/tmp/out.txt`, is an ordinary
  answer.

A fork is an independent continuation of a session from a recorded message.
`/fork [PROMPT]` creates one and moves you to it, even while an approval or
question is pending. The pending request stays in the origin session, the
one the fork came from. Use `ev resume ID` to return to it. Read
[Forks](ev-view/forks.md) for details.

Prompt routing and compact output live in
[commands.rs](../crates/ev-cli/src/terminal/commands.rs),
[composer.rs](../crates/ev-cli/src/terminal/composer.rs),
[replies.rs](../crates/ev-cli/src/terminal/replies.rs), and
[compact.rs](../crates/ev-cli/src/terminal/compact.rs).

## Permissions and approvals

The default permission mode is `full-access`. Use `--permissions ask` when
starting a session to approve commands and file changes before execution.
An approval is your yes or no on one pending tool call. The session keeps
its permission mode: `ev resume` and `ev ask --id` refuse `--permissions`
rather than changing an existing session's mode.

Neither permission mode is a sandbox. A host session's tools run with the
server account's access, and a pod session's core tools run with whatever
access its pod has. A managed workspace, a Git checkout ev provisions for a
session, is not a security boundary. Read [Inputs](sessions.md#inputs) for
how ev prepares session files, and
[Session tools](tools.md#tool-availability) for execution environments.

The default comes from `Store::defaults` in
[config.rs](../crates/ev-provider/src/config.rs). Tool approval checks run in
[runtime.rs](../crates/ev-session/src/runtime.rs).

## Control

Only one client can control a session at a time. `ev resume` takes control;
a terminal that loses it shows `observing` in its status line. Other clients
can continue watching without submitting changes.

An observer can read `/model`, `/provider`, `/effort`, and `/help`, list
sessions with `/resume`, read `/voice status`, and `/quit` without taking
control. `/new`, `/resume ID`, and `/fork` take control only of the session
they go to.

For any other nonempty draft, Enter takes control back and keeps the draft.
Press Enter again to send it. Enter on an empty draft leaves control where
it is. This also applies when an approval or question is pending, so a
stray Enter does not take control from the client attending it. The input
routing is in [commands.rs](../crates/ev-cli/src/terminal/commands.rs).

## Scripting with ev ask

Use `ev ask` when no person attends the terminal. It prints assistant
answers to standard output and the session ID to standard error:

```sh
ev ask "summarize this repository's test setup"
```

You can also pipe a prompt to `ev ask` when there is no positional prompt.
The command answers each question with a blank reply and, with
`--permissions ask`, refuses each approval. It reports both on standard
error instead of waiting for input.
The default is still `full-access`; unattended use does not restrict tools.

Continue an existing session whose status is `idle`, naming it by full ID,
a unique prefix, or `last`:

```sh
ev ask --id last "identify the smallest useful test command"
```

`last` selects the most recently updated session in the current directory,
skipping archived sessions (those set aside with `ev close`) and child
sessions (those another session starts through the `subagent` tool; read
[Subagents](subagents.md)). `ev resume` with no ID uses the same rule.

With `--remote NAME`, `last` selects across that server rather than
filtering by your local directory. A remote is a saved server profile;
`--remote` also accepts a reachable machine name. Read
[Remote machines and pods](remote.md#remote-servers) for setup.

`ev ask --id` takes control from any client. `--provider`, `--model`, and
`--effort` changes persist for later turns. It refuses `--cwd` and
`--permissions` because the session retains its directory and permission
mode. With `--input`, `--pod`, or `--on`, `--id` instead identifies a session
creation request to retry; read [Sessions](sessions.md) before combining them.

A running turn, queued input, or pending approval or question makes
continuation fail with exit 1 and guidance to use `ev resume ID`. An archived
session cannot continue. Ambiguous prefixes and invalid flag combinations
are usage errors with exit 2. A successful completed request exits 0.

SIGINT or SIGTERM asks the server to interrupt the turn, then terminates
`ev ask` with that same signal so a surrounding script can stop, too. Signals
ignored when ev starts stay ignored, as with a shell's background job. A
hangup ends only the client, so the turn outlives logout and `nohup` works as
usual. Shell processes and child sessions can outlive the interrupted turn;
read the diagnostic on standard error before assuming all work stopped.

If the local server stays unreachable for 30 s, `ev ask` exits and prints
how to resume; `ev resume ID` starts the server again if needed. With
`--remote`, `ev ask` keeps reconnecting to the event stream (the session's
events that the server sends to the client) with no time limit, because a
network cut does not prove the turn stopped. A submission that fails in
transit to a remote server is retried for up to 120 s. Each retry reuses the
input ID, so a lost response does not create a second input.

`run_turn`, `follow_turn`, and `stop_on_signal` in
[app.rs](../crates/ev-cli/src/app.rs) implement unattended execution;
[selection.rs](../crates/ev-cli/src/selection.rs) resolves session references.
For a yes-or-no gate rather than a text answer, read
[Decisions in scripts](decide.md).

## Next steps

- [Sessions](sessions.md): inputs, finding work, archiving, and deletion.
- [Remote machines and pods](remote.md): run work on another machine or in a
  pod.
- [Session tools](tools.md): tool availability, skills, code mode, and the
  browser.
- [Viewer overview](ev-view/README.md): use the macOS desktop client.
