# Sessions

Start here to run a session from your terminal, give it work, or get back to
a session without losing its state. Build ev using the [README](../README.md).

| I want to… | Read |
| --- | --- |
| Use the desktop workspace, editor, or Git view | [Desk](desk.md) |
| Keep one lasting conversation with a machine | [The assistant](#the-assistant) |
| Have a session do something later, once or repeatedly | [Timers and tickers](#run-a-session-on-a-timer-or-ticker) |
| Pair a phone or work from iOS | [iOS](ios.md) |
| Connect a server, configure providers, or run remote work | [Remote](remote.md) |
| Understand tools, approvals, files, and shell execution | [Tools](tools.md) |
| Write a client or script against the server | [HTTP guide](http-api.md) · [Route reference](http-api-routes.md) |
| Understand the implementation or contribute | [Architecture](architecture.md) · [Contributing](../CONTRIBUTING.md) |

## Start your first session

1. Configure a model on the **machine and account that run the server**.
   For the default Codex setup, install the Codex CLI and run `codex login`.
   If a turn reports an expired or rejected login, sign in again; ev does
   not refresh that login.
2. Change to the directory you want the agent to see and run:

   ```sh
   ev --permissions ask "Explain how this repository is organized. Do not edit anything."
   ```

   Omit the prompt to start idle. Check the directory, permission mode, and
   model in the banner. `/help` lists terminal commands.
   A prompt that is only a command-like word or a near typo, such as `ev ls`
   or `ev models`, is refused with the command you probably meant. Use
   `ev -- ls` to send the word. Without a terminal, several positional
   arguments require an explicit prompt: quote the entire message, use
   `ev ask`, or put `--` before its first word. An unknown multi-word
   command must not accidentally start a session.
3. If an approval appears, read the effect before answering. `y` or `yes`
   allows it; `n`, an empty answer, or Esc denies it. A question instead asks
   for an option or free text. Prefix a numeric answer with `=` when you
   mean text, not an option number.
4. Press Ctrl-D at an empty prompt to detach. The work continues on the
   server. Use the printed `ev resume ID` to return.

A command that needs the local server connects to its Unix socket and
starts the server in the background if necessary. Closing the client
does not stop the server or the session. Run `ev serve` for a foreground
server, or see [Remote](remote.md) for server configuration.

A session recorded before its sources, as Desk starts them, keeps its
queued input across a server restart, and the server goes on with the
preparation. A failed preparation waits for you to retry it.

### Choose permissions before starting

| Mode | What happens |
| --- | --- |
| `full-access` (default) | Tool calls normally run without asking. Some actions still require a decision. |
| `ask` | Reads run without asking; actions such as writing files or running a shell normally request approval. |
| `read-only` | Effects are refused, without asking. Use it for reviews that must not change the workspace. |

**Permissions are not a sandbox.** Tools run with the access of their
execution account and environment. You cannot change a session's permission
mode after creation. Use a new session, or see [tool permissions](tools.md)
and [remote execution](remote.md).

### Pick a provider or model

- **Codex:** `codex login` on the server account, then `ev "Say hello"`.
- **Claude Code:** put `claude` on the server's PATH, run `claude auth login`,
  then `ev --provider claude --effort medium "Say hello"`. Use
  `claude auth status` for its login. This adapter runs Claude Code's own
  tools, not the ev tool loop.
- **OpenRouter:** set `OPENROUTER_API_KEY` in the server's environment,
  restart the server when idle, then use `ev --provider openrouter "Say
  hello"`. Do not put keys in prompts. See [Remote](remote.md) for credentials,
  other connections, and server settings.

Use `--provider NAME`, `--model ID`, and `--effort LEVEL` at creation.
Without overrides, the session uses the server's work settings. Switching
providers without naming a model selects the new connection's default.
For an existing session, `/provider [NAME [MODEL]]`, `/model [ID]`, and
`/effort [LEVEL]` show the current value without an argument and set the
next turn's value with one. They do not change a turn in flight.

## The assistant

Each server has a Default assistant: a conversation for the machine that
never ends. It is created on first use. The commands and sections below are
about this one. A server can also have [named assistants](#named-assistants).

```sh
ev assistant                          # open it in the terminal
ev assistant "what is running?"       # open it and send a message
ev assistant --remote xps             # another machine's assistant
ev show --answer assistant            # read without taking control
```

Without a terminal, `ev assistant` needs a message and prints the answer,
like `ev ask --id assistant`. The word `assistant` also works wherever a
command takes a session ID. `last` never selects it.

It differs from other sessions:

- You cannot close or archive it.
- It works in a private folder on the server, not in your project, and
  reads its instructions and skills again each time the server loads it.
- Desk keeps one conversation open. Scroll up for earlier messages.
  Recent prompts and replies carry over to the model automatically.
  The assistant can look up older details in the original history.
- The server stores the conversation in a series of journals. Desk
  checks after each visible turn. When the assistant is idle and the
  journal has reached 48 MiB, the next open starts a fresh journal in
  the same folder with the same name and settings. A waiting question
  can delay this until 56 MiB.
- A running turn, queued input, a working goal or unfinished child work
  can delay the switch. Assistant journals allow up to 128 MiB for long
  turns. A single turn can still reach that limit. The server does
  not repeat interrupted work automatically.
- Background shells can keep running across chapters. See
  [file and shell work](tools.md#file-and-shell-work).

The assistant can also work on other sessions when you ask it to, as the
sections below describe. It needs no control of its own session for these
operations, but a change of control after it proposes one refuses it. One
approval shows at most 4 KiB.

### Named assistants

In Desk you can [create an assistant](desk.md#the-assistant) with its own
name, instructions and optional project folder. It cannot be closed or
archived either, and its conversation also continues in chapters. It differs
from the Default assistant:

- `ev assistant` does not open it, and `ev sessions` does not list it.
- It can list and inspect other sessions, but it cannot edit their metadata,
  submit input to them, answer their questions, or archive them.
- It cannot run schedules.
- Its old chapters cannot be deleted.

If a named assistant is missing from Desk, the server may be unable to read
its stored files. The other assistants stay listed. Check the server log
for the reason.

### Inspect sessions on demand

Ask the assistant to list sessions by status or age since the last
journal update. A filtered page can be empty even when another page
exists; continue from `next_after` while `has_more` is true.

`session_inspect` takes an exact session ID on the same server. It follows
the same verified-tree and `approvals.sessions.read_outside_tree` rules as
`session_read`. Inspection does not claim, load, recover, or start the target.
For unloaded targets it reports committed records, with live activity
unknown. A recorded idle state or an empty blocker list does not establish
that the work is finished or that it is safe to archive.

### Edit session metadata on demand

The standing assistant can propose local title and summary edits in
`session_update`. You must approve the exact batch, including
replacement of any human-set title. Review the full approval details before
deciding. Each target has its own outcome: if a supplied field changed, the
server refuses both fields for that target, but may apply other rows. Omitted
fields stay unchanged. A saved summary includes the target journal sequence
it covers and the assistant that saved it.

A delegated summary is at most 2 KiB.

Delegated edits require a loaded target without a controller. They neither
load a dormant target nor claim control or start a turn. A too-large batch
is refused rather than clipped. Setting either `approvals.sessions.update_metadata`
or `approvals.sessions.read_outside_tree` to `deny` blocks delegated edits.
Neither `allow` nor `ask` waives the exact-batch approval.

A committed retry can return the original sequence. Reconcile an uncertain
result only with the same target, incarnation, operation ID and arguments;
do not refresh revisions or send a new operation to compensate for a lost
reply. The assistant's ordinary self-edit path is unchanged.

### Ask the assistant to submit a follow-up

`session_submit` asks you to approve one exact ordinary-text
input to a loaded local session. Queue may start an idle session; steer
requires the observed running turn and never becomes a queued follow-up.
The target receives attributed assistant text, not a human message or a
tool approval. The tool neither takes control nor recovers a dormant or
damaged session. `approvals.sessions.submit_input`, `read_outside_tree`,
and `send_outside_tree` can each deny this operation.

Acceptance records the input, not delivery or turn completion. An exact
retry can return the original admission and the input's current state. If
the outcome is uncertain, keep the original operation ID, target, mode,
turn, and text. Do not submit a fresh duplicate.

A retry is answered from the target's records, even after someone claimed
or closed it, or the server unloaded it. It still needs an approval. When
those records cannot be read, the result is `uncertain`, not refused. The
other operations here follow the same rule.

### Ask the assistant to answer a question

`session_answer` proposes a reply to one blocking question, named by its
turn, or to one async card. The approval shows the target's title, the
question, the options chosen and the written answer, and the reply is
refused if the title or question changed meanwhile. A written answer is at
most 500 characters. The transcript marks it "From the assistant", and it
never decides a tool approval. A reply to a card may start an idle session.
It follows the same three `approvals.sessions` settings as a follow-up.

### Ask the assistant to archive finished sessions

`session_archive_preview` checks up to eight sessions and returns a fence
for each that can be closed: a loaded, uncontrolled directory session with
no parent, no subagents and nothing unfinished, including a working goal.
`session_archive_apply` asks you to approve those exact fences, listed by
title, then closes each session that has not changed and keeps its
workspace. Idle does not mean finished: check the list. Setting
`approvals.sessions.archive` or `read_outside_tree` to `deny` blocks it.

### Run a session on a timer or ticker

A timer gives a session one instruction at a set time. A ticker repeats it
at a fixed interval until an end you choose. The server runs both in that
same session, so no client has to stay open.

Ask in the session: "check the rollout at 10:30 on Tuesday", or "every three
minutes for the next half hour, check this deployment and post what
changed". ev's own model loop proposes it with `session_schedule`, and you
approve the exact instruction and times, even with full access. A scheduled
run cannot create or resume schedules with it, and subagents have no such tool. The
Details tab in [Desk](desk.md#inspect-a-session-and-its-timeline) and **Schedules** on the
[phone](ios.md) show a session's timers and tickers.

From the command line, `--approve` is your consent:

```sh
ev schedules create --approve --session ID --first-due TIME --instruction TEXT
ev schedules create --approve --session ID --first-due TIME --instruction TEXT \
  --every SECONDS --expires TIME
ev schedules list --session ID        # add --kind timer or --kind ticker
ev schedules show ID                  # its state, last runs, and interval.revision
ev schedules pause ID --revision N    # also resume or cancel
ev schedules revise ID --approve --revision N --first-due TIME \
  --expires TIME --instruction TEXT
ev schedules delete ID                # once it has ended
```

The `revise` example is for a timer. Add `--every SECONDS` to revise a
ticker, even if the interval has not changed. A revision cannot switch
between a timer and a ticker.

A run starts only while the session is idle and never interrupts a turn. A
timer that comes due while the session is busy or the server is down waits,
for a week unless you give another end; missed runs of a ticker become one.
A timer cannot be paused. Runs have the session's own permissions, and one
that needs an approval waits for you. Archiving or deleting the session ends
its schedules; they never move to another session. The assistant's go on in
its next chapter. See the [limits and status](http-api-routes.md#schedule-status-and-limits).

## Work in the terminal

| Action | How |
| --- | --- |
| Send now / steer a running turn | Enter. While busy, the model receives the steer at its next step; tools for that step that have not started are skipped. |
| Queue a separate turn | Tab. While busy the message waits, rather than modifying the current turn. Enter and Tab both start work when idle. |
| Inspect or withdraw waiting input | `/queue` or `/queue --all`; `/queue edit [ID]` withdraws an input to an empty draft. Resending gives it a new queue position. |
| Interrupt | Esc targets the turn you saw, or denies the pending approval. If the target changed, read the new prompt before pressing it again. |
| Write across lines | Ctrl-J, Alt-Enter or Shift-Enter inserts a line. The draft grows to six visible lines when the pane has room. Ctrl-P/N moves between lines. |
| Edit the draft locally | Ctrl-G opens `$VISUAL`, `$EDITOR`, or `vi`. Saving returns to the draft; it does not send. |
| Paste a screenshot | Ctrl-V reads an image from the local macOS or X11 clipboard; Alt-V removes the last image or pending paste. Enter and Tab send or queue only after the attachment is ready. Bracketed text paste still inserts text. |
| Find an earlier draft or workspace file | Ctrl-R searches input history; Ctrl-T searches the attached server's paths. |
| Inspect the running session | `/status` lists settings and usage; `/files TEXT` searches paths; `/edits [--all]` lists edits; `/output [shID]` reads recorded shell output. |
| Run a command yourself | `/shell COMMAND` requires an idle controlled session and is unavailable in Plan mode and read-only sessions. |
| Detach without stopping work | Ctrl-D at an empty prompt or `/quit`. |

Pasting a screenshot may upload it to the session server before you send
the draft. It is not sent to the model until you submit the message.
Removing it from the draft does not delete an uploaded copy.

At `loading>` you can edit your draft but cannot send it until the live
prompt appears. `/help COMMAND` shows exact syntax. A leading slash
invokes a command; type `//etc/hosts` to send `/etc/hosts` literally.

Approvals and blocking questions pause the running turn. If a decision is
uncertain, wait for the displayed journal state. When the terminal offers
`retry yes` or `retry no`, Enter repeats the original choice for the same
approval; Esc returns to the prompt. Neither replaces a new draft.

### List, detach, and resume

```sh
ev sessions --last 10
ev sessions --status approval,question --top-level
ev sessions --search "release notes"
ev resume ID
ev resume --observe ID
```

A full ID or unique prefix identifies a session; `ev resume` without
an ID uses `last`, the latest updated open top-level session in the
current directory (or `--cwd DIR`). Choose `--remote NAME` when you
know which server owns it. `ev sessions --plain` emits tab-separated
rows for scripts. Use `--top-level` to omit subagents.

Ordinary `ev resume` takes control and leaves an existing turn running.
`--observe` follows history and live events without taking control,
including after reconnect. To take control from a passive observer,
detach and reattach without that flag. If another client takes over
an ordinary terminal, Enter on a draft can take control **without**
sending; read the prompt, then press Enter again to send. Goal changes
use a separate confirmation: control transfers only on fresh accepted
work tied to the Goal you saw.

Guarded sending needs API 11, the `session-inputs-v3` capability, and the
creation's nonempty incarnation. An old journal without an incarnation
can still be read or observed. Start a new session to send, rather than
dropping the guard. See [input recovery](http-api-routes.md#recover-input).

### Recover when the connection drops

**A lost reply is not proof that a write failed.** Compare the original
server and session, then check the journal, queued input, or terminal
status after it catches up. Keep the draft and the original target.

- Retry the same offered operation, with the original identity and guards.
  Do not change a steer into a queue as part of a retry, and do not
  automatically take control or retarget a new session. Queue deliberately
  as new work if the original steer no longer applies.
- For an uncertain `/shell`, Enter on the same command retries the saved
  request; inspect `/output` and history first if the journal reset.
  Bare `/shell` forgets the local retry; it does not undo execution.
- For an uncertain Goal or fork, inspect the session before creating a
  replacement. Goal admission and fork creation are not evidence that a
  model ran the prompt. The [HTTP guide](http-api.md) explains how the
  stream, receipts, and status differ.

## Plan mode and Goals

Use `/plan on` to ask for a proposal, `/plan show` to inspect the saved
plan, and `/plan implement` to start an idle accepted plan. `/plan off`
selects ordinary work. A running turn keeps its mode; the next turn uses
the pending selection. Planning tools are described in [Tools](tools.md).

A **Goal** makes an objective persist across turns. Choose a checkable
outcome. Goal continuation uses normal session permissions and pauses on
restart instead of silently resuming. The working model verifies and
reports completion; no second model independently signs off. A Goal
does not create an extra time or turn limit.

| Command | Effect |
| --- | --- |
| `/goal` | Show objective, status, token use, and latest milestone. |
| `/goal OBJECTIVE` | Set the Goal and queue its first input; it can start immediately when idle. |
| `/goal replace OBJECTIVE` | Replace an unfinished Goal after reviewing the target. |
| `/goal --budget TOKENS OBJECTIVE` | Start with an optional reported-token limit. |
| `/goal edit [OBJECTIVE]` | Edit the wording; with no objective, load the current text into the terminal draft. |
| `/goal budget TOKENS\|off` | Adjust or remove the limit without resetting accumulated usage. |
| `/goal pause` / `/goal resume` / `/goal clear` | Pause, continue, or clear the Goal. Pausing or clearing does not stop a turn; use Esc to interrupt. |
| `/goal -- OBJECTIVE` | Send an objective that begins with a reserved Goal command. |

A token limit counts reported input and output, not extra copies of
cached or reasoning tokens. It is **not** a hard cost ceiling: providers
report usage after calls. To continue a budget-limited Goal, raise or
remove the limit, then resume. A normally finished turn can schedule
a continuation when no input or delegation result waits. Repeated stalls
can mark the Goal blocked. Review the reason before resuming.

Goal changes are bound to the incarnation and Goal shown by the client.
If a newer objective replaced it, review the new state rather than
sending the old draft unguarded. A Goal Set receipt proves both the Goal
and linked first input were recorded; a legacy or torn record without
that proof cannot safely acknowledge an exact retry. Inspect `/goal`
before issuing new work. See [Goal commands](http-api-routes.md#goals)
for the wire contract. Claude Code cannot start or resume a Goal.

## Fork, close, or delete

| Action | What remains |
| --- | --- |
| Detach | The session, running turn, and shells remain active. |
| Interrupt | Stops the selected turn, not the session. Children normally keep running. |
| Fork with `/fork [PROMPT]` | A new session based on the last recorded message. It does not copy the Goal. Review the new session's workspace before editing; a fork is not a checkout isolation mechanism. |
| Close with `/close` or `ev close ID` | Stops the turn and shells; no more input is accepted. The closed session remains readable. EV-owned workspace files are discarded; publish work first. Existing directories remain. |
| Delete with `ev sessions delete ID` | Permanently removes the closed session's journal and volume. Back up anything you need first. |

If a fork reply is lost, retry the same command or inspect the target with
`/resume ID`. `/fork --forget` drops the local retry only. Do not infer
that a fork owns a new session just because an ID exists.

Finish or stop blocking children through their immediate parent. After an error, check whether the session closed.
If it closed with cleanup pending, resolve the reported problem. Retry on the original machine with
the full ID using `ev close ID` or `ev close --remote NAME ID`. Never retry with `last`. It skips closed
sessions and could close a different one. [Archive recovery](http-api-routes.md#archiving-a-session)
finishes the recorded cleanup without reopening the session or taking control. If the archive is
already complete, the retry only reads its receipt. It does not change the workspace decision.

Delete requires a closed session, a full ID or unique prefix (not `last`),
and terminal confirmation. `--yes` skips confirmation and is required
without a terminal. Only use it after verifying the server and ID.

## Script one turn or read it back

```sh
ev ask --permissions read-only "Summarize the README"
git diff --stat | ev ask --permissions read-only --stdin "Explain this change"
ev ask --permissions read-only --json "Summarize src/" > result.json
jq -r .answer result.json
ev show --json "$(jq -r .session result.json)"
```

`ev ask` creates a new session unless `--id ID|PREFIX|last` names an
existing **idle** one. Continuing with `--id` takes control; it cannot
change the session's directory or permissions. Without prompt arguments,
redirected stdin supplies the prompt. With prompt arguments, use `--stdin`
to include piped text. An unattended `ev ask --permissions ask` refuses
effectful calls instead of prompting and leaves questions unanswered.
Without a terminal, or with `TERM=dumb`, a quoted `ev "PROMPT"` or
`ev -- PROMPT` also uses the one-shot path. Use `ev ask` for scripts;
unmarked multi-word invocations fail before creating a session.

The answer goes to stdout; the new session ID and diagnostics go to
stderr. `--json` emits one result object on stdout once a session exists.
Read `status`, not just `answer`. Exit 0 means `done`. `lost` can mean the
turn is still running; `busy` means no prompt was sent; `superseded`
means another input reached the session after yours. ev stops following
rather than return the other input's answer. If setup fails before a
session exists, stdout stays empty.

Use `ev steer` to send a follow-up to a **running** turn from a script:

```sh
ev steer last "also explain the configuration changes"
git diff | ev steer --stdin last "take this into account"
```

`ev steer ID|PREFIX|last` takes control without confirmation. It uses the
same prompt and stdin rules as `ev ask`. It prints the session ID once the
server accepts the message; `--json` instead prints one object with
`session` and `turn`. It does not wait for the answer. An `ev ask` already
waiting for that turn still prints its final answer. If the turn pauses
for approval or a question after takeover, use `ev resume ID` to respond.
If the target turn ends before the server accepts the message, the
message cannot start a new turn. To continue an idle session, use
`ev ask --id ID "PROMPT"`.

`ev show ID` prints the last completed answer without sending input or
claiming control, including from a closed session. Use `--json` for
structured output or `--transcript` to read the conversation. A "still
running" notice means the last completed answer is not the new turn's
result.

## Context and instructions

A session's journal keeps the conversation. A model request uses a
bounded view: instructions, available tool definitions, relevant context,
and conversation records. The model does not see your whole directory
unless tools read it. `/status` reports ended turns' tokens and available
cache counts. Cached input is part of total input, not extra usage;
absence of provider telemetry is not zero.

### Put lasting instructions in `AGENTS.md`

For directory sessions, ev reads the server's configuration-directory
`AGENTS.md` (`~/.ev` or `EV_HOME`), then walks from the outer directories
to the working directory. That walk excludes the server home when it is
an ancestor or the working directory; the separate configuration file
still applies. Files below the working directory are not preloaded.
The model is told to read intervening `AGENTS.md` before editing there.

Instruction files are captured at session creation, not refreshed in the
middle of work. A fork copies that captured text and skill catalog; a
child discovers its own. A volume-backed session reads the configuration
file and the volume root's file after its inputs arrive, not from the
directories above the volume. A remote session reads on its server.

### Free context without deleting the journal

Compaction changes what the model receives, not your recorded history.
It keeps recent messages and retains the tool calls needed by kept tool
results. The older prefix becomes a provider checkpoint or a summary.
Summaries can omit details; compaction does not guarantee that the next
request fits the provider's window. Use `/compact` to request it on
demand. If compaction pauses a turn, follow the displayed retry or
resume action. Claude Code sessions do not use ev's compaction.

## Delegate a bounded task

A subagent is a separate session with its own journal. Give it a clear
task, the files or area to inspect, and what counts as done. A child gets
the task text rather than the parent's full conversation. It inherits
the parent's permission mode, discovers instructions and skills for its
own directory, and uses the executing server's model defaults unless
the call overrides them.

Child approvals can appear in the parent's session. Stop a child through
its immediate parent, not by interrupting the root turn. Detaching
doesn't stop children. `ev sessions` lists children with their parent ID;
`--top-level` hides them. Independent children doing writes should use
isolated workspaces, not assume a shared checkout will serialize edits.
See [Tools](tools.md) for delegation tools and [Remote](remote.md) for
execution on another machine.
