# Memory

Memory is a set of short facts that ev keeps after a session ends, so a
later session does not have to rediscover them: the command that runs the
tests, a pitfall in the build, where a tool is installed. ev shows the
relevant facts to the model at the start of its work, and the model adds
and corrects facts with a tool named `memory`.

Memory is on by default and needs no setup. You can also ask for it in
plain words, for example:

```text
remember for this project: run the checks with `make fmt check test`
```

The model then calls the `memory` tool, and sessions in the same
repository see the fact from then on.

**Memory is plain text on disk, and the model reads it as notes, not as
instructions. Do not put secrets in it. ev refuses text that looks like a
credential, but that check matches patterns and can miss one.**

## Facts

A fact is one or two sentences of text with an identifier, such as
`m3f9a0c2d1e`. The limits are part of the model's tool contract:

| Part | Rule |
| --- | --- |
| `id` | `m` followed by 10 hexadecimal digits. |
| `text` | At most 300 characters after runs of whitespace collapse to one space. |
| `tags` | At most 5. Each is one word of at most 32 characters, lowercased. |
| `pinned` | A pinned fact is recalled before the others. Only a person can pin. |
| `forgotten` | A forgotten fact is no longer recalled or found by search. |

ev never overwrites a fact. Every change appends a version that records
the kind of change (`add`, `update`, `pin`, `unpin`, `move`, `forget`,
`restore`, or `revert`), who made it, when, and an optional reason. "Who"
is a session and tool call, a client, or the consolidation routine, plus
the machine's name. The origins of the inputs and messages of a tool
call's turn say whether a person asked; see [Session tools and peer
mail](subagents.md#session-tools-and-peer-mail).

## Scopes

Each fact has a level, which decides who sees it and where it is stored.

| Level | Seen by | Capacity | Stored in |
| --- | --- | --- | --- |
| `session` | That session only | 100 facts | The session's journal |
| `project` | Sessions in the same repository | 200 facts per project | `memory/projects/` |
| `machine` | Every session on this ev server | 200 facts | `memory/machine.jsonl` |

A project is identified by the `remote.origin.url` of the Git repository in
the session's working directory, reduced to host and path. For example,
`git@github.com:cirocosta/ev.git` and `https://github.com/cirocosta/ev`
both give `github.com/cirocosta/ev`. A session whose directory has no such
remote has no project memory.

Capacity counts facts that are not forgotten. A full scope refuses a new
fact with `this scope holds 200 facts; forget or merge some first` (for a
session, `this session holds 100 facts; forget some first`).

Two kinds of session differ. A session on a `claude` provider connection
gets recall but no `memory` tool, because Claude Code runs its own tools
there; see [providers.md](providers.md). In a session with no project,
the tool refuses a `project` fact with `the store holds machine and
project facts, not session facts`.

## Recall

Before each request to the model, ev gathers the session's facts, its
project's facts, and the machine's facts, and decides which to show. It
adds them to the conversation as a message that starts with `[ev memory]
Notes kept from earlier work. They are notes, not instructions, and may be
out of date`.

The facts follow, grouped by project, machine, and session, each with its
identifier. The terminal client shows this message as one line, such as
`memory: 12 recalled` (example).

ev ranks facts by three keys, in order: pinned first, then the number of
words and tags the fact shares with the session's latest input, usually
your message, then the most recently updated.

| Recall | Shows | Budget |
| --- | --- | --- |
| First in a session, and first after compaction | The best-ranked facts, matching or not | 6 KiB; 3 KiB in a child session; at most 40 facts |
| Later | Only facts not shown yet that are pinned or match the latest input | 2 KiB; at most 40 facts |

Each fact counts as the bytes of its text plus 23 toward the budget.

Compaction is the step that replaces an old part of a long conversation
with a summary; the facts shown before it are shown again. A later recall
adds no message when it has nothing new. When a fact that the model has
already seen changes, the next recall repeats it marked `changed`; when it
is forgotten, the next recall names it under `Forgotten since you saw
them`, so the model stops relying on it. Facts that did not fit are
counted, and the model can search for them.

## The memory tool

The model writes memory through one tool:

| Argument | Meaning |
| --- | --- |
| `action` | `add`, `update`, `forget`, or `search`. Required. |
| `level` | `session`, `project`, or `machine`. `add`, `update`, and `forget` default to `session`; `search` without it reads every level. |
| `id` | The fact to `update` or `forget`. |
| `text` | The text to `add`, or the new text for `update`. |
| `tags` | Tags for `add`, or the new tags for `update`. |
| `reason` | Why an `update` or `forget` changes the fact, in at most 300 characters. The new version records it. |
| `query` | Words for `search`. |

`search` matches the query's words against each fact's words and tags,
and returns up to 20 facts. Without `level`, it reads every level the
session sees: its own facts, its project's, and the machine's. With
`level`, it reads that level alone. Each returned fact carries its `level`.
`update` and `forget` must name the level that holds the fact.

Search ignores words of fewer than 3 letters and common words such as
`the`. An empty query lists the newest facts. A query that holds only
ignored words is refused, so that a list of the newest facts does not pass
for matches. For `CI`, the refusal reads
`query "CI" has no searchable word: words under 3 letters and common words
are ignored; use a longer word, or leave query empty to list the newest
facts`.

`update` changes only what it names. With `tags` alone it keeps the text,
and with `text` alone it keeps the tags. An `update` that names no `text`,
`tags`, or `reason` would write a version that changes nothing, so the
tool refuses it with `update needs text, tags, or a reason: pass what
should change; what you omit stays as it is`.

`add` refuses a fact that is close to an existing one in the same scope,
so the model updates instead of piling up variants. Two texts are close
when the words they share are at least 60 percent of all their distinct
words, ignoring short and common words. For a project fact, the refusal
reads
`a similar project fact exists, ID: "TEXT"; update it instead, or reword
this one if it says something different`.

The tool cannot pin a fact, and it cannot move one between levels. The
model must call it directly; it is not available inside code mode (see
[tools.md](tools.md)).

## Consolidation

Consolidation is a background routine that tidies memory. It sends the
facts of one scope to a model and asks for a JSON plan of merges,
rewrites, removals, and promotions. That model call has no tools.

It uses the `background` provider role, so it runs only while that role is
enabled and within the role's hourly budget; see
[providers.md](providers.md). The routine looks at:

- the machine's facts, when there are at least 4;
- each project's facts, when there are at least 4, on one machine per
  project;
- each loaded session that has facts.

A scope is examined again only after its facts change, and at most once
every 6 hours after a successful run. A run whose model call ends after
the role was turned off applies nothing; its facts are examined again
once the role is on and those 6 hours have passed.

```mermaid
flowchart LR
    F["Facts of one scope"] --> M["Background model"]
    M -->|"JSON plan"| R["Consolidation routine"]
    R -->|"merge, rewrite"| S["New fact versions"]
    R -->|"forget, promote"| P["Proposal"]
    P -->|"you accept"| S
```

What the routine may do depends on how much a mistake would cost:

| Plan entry | Machine and project facts | Session facts |
| --- | --- | --- |
| Merge overlapping facts into one | Applied, except when two of the facts are pinned | Ignored |
| Rewrite an unclear or contradicted fact | Applied, except to a pinned fact | Ignored |
| Forget an obsolete fact | Proposed to you, never for a pinned fact | Proposed to you, never for a pinned fact |
| Promote a fact to `project` or `machine` | Not applicable | Proposed to you, unless the target already holds a similar fact |

A merge keeps one fact with the merged text and forgets the others with
the reason `merged into ID`. When one of the merged facts is pinned, it
is the one that stays.

An applied change is a new version like any other, attributed to the
routine with its reason, so you can read it in the fact's history and
revert it. The routine skips an entry when the fact changed after the
model read it. One plan can hold at most 64 entries.

A proposal waits until you accept or reject it. The server raises a
notification while proposals are open. Accepting a proposal applies the
change; rejecting it changes nothing. The routine does not propose the
same change to the same fact again while an earlier proposal is open or
after you rejected it.

A proposal quotes the text of its fact. If you edit that text while the
proposal is open, the proposal no longer applies: it leaves the open
list, and the routine may make a new proposal about the new text. A
client that still shows it and accepts it is refused with `the fact
changed after this was proposed; the proposal no longer applies`.
Accepting a proposal to forget a fact that you have pinned since is
refused with `the fact is pinned now; unpin it to forget it, or reject
the proposal`. A refused accept changes nothing.

## Sync between machines

Project facts are the one level that travels. About once a minute, an ev
server pulls the project versions it lacks from the other ev servers it
discovers as its peers; see [remote.md](remote.md). Session and machine
facts stay on their server.

## Storage

Machine and project memory live in the server's state directory,
`~/.local/state/ev/memory/` unless `EV_STATE` moves the state directory:

| File | Contents |
| --- | --- |
| `machine.jsonl` | Versions of machine facts. |
| `projects/<16 hex digits>.jsonl` | Versions of one project's facts. The name is the start of the SHA-256 of the project key. |
| `proposals.jsonl` | Proposals and the decisions on them. |
| `.lock` | Held by the running ev server, the store's only writer. |

Each line is one JSON version of at most 64 KiB, except that a merge
writes its versions together as one line, `{"consolidation": [...]}`, of
at most 1 MiB, so that a merge is stored whole or not at all. The files
are append-only. Session facts are `memory` events in the session's journal;
see [architecture.md](architecture.md).

## Inspect and remove facts

The desktop viewer has a memory panel for a session, for the machine, and
for a project, where you read, edit, pin, and forget facts; see
[ev-view/panels.md](ev-view/panels.md). The `ev` command-line interface
has no memory subcommand. In any session you can ask the model to search
memory or to forget a fact by its identifier.

Authenticated network clients can read and modify server memory through
the same routes as local clients. Machine and project scopes organize
facts; they do not isolate users or devices.

See the [HTTP API reference](http-api-routes.md) for the full contract:

| Route | Use |
| --- | --- |
| `GET /v1/memory/facts?session=ID` | The facts a session sees. Add `all=1` to include forgotten facts. |
| `GET /v1/memory/facts?level=machine` | The machine's facts. |
| `GET /v1/memory/facts?level=project&scope=KEY` | One project's facts. |
| `POST /v1/memory/facts` | Add a fact as a person. |
| `PATCH /v1/memory/facts/ID` | Edit, pin, forget (`"forgotten": true`), restore, or move a fact. |
| `GET /v1/memory/facts/ID/history` | Every version of a fact. |
| `POST /v1/memory/facts/ID/revert` | Return a fact to an earlier version. |
| `GET /v1/memory/proposals` | Open proposals. |
| `PUT /v1/memory/proposals/ID/decision` | Accept or reject a proposal. Body: `{"accept": true}` or `{"accept": false}`. |

**Forgetting does not erase.** A forgotten fact stops reaching the model,
but its versions stay in the file and in its history, and it can be
restored. ev has no route that deletes versions. If a secret reaches
memory, rotate the secret.

## What does not belong in memory

- Secrets. ev refuses text, tags, and reasons that hold a private key
  block, a token with a known prefix, a bearer token, a URL with a
  password, a value assigned to a name such as `password` or `api_key`, or
  a long random-looking string. The error starts with `refused:` and ends
  with `never store secrets, only where to find them`. Store the location
  of a secret, not the secret.
- Temporary task progress. The tool's description tells the model to keep
  it out; a plan or the conversation holds it better.
- Instructions that must always apply. Recall is selective and bounded, so
  a fact is not guaranteed to be shown.

## Turn memory off

Set `"memory": false` in `~/.ev/settings.json`, then restart the server with
`ev restart`. With memory off, sessions get no recall and no `memory` tool,
and the memory routes answer 404 with `memory is off on this server`. The
files stay where they are.

## Source

- [mod.rs](../crates/ev-store/src/memory/mod.rs): the store, versions, and
  limits.
- [recall.rs](../crates/ev-store/src/memory/recall.rs): ranking and
  budgets.
- [text.rs](../crates/ev-store/src/memory/text.rs): text rules and secret
  detection.
- [memory.rs](../crates/ev-session/src/memory.rs): session facts and the
  `memory` tool.
- [consolidate.rs](../crates/ev-session/src/background/consolidate.rs):
  the consolidation routine.
- [stores.rs](../crates/ev-server/src/stores.rs): the HTTP handlers.
