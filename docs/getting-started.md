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
| Permissions | The session's permission mode, `full-access` or `ask`, fixed when the session starts. |
| Approval | In `ask` mode, the server's request that you allow or deny one tool call before it runs. |

Because the server owns the session, closing a client does not stop the
work. You can detach from a running session and attach again later from
the terminal or the viewer.

## Permissions

**A session starts in `full-access` unless you pass `--permissions ask`.
Neither mode is a sandbox: tools run with the access of the account that
runs the server.**

In `full-access`, the model's tool calls run without asking. In `ask`,
the server requests your approval before a tool call that has an effect,
such as running a shell command, stopping a shell, or writing or editing
a file. Calls that only read, such as reading or searching files, run
without an approval.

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

After you install a new build, the next command that uses the local
server replaces a server of another build, but only when no session has
active work. Otherwise the old server keeps running until you run
`ev restart`. Opening a viewer window with `ev view` never replaces the
server, and neither does a build made from a checkout with uncommitted
changes. A server that speaks another API version is not replaced either;
the command fails and tells you to run `ev stop`.

A terminal client that is attached when the server stops prints
`ev: disconnected: ...` and reconnects when a server answers again.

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

3. Read the first two lines. They name the session and its directory, in
   this form:

   ```text
   ev session ID | DIRECTORY
   /help lists commands; Ctrl-D detaches
   ```

4. Type a message at the `> ` prompt and press Enter. The line above the
   prompt shows what the session is doing: streamed text, the running
   tool, or the number of queued inputs.
5. When the prompt changes to `approve [y/N]> `, a tool call waits for
   you. The line above it reads `TOOL requests approval: EFFECT`. Type
   `y` or `yes` and press Enter to allow it. `n`, `no`, an empty line, or
   Esc denies it. Any other text is refused and kept as your draft.
6. When the prompt changes to `answer [blank skips]> `, the model asked
   you a question. Type an option number, several numbers separated by
   commas when the question allows it, or an answer in your own words. An
   empty line skips the question.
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
| Ctrl-C | Clears the draft. On an empty draft, detaches. |
| Ctrl-D | On an empty draft, detaches. |
| Ctrl-Z | Suspends the client, as in a shell. |
| Ctrl-A, Ctrl-E | Moves to the start or end of the line. |
| Ctrl-W, Ctrl-U, Ctrl-K | Deletes the word before the cursor, the text before it, or the text after it. |

When no turn runs, Enter and Tab do the same thing: they start a turn. A
message can hold at most 1 MB of text.

### Commands

A line that starts with `/` is a command for the client, not text for the
model. Start the line with a space to send it as text instead.

