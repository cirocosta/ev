# Design

ev has one primitive: a session on a server. A session is an append-only
log of events. Everything else is a view of that log: the model's
conversation, the input queue, the waiting approval, and what a terminal
shows. Local and remote use the same code path; locally the server
listens on a Unix socket and starts on demand.

```mermaid
flowchart LR
    subgraph clients["Terminals"]
        A["ev (local)"]
        B["ev --remote xps"]
        C["ev ask"]
    end
    subgraph server["ev serve"]
        H["HTTP API<br/>JSON requests + event stream"]
        M["Manager"]
        S1["Session 1<br/>log + turn goroutine"]
        S2["Session 2"]
    end
    A -- "Unix socket" --> H
    B -- "Tailscale (owner's devices)" --> H
    C --> H
    H --> M --> S1 & S2
    S1 -- "append" --> L1[("sessions/ID.jsonl")]
    S1 --> T["agent loop"] --> P["Codex"]
    T --> X["tools + shells"]
```

## Configured project workspaces

The executing server reads project aliases from its settings. A client pins
an alias, canonical repository key, endpoint hash, settings, and a fresh
session ID before requesting creation. Repository keys group sessions and
memory; endpoint hashes preserve the exact Git routing target. Neither is
a substitute for the other. See the README's
[Configured projects](../README.md#configured-projects) for setup and commands.

A managed session starts as an inert `session` intent. Its journal records
the endpoint, base ref, workspace path, task branch, request hash, and
materialization kind. The server durably records the selected commit and
recipe in `workspace_base` before materializing it, then records bounded
instruction and skill discovery in `workspace_ready` before exposing a
runnable session. The existing event fold is the authority for intent,
selection, readiness, and failure. There is no separate state snapshot.
A retry with the same ID must match the original request; recorded intent
and selection do not change with the current catalog or branch tip.

The `git-copy-v1` recipe copies the acquisition cache's objects directly
into an independent workspace with private Git administration and the
selected commit's full ancestry. It does not use a prepared seed, linked
worktrees, alternates, or shared hardlinks. Recipe identity includes the
endpoint, commit, object format, and materialization policy, not the
physical copy method. Checkout applies the tree's attributes without
external filters or hooks.

On macOS, ev clones object files with native copy-on-write when supported,
and otherwise copies bytes. Directory-relative descriptors prevent the
copy from following replaced parent paths or object-store symlinks. The
cache lock excludes concurrent ev fetches through the complete copy, but
not arbitrary changes by the same OS user. Other platforms retain a local
Git clone without hardlinks. Both paths create private refs and
configuration, then check the selected history once while parallel
checkout workers write the working tree; a stage is never published
before the check passes. Ready workspaces need neither the cache nor
the original repository.

Copy-on-write shares initial object data, not working files, dependencies,
or build outputs. It does not remove per-file traversal and durability
costs, and later writes or repacking can allocate new data blocks. Neither
copy method isolates commands from the server user's filesystem.

Owned staging and no-replace publication prevent an attempt from replacing
an unknown destination. Ownership records and the selected recipe must
agree with the journal during recovery. A ready workspace is verified as
owned, not required to remain pristine: edits, index changes, branch
changes, and commits survive retry and resume. Unknown or incomplete
resources require manual inspection; ev does not reset, adopt, delete, or
automatically garbage-collect them. Old managed linked-worktree layouts
have no automatic migration and are refused for execution and retry.

Clients check project capability before managed creation and never replace
it with a cwd request on an old or unavailable server. CLI retry requests
are durable client-side input, not session state. Viewer retry input is
retained only for the current viewer process. Both require explicit retry.

In the viewer, each new session is a setup with its own ID and page, where
the reader writes the first message while the server works. Cancel requests
that an active attempt stop; it keeps its identity, and Retry continues
under it with the original target and settings. Discard forgets a stopped
setup; it does not remove server artifacts. Setups are independent, so
several may run at once, each under its own ID. A setup that finishes while
its page shows opens the session; elsewhere its first message is sent, the
reader stays where they are, and a draft waits on the setup's row.
Closing the window loses these in-memory retry inputs, so Quit and closing
the window wait while a setup holds a message.

Ordinary cwd sessions remain supported; a new cwd session inside a managed
workspace inherits its recorded discovery owner and root instead of
creating another volume or consulting the current catalog for authority.

## The log

Each event has a sequence number, a time, a type, and one payload.

| Event | Meaning |
|---|---|
| `session` | first event: id, directory, settings, and ordinary instructions or an inert managed workspace intent |
| `workspace_base` | the selected managed Git commit and materialization recipe |
| `workspace_ready` | managed provisioning completed, with bounded instruction and skill discovery |
| `workspace_error` | managed provisioning failed; the original intent and any selected base remain |
| `input` | accepted input with a client-chosen id, a mode (steer or queue), and any attachments |
| `discard` | queued input that will not run, with the reason |
| `turn.start`, `turn.end` | a turn opens and closes (done, interrupted, error) |
| `message` | one conversation message: user, assistant, or tool result |
| `approval`, `decision` | a tool call waits for a decision, and the decision |
| `question`, `answer` | an `ask` call waits for the reader's answers, and the answers |
| `compact` | a native checkpoint or portable summary replaces older messages for the model; the log keeps them |
| `compact.attempt` | a compaction request started or finished; diagnostics do not alter conversation state |
| `settings` | the model or the reasoning effort changes from the next turn on |
| `goal` | the session's goal is set, edited, paused, resumed, cleared, or audited |
| `meta` | a person sets or clears the session's title or description |
| `memory` | a person changed one of the session's facts, or moved one in or out (see Memory) |
| `file.edit` | a person explicitly saved an existing file, outside an agent turn |
| `close` | the session ended; history and attachments remain |
| `archive` | workspace cleanup intent or completion, including an explicit keep decision; discard consent is not persisted |
| `delete` | permanent history and attachment deletion began for an archived session; workspace files are never removed |

A `compact` carries either a portable `summary` or a provider-native `replay`,
followed in model context by messages from its `start` boundary. A Codex replay
keeps the encrypted checkpoint unchanged and names its provider and exact model.
The fold projects full original history when that identity differs from the
runtime's captured settings, so the next compaction may start before the
previous one. Settings changes apply to the next runtime, not one already
running. The server syncs a checkpoint before reusing it; no
snapshot replaces the original log.

A tool result message may carry `facts`: what the call did, for clients
to show without parsing the result text. The model never sees them, and
older logs have none. A call sets at most one of these, except that a
shell run may add `tests` and a file change adds `diff`:

| Facts | Tools | Fields |
|---|---|---|
| `shell` | `shell` run, poll, stop | `id`, `exit_code` (absent while running), `duration_ms`, `background`, `output_bytes`, `output_lines`, `truncated` |
| `tests` | `shell` run | `runner` (`go`, `cargo`, `pytest`, `jest`, `vitest`), `files` (each `file`, `tests`, and `cases`: `name`, `status` `pass`, `fail`, or `skip`, `duration_ms`, `message`, `location`), `totals` (`tests`, `passed`, `failed`, `skipped`) |
| `edit` | `edit_file`, `write_file` | `path`, `added` and `removed` lines, `created`, `before_hash` and `after_hash`, and `before` at the file's first change |
| `diff` | `edit_file`, `write_file` | `path`, `hunks` (each `old_start`, `old_lines`, `new_start`, `new_lines`, `section`, and `lines` that start with ` `, `-`, or `+`), `more` |
| `read` | `read_file` | `path`, `start` and `end` lines (from 1), `total` lines |
| `search` | `glob_files`, `grep_files` | `matches`, `files`, `limited` |
| `subagent` | `subagent` | `child` session, `machine`, the child's turn `status` |
| `plan` | `plan` | `title`, `goal`, `steps` (each `text` and `status`: `pending`, `in_progress`, `done`) |
| `memory` | `memory` | `action`, and `facts`: those the call wrote, as they are now, or found |

A shell run that finished with all its output gets `tests` when its
command runs a known test runner and the output confirms it: go test
`-v` or `-json`, cargo test, pytest, and the default reporters of jest
and vitest. The parser checks its counts against the runner's summary
and records nothing when unsure; plain `go test` lists no passing tests,
so it gets none. A file may count more `tests` than its `cases` when the
runner does not list them, as vitest does for a file that passed.
Failure messages keep at most 40 lines.

The hashes of an `edit` name the file's content before and after the
call (the first 16 hex digits of its SHA-256), so a change made outside
the session between two calls shows. The first change of a file in a
session also keeps `before`, the content it replaced, when the file was
text of at most 256 KiB. `GET /v1/sessions/ID/changes` uses them to
compare each changed file now with its first version: `files`, each
with its `path`, `edits`, `created`, `added` and `removed` lines, the
`net` diff, and a `note` when the file changed outside the session, is
gone, or has no first version, in which case it has no `net` diff, so
that a client never shows a diff the log cannot vouch for.

A `diff` compares the whole file before and after the call, so its line
numbers are the file's: a created file is all added lines, and a write
over a file that was not text has no diff. Each hunk keeps 3 lines of
context, and changes closer than 6 lines share a hunk; `section` is the
nearest line above the hunk that starts at the margin, as git shows a
function. A diff keeps at most 500 lines, each cut to 1000 bytes, and
`more` counts the lines it left out; a change of more than 1000 edits
shows its changed middle as removed, then added.

The fold keeps the plan of the last successful `plan` call as the
session's plan; each call replaces the whole plan. `GET /v1/sessions`
adds the `plan` progress of loaded sessions: `title`, `done`, `total`,
and the `current` step. The instructions ask the model to plan any task
of more than two steps; a turn that makes 8 tool calls while the session
has no plan gets a one-line reminder after that result, once.

When the settings turn annotations on (`"annotations": true` in
`~/.ev/settings.json`, or `EV_ANNOTATIONS=on`), the instructions ask the
model to link a claim of its answer to the shell run behind it,
`[the suite failed](ev:ref/sh3)`, and to link files plainly,
`[parse.go:12](parse.go#L12)`. Each answer, an assistant message without
tool calls, then carries `marks`, which the model never sees: one per
`ev:` link and file link, in order, with `kind` (`ref`, `file`, or the
unsupported kind of another `ev:` link), `src` (the whole link) and
`text` (its words) as UTF-8 byte offsets into the message text, and
`invalid` with the reason when a client should show only the words. A
`ref` names a shell id and resolves, among the messages the model saw, to
the latest `run` of that id and the polls and stops after it (`calls`); a
shell id may repeat after a server restart. If compaction removed the run,
the latest matching result stands alone. An answer makes at most 5 refs. A
`file` mark has `path`, relative to the session directory, and the
`line` and `end_line` of a `#L12-L20` fragment. The server parses
CommonMark with strikethrough, as ev-view does, so both find the same
links; a client checks that its nth `ev:` link names the nth mark's ref
before it trusts the offsets (proposal: docs/proposals/annotations.md).

Messages and compactions also record timing and usage, for clients to
show; older logs have none, and the model never sees them:

| Field | On | Fields |
|---|---|---|
| `call` | assistant messages, `compact` | `start`, `duration_ms`, `first_output_ms` (time to the first streamed output), `retries`, `retry_wait_ms`, `usage` |
| `run` | tool results | `start` (after the approval and the calls before it), `duration_ms` |
| `before_tokens`, `after_tokens` | `compact` | the estimated context before and after |

`usage` counts `input_tokens` and `output_tokens`, with the
`cached_input_tokens` and `reasoning_tokens` among them when the provider
reports them. A turn's usage in `turn.end` adds up its calls, the
compaction's included. A tool's wait is the time from its call's message,
less any approval, to its `run.start`.

`event.State.Apply` folds events into state. It is pure: no I/O, no clock.
The server applies each event before it writes it, and replays the log
through the same function when it loads a session. Clients apply the same
events to know the queue, the open turn, and the waiting approval.

An event of a type the fold does not know, from a newer server, folds as
nothing, and fields a reader does not know are ignored: the log still
loads, replays and recovers, and the server replays such a line as written,
so a client that knows the type still gets its payload. A new event type
therefore needs no API bump; one that older servers must not accept still
does.

A few frames are live only and never written: `status` (what the turn
does, such as "responding" or "running shell"), `text` (streamed
assistant text), `control` (which client controls the session), `live`
(the end of a replay, with the current status, controller, and streamed
text), `child.activity` (a subagent's current activity for the parent
client), and `ping` (a keep-alive). A client that misses them loses nothing
that the log holds.

### Streamed text

While the model answers, the session sends what it streamed as `text`
frames: `{"turn", "offset", "delta"}`, where `delta` starts at byte
`offset` of the text of the current model call. The session coalesces
deltas and sends at most one frame per 40 ms, and sends the rest before
it records the assistant message, so a client sees `text`... then
`message`. The `live` frame carries the text streamed so far as `text`,
so a client that attaches mid-answer starts from it; a later frame may
overlap it, and the client skips the overlap. A frame whose offset is
past the client's text means the client missed one: it keeps its text
until it clears. The assistant message, `turn.start`, or `turn.end`
clears the streamed text, since the message holds the final text (an
interrupted turn records the partial text as an interrupted message).
`event.Streamed` implements these rules for Go clients.

## Attaching

A client asks for the events after the last sequence number it has. The
server answers with one JSON event per line.

```mermaid
sequenceDiagram
    participant T as terminal
    participant S as server
    participant G as session
    T->>S: GET /v1/sessions/ID/events?after=N&claim=1
    S->>G: claim, then subscribe
    G-->>S: events after N + live state
    S-->>T: replay (seq N+1..M)
    S-->>T: live
    loop until the stream ends
        G-->>S: new events and frames
        S-->>T: event (seq)
    end
    Note over T: on a drop, reconnect with after=M
```

The session registers the subscriber and copies the replay under one lock,
so no event falls between replay and live delivery. Delivery never blocks
the session: a subscriber that falls behind misses live frames, and is
dropped on a persisted event; its client reconnects from its last sequence
number. Only the first connection of an attach claims control, so a
terminal whose connection drops does not take control back on its return.
A cursor past the end of the log, which a crash can cause by losing events
that were not yet synced, is refused rather than followed.

## Input

```mermaid
sequenceDiagram
    participant T as terminal
    participant G as session
    T->>G: POST input {id, text, mode}
    G->>G: seen id? accept once
    G-->>T: input event (queued row)
    alt idle
        G->>G: turn.start, user message
    else steer, turn running
        G->>G: user message at the next step
    else queue, turn running
        G->>G: next turn starts with it
    end
```

An input may carry a `review` instead of plain text: a `summary` and
1 to 50 `comments`, each with a `kind` (`diff`, `text`, `prompt`,
`tool`, `test`, `plan`, or `question`), an `anchor` (where a client
shows it, opaque to the server), a `location` and a `quote` for the
model, the `comment`, and for diff lines an optional `suggestion` that
should replace them. The server writes the input's text from the
review: the summary, then each comment under its location with its
quote, code in a fence and words as a quote, so that every client and
the model read the same text. Clients show the comments at their
anchors, and the input as a review rather than as its text.

The client picks the input id and retries with it until the server
answers. The fold remembers every accepted id, so a retry, even after a
server restart, cannot run input twice. The terminal shows queued rows from
the log, not from what it typed.

### Attachments

An input may carry images as `attachments`. A client first uploads each
image to the server that runs the session, which may be on another
machine, with `POST /v1/sessions/{id}/blobs` and the image as the body.
The server keeps it as a file named by the hex SHA-256 of its bytes in
`<id>.blobs/` next to the log, and answers its description: `ref` (the
hash), `mime`, `size`, `width`, and `height`. The input then names each
image by `ref` with a `name`, such as `Screenshot 1`; the server checks
that it holds the file and fills the rest from the bytes, so a client
cannot misstate them. The user message that delivers the input carries
the same list. The log names images and never holds their bytes.

Each model request reads the files again and sends the latest 8 images
as `input_image` parts with a data URL, after their message text; older
images, and an image whose file is gone, become notes in their place, so
requests stay small and the session can go on. Compaction
counts an image as the provider bills it (170 tokens per 512-pixel tile
after scaling, plus 85). Native Codex compaction sends available images with
the structured prefix; portable text summarization includes only their names
and sizes. The retained context uses the resulting checkpoint or summary
instead of those older image messages. Clients download images with
`GET /v1/sessions/{id}/blobs/{ref}`; the bytes never change.

The server takes PNG, JPEG, and GIF, at most 8 MiB and 8192 pixels a
side per image, 8 per input, and 128 MiB per session, uploads that no
input names included.
Clients scale large screenshots down before they upload them. The
terminal shows each image as `[image: Screenshot 1, 1.2 MB]`.

## Turns

A turn runs on its own goroutine with the runtime of the session's
provider. The session is the runtime's host: it hands over the
conversation, records each message, asks for approvals, and delivers
steering. `codex`, the default, runs ev's agent loop: request a
response, run its tool calls in order, record each message, repeat until
the model answers without tool calls; steering input joins at the next
request. `claude` runs a Claude Code process over the recorded
conversation instead: Claude runs its own loop and tools, ev records
what it does and approves each tool call through the same host, and
steering starts another process when one ends.

The server's wiring owns the one factory from settings to runtime
(`agent.Runtime`): ev's loop with a model provider (`agent.Native` with
an `llm.Provider`), or an external agent (`claude.Runtime`). Another
model API is one more `llm.Provider`; another agent CLI is one more
runtime. The session package never names either.

