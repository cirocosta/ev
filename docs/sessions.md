# Sessions

A session runs on its server. Detaching a terminal or closing a viewer tab does
not stop it. Tools use that session's working directory and environment.

## Start and resume

```sh
ev
ev --permissions ask "fix the failing tests"
ev --cwd /absolute/path/to/app
ev ask --permissions ask "summarize the current changes"
ev sessions
ev resume
ev resume SESSION_ID
```

Replace `SESSION_ID` with a full ID or unique prefix. Bare `ev resume` selects
the latest open root session in the current directory. `ev ask` runs without
the interactive terminal interface and prints the answer to standard output.
It has no approval or question UI: it denies approval requests and supplies
empty answers to model questions. It remains attached for child work and the
parent's continuation. Use interactive `ev` when the task needs your decisions.

Use `--remote NAME` for another server. An explicit remote `--cwd` must be an
absolute path on that server; omission uses its start directory. Local CLI
sessions capture the invoking shell's environment. Remote sessions use the
remote server's environment.

For a private Git workspace per task, use [projects](projects.md). Ordinary
sessions in the same directory share files, including conversations forked
from one another.

Native agents can use [experiments](experiments.md) to record a hypothesis and
expected observation before running a check.

## Terminal controls

| Key | Action |
| --- | --- |
| Enter | Send input; steer a running turn |
| Tab | Queue the draft for a later turn |
| Ctrl-J | Insert a newline |
| Esc | Interrupt a turn or deny an approval |
| Up / Down | Recall earlier input |
| Ctrl-C | Clear the draft; detach if it is empty |
| Ctrl-D | Detach if the draft is empty |
| Ctrl-Z | Suspend the terminal client |

Steering waits for started native tool calls to settle. Calls that have not
started are recorded as skipped so the model can reconsider them with your
input. Queued input waits for a later turn.

Use `/help` for terminal commands. `/new` starts another session in the same
directory; it does not create a new project workspace. `/resume ID` attaches
to another session and `/quit` leaves the client.

## Permissions and settings

`full-access` is the default. `--permissions ask` requires approval for shell
commands, writes, edits, and other actions with effects. Native reads do not
normally ask. Claude Code's integration asks for every tool call in this mode,
including reads. Approval does not sandbox a process or limit the server
account's filesystem and network access.

Choose the provider when starting:

```sh
ev --provider codex --model gpt-6.1-sol --effort low --permissions ask
```

Within a session, `/provider NAME [MODEL]`, `/model NAME`, and `/effort LEVEL`
change subsequent turns. `/model` lists models. Provider capabilities differ;
see [providers](providers.md).

## Find active work

```sh
ev sessions --status running,approval,question --top-level
ev sessions --status idle --top-level
ev sessions --remote MACHINE
ev sessions --project ALIAS
```

The default listing includes child sessions and archived history. Status filters
accept `running`, `idle`, `approval`, `question`, `closed`, and `provisioning`.
`--top-level` hides children independently of status. Without an explicit remote,
the listing also queries discovered servers.

## Coordinate from a native session

Native models receive their ev session ID, executing machine, and harness
lifecycle guidance. They can inspect the harness through these tools:

| Tool | Purpose |
| --- | --- |
| `session_self` | Identity, parent, workspace, permissions, actual tools, and child limit. |
| `session_list` | Bounded passive discovery on one explicit machine; defaults to the verified task tree. |
| `session_read` | Bounded public history with source sequences, origins, and evidence references. |
| `session_send` | One message to 1-20 explicit recipients, optionally sharing verified evidence excerpts. |
| `session_attention` | Non-consuming inbox, background-command status, child observations, approvals, and questions. |
| `session_context` | The latest captured native request: overview, instructions, tool schemas, or public messages. |

For example, ask: "Inspect that session without resuming it," or "Send this
updated contract to these five children, including the test-result reference."
The model must use full session IDs. There is no implicit all-machine broadcast.
Returned addresses distinguish stable machine identity from a caller-local `via`
route, such as an SSH alias. Routes select transport; they do not grant access.

Default access covers a verified root, its children, and their siblings. Both
ends of a delegation edge must agree. Forks and shared directories are not task
relationships. Unrelated listing, inspection, evidence reads, and sends require
an explicit approval even in `full-access`; a child's required approval is also
required in its parent. Unverifiable or out-of-window relationships fail closed
and need approval. Inspection never loads, recovers, claims, or wakes a session.