| Command | Effect |
| --- | --- |
| `/help` | Lists keys and commands. |
| `/who` | Shows who follows the session now, and who has written in it; see [Work in a session with other people](#work-in-a-session-with-other-people). |
| `/quit`, `/exit` | Detaches. |
| `/close` | Closes the session and exits. |
| `/new` | Starts another session in the same directory with the same settings and switches to it. |
| `/resume [ID]` | Without an ID, lists sessions. With an ID or unique prefix, switches to that session. |
| `/provider [NAME [MODEL]]`, `/model [ID]`, `/effort [LEVEL]` | Shows the setting, or changes it from the next turn; see [Providers](providers.md). |
| `/fork [PROMPT]` | Creates a copy of the session up to its last recorded message and switches to it. |
| `/plan [on\|off\|implement]` | Toggles plan mode, or starts the implementation of a presented plan. |
| `/goal OBJECTIVE\|pause\|resume\|clear` | Sets or changes the session's goal. |
| `/voice [status\|mute\|unmute\|off]` | Without an argument, starts voice input for the session. The arguments show its status, mute or unmute it, or stop it. |

### Work in a session with other people

Several people can attach to one session. Each can send input, answer an
approval or a question, and press Esc to interrupt. Everyone sees what
the others do as it happens.

Without a name, you go by your login and machine, as `ciro@studio`. Say
who you are with `--user` to go by another name, so that the others and
the model can tell you apart:

```sh
ev --user Alice "review the parser with me"   # shows the session ID
ev resume --user Bob ID                       # Bob joins from his terminal
```

People on different networks join through a [relay](remote.md#share-your-server-with-a-link),
with nothing to set up on the joiner's machine:

```sh
ev relay serve                                # on a machine both can reach; prints Alice's command
ev share --relay https://HOST:7460#PIN        # Alice: prints ev join ev1:...
ev join ev1:... --user Bob                    # Bob: joins Alice's session
```

A link grants the whole server, so share it as you would a password.

Once a second person has sent input, the name appears where the prompt
mark stands, and on what a person settles. A person who joins later sees
the names on the earlier messages too:

```text
Alice> review the parser with me
Bob> start with the tokenizer
  ev: approved by Alice
  ev: turn interrupted by Bob
```

Once a second person has sent input, the model reads each message with
its author's name in front, as `[Bob] start with the tokenizer`, so you
can ask it who said what. It then also reads who declined an action or
answered a question. Messages before that stay as they were, and a
session of one person never shows the model a name. A line in a message
that opens like another person's label gets a backslash in front.

To set the name once, export `EV_USER`, or add `"user": "Alice"` to
`settings.json` in the ev home directory (`~/.ev`). `--user` overrides
`EV_USER`, which overrides the setting. A blank `EV_USER` or setting means
the default. A name is at most 64 bytes on one line, without brackets.
The terminal says when another person attaches or detaches, as
`ev: Bob joined` and `ev: Bob left`, and `/who` shows who is here and who
wrote:

```text
ev: here: Alice, Bob
ev: wrote: Alice, Bob, Carol
```

The terminal does not echo what you settle yourself. If someone settles
an approval or a question first, your answer is dropped, and the line
`ev: approved by Alice` tells you who did.

The name tells people apart; it is not a login. Anyone who can reach the
server can use any name and do anything in any session.

### Tool output

The terminal client shows tool calls in a compact form. Pass
`--compact=false` to see expanded tool output. Set the `NO_COLOR`
environment variable, to any value, to turn colors off.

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

No person attends an `ev ask` session, so it cannot approve anything.
With `--permissions ask`, each call that needs approval is refused and
reported on standard error, and a question from the model is left blank:

```text
ev: refused TOOL: no one attends this session to approve it
```

Ctrl-C or SIGTERM interrupts the turn, and `ev ask` then ends as that
signal ends a process. A second signal ends it without waiting for the
server. The session stays open; `ev ask --id` continues it, and
`ev resume ID` opens it in the terminal client. [Sessions](sessions.md)
explains both.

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
| `ev`, `ev ask`, `ev resume`, `ev sessions`, `ev close` | [Sessions](sessions.md) |
| `ev serve`, `ev stop`, `ev restart` | [The ev server](#the-ev-server) |
| `ev decide` | [ev decide](decide.md) |
| `ev view` | [Viewer overview](ev-view/README.md) |
| `ev mcp` | [MCP servers](mcp.md) |
| `ev volumes` | [Volumes](volumes.md) |
| `ev remote`, `ev machines`, `ev compute`, `ev pod` | [Remote work](remote.md) |
| `ev vm` | [MicroVMs](microvms.md) |
| `ev dictate` | [Dictation](ev-view/dictation.md) |

`ev version`, `ev --version`, and `ev -v` print `ev` and the build ID.
`ev help`, `ev --help`, and `ev -h` print the usage text, as does
`ev help COMMAND`. With more words, as in `ev help me fix this`, the line
is a prompt.

## Related

- [Sessions](sessions.md): session flags, inputs, listing, resuming,
  closing, and deleting.
- [Providers](providers.md): model providers, credentials, and the configuration files.
- [Tools](tools.md): what the model can do in a session.
- [Viewer overview](ev-view/README.md): the desktop viewer.
- Source: [paths.rs](../crates/ev-cli/src/paths.rs) starts and stops the
  server, [lib.rs](../crates/ev-server/src/lib.rs) runs it, and
  [terminal.rs](../crates/ev-cli/src/terminal.rs) is the terminal client.