One function closes a turn, whatever the cause: an answer, Esc, `/close`,
a server stop, or, when a log is loaded after a crash, the restart itself.
It records the text that streamed before an interrupt, gives every tool
call without a result an "outcome unknown" result, withdraws a waiting
approval or question, and appends `turn.end`. A loaded session also
discards queued input, since nobody may be watching.

## Questions

The `ask` tool lets the model ask the reader one to four questions
instead of guessing. Each question has an optional hint, two to five
options with a title and an optional description, and `multiple` when
more than one option may be chosen; the reader may always answer in
their own words. The turn records a `question` event (id, call id,
questions) and waits, and the session's status is `question` until it
is answered. The controller answers with `POST
/v1/sessions/ID/answer` and `{question, answers}`: one reply per
question with the indexes of the chosen `options` and free `text`. The
server records an `answer` event and the tool result lists each question
with the answers in plain words. As with decisions, only the first answer
counts, and an answer for a question that no longer waits is ignored. An
interrupt or the end of the turn withdraws a waiting question with an
`answer` that has a `reason` and no replies. Subagents have no reader,
so their sessions do not offer `ask`.

So that a client can answer from a list of sessions, `GET /v1/sessions`
also carries, for loaded sessions, the waiting `approval` (with a
one-line `hint` of its call's arguments) and `question`, the running
turn's `turn` id, `activity`, and `started` time, and the `model` and
`effort`. Every session carries `ended`, how its last turn ended
(`time`, `status`, and `error`), read from the tail of a log that is not
loaded.

The list carries a strong `ETag` over its body. A client that polls
sends it back in `If-None-Match` and gets `304 Not Modified` with no
body while nothing changed.

## Control

Any number of terminals may attach to a session and see the same events.
One of them controls it: an interactive attach claims control, the last
claim wins, and the others see "another terminal controls this session;
press Enter to take over". Input, interrupts, decisions, answers, and close from a
client that does not control the session are refused; each request names
its client in the `X-Ev-Client` header. A retry of input that was already
accepted succeeds whoever controls the session. Control is kept in memory
only.


A controller may switch the provider, the model, or the effort with
`POST /v1/sessions/{id}/settings` (`{"provider","model","effort"}`, any
may be empty; a new provider without a model brings its default model);
it appends a `settings` event, and the next turn uses it. `GET /v1/models`
lists the efforts and the providers with the models a client may offer,
each provider's default first; `models` repeats the first provider's for
older clients. A session that names no provider runs with the first one,
`codex`.

### Titles and descriptions

A session has two names a person may set: a `title` and a `description`
(what the session is for). `POST /v1/sessions/{id}/meta` takes
`{"title", "description"}`; a missing field keeps its value, and an empty
one clears it. It appends a `meta` event that names the client, and the
fold keeps each field's `text`, `client`, and `time`. An edit changes no
turn, so it needs no control, and a closed session may still be renamed.
A title is one line of at most 80 characters, a description at most 600;
an edit to the current values records nothing. Edits do not move
`updated`, so a rename does not reorder a listing.

`GET /v1/sessions` carries them as `meta`, and `title` is the person's
title when one is set, else the start of the first input. The label
routine writes its own title and description beside them and never
replaces them: clients show a person's value first, then the label's,
then `title`. The label's `summary`, a recap of what happened, is always
the routine's. A log that is not loaded is read once, by its size and
modification time, for its `meta` events and its last other event.
An edit grows the log, so the label routine labels the session again
on its next round; edits are rare enough that this costs little.

## Native file editing

The native editor reads and saves on the originating session's server,
including when a reference comes from a remote subagent. Disk and network
work runs outside the session lock and the UI owner; asynchronous UI
replies carry a generation so an old reply cannot replace a new target.
The draft is client memory, not session state or a durable snapshot.

| Request | Effect |
|---|---|
| `GET /v1/sessions/ID/file?path=src%2Fmain.rs` | reads an existing session-relative file; returns `{"path", "content", "version"}` without requiring control |
| `GET /v1/sessions/ID/files?path=src` | lists one session-relative directory (empty path: the session directory); returns `{"path", "entries": [{"name", "directory"}], "truncated"}` without requiring control |
| `GET /v1/sessions/ID/files/status?path=src` | returns `{"path", "entries": {"name": "M"}}`, the Git working-tree status of the names in one directory; clean names are absent |
| `POST /v1/sessions/ID/file` | takes `{"path", "content", "version"}` with the opaque version returned by the read; requires `X-Ev-Client` control of an open session and returns the saved file with its new version |

These endpoints use the server's usual authentication. The save decoder
rejects unknown fields. Both the existing file and replacement must be
UTF-8 and at most 1 MiB. Paths are relative, with no empty, `.` or `..`
components, backslashes, symlinks, or case-insensitive `.git` components.
On macOS and Linux, traversal starts at the canonical session directory
and uses no-follow directory descriptors, pinning the parent for the
replacement. Other server platforms refuse native editing.

Listings follow the same path rules and traversal. They omit links,
special files, `.git`, the editor's temporary files, and names that are
not UTF-8, and sort folders first, then names without case. A listing
reads at most 8192 names and returns at most 4096 entries, setting
`truncated` when it stops early. Servers advertise the endpoint with the
`workspace-files` capability.

Each entry also carries `git_status` (`M`, `A`, `D`, `U` or `?`; a
folder summarizes the files inside). Git status can take a second in a
large repository, so a client may add `git=defer`: the listing then
carries no statuses and sets `git_deferred`, and the client asks the
status endpoint next. A server that predates it ignores the flag and
answers with statuses inline. Status runs `git status` in the listed
folder with fsmonitor and optional locks off and `GIT_*` variables
dropped, for at most 2 s and 1 MiB of output; any failure yields no
statuses, and a folder that timed out is skipped for 10 minutes.

Reads and saves accept only regular files owned by the server's effective
user, with one hard link and no setuid, setgid, sticky bits, extended
attributes, or ACLs. macOS also rejects BSD flags; Linux rejects filesystem
flags other than extents. If metadata cannot be verified, the operation
fails closed. A save preserves ownership and ordinary permission bits;
it does not attempt to copy unsupported metadata.

A manager-wide work gate admits one human save only when no agent work
or owned background shell remains on that server. While reserved, it
blocks other saves and new work, including child and automatic turns.
This deliberately covers other sessions and overlapping directories,
but not other server processes or external tools. Filesystem work holds
no session mutex; shutdown drains saves before closing logs.

The version combines content, identity, ownership, mode, and modification
time. Saving checks it, writes and syncs a temporary file in the pinned
parent, revalidates the target, atomically renames the temporary file over
it, and syncs the directory. A stale version returns HTTP 409 `conflict`;
active server work returns 409 `busy`, and another controller returns
409 `not_controller`. The client never retries saves automatically.

After rename, the session appends `file.edit` with a `file_edit` payload:
`client` and `edit` (absolute `path`, before/after content hashes, added
and removed line counts, and the first baseline when at most 256 KiB).
The fold marks the path touched and appends a model-facing user notice
that the person saved it, with counts and the resulting hash, asking the
model to read it before editing again. This is not an `input` or a
`message` event and starts no turn. The notice reaches the model on a
later turn; the event also feeds Changes and the transcript without a
synthetic tool call.

Atomic replacement is not a transaction with the event log. A crash
between rename and append can leave saved content without a `file.edit`;
there is no cross-resource rollback or automatic recovery of that event.
After a committed rename, a journal failure returns HTTP 500
`saved_unrecorded` or `saved_uncertain`; a directory-sync failure returns
`saved_uncertain`. A lost response can also hide a successful save.
Clients retain the draft and offer Copy Draft and Reload rather than
assuming that an error means no write occurred. External writers are not
locked: revalidation narrows, but cannot eliminate, the race between the
last check and rename. The editor is not a general filesystem sandbox or
a lock against unrelated processes.

## Processes

Commands run as background process groups (`setsid`) that their session
owns. They keep running across turns and interrupts, until they exit, the
model stops them, the session closes, or the server stops; stopping sends
SIGTERM, then SIGKILL, to the whole group. After a server crash
(`kill -9`) the groups keep running unowned. To stop everything reliably,
run the server in a systemd scope:
`systemd-run --user --scope -p Delegate=yes ev serve --listen ADDR`.

Sessions share one process, so no code may change process-wide state: a
test fails on `os.Chdir`, `os.Setenv`, or `syscall.Umask` outside `main`.
Every tool resolves paths against its session directory. A local session
gets the environment of the terminal that created it; a remote one gets the
server's. A panic in a turn ends that turn as an error.

### Machine report

`GET /v1/machine` shows what runs under ev on a server's machine: the
shells of each loaded session (command, pid, state, start time, and the
CPU time and resident memory of the live processes in its group), and the
git branch, upstream, ahead and behind counts, and dirty path count of
each session directory. It is separate from `/v1/info`, which discovery
polls on every machine and which must stay free of commands: the report
runs `ps` on macOS (Linux reads `/proc`) and one
`git status --porcelain=v2 --branch` per directory, for the 16 most
recently updated directories. Each command has a 2-second deadline, git
runs with `GIT_OPTIONAL_LOCKS=0` so that it never writes the index, and a
report is reused for 2 seconds. The report only reads; it stops nothing.

## Local server

`ev` dials `$EV_STATE/ev.sock`. When nothing listens, it starts
`ev serve` in the background and waits for the socket. A non-blocking lock
on `server.lock` keeps one server per state directory. When the running
server is another build and runs no turn and no background command, the
client stops it, waits for its process to exit, and starts its own. The
socket is in a 0700 directory and needs no token.

## Log size

A session log holds at most 64 MiB. An event that does not fit is refused
before it changes anything, and the turn ends with an error. The events
that end a turn or a session may use 1 MiB of headroom above the limit, so
that a full log can still end its turn, recover after a restart, and
close.

## Tailnet

Every server also listens on its machine's Tailscale address, on the first
free port from 7448 to 7457, unless the settings turn this off. It admits a
connection when the local Tailscale daemon says, through `whois`, that the
calling device belongs to the server's owner; the answer is cached for a
minute. Tailscale already authenticates and encrypts the connection, so no
token is needed.

ev talks to the Tailscale daemon without the `tailscale` command, the way
that command does: on Linux through the daemon's socket, on macOS through
the port and token that the Tailscale app publishes for it.

Discovery runs in the local server, which keeps that connection open: a
client asks it for `/v1/machines`, and the server lists the online devices
of the tailnet and probes the ev ports of each in parallel, keeping the
host facts and the build that each server's `/v1/info` describes. Clients then
resolve `--remote NAME` to a machine, list sessions on every machine, and
resume or close a session wherever it is.

## Subagents

A subagent is an ordinary session with a `parent` link (session, machine,
and tool call) in its `session` event. The parent session, not its current
turn, owns the delegation. The `subagent` tool records a durable launch
intent and promptly returns the child's handle. A session-owned observer
creates the child through the same client that `ev --remote` uses, on the
local socket or on a machine that discovery found, submits the task, and
follows its events. Network work does not block the session's state owner.

The child's id is derived from the parent session and the tool call, and
the task's input id from the child's id, so recovery or a dropped
connection finds the same child without submitting a second task. At most
4 children may be active per parent across turns, including unreachable
children. A launch beyond that limit fails without starting a child; it
does not wait for a slot. A child cannot start subagents (depth 1).

The observer records status and the original task's final answer, capped
at 16 KiB, in delegation events. Later child turns do not replace that
result. The parent receives completed results as messages at a safe turn
boundary, or in a new continuation turn when idle. Delivery is recorded in
the event log so a result is not delivered twice. The viewer uses durable
child status rather than treating the launch call's return as completion.

Passing `session=<full-owned-child-id>` without a task waits for up to one
minute. The wait yields to pending `Steer` input; cancellation or timeout
ends only the wait, not the child. Completion is delivered separately.
Stopping a child requires `action=stop` with its owned session id, or an
explicit interrupt in the child session. Interrupting the parent pauses
automatic result delivery and continuation, but does not stop its children.

Recovery also pauses automatic delivery before restarting observers for
unfinished tasks. New accepted user input clears the pause for existing
children, so both waiting results and later completions can trigger automatic
delivery and continuation. Duplicate input does not clear the pause.
Observation retries transient
failures with backoff; an unreachable child remains active rather than
being treated as finished.

A child's approval in ask mode is persisted in the parent and its decision
relayed to the child, even when the parent has no open turn. `ev ask` stays
attached while eligible child work or undelivered results remain, through
the parent's final continuation.

To choose a machine, the model calls the `machines` tool. `/v1/info`
carries host facts (OS, architecture, CPUs, load, memory, session counts,
and the git checkouts in the server's directory and two levels under it,
each with its origin remote), which discovery reads in the same probe that
finds the server. The checkouts come from reading `.git` files, not from
git, and a scan is reused for a minute; the
server remembers where each machine answered and reuses a list for 5
seconds, so the call stays cheap. The instructions recommend other
machines only for work that needs no local state.

## Activity

`GET /v1/activity?since=1h` (a duration before now, or an RFC 3339 time;
by default an hour) reports what each session did since then: its listing
fields and spans of `turn`, `tool` (with the tool's name), and `approval`,
each with a start and, once closed, an end. Sessions without a span in
that time are left out. Loaded sessions answer from memory. Other logs are
only read, never loaded, since a load writes recovery events; the spans
of a log are cached by its size and modification time, and logs older
than `since` are skipped. A turn that recovery ended closes at its last
event before the stop, not at the restart. The viewer draws these spans
as one lane per session on a machine's page.

## Routines

A server runs routines in the background: work that no client asks for,
such as labelling sessions. A routine names its targets, each with a
marker that changes when the target does. The scheduler looks for work
every 30 seconds and runs a target again only when its marker changed, no
sooner than 2 minutes after the last run, and within a budget of runs per
hour for all routines (60 by default). A failed run keeps the last good
result and is tried again after 30 minutes. Each result is a file,
`$EV_STATE/routines/<routine>/<target>.json`. These files record scheduling
results. Accepted companion summaries, milestones, and coverage come from the
root session's event log.

Each ordinary root has a persistent, tool-free companion with its own journal
under `$EV_STATE/sessions/companions/`. The companion consumes at most 32 source
events and 24 KB in each consecutive batch. Its continuing text conversation
uses a separate cache identity and explicit durable context boundaries. It
cannot run workspace tools or send messages to the working agent. The default
model is `gpt-6-luna`; `routines.provider` selects a native model API.

One response proposes a label and up to eight milestone additions or amendments.
The host assigns milestone IDs and timestamps and validates source references
against the captured batch. A durable companion exchange precedes the root's
`observation` event. That root event atomically publishes the accepted label,
milestone operations, and source boundary through the ordinary session fold.
A failed publication can recover the recorded reply without another inference
call. Empty milestone proposals still advance coverage. Concurrent source growth
can continue while a response covers its captured prefix.

Scheduled and manual refresh use the accepted source boundary. Observation
events do not trigger more inference or change operational recency or activity.
Unchanged refresh makes no model call; pending publication does not need an
inference budget. Forks omit observations because retained events are renumbered.
Archive stops observation; deletion removes the separate companion journal.

The viewer folds observations from the existing replay/live stream and uses
the accepted label in listings. The inspector keeps Goal, Summary, Timeline,
and Plan distinct. It shows four newest milestones ordered by source sequence,
including after amendments, and expands older entries on demand. Stable IDs
keep milestones distinct when they cite the same source. Exact source links
reveal recorded transcript items; unresolved sources have no link affordance.
Local timestamps have full-time tooltips, and text wraps in the narrow inspector.
A quiet summary note discloses source activity beyond accepted coverage.

The `routines` object of `~/.ev/settings.json` sets `provider`, `model`, `budget`,
and `off`; `EV_ROUTINES=off` and `EV_ROUTINE_MODEL` override the corresponding
settings. See [the local verification guide](companion-demo.md) for a private,
deterministic end-to-end check.

### The user's routines

A routine of the user is a prompt that runs on a schedule as a session
of its own: `id`, `name`, `prompt`, `schedule`, the `cwd` it runs in
(the server fills the `repo` of its checkout), `model` and `effort`
(empty for the server's), and `enabled`. A schedule is a five-field cron
expression (minute, hour, day of month, month, day of week, with `*`,
lists, ranges, steps, and day and month names) in the server's time
zone, or an interval of at least 5 minutes (`"every": "6h"`). A routine
lives on the machine it runs on, in `$EV_STATE/routines.json`, so it
runs while that machine does, whatever client is open; a client that
places a project's routine by Auto chooses the machine when it saves.

A background routine of its own (budget: 30 runs an hour) runs each
due routine: its next time counts from its last run or its last change,
whichever is later, and each due slot is a target, so it runs once; a
routine whose slots passed while no server ran runs once when the server
is back. A run creates a session whose `session` event names the
routine (`routine`: `id`, `name`), which listings carry, and sends the
prompt; Jev audits it as any other session when it is on, and its end
is a notification of kind `routine` (or `failed`) whoever watches.

| Request | Effect |
|---|---|
| `GET /v1/routines` | each routine with its schedule in words (`describe`), its `next` run, and its `last`: `time`, `session`, and `error` |
| `POST /v1/routines` | adds or replaces the routine of the body's `id` |
| `POST /v1/routines/delete` | `{"id"}`; its sessions stay |
| `POST /v1/routines/run` | `{"id"}` runs it now, whatever its schedule |
| `POST /v1/routines/preview` | `{"schedule"}`: `describe` and the next three runs, or `error` |

ev-view lists every machine's routines in a Routines section between
the projects and the cluster: each with how its last run went, its
schedule in words, and when it runs next; under the pointer, Run now,
on or off, and Edit. A click shows its latest runs under it, and they
leave the project lists. The editor writes a routine in plain parts: a
name, a prompt, a schedule picked from common shapes (hourly, daily,
weekdays, weekly, an interval) or written as cron, where it runs (Auto
first, from the open session's project), and the model and effort; as
the reader types, the server's preview says the schedule in words and
when it runs next.

### Jev

Jev is gx's independent completion auditor (`jev-1.14.0` on the
Typesafe API). When the settings turn it on (`"routines": {"jev": {"on":
true}}`, or `EV_JEV=on`), a routine of its own audits each turn that ends
done in a session that is not a subagent, once, within 6 hours: it sends
Jev what gx sends, the turn's first user message as the objective, the
later ones as updates, the request and answer before a short objective,
and the turn's last 12 messages and up to 8 earlier tool results, each
clipped to 2 KiB. Tool results carry their tool's name but never their
arguments, and what the server observed of the call: the diff of a file
it changed, the counts of a test run, and the exit code. Jev answers two
choices: whether the turn finished (finish, continue, awaiting-user,
blocked, with a confidence) and the main gap (none, unverified,
incomplete, failing, needs-user, unclear). As in gx, only a choice of at
least 0.8 confidence counts: a finish is `verified`, a continue is
`not_done` with the gap as its reason, and anything else is `uncertain`.

The routine keeps a session's last 20 verdicts as its result;
`GET /v1/sessions/ID/verdicts` lists them, and `GET /v1/sessions` adds
the verdict on each session's last turn as `jev`, or a verdict of
`checking` for 10 minutes while one is due, or `unavailable` with the
error as its reason. A turn's end wakes the routine, which has its own
budget (`budget`, 20 audits an hour by default). The key comes from
`key_file`, by default `~/.ev/typesafe-auth.json` (`{"key": "..."}`, as
gx keeps it), read for each audit and never passed to sessions.

## Goals

A goal is an objective the session keeps working toward across turns,
within a budget of turns (8 by default, at most 50), until Jev verifies
it done, as gx's goal mode does with `--continuation jev`. The log holds
it: `goal` events with an `id`, an `action` (`set`, `edit`, `pause`,
`resume`, `clear`, `audit`), the `objective` and `budget` of a set or an
edit, the `reason` of a pause, and the `verdict` of an audit. The fold
keeps the goal: its `status` (`working`, `verified`, `paused`,
`cleared`), the turns `used`, the `since` sequence where its evidence
starts, and its last 20 verdicts. An audit moves it on in the fold, so
every client reads the same status: `verified` ends it, `not_done` keeps
it working until its budget runs out, and anything else pauses it.

`POST /v1/sessions/ID/goal` takes a change from the controller. Setting a
goal sends its objective as input. When a turn ends done and no input
waits, the session sends Jev the goal's objective, the user's own words
since, and the transcript of its work across its turns (never its
generated steers), off the session's lock; a working goal is `auditing`
in listings meanwhile. A `not_done` verdict queues the next turn with
Jev's reason and the objective, in the words of Jev's Continue. A turn
that the reader stopped or that failed, a Jev that cannot judge, or a
server restart pauses the goal; resuming an idle goal queues a turn that
resumes it. A verdict that comes back after the goal or the session moved
on is dropped. Goals need Jev; a server without it refuses them, and the
background audit leaves a session with an active goal to the goal's own.
A goal that works raises no notification per turn; one that pauses
raises an important one with Resume and Clear, and one that Jev verifies
a normal one. In the terminal, `/goal OBJECTIVE` sets one, `/goal pause`,
`resume`, and `clear` act on it, and `/goal` alone says how it stands.

ev-view folds the goal from the same events and pins a goal line atop
the transcript: the objective, its status (working, Jev checking,
verified, paused), the turns used of its budget as a thin bar, why it
paused or what Jev said last, and Jev's verdicts on each of its turns
behind a disclosure, with Pause or Resume, Edit (which puts `/goal edit`
and the objective in the message box), and Clear. Each verdict also
shows under the end of the turn it judged; a turn that Jev's verdict or
a resume started shows as such, not as the steer's words. `/goal` in the
message box suggests the actions on the goal there is, or setting the
words after it as the goal.

## Notifications

The server brings to the user's attention what needs them, most of it
with the actions that answer it. A notification fills one slot, updated
in place as the state behind it moves: `session/ID`, `subagents/PARENT`,
or `machine/NAME`.

| Kind | When | Level | Actions |
|---|---|---|---|
| `approval` | a tool call waits for a decision | important | approve, deny |
| `question` | an `ask` call waits | important | up to three options of a single question |
| `failed` | a turn ended with an error | important | retry |
| `finished` | a turn ended done while no client followed the session | normal | |
| `jev` | Jev found the turn `not_done` or `uncertain` | important | continue (steers with Jev's reason), dismiss |
| `subagents` | subagents ended after their parent's turn stopped waiting for them | quiet | |
| `machine` | a machine with a server missed two discoveries in a row, and its return | important, normal | |
| `memory` | memory's consolidation proposes facts to forget or promote (`memory/proposals`, counting the open ones) | normal | |

A notification has an `id`, `kind`, `level`, `title`, `detail`,
`target` (session, machine, directory, repository), `actions` (each with
an `id`, `label`, typed `effect` and its arguments), `state`, `created`
and `updated` times, `read`, `done` (how an action answered it), the
`jev` verdict it shows, and a `version` that orders all changes. A new
`state`, such as the next approval or another turn's end, raises the
notification again unread; the same state with other words changes it
quietly. Once the session moves on, what waited leaves its slot and
actions on a finished turn are dropped. Read and dismissed are global:
the user is one person across clients. A dismissed state stays away
until the state changes.

Sessions tell the center of each event that changes what they ask of the
reader, without blocking; the center describes the session after
releasing its own lock, never loading a log, and keeps the notifications
in `$EV_STATE/notifications.json` (200 at most, 14 days), looking again
at each remembered session as it starts. Machine notifications come from
discovery, which only the local server runs.

| Request | Effect |
|---|---|
| `GET /v1/notifications` | `version` and `notifications`, the most recently updated first |
| `GET /v1/notifications/events` | a `snapshot` frame, then `upsert` and `remove` frames and pings, one JSON object per line |
| `POST /v1/notifications/read` | `{"ids": [...]}` or `{"all": true}` |
| `POST /v1/notifications/dismiss` | `{"id"}` |
| `POST /v1/notifications/act` | `{"id", "action", "claim"}` runs an action on its session |

An action runs as the session's own request would, for the client that
asks: it is refused while another client controls the session, unless
`claim` takes control first. `open` only marks the notification read;
the client shows its target.

ev-view follows the notifications of every listed machine. A bell at the
right of the sidebar's top bar counts what is unread and opens the
notification center: compact rows, today's first, with their actions and
"Mark all read". News, a new notification or one whose state moved that
the reader is not already looking at, shows as a toast at the bottom
right, over the inspector, so it never covers the message box: an
important one with actions stays until it is answered or closed, the
others leave after 6
seconds, but never under the pointer or while the window is in the
background. Notifications stay inside ev-view. The bell, the toasts,
and the center are views of their own, so a notification redraws them and
leaves the sidebar and the transcript as they were. Under the end of each
turn, a line names Jev and its verdict, with a "Why" that shows what was
asked, the choice distribution, the gap, and what the audit read; a turn
that Jev's Continue started shows as "Continued after Jev" with the
reason, and is audited against the request it continues.

## Memory

Memory keeps short facts that save work later, at three levels:

| Level | Holds | Seen by | Stored |
|---|---|---|---|
| `session` | what one session learned; it outlives compaction | that session | its log |
| `machine` | toolchains, paths, and quirks of one computer | every session on it | its server |
| `project` | conventions, commands, and pitfalls of one repository | every session in a checkout of it | every server |

A fact is one or two sentences, at most 300 characters, with an `id`
(`m` and 10 hex digits), its `level` and `scope` (the session id, the
project key, or nothing for the machine), optional `tags`, `pinned`,
`source` (the session, turn, and tool call that added it, or the client
of a person), `created`, `updated`, `verified` (the last time someone
confirmed it), and `forgotten`. A project is keyed by the normalized
origin remote of the checkout that holds the session's directory, as
`GET /v1/sessions` names a session's `repo`, so ssh and https clones
share it and a fork has its own; a directory outside a checkout with an
origin has no project level.

### Storage

Each change writes a version: the whole fact after the change, with the
`change` (`add`, `update`, `forget`, `restore`, `pin`, `unpin`, `move`,
`revert`), who made it (`by`, with its machine), and an optional
`reason`. Forgetting writes a version marked `forgotten`, a tombstone,
so nothing is lost and any change can be undone with a `revert`: a new
version that copies an older one.

Session facts live in the session's log, since a session is its log: a
memory call's result carries the facts it wrote, and a person's change
is a `memory` event whose payload is the version. The fold keeps the
session's facts, tombstones included. Machine and project facts live in
the server's store, appended to JSON lines files under
`$EV_STATE/memory`: `machine.jsonl` and one file per project in
`projects/`. The server loads them at start and answers from memory; a
write appends one line under the store's lock, never under a session's.
A fact is its newest version, by `updated`, then by machine name. A new
version is stamped later than every version the store holds, so a change
supersedes what it changes even when this machine's clock is behind the
one that wrote it.

Moving a fact keeps its id: the old level gets a tombstone and the new
level the fact, so a fact lives at one level at a time. Project memory
lives on every server, not in the repository, where it would leak into
commits, and not on one home server, which would make it unavailable
while that machine sleeps. Since versions never change and a fact is its
newest version, two servers converge by exchanging the versions the
other lacks, tombstones included.

Each server pulls from the others of its tailnet, found by discovery, 10
seconds after it starts and every minute after. It asks a peer for a
digest of each project, the count and the XOR of a hash of each
version, which matches when two servers hold the same versions in any
order, and fetches all the versions of the projects whose digests
differ, once per change of the peer's digest. It stores those it lacks,
keeping history, and skips versions that are not project facts or that
fail the checks of a local write, secrets included: a peer is trusted
no more than a model. Since every server pulls from every other, all
converge, and a machine that was asleep or offline catches up when it
returns. Machine and session facts never leave their server.

### The memory tool and injection

The `memory` tool takes an `action`: `add` (`level`, `text`, `tags`),
`update` (`id`, and a new `text`, `level`, or both; an update also
marks the fact verified), `forget` (`id`, `reason`), and `search`
(`query`, optional `level`). Adding a fact close to one of its scope
(most of their words shared) fails and names that fact, so the model
updates instead of duplicating. Text, tags, and reasons that look like
secrets (known token prefixes, private keys, credentials in URLs, a
value given to a password or token, or a long random-looking string of
mixed case and digits; hex digests and UUIDs pass) are refused, by the
tool and by the endpoints alike, without repeating the match. The
refused call's arguments stay in the session's log, as every call's do.
A session holds at most 100 facts and a project or the machine 200. A
result carries `memory` facts: the `action` and the facts it wrote or
found.

At the start of each turn, before the user's message, the session adds a
memory message when there is something to tell: a user message whose
text starts with `[ev memory]`, frames the facts as notes rather than
instructions, and whose `memory` field lists the facts it shows. It
shows the facts that changed or were forgotten since the model saw them,
then facts it has not seen: pinned first, then by the words they share
with the turn's input, then the newest, within 6 KB for the first
message (3 KB in a subagent's session) and 2 KB later, when only pinned
facts and facts that share words with the input are new to show. It
ends with how many more facts the model could search. Facts the model
wrote or found with the tool count as seen. Compaction
leaves memory messages out of its request, and the session adds a fresh one right
after it. Choosing the facts reads only memory, under a millisecond for
a full store, so turns do not wait on it.

The instructions gain a paragraph on what to remember (a pitfall and
its fix, an undocumented command or setting, a stated preference) and
what not (secrets, transient state, guesses, what the project's docs
already say). The memory message sits in the log like any message, so
clients show which facts a session saw, and the system instructions
never change, which keeps the provider's prompt cache. Memory is on
unless `"memory": false` in `~/.ev/settings.json` or `EV_MEMORY=off`.

### Consolidation

The `consolidate` routine tidies memory with the routines' cheap model
and budget: the machine and each project once they hold 4 facts (a
project on one server only, the first by name of the machines that
wrote its versions), and
each loaded, idle session with facts of its own, at most every 6 hours
and only after they changed. It merges facts that say the same into one,
kept on a pinned fact when one is, and rewrites a fact that is unclear
or that a newer fact contradicts, but never a pinned fact or one that
changed while the model thought. Each change is a version by the
routine with a reason, so a person sees it in the fact's history and
can revert it. What loses or moves a fact is only proposed: forgetting
an obsolete fact, and promoting a session fact to the project or the
machine. Consolidation never writes a session's log. Proposals live in
`proposals.jsonl` beside the facts; a person accepts one, which makes the
change as that person, or rejects it, and a rejected proposal is never
made again. The routine's result counts what it merged, rewrote, and
proposed.

### Endpoints

| Request | Does |
|---|---|
| `GET /v1/memory?level=L&scope=S` | the facts of a level and scope, forgotten ones too with `all=1`, the store's `seq` and `epoch`, and the `machine` |
| `GET /v1/memory?session=ID` | the facts a session sees, its own, its project's, and the machine's, and its `project` |
| `POST /v1/memory/facts` | add a fact as a person: `level`, `scope`, `text`, `tags`, `pinned`, and `force` to add it despite a similar one |
| `POST /v1/memory/facts/ID` | change a fact: `text`, `tags`, `pinned`, `forgotten`, `level` and `scope`, `reason`, or `revert` to the version written at that time; `session` names the session of a session fact |
| `GET /v1/memory/facts/ID/history` | every version of a fact, oldest first; `session` adds those in its log |
| `GET /v1/memory/proposals` | the open proposals of consolidation: `kind` (`promote` or `forget`), `fact`, `session`, `level`, `scope`, `text`, `reason` |
| `POST /v1/memory/proposals/ID` | `{"accept": true}` applies the proposal and records it; `false` rejects it |
| `GET /v1/memory/digest` | a digest of each project's versions, `count` and `sum`, by project key |
| `GET /v1/memory/versions?project=KEY` | every version of a project's facts, for a peer that lacks some |
| `GET /v1/memory/watch?after=SEQ` | the store's versions after `seq`, then new ones as they are written, one JSON object per line, with `{"seq":0}` as the end of the replay and as a keep-alive |

A similar fact refuses an add or a change with status 409 and code
`similar`. Sequence numbers count the versions of one load of the store,
which `epoch` names; a client that finds another epoch lists the facts
again. Session facts change in their session's event stream.

A listing also carries `tidied`, consolidation's last change of each
listed fact (`reason`, and the facts a merge folded in, `merged`), and,
with `all=1`, `replaced`: the fact each forgotten one was merged into.
The notification of open proposals opens where their cards show: the
session of a promotion, the project's memory, or the machine's.

## Packages

| Package | Role |
|---|---|
| `event` | event types and the fold |
| `session` | sessions: log file, turns, control, manager, recovery |
| `agent` | the runtime of a turn: ev's model loop and compaction |
| `claude` | the Claude Code runtime: the CLI's stream-json bridge |
| `tool`, `shell` | tools and the process groups behind the shell tool |
| `llm`, `fsutil` | the Codex Responses provider and its credentials |
| `tailnet` | the local Tailscale daemon: machines and whois |
| `server`, `client` | the HTTP API and its client |
| `subagent` | the subagent and machines tools: child sessions anywhere |
| `routine` | background routines, their scheduler and results, labels, Jev's audits |
| `memory`, `repo` | facts at three levels, their versions and selection; project keys |
| `notify` | notifications: derived from sessions, verdicts, and discovery |
| `term` | the terminal editor, key decoding, and the event view |
| `cli` | commands, the terminal client loop, the local server, remotes |