Peer messages are **data, not user requests or new authorization**. Sending
records a receipt without waking an idle recipient, claiming control, clearing a
pause, or interrupting started work. Active turns receive up to 20 messages /
64 KiB per safe model-boundary batch after started tools settle. This may extend
the existing turn, but does not cancel queued tools as human steering does.
Messages that miss the final boundary stay queued for independently initiated
work. Mail alone never starts an idle continuation.
An accepted receipt is not proof that a model consumed the message or did work.
The viewer presents delivered mail as a session-message note, not a user bubble.

Sends return individual `accepted`, `rejected`, or `unknown` outcomes. A lost
response may have arrived. Retry with the same key, recipients, text, and evidence;
accepted keys deduplicate across turns and restarts. Changed content conflicts.
Evidence excerpts are frozen and checked against their source sequence and
public-projection digest. A retry can reuse an accepted excerpt even when its
source is gone. Sharing an excerpt grants no access to its source session, and
an event digest does not establish a checkout revision.

Pages expose continuation and truncation explicitly. Public text can itself
contain sensitive data; the projection is not a secret detector. It excludes
opaque reasoning/replay, raw tool facts, environments, image bytes, and session
headers. Mail has an 8 KiB body limit, five evidence references / 16 KiB of raw
excerpts, a 64 KiB canonical-context limit, and 1024 lifetime receipts per session.
When the receipt or journal limit is reached, start a new session.

Context inspection captures the actual native provider-bound request after
preparation and compaction, not the current transcript reconstructed afterward.
The canonical `prompt` event owns this context; there is no parallel request
snapshot store. Unchanged instruction and schema definitions are shared within
each turn. Each page returns a `capture` sequence: pass it on subsequent calls to
pin paging to the same request, even while newer requests are prepared. Without
it, inspection selects the latest capture. The latest native metadata retains up
to 100 public message sources, their origins, attachment references,
recalled memory IDs, compaction counts, and a SHA-256 over the provider-neutral
instructions, messages, and tool schemas (not HTTP framing or image bytes).
Instruction labels are headers from the captured prompt, not attestations about
current files on disk. Larger text
and schemas have explicit truncation; provider reasoning and encrypted checkpoint
bodies remain unavailable. Later arrivals are not part of that captured request.
Claude Code uses its own tools/context and does not expose these native tools.

These tools enforce model-facing policy inside ev's native harness. The server's
existing account/device API and filesystem access are not a per-model security
sandbox; an account-authorized API client is still trusted.

## Ask a side question

`/btw QUESTION` starts a recorded, tool-free side conversation while the main
work continues. It uses fixed context from the parent and has its own session
ID for follow-up. The parent does not automatically receive the exchange.
Each answer has a 90-second deadline. This is available with native providers.
See [viewer](viewer.md) for side-by-side conversations.

## Archive and stop

Archiving closes the conversation and preserves its history. For a managed
project session, it also attempts to remove the owned workspace. Save needed
files and commits before choosing removal. To keep the workspace explicitly:

```sh
ev close --keep-workspace SESSION_ID
```

To archive and allow normal managed-workspace cleanup:

```sh
ev close SESSION_ID
```

If cleanup finds local work, it refuses removal but history is already archived.
Retry with `--keep-workspace`, or explicitly authorize losing the local work
with `ev close --discard-workspace SESSION_ID`. The keep and discard flags are
mutually exclusive. Ordinary directory sessions do not own the directory and
archiving does not remove it. See [projects](projects.md#close-a-workspace).

`ev stop` stops the local server and its work. `ev restart` switches it to the
invoking build only when no active turn or background command would be lost.
Neither command is required to detach a client.

## History and recovery

Server restart preserves recorded history, not live process execution. Recovery
records unfinished work as interrupted. Inspect results before repeating an
action whose response was lost. Child-result delivery resumes after new
accepted input; see [subagents](subagents-and-routines.md).

If a session cannot write its journal (for example, the disk is full), it stops
its current turn. After fixing storage, send again to retry the uncertain log
write and record the failed turn. Recovery preserves queued input and does not
rerun tools from the failed turn. A retry with the same input ID is not
acknowledged until that input's pending write is repaired. Other sessions need
no restart. If an aside was closing, retry closing it instead; it is not reopened.

Native context compaction reduces what the model receives while retaining the
recorded transcript. The journal has a 64 MiB limit; when it is full, start a
new session. Logs can contain prompts, file contents, tool output, and private
provider replay data. See [configuration](configuration.md#stored-data).

## Report an ev bug

Native agents can use [`report_bug`](bug-reports.md) to queue a transcript-based
investigation of unexpected ev behavior. Accepted reports can publish a public
issue in `cirocosta/ev`; status queries return progress and the issue URL.
