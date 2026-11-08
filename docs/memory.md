# Memory

Memory keeps short facts that help a session avoid rediscovering useful
information. An illustrative fact is "Integration tests need a running
database." Read [Sessions](sessions.md) first for the unit of agent work
that the ev server manages.

Facts live at three levels: machine facts describe one computer, project
facts describe one Git repository, and session facts belong to one session.
Machine and project facts persist across sessions in the server's versioned
memory store: `memory` under `$EV_STATE`, the state directory, which defaults
to `~/.local/state/ev`. Session facts stay in their session's journal, an
append-only durable record.

Memory is enabled by default. To disable it, set `"memory": false` in
`settings.json` or start the server with `EV_MEMORY=off`. The server reads
these switches at startup, stops supplying memory to sessions, and returns
404 `not_found` from its memory routes. Disabling memory does not delete
stored facts. See [Providers and settings](providers.md#settings-file) for
the settings file and [Panels](ev-view/panels.md#memory) for the viewer,
ev's macOS app.

## Mental model

In each turn (from the input the model receives to its final reply), recall
selects stored facts for the model's context, and the model can save new
facts through the `memory` tool, a capability the session offers it.
Separately, background consolidation reviews stored facts. It can rewrite
or merge machine and project facts directly. Promoting a fact to a wider
level, or forgetting one outside a merge, waits for a person to accept a
proposal; the server then applies the change.

```mermaid
flowchart LR
    subgraph F["Stored facts"]
        M["Machine facts"]
        P["Project facts"]
        S["Session facts"]
    end
    F -->|recall| T["Model turn"]
    T -->|"save with memory tool"| F
    F -->|review| C["Consolidation"]
    C -->|"rewrite or merge machine and project facts"| F
    C -->|"propose promotion or forgetting"| Q["Proposal"]
    Q -->|"person accepts, server applies"| F
```

## Levels

| Level | Use it for | Storage and reach |
| --- | --- | --- |
| `machine` | Tool paths, setup requirements, and quirks of one computer. | The server's local memory store; available to sessions on that machine. |
| `project` | Facts about a repository that apply across sessions and machines. | The memory store, keyed by normalized repository identity, such as `github.com/owner/repo`, not a checkout path or a viewer project label. A session without a repository identity has no project memory. |
| `session` | Facts useful within one unit of work. | That session's journal; survives context compaction, which shortens the model's input. |

A fact has an ID, text, tags, a level, a scope, timestamps, a pinned flag,
and a source. The source records who wrote it and on which machine. The
writer can be a model's tool call in a session, a person, or a background
routine. The scope identifies the repository or session; machine facts use
an empty scope.
Pin a fact to prioritize it in recall and limit what consolidation may
change; see [Consolidation](#consolidation). The fields are defined by
`Fact` and `FactSource` in [event.rs](../crates/ev-protocol/src/event.rs).

The store allows at most 200 active facts per machine or project scope. A
session allows at most 100 active facts. Forgetting marks a fact as forgotten
rather than erasing its versions. The store and session implementations are
[mod.rs](../crates/ev-store/src/memory/mod.rs) and
[memory.rs](../crates/ev-session/src/memory.rs).

The server uses repository identity already supplied with a session, such
as by a single Git input named `.`; see [Inputs](sessions.md#inputs). If no
repository is supplied, it uses the working directory's `origin` remote, if
one exists.
`normalize_repository` in
[source.rs](../crates/ev-store/src/project/source.rs) removes the scheme, user,
and trailing `.git` from network origins, and lowercases the host.

Project facts synchronize between ev servers that the server discovers on
your Tailscale network (a private network service) and that belong to the
same Tailscale user; see [Machines](remote.md#machines). Saved remote profiles
and Secure Shell (SSH) workers do not take part. This sync excludes machine
and session facts. See
[memory_sync.rs](../crates/ev-session/src/background/memory_sync.rs).

A session can add, update, or forget facts in its current scopes through the
`memory` tool; people edit facts through the viewer or the application
programming interface (API), as described in [Change memory](#change-memory).

## Recall

Before each model request, recall pools the session's facts, the matching
repository's project facts, and local machine facts. After a round of tool
calls, the server requests another model response within the same turn, so
recall runs again. Context compaction also triggers a fresh recall pass.

Recall ranks unseen facts (facts not yet delivered in the session's current
context) by pinned status, the number of distinct words in the latest user
input that match the fact's text or tags, most recent update, and ID. Pinned
facts take priority, but still use the selection budget. The budgets are:

| Recall pass | Selection budget |
| --- | --- |
| First pass, no facts seen, or fresh pass after compaction | 6 KiB normally; 3 KiB for a delegated child session (see [Subagents](subagents.md)). |
| Later passes with facts already seen | At most 2 KiB, selecting matching or pinned unseen facts. |

These are byte budgets, not token limits. The selector charges the UTF-8 byte
length of the text and ID plus 12 bytes per fact. Ordinary selection stops at
40 facts. Changes to the text, level, or scope of facts already seen, and
forgotten-fact IDs, bypass these ceilings so the model can discard obsolete
content. Pin or tag changes alone do not trigger redelivery.
Facts omitted by selection remain searchable. The ranking and limits live in
[recall.rs](../crates/ev-store/src/memory/recall.rs); the request loop calls
recall in [runtime.rs](../crates/ev-session/src/runtime.rs).

The server journals selected facts as a context message. That message tells
the model to treat memory as potentially stale evidence, not instructions.
At the `ev` command-line interface (CLI)
[interactive prompt](getting-started.md#the-interactive-prompt), compact
output is on by default, and a receipt reports the number recalled, forgotten,
and still available instead of the full context message. The viewer shows an
expandable **Recalled** row with the facts and their levels. These
presentations live in [terminal.rs](../crates/ev-cli/src/terminal.rs) and
[cards.rs](../crates/ev-view/src/cards.rs).

## Proposals

A session saves a candidate fact with the `memory` tool. Background
consolidation can then propose promoting that session fact to project or
machine memory. It can also propose forgetting an unpinned fact at any level.
A proposal records the fact, proposed change, reason, and originating session
when applicable. The tool itself has no proposal action.

Review proposals in the viewer's [Panels](ev-view/panels.md#memory). **Accept**
applies the fact change before recording the proposal as `accepted`.
**Reject** records `rejected` without changing the fact. Accepting a proposal
about a session fact edits that session's journal. While another client
(anything that calls the server API) has the right to direct that session's
actions, accepting returns 409 `not_controller`. See
[Control](getting-started.md#control) and [Change memory](#change-memory).
Acceptance edits the current fact even if it changed after consolidation
proposed the change. Pinning a fact stops consolidation from proposing to
forget it, but does not cancel a forgetting proposal that is already open.
An open or rejected proposal suppresses another proposal with the same fact,
kind, and target level. The proposal storage and decision handlers are
[proposals.rs](../crates/ev-store/src/memory/proposals.rs) and
[stores.rs](../crates/ev-server/src/stores.rs).

## Consolidation

Consolidation is background model work that reviews a bounded snapshot of
facts. It runs when memory and the `background` role are enabled; see
[Connections and roles](providers.md#connections-and-roles). Machine and
project scopes need at least 4 active facts. A session that is currently
loaded in the server process needs at least 1 active fact. For a shared
project, only its steward runs consolidation: the machine whose name sorts
first among the machines that have written a version of that project's facts.

The scheduler skips an unchanged snapshot after a successful run. A changed
snapshot waits at least 6 h after the last successful run; a failed run uses
the default 300 s retry delay. The input ceiling is 1 MiB of serialized JSON.
The model must return a tool-free reply of at most 64 KiB, with at most 64
operations. See [background.rs](../crates/ev-session/src/background.rs) and
[background/consolidate.rs](../crates/ev-session/src/background/consolidate.rs).

For machine and project facts, consolidation can rewrite text or merge facts
within one scope. Compare-and-append means it writes only if each affected
fact still equals the snapshot version: a person's intervening edit, pin, or
move takes precedence. A merge keeps one fact and marks the others forgotten,
appending the changes together as one batch. It cannot rewrite a pinned fact
alone. A merge can include one pinned fact as its survivor, but cannot merge
two pinned facts.

Consolidation never rewrites or merges session facts. Promotion and
standalone forgetting create proposals, not immediate changes. Changes
remain versioned, so a person can inspect or revert them. The comparison and
batch rules live in
[memory/consolidate.rs](../crates/ev-store/src/memory/consolidate.rs).

## Change memory

Ask the model to use `memory` with `add`, `update`, `forget`, or `search`.
The default level is `session`. Search the intended level before changing a
fact: updates and forgetting must match its level and current scope. Search
returns at most 20 facts and reports `limit` and `limited` metadata. It ranks
facts by distinct query words matching their text or tags, then most recent
update and ID, without recall's pinned priority. Tool availability belongs to
[Session tools](tools.md#tool-availability).

Keep each fact to one or two sentences that stand alone. The text limit is
300 characters after whitespace normalization. A fact accepts at most 5 tags;
each tag is one word of at most 32 characters, trimmed and lowercased. The
validator rejects recognized secret patterns, but that is not a guarantee
that text is safe to store. Store where to find credentials, never their
values. See [text.rs](../crates/ev-store/src/memory/text.rs).

Use the viewer to add, edit, move, pin, and forget facts, and to undo a change
that consolidation made; [Panels](ev-view/panels.md#memory) describes those
controls. To inspect a fact's version history, use the API. For scripts,
[HTTP API routes](http-api-routes.md) lists the `/v1/memory` routes for listing,
adding, changing, reverting, reading a fact's version history, watching, and
deciding proposals.
Supply the session ID when changing or reverting a session fact so that the
server routes the edit to its journal.

At most one client controls a session at a time, and the others observe; see
[Control](getting-started.md#control). Adding, changing, or
reverting a session-level fact is a control action. If another client
controls that session, the route returns 409 `not_controller`. Take control
before retrying; the memory routes do not bypass session control. Machine
and project edits do not depend on session control, except a move into a
session, which is a control action on that session. The routing is in
[stores.rs](../crates/ev-server/src/stores.rs), and the session checks are in
[memory.rs](../crates/ev-session/src/memory.rs).

## Pitfalls and invariants

- Memory supplies context, not authority. Verify facts against current code
  or the environment before relying on them for risky work.
- Update a similar fact instead of adding a duplicate. Ordinary additions
  reject similar active facts in the same scope.
- Forgetting and reverting append versions. Neither operation erases the
  stored record, so neither is a way to remove a leaked secret.
- Save reusable facts, not temporary task progress or facts already
  documented by the project. The model receives this guidance from
  [memory.md](../crates/ev-session/prompts/memory.md).

Implementation: [lib.rs](../crates/ev-server/src/lib.rs) opens the store and
reads the memory switches; [routes.rs](../crates/ev-server/src/routes.rs)
gates memory routes; [paths.rs](../crates/ev-cli/src/paths.rs) defines the
state directory default.
