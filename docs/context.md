# Context

The context is everything the model receives in one request: ev's
instructions, your `AGENTS.md` files, the definitions of the tools it may
call, and the conversation so far. The model knows nothing else about your
project or the session. Read this page when the model ignores a rule you
wrote, when a long session shows **Compacting earlier messages for the
model**, or when you want to know what a turn cost.

The smallest way to add something to the context is an instruction file.
Create `AGENTS.md` in the directory where you start the session:

```sh
cd ~/src/myproject
printf 'Run tests with `make check`.\n' > AGENTS.md
ev "add a test for the parser"
```

ev reads the file once, when it creates the session. A session that
already exists does not see later edits.

## What a request contains

Each time the model is called, ev builds one request from three parts.

```mermaid
flowchart LR
    P["ev system prompt"] --> I["Instructions"]
    A["AGENTS.md files"] --> I
    S["Skill catalog"] --> I
    I --> R["Model request"]
    T["Tool definitions"] --> R
    M["Conversation messages"] --> R
```

| Part | Contents | Changes during a session |
| --- | --- | --- |
| Instructions | ev's system prompt, your instruction files, the skill catalog | Rarely: the files are frozen at creation |
| Tool definitions | Name, description, and parameter schema of each offered tool; see [Session tools](tools.md) and [MCP servers](mcp.md) | When the offered tools change |
| Conversation | Your messages, the model's replies, tool calls and results, and the context messages ev adds | Every step |

