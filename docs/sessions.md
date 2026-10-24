# Work with sessions

A session belongs to its backend and keeps an event journal. A terminal and a
viewer can observe the same session. Detaching a client leaves the session and
its work running.

Configure a model and credentials with [Providers](providers.md) before starting.
Commands below use the local backend unless a remote machine is selected.

## Start or resume

Run from the directory where the agent should work:

```sh
ev --permissions ask
ev --permissions ask 'Explain this repository'
```

Use `--cwd` to select another directory. For a managed repository checkout, use
[Projects](projects.md). Use [Remote access](remote.md) to select another host.

List sessions and resume one:

```sh
ev sessions --remote local
ev resume last
ev resume SESSION_ID
```

Replace `SESSION_ID` with the ID from the listing. An unambiguous ID prefix also
works. `last` selects the newest open top-level session in the current directory;
use `--cwd` to select another directory. Resuming requires an interactive terminal.

Without `--remote`, `ev sessions` includes discovered machines. Filter the listing
when needed:

```sh
ev sessions --status running,approval,question --top-level
ev sessions --project PROJECT_ALIAS
```

Other supported statuses are `idle`, `closed`, and `provisioning`. Explicit-ID
resume and close commands can search discovered machines when no local match
exists. Specify `--remote` when you need to select a particular host.

For a graphical client, use `ev view .` to create a session for a directory or
`ev view open SESSION_ID` to open an existing session. See [Viewer](viewer.md).

## Send, queue, and interrupt

| Key | Action |
| --- | --- |
| Enter | Send input; steer the active turn when one is running. |
| Tab | Queue input for later delivery. |
| Ctrl-J or Alt-Enter | Insert a newline. |
| Esc | Interrupt current work; deny a pending approval. |
| Up / Down | Recall input history. |
| Left / Right, Home / End | Move within the draft. |
| Ctrl-W / Ctrl-U / Ctrl-K | Delete a word, text before the cursor, or text after it. |
| Ctrl-C | Clear a draft; detach when the draft is empty. |
| Ctrl-D | Detach when the draft is empty. |
| Ctrl-Z | Suspend the terminal client. |

The backend accepts input separately from completing it. Queued input and active
child work appear in the terminal status. A failed or uncertain submission keeps
its input identity so a retry does not submit the same input twice.

Only one client controls a session at a time. If another client has control,
Enter first takes control and keeps the draft. Press Enter again to send it.
The terminal reconnects after a dropped connection. After a backend restart, it
may need to take control again before sending.

## Answer approvals and questions

In `ask` permission mode, tools that declare an effect wait for approval. Enter
`y` or `yes` to approve. Enter `n`, `no`, or an empty reply to deny. Other text
stays in the draft. Esc also denies a pending approval.

For a question, enter a displayed option number or your own text. Separate option
numbers with commas when multiple choices are allowed. An empty reply skips that
question. Invalid numbers and failed sends keep the relevant draft so you can
correct or retry it.

## Use terminal commands

Enter `/help` for the command list.

| Command | Purpose |
| --- | --- |
| `/new` | Create another session using the current directory and settings. |
| `/resume` or `/resume ID` | List sessions or switch to one. |
| `/provider NAME [MODEL]` | Select a provider connection and optional model. |
| `/model ID`, `/effort LEVEL` | Change subsequent model work. |
| `/btw QUESTION` | Ask an aside about the recorded conversation. |
| `/plan [on|off]` | Toggle planning mode. |
| `/goal OBJECTIVE` | Set a goal; `pause`, `resume`, and `clear` change it. |
| `/voice` | Start or move voice to this session. |
| `/close` | Archive the session. |
| `/quit` | Detach the terminal. |

See [Voice](voice.md), [Automation](automation.md), and [Tools](tools.md) for the
capabilities behind these commands.

## Send one prompt from a script

```sh
ev ask 'Summarize the changes'
printf '%s\n' 'Explain the test failures' | ev ask
```

`ev ask` creates a session, prints its ID to stderr, and writes assistant answers
to stdout. It cannot collect interactive approvals or answers: it denies approval
requests and submits skipped question replies. Choose permissions before running
an unattended task. A failed or interrupted turn returns a nonzero exit status.

## Continue through compaction

In native provider sessions, ev automatically compacts earlier model context
when the estimated conversation reaches its configured threshold and enough
history is available. A checkpoint summarizes earlier context for subsequent
model requests while keeping recent exchanges. Original messages, tool results,
and the event journal remain available. See [Providers](providers.md) for model
metadata and compaction thresholds. Hosted Claude sessions use the Claude CLI's
own tool loop rather than this ev-managed compaction loop.

The viewer shows compaction progress and reports **Compaction paused** or
**Compaction failed** when appropriate. For a paused attempt, use **Resume** when
enabled, or send a new message. If another client has control, the button reads
**Take control and resume**. A compaction failure does not delete the history.

Native context compaction reduces what the model receives while retaining the
recorded transcript. Codex compaction uses a five-minute read-idle timeout and
retries transient failures at most twice. Receiving stream data resets the idle
timer; a separate 30-minute overall deadline also bounds compaction. Cancelling
the turn interrupts compaction and retry waits.

A failed native compaction pauses the turn without replacing its history. It
does not silently fall back to a text summary. Providers without native
compaction support use a text summary instead. After a failure, inspect the
error before continuing: Continue retries compaction if the context is still
above its threshold.

## Archive or stop

Archiving retains the session journal:

```sh
ev close SESSION_ID
```

For a managed checkout, a dirty workspace can require an explicit choice.
`ev close --keep-workspace SESSION_ID` preserves the checkout.
`ev close --discard-workspace SESSION_ID` allows its removal, including uncommitted
changes. Inspect the checkout before choosing discard. See [Projects](projects.md).

`ev stop` shuts down the local backend. `ev restart` replaces it only when active
work permits. Neither command selects a remote backend. Prefer detaching when
you want work to continue; see [Configuration](configuration.md) for daemon paths.
