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