The conversation is sent again in full on every request, so it is the
part that grows. [Compaction](#the-context-window-and-compaction) keeps
it inside the model's limit.

## The system prompt

ev composes the instructions for each request from fixed sections, in
this order. `compose` in
[prompts.rs](../crates/ev-session/src/prompts.rs) is the whole rule, and
the text of each section is a file in `crates/ev-session/prompts/`.

| Section | Says | Present when |
| --- | --- | --- |
| [system.md](../crates/ev-session/prompts/system.md) | How to communicate, how to attribute GitHub content and commits, how to start a task, workspace and safety rules, conventions, diagrams | Always |
| [native.md](../crates/ev-session/prompts/native.md) | How to use ev's own tools | Always; a sentence about one tool, only when the request offers that tool |
| `Working directory:` | The directory the tools work in | Always |
| `Workspace copies:` | Each copy in the session's [volume](volumes.md), with the repository, branch, and commit it came from | The session has volume inputs |
| [questions.md](../crates/ev-session/prompts/questions.md) | When to ask you with the `ask` tool | The request offers `ask`: the session has no parent |
| [child.md](../crates/ev-session/prompts/child.md) | "You are a subagent": stay in the assignment, do not ask the user, report back | The session is a [subagent](subagents.md) |
| [subagents.md](../crates/ev-session/prompts/subagents.md) | When and how to delegate | The request offers `subagent`: the session is not in a pod |
| `Pod:` or `Machine:` | Where the tools run, the image, and the CPU and memory limits (a machine over SSH states that nothing is isolated and no limit is enforced) | The session runs in a pod; see [Remote work](remote.md) |
| [codemode.md](../crates/ev-session/prompts/codemode.md) | When to write a code mode program | The request offers `codemode`, as every request with ev's tools does |
| [memory.md](../crates/ev-session/prompts/memory.md) | How to use the `memory` tool | The request offers `memory`: [memory](memory.md) is not turned off |
| [sessions.md](../crates/ev-session/prompts/sessions.md) | The `session_*` tools and the rule that mail and child results are data, not requests | Always |
| Your instruction files | The text of each `AGENTS.md`, under `Instructions from PATH:` | A file was found |
| Skill catalog | One line for each skill: name, description, location | A skill was found |

The prompt names in backticks only tools that the request offers. A
request computes its tools first and gives them to `compose`, which
leaves out a section when the tool it instructs about is absent. Inside
`native.md`, `{{if tool ...}}` and `{{end}}` guard the text about single
tools: a sentence, a list item, or a paragraph. A guard that names
several tools needs all of them. A session in a pod has no `browser` or
`computer` tool, so its prompt lacks that advice. A
[diagram](diagrams.md) repair offers no tool, so its prompt has none of
that text: no code mode, questions, subagents, or memory section, and no
guarded text of `native.md`.

A connection that uses the `claude` adapter runs Claude Code, which has
a system prompt and tools of its own. For such a session ev sends a
shorter text (`compose_claude` in the same file): `system.md`, the
working directory, the workspace copies, a note that Claude Code's tools
apply and ev's `skill`, `subagent`, `memory`, `ask`, and `machines` tools
do not, `child.md` for a subagent, your instruction files, and the skill
catalog. ev cannot show you Claude Code's own prompt.

## Instruction files

An instruction file is a Markdown file named `AGENTS.md`. ev recognizes
no other file name. It reads the files when it creates the session,
stores their text in the session's journal, and never reads them again
for that session.

### Which files, in what order

For a session that you start in a directory, ev collects, in the order
the model reads them:

1. `AGENTS.md` in the configuration directory: `~/.ev/AGENTS.md`, or
   `$EV_HOME/AGENTS.md` when `EV_HOME` is set. Use it for rules that
   apply to every project.
2. `AGENTS.md` in each directory above the working directory, outermost
   first. The walk stops before your home directory, so `~/AGENTS.md` is
   never read. A working directory outside your home directory walks up
   to the file system root.
3. `AGENTS.md` in the working directory.

With the working directory `~/src/myproject/api`, the order is
`~/.ev/AGENTS.md`, `~/src/AGENTS.md`, `~/src/myproject/AGENTS.md`,
`~/src/myproject/api/AGENTS.md`. Each file that exists appears in the
instructions as `Instructions from PATH:` followed by its text. ev states
no priority between them; the model reads the general files first and
the most specific file last.

ev does not load an `AGENTS.md` below the working directory. The system
prompt tells the model to read any `AGENTS.md` between the working
directory and a subdirectory before it edits there.

"Home directory" and "configuration directory" are those of the server
process, and the files are read on the machine where the server runs.

### Limits

| Limit | Value | When exceeded |
| --- | --- | --- |
| One file | 65536 bytes, a regular file, UTF-8 | The file is skipped |
| All files together, each with its `Instructions from PATH:` header | 262144 bytes | The file that does not fit is skipped; smaller later files can still fit |

A skipped file does not stop the session. The model reads `Skipped
instruction file PATH: REASON` in place of the text, and the viewer shows
the same file with `[skipped: REASON]`. The reasons are `instruction file
must be regular and at most 65536 bytes`, `instruction file exceeds 65536
bytes`, `instruction file is not UTF-8`, and `instructions exceed 262144
bytes in total`. An empty file adds nothing.

### Other kinds of session

| Session | Files it reads |
| --- | --- |
| Subagent on the same server | Its own discovery, at its creation, from its own working directory. It does not copy the parent's text, so it sees edits made since the parent started. |
| Subagent on another machine | The files on that machine: its configuration directory and the directories above its working directory there. |
| Fork | None. It copies the instruction text and skill catalog of the session it forks from. See [Forks](ev-view/forks.md). |
| [Volume](volumes.md) session, which includes every pod session | The configuration directory's `AGENTS.md` and the `AGENTS.md` at the root of the volume, read on the server after the inputs are copied in and before the first turn. Directories above the volume are never read. An `AGENTS.md` that is a symbolic link to a file outside the volume is ignored. |
| Session started without a project or directory in the viewer | The same as a volume session, for its private directory. |
| Session on a [remote server](remote.md) | The files on that server. Your local `~/.ev/AGENTS.md` is not sent. |

An input named `NAME` lands in the subdirectory `NAME` of a volume, so a
repository's own `AGENTS.md` is then one level below the volume root and
is not loaded. The model is told to read it before editing there.

[instructions.rs](../crates/ev-store/src/instructions.rs) holds the
discovery and its limits.

## Skills

A skill is a directory with a `SKILL.md` file of reusable steps. ev
finds skills when it creates the session and lists each one in the
instructions with its name, description, and path; the body is not in
the context until it is needed. The model loads a body with the `skill`
tool. When your message names a skill as `$name`, ev reads the body
itself and adds it to the conversation as a message before the model
runs. One turn can name at most 16 skills, and their bodies together can
hold 1 MiB; past that the turn fails with `skill context exceeds 1 MiB;
invoke fewer skills`. A name that two skills share fails with `skill
"NAME" is ambiguous; use the skill tool with an exact location`.
[Session tools](tools.md) lists the directories that ev searches and the
format of a skill.

## Memory recall

Memory is the set of short facts that ev keeps between sessions. Before
each model request ev checks the store and, when there is something the
model has not seen, adds one message with the facts to the conversation.
The first recall of a session, and the first after a compaction, shows
the best-ranked facts; later recalls add only new or changed ones. Recall
is part of the conversation, not of the instructions. [Memory](memory.md)
describes the ranking and the byte budgets.

## Other messages ev adds

Besides your input, the conversation can hold these messages that ev
writes:

- Plan mode guidance, repeated when the mode changes and after a
  compaction. See [Plan mode](ev-view/planning.md).
- Results of finished subagents and mail from other sessions, marked as
  data. See [Subagents](subagents.md).
- The context of a voice conversation, at the start of a turn.

## The context window and compaction

A model accepts a limited number of tokens in one request: its context
window. A token is the unit a model counts text in, a few characters
long. Compaction is the step that replaces the older part of the
conversation with a checkpoint, so that the request fits again. The
session's journal keeps every original record; only what the model
receives changes.

**Compaction loses detail.** After it, the model has a summary of the
earlier work and not the exact file contents or tool output it saw.
Rules that must survive belong in `AGENTS.md`, which is sent in full on
every request, or in [memory](memory.md).

### When it runs

Before each model request ev estimates the request's size and compares
it with a threshold.

```mermaid
flowchart TD
    A["Build the request"] --> B{"Estimate reaches the threshold?"}
    B -- no --> C["Send to the model"]
    B -- yes --> D["Compact the older messages"]
    D -- done --> E["Rebuild: checkpoint plus recent messages"]
    E --> C
    C -- "context limit error" --> D
    D -- fails --> F["Turn ends with an error and pauses"]
```

The estimate does not ask the provider. It counts one token for every 3
bytes of instructions, tool definitions, message text, and tool call
arguments, and 1024 tokens for each attached image. Compaction runs when
all of these hold:

- the estimate is at or above the threshold;
- the conversation has more than 4 messages;
- the messages that would be summarized are worth at least a tenth of
  the threshold. This spaces compactions out when the fixed parts of the
  request alone are near the threshold.

Compaction also runs once when the provider itself rejects a request as
over its context limit. If the retried request is rejected again, the
turn fails with the provider's error.

### Compact on demand

`/compact`, in the viewer and in the terminal client, compacts the
conversation now, whatever the estimate. It waits for a running turn to
end. Then it runs a turn that compacts once and asks the model nothing:
the feed shows the compaction rows below, and the turn ends `done`.
Messages sent meanwhile wait for the next turn.

The request is refused at once, and the viewer keeps your draft, when
the conversation has fewer than 4 messages, when a compaction is
already queued or running, or when the session uses the `claude` adapter.

Otherwise only the hard limits still apply. Fewer than 4 messages left
since the last compaction, a newest tool exchange that reaches the
first message, or a provider failure ends that turn with the status
`error`, and the viewer shows **Compaction failed** with the reason
(a missing API key ends as [Turns](ev-view/feed.md#turns) describes).
A failed request does not pause the session, but like any failed turn
it pauses a running [goal](goals.md). Over HTTP, `/compact` is
`input.submit` with `compact`; see
[Session commands](http-api-commands.md#inputsubmit).

### The threshold

| Model | Window | Threshold |
| --- | --- | --- |
| A Codex model with built-in metadata | From that metadata, for example 500000 tokens for `gpt-6.2-sol` or 272000 for `gpt-6.2-astra` | 90% of the window |
| Any other model | From the built-in list, from OpenRouter's public model listing, or 128000 when unknown | 80% of the window after subtracting a reserve of 8192 tokens (a quarter of the window when that is less) |

For a 128000-token window the threshold is 95846 tokens; for a
1000000-token window it is 793446.

You change both numbers for one model in a model metadata file in the
configuration directory: `models.json` for the `codex` connection,
`models-<id>.json` for any other connection.

```json
[
  {"id": "gpt-6.2-astra", "context_tokens": 500000}
]
```

| Field | Effect |
| --- | --- |
| `context_tokens` | Replaces ev's window estimate. The Astra override above sets ev's threshold to 450000 tokens. The provider enforces its own limit. |
| `auto_compact_tokens` | Sets the threshold, up to the ceiling in the table. `0` restores the default threshold. |

For a known Codex model, ev applies matching rows in file order. A row
that leaves out `auto_compact_tokens` keeps the previous threshold.

[Model providers and settings](providers.md) describes the files and the
other fields; [catalog.rs](../crates/ev-provider/src/catalog.rs) has the
built-in windows and `budget_with_window`, the rule above.

### What is kept

ev keeps the newest messages as they are and replaces the rest.

- At least the last 2 messages stay. The boundary moves back until every
  kept tool result has the tool call that produced it.
- With the Codex service, the provider compacts the older messages and
  returns an encrypted checkpoint. ev stores it and sends it back as the
  first message; neither you nor ev can read it. The checkpoint belongs
  to one model: if you change the session's model, ev ignores it and
  sends the whole recorded conversation again.
- With any other provider, ev asks the same model for a summary
  ("Preserve requests, constraints, exact paths, decisions, errors,
  completed work, and next actions") of the older messages, of which it
  sends at most 512 KiB. The answer becomes the first message, starting
  with `Summary of the earlier conversation:`.
- The instructions and tool definitions are not part of the
  conversation, so they are sent in full as before.
- After a compaction ev adds again what the checkpoint may have lost:
  the body of a skill you named in this turn, the Plan mode guidance,
  and a full memory recall.

A session on the `claude` adapter does not go through this step: ev
sends its conversation to Claude Code and does not compact it, and it
refuses `/compact`.

### What you see

While it runs, the session's activity is `compacting`, and the viewer
shows the row **Compacting earlier messages for the model**. When it
finishes, the feed keeps the note **Earlier messages compacted for the
model** at that point, and the turn continues. A turn that `/compact`
started shows `/compact` as its prompt, and ends after the note.
Nothing in your feed is removed: the note marks where the model's view
of the conversation now starts.

A compaction has an overall time limit of 30 minutes. Its tokens count
toward the turn's usage.

### A turn that pauses for compaction

When compaction fails (the provider is unavailable, the time limit
passes, or the provider returns an empty checkpoint), the turn ends
with the status `error` and the error `compaction failed: REASON`. If no
other input is waiting, the session pauses: it starts no turn by itself,
not even for a subagent result, because the next request would be too
large again.

The viewer shows **Compaction paused** with the reason, the line "Your
history is preserved. Resume to try again, send a new message, or use
/compact to retry the compaction alone.", and a **Resume** button. The
pause survives a server restart. You have three ways out:

- **Resume** sends the input `Continue from where you stopped.` for the
  paused turn. Over HTTP this is an `input` command with the `resume`
  field; see [Session commands](http-api-commands.md).
- Any new message clears the pause and starts a turn, which tries the
  compaction again.
- `/compact` clears the pause and tries the compaction alone, without a
  message the model must answer. If it fails, the session does not
  pause again.

The terminal client has no **Resume**; it uses the other two.

Two reasons do not go away by waiting: `the conversation is too long to
compact further` (fewer than 4 messages are left to work with) and `the
latest tool exchange is too large to compact safely` (the newest tool
calls and their results reach back to the first message). A
[fork](ev-view/forks.md) from an earlier message starts again from a
smaller conversation.

## Token usage and cost

Every model call reports usage, and ev records it in the journal.

| Field | Meaning |
| --- | --- |
| `input_tokens` | Tokens the provider counted in the request |
| `output_tokens` | Tokens the model produced |
| `cached_input_tokens` | Input tokens the provider read from its prompt cache; left out when zero or not reported |
| `cache_write_tokens` | Input tokens the provider wrote to its prompt cache; left out when zero or not reported |
| `reasoning_tokens` | Output tokens spent on reasoning |
| `cost_usd` | The cost in US dollars, when the provider reports one |

| Where | What it holds |
| --- | --- |
| `call.usage` of an assistant `message` event | One model call, with its model, start, duration, retries, and [what it says of the prompt cache](prompt-cache.md#what-a-call-records), which tells a zero from a count not reported |
| `call.usage` of a finished `compact.attempt` event | One compaction attempt |
| `usage` of a `turn.end` event | The sum for the turn: replies, compaction, and diagram repair |
| `call` of an `observation` event | The model call that wrote a session label: its `model` and `usage` |

ev does not hold a price list. `cost_usd` is the number the provider
sends: the `cost` field of a Chat Completions usage object (OpenRouter
sends it), or the total that Claude Code reports. The Codex service
reports none, so the cost stays 0 and the viewer leaves it out.

In the viewer, a finished turn ends with a line such as **Worked for 2m
5s · 12.5k in · 840 out · $0.0312** (an example). The inspector shows
the session's totals in the same form, after the number of turns. A
subagent is a session of its own with its own usage; the parent's
numbers do not include it.

These are the provider's counts. The estimate that triggers compaction
is ev's own and is usually different.

### Companion usage

The session labels routine of
[the background role](providers.md#the-background-role) calls a model
through the session's companion, outside any turn. The session's usage
leaves those calls out. They form a figure of their own, the companion
usage: the number of calls, their usage, and the same for each model.

- Each `observation` event carries the `call` that produced it, and the
  session sums them. The figure thus outlives the companion's journal.
- The cost is the sum of the `cost_usd` values the provider reported for
  those calls. When none reported a cost, the figure has no cost.
- Only a call that led to a published label counts. A call that failed,
  or a label from a server that did not record `call`, adds nothing.

The inspector and `ev-view dump` show **Companion usage** after the
session's totals, with a line for each model when there are several.
The HTTP API's session entry holds it as
[`companion_usage`](http-api.md#the-session-entry).

## Inspect the context

### In the viewer

- **Prompt**, at the right of a turn's header, opens what ev sent for
  that turn. It has three pages: **Instructions** (the exact
  instruction text), **Sources** (each instruction file with its path
  and text, then the skill catalog), and **Tools** (the tool definitions
  as JSON). When the instructions or tools changed within a turn, the
  turn has several captures and you can step through them.
- **Inspect loaded context and prompt**, in the inspector (Cmd-R), opens
  the same view on the **Sources** page.

The view shows recorded text, not the files as they are now. Memory
recalls, Plan mode guidance, and skill bodies are not in it: they are
messages, so you find them in the feed. Requests that ev makes outside a
turn, such as the one that titles a session, are not shown.

### From the model

The `session_context` tool lets the model read its own context, which is
useful when you ask it "which instructions did you load?".

| `section` | Returns |
| --- | --- |
| `overview` (default) | The turn and sequence number of the latest capture, the size of the instructions in bytes, the tool names, the number of messages, and whether the conversation starts with an opaque checkpoint |
| `instructions` | The instruction text, 16 KiB for each call; `after` is a byte offset |
| `tools` | Tool definitions, `limit` for each call (default 10, at most 20); a description is cut at 2048 bytes |
| `messages` | The projected conversation, `limit` messages for each call, with role, origin, text cut at 4 KiB, and tool call names. A summary has the origin `summary`, an encrypted checkpoint `opaque_checkpoint` |

Overview and message pages report `projection.provider`, `projection.model`,
and `projection.source`. A source of `provider_configuration` means current
provider configuration supplies the selection for a new turn. A source of
`saved_settings` means ev used the saved session settings because the runtime
or provider selection could not be resolved. Instructions and tools come from
the latest recorded capture. An opaque checkpoint appears as an origin with
empty text. Message pages reflect the conversation at the time of each call.
`capture` identifies the recorded instructions and tools. If the reported
projection changes between pages, restart from the first message. History
can also advance while the projection's provider and model stay the same.

Before the first model request of a session the tool answers `this
session has no captured request yet`.

### In the journal

ev appends a `prompt` event with the instructions and tool definitions
before a model request, but only when they differ from the last capture.
A reader takes the latest `prompt` event at or before a turn. A `compact`
event records `start`, the index of the first message that is still
sent, and the summary or checkpoint. [Architecture](architecture.md)
describes the journal.

## Try prompt changes without a rebuild

For contributors: start the server with `EV_PROMPT_LAB` set to a directory.

```sh
mkdir -p /tmp/lab
cp crates/ev-session/prompts/system.md /tmp/lab/system.md
EV_PROMPT_LAB=/tmp/lab ev serve
```

| File in the directory | Replaces |
| --- | --- |
| `system.md` | The first section of the system prompt |
| `codemode.md` | The code mode section |
| `codemode-tool.md` | The description of the code mode tool |
| `memory.md` | The memory section |
| `consolidate.txt` | The instructions of a memory consolidation run |

A missing or unreadable file leaves the built-in text; other sections
cannot be replaced. ev reads the files for each model call, so an edit
needs no restart. Use a separate server with its own `EV_STATE`, as
[CONTRIBUTING.md](../CONTRIBUTING.md) shows.

## For contributors

- [prompts.rs](../crates/ev-session/src/prompts.rs): `compose` and
  `compose_claude`. Its tests compose every kind of session with each
  tool removed and fail when the text still names that tool in
  backticks; add a guard or a condition when one fails. They also hold
  `CONTRADICTIONS`, pairs of phrases that give opposite orders. ev's own
  text must hold no pair. Your instruction files can: ev does not report
  a pair when it creates a session.
- [context.rs](../crates/ev-session/src/context.rs): `prepare_context`,
  which adds skill bodies and Plan mode guidance before a request.
- [runtime.rs](../crates/ev-session/src/runtime.rs): `run_loop` (the
  threshold and the trigger), `compact_inner`, `keep_boundary`,
  `estimate`, and `capture_prompt`.
- [hosted.rs](../crates/ev-session/src/runtime/hosted.rs): the loop for
  the `claude` adapter.
- [authority.rs](../crates/ev-protocol/src/authority.rs):
  `conversation_records`, which applies a compaction to the recorded
  messages.
- [tools.rs](../crates/ev-session/src/peers/tools.rs): the
  `session_context` tool.
- [prompts.rs](https://github.com/cirocosta/ev/blob/144c5067db7de602f8f910b010565f7d159c3669/crates/ev-view/src/session/prompts.rs) and
  [compaction.rs](https://github.com/cirocosta/ev/blob/144c5067db7de602f8f910b010565f7d159c3669/crates/ev-view/src/session/compaction.rs) in the
  previous viewer: the Prompt view and the paused-compaction block.
